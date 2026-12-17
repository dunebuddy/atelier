//! Um agente de mentira que fala ACP, para os testes: sem login, sem rede e sem cota. O teste o põe no lugar do adaptador
//! do Claude Code (`ATELIER_ACP`) e do próprio `claude`.
//!
//! Faz o que o Paulo manda entre chaves na mensagem, nesta ordem: `{{pede}}` (uma permissão), `{{plano TEXTO}}` (aprovar o plano), `{{demora 2}}` (segundos),
//! `{{formulario PERGUNTA}}`, `{{entrar ENDEREÇO}}` (o login de um MCP: um endereço para abrir), `{{erro}}`, `{{cai}}`, `{{antes TEXTO}}` (uma mensagem no meio), `{{falar ONDE | ASSUNTO | TEXTO}}`, `{{pergunta TEXTO | A | B}}`
//! e `{{diz TEXTO}}`; `{{lento 60}}`: daí em diante, todo turno demora isto. `{{surdo}}`: depois deste pedido, não ouve mais nada; `{{mcp NOME}}`: avisa que o servidor MCP não
//! ligou, como o adaptador do Codex; `{{le TÍTULO | ARQUIVO}}` (pode repetir): uma chamada de ferramenta que devolve o
//! arquivo. Numa pasta com o arquivo `nao-abre`, cai ao abrir (e o que houver nele vai para a
//! saída de erro); com `sem-retomar`, recusa retomar a sessão. Cada sessão aberta anota o processo (`pid`).
//! Login de servidor MCP, como o adaptador do Claude Code: `{{login NOME}}` pede o endereço e, aceito, diz que
//! terminou; `{{desiste NOME}}` pede e cancela o pedido; `{{semlogin NOME}}` diz que o servidor espera login; e o
//! `/mcp reconnect NOME` pede o endereço depois do turno. Chamado como `claude mcp list`, mostra o arquivo `mcp-list`
//! da pasta.
//! Sem `diz`, responde "entendido", ou o que `{{sempre TEXTO}}` mandou responder daí em diante. O que recebe e
//! o que as ferramentas devolvem vai para `FALSO_LOG/<pasta em que trabalha>/<conversa>.jsonl`.

use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

fn mandar(v: Value) {
    let mut s = std::io::stdout().lock();
    let _ = writeln!(s, "{v}");
    let _ = s.flush();
}

fn responder(id: &Value, r: Value) {
    mandar(json!({ "jsonrpc": "2.0", "id": id, "result": r }));
}

fn avisar(metodo: &str, p: Value) {
    mandar(json!({ "jsonrpc": "2.0", "method": metodo, "params": p }));
}

/// O pedido de login de um servidor MCP, como o adaptador do Claude Code manda.
fn pedir_login(id: u64, sessao: &Value, nome: &str) {
    mandar(json!({ "jsonrpc": "2.0", "id": id, "method": "elicitation/create", "params": {
        "sessionId": sessao, "mode": "url", "message": format!("Authenticate with MCP server {nome}"),
        "url": "https://auth.exemplo.com/authorize?x=1", "elicitationId": format!("mcp-oauth-{id}"),
    } }));
}

struct EsforcoFalso {
    id: String,
    categoria: Option<String>,
    atual: String,
    opcoes: Vec<(String, String)>,
    recusar: Vec<String>,
}

struct Falso {
    entrada: Receiver<Value>,
    pasta: String,
    conversa: String,
    modelo: String,
    esforco: Option<EsforcoFalso>,
    /// o ambiente do servidor MCP da conversa: por onde as ferramentas chegam ao atelier
    mcp: Value,
    sempre: Option<String>,
    lento: Option<f32>,
}

impl Falso {
    /// Chama uma ferramenta da conversa, como o `atelier-mcp` faria.
    fn ferramenta(&self, nome: &str, args: Value) {
        let env = |n: &str| self.mcp.as_array().into_iter().flatten().find(|e| e["name"] == n).and_then(|e| e["value"].as_str()).unwrap_or("").to_string();
        let corpo = json!({ "nome": nome, "args": args }).to_string();
        let Ok(mut s) = std::net::TcpStream::connect(format!("127.0.0.1:{}", env("ATELIER_PORTA"))) else { return };
        let _ = write!(s, "POST /api/conversas/{}/ferramenta HTTP/1.1\r\nHost: 127.0.0.1\r\nx-atelier-bancada: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}", env("ATELIER_CONVERSA"), env("ATELIER_BANCADA"), corpo.len());
        let mut r = String::new();
        let _ = s.read_to_string(&mut r);
        self.anotar(nome, r.split_once("\r\n\r\n").map_or("", |x| x.1));
    }

    fn dizer(&self, sessao: &Value, texto: &str) {
        mandar(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": sessao, "update": {
            "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": texto },
        } } }));
    }

    fn responder_logo(&self, id: &Value, p: &Value) {
        self.dizer(&p["sessionId"], "entendido");
        responder(id, json!({ "stopReason": "end_turn" }));
    }

    fn anotar(&self, oque: &str, texto: &str) {
        let Some(d) = std::env::var_os("FALSO_LOG") else { return };
        let pasta = std::path::Path::new(&d).join(&self.pasta);
        let _ = std::fs::create_dir_all(&pasta);
        let arq = pasta.join(format!("{}.jsonl", self.conversa));
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(arq) {
            let _ = writeln!(f, "{}", json!({ "oque": oque, "texto": texto }));
        }
    }

    fn opcoes(&self) -> Value {
        let mut l = vec![json!({
            "id": "model", "category": "model", "type": "select", "name": "Model", "currentValue": self.modelo,
            "options": [{ "value": "opus", "name": "Opus" }, { "value": "haiku", "name": "Haiku" }]
        })];
        if let Some(e) = &self.esforco {
            let mut o = json!({
                "id": e.id, "type": "select", "name": "Effort", "currentValue": e.atual,
                "options": e.opcoes.iter().map(|(v, n)| json!({ "value": v, "name": n })).collect::<Vec<_>>(),
            });
            if let Some(cat) = &e.categoria {
                o["category"] = json!(cat);
            }
            l.push(o);
        }
        Value::Array(l)
    }

    fn carregar_esforco(&mut self, cwd: &str) {
        let arq = std::path::Path::new(cwd).join("opcoes-esforco.json");
        let Ok(t) = std::fs::read_to_string(&arq) else { self.esforco = None; return };
        let Ok(v) = serde_json::from_str::<Value>(&t) else { self.esforco = None; return };
        let opcoes = v["options"].as_array().into_iter().flatten().filter_map(|x| match x {
            Value::String(s) => Some((s.clone(), s.clone())),
            Value::Object(_) => Some((x["value"].as_str()?.to_string(), x["name"].as_str().unwrap_or("").to_string())),
            _ => None,
        }).collect();
        let recusar = v["recusar"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
        self.esforco = Some(EsforcoFalso {
            id: v["id"].as_str().unwrap_or("effort").to_string(),
            categoria: v["category"].as_str().map(String::from),
            atual: v["currentValue"].as_str().unwrap_or("medium").to_string(),
            opcoes,
            recusar,
        });
    }

    /// Espera por até `tempo` uma mensagem que sirva. `Err`: cancelaram o turno.
    fn esperar(&self, tempo: Duration, serve: impl Fn(&Value) -> bool) -> Result<(), ()> {
        let ate = Instant::now() + tempo;
        loop {
            match self.entrada.recv_timeout(ate.saturating_duration_since(Instant::now())) {
                Ok(m) if m["method"] == "session/cancel" => return Err(()),
                Ok(m) if serve(&m) => return Ok(()),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Ok(()),
                Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
            }
        }
    }

    fn turno(&mut self, id: &Value, p: &Value) {
        let texto = p["prompt"][0]["text"].as_str().unwrap_or("");
        self.anotar("prompt", texto);
        // só o pedido: as falas citadas num chamado também podem ter chaves
        let pedido: String = texto.lines().filter(|l| !l.starts_with("> ")).collect::<Vec<_>>().join("\n");
        let mandou = |nome: &str| pedido.split("{{").skip(1).filter_map(|x| x.split("}}").next()).find_map(|x| x.strip_prefix(nome)).map(str::trim);
        if let Some(t) = mandou("sempre") {
            self.sempre = Some(t.into());
        }
        if let Some(s) = mandou("lento").and_then(|s| s.parse().ok()) {
            self.lento = Some(s);
            return self.responder_logo(id, p);
        }
        let fim = |motivo: &str| responder(id, json!({ "stopReason": motivo }));

        let sessao = &p["sessionId"];
        if let Some(nome) = texto.strip_prefix("/mcp reconnect ") {
            self.dizer(sessao, "Couldn't reconnect: needs-auth");
            fim("end_turn");
            std::thread::sleep(Duration::from_millis(200));
            return pedir_login(9002, sessao, nome);
        }
        if let Some(nome) = mandou("semlogin") {
            avisar("_claude/sdkMessage", json!({ "sessionId": sessao, "message": {
                "type": "system", "subtype": "init", "mcp_servers": [{ "name": nome, "status": "needs-auth" }],
            } }));
        }
        if let Some(nome) = mandou("comlogin") {
            avisar("_claude/sdkMessage", json!({ "sessionId": sessao, "message": {
                "type": "system", "subtype": "init", "mcp_servers": [{ "name": nome, "status": "connected" }],
            } }));
        }
        if let Some(nome) = mandou("login") {
            pedir_login(9001, sessao, nome);
            let (tx, rx) = channel();
            if self.esperar(Duration::from_secs(30), |m| m["id"] == 9001 && tx.send(m["result"]["action"].clone()).is_ok()).is_err() {
                return fim("cancelled");
            }
            let acao = rx.try_recv().unwrap_or(Value::Null);
            self.anotar("login", acao.as_str().unwrap_or(""));
            if acao == "accept" {
                avisar("elicitation/complete", json!({ "elicitationId": "mcp-oauth-9001" }));
            }
        }
        if let Some(nome) = mandou("desiste") {
            pedir_login(9003, sessao, nome);
            std::thread::sleep(Duration::from_millis(300));
            avisar("$/cancel_request", json!({ "requestId": 9003 }));
        }

        let plano = mandou("plano");
        if mandou("pede").is_some() || plano.is_some() {
            let ferramenta = match plano {
                Some(t) => json!({ "toolCallId": "t2", "title": "Pronto para executar?", "kind": "switch_mode", "rawInput": { "plan": t } }),
                None => json!({ "toolCallId": "t1", "title": "Rodar os testes", "kind": "execute", "rawInput": { "command": "bun test src/busca" } }),
            };
            mandar(json!({ "jsonrpc": "2.0", "id": 9000, "method": "session/request_permission", "params": {
                "sessionId": p["sessionId"], "toolCall": ferramenta,
                "options": [{ "optionId": "sim", "name": "Permitir", "kind": "allow_once" }, { "optionId": "nao", "name": "Recusar", "kind": "reject_once" }],
            } }));
            if self.esperar(Duration::from_secs(600), |m| m["id"] == 9000).is_err() {
                return fim("cancelled");
            }
        }
        let formulario = mandou("formulario").map(|t| json!({ "mode": "form", "message": t, "requestedSchema": { "type": "object", "properties": { "nome": { "type": "string" } } } }));
        if let Some(mut pede) = formulario.or_else(|| mandou("entrar").map(|u| json!({ "mode": "url", "message": "Entrar no MCP", "url": u }))) {
            pede["sessionId"] = p["sessionId"].clone();
            mandar(json!({ "jsonrpc": "2.0", "id": 9001, "method": "elicitation/create", "params": pede }));
            if self.esperar(Duration::from_secs(600), |m| m["id"] == 9001).is_err() {
                return fim("cancelled");
            }
        }
        if let Some(s) = mandou("demora").and_then(|s| s.parse().ok()).or(self.lento) {
            if self.esperar(Duration::from_secs_f32(s), |_| false).is_err() {
                return fim("cancelled");
            }
        }
        if mandou("erro").is_some() {
            return mandar(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "limite de uso atingido" } }));
        }
        if mandou("cai").is_some() {
            std::process::exit(3);
        }
        if let Some(n) = mandou("mcp") {
            mandar(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": p["sessionId"], "update": {
                "sessionUpdate": "tool_call", "toolCallId": format!("mcp_startup.{n}.1"), "title": format!("mcp__{n}__startup"), "kind": "other", "status": "failed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "handshake failed: connection closed" } }],
            } } }));
        }
        if let Some(t) = mandou("antes") {
            self.dizer(&p["sessionId"], t);
            // o atelier lê as falas e as ferramentas por caminhos diferentes
            std::thread::sleep(Duration::from_millis(300));
        }
        let partes = |t: &str| t.split('|').map(|x| x.trim().to_string()).collect::<Vec<_>>();
        for (n, f) in pedido.split("{{le ").skip(1).filter_map(|x| x.split("}}").next()).map(partes).enumerate() {
            let arquivo = f.get(1).cloned().unwrap_or_default();
            mandar(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": p["sessionId"], "update": {
                "sessionUpdate": "tool_call", "toolCallId": format!("le-{id}-{n}"), "title": f[0], "kind": "read", "status": "completed",
                "rawInput": { "file_path": arquivo },
                "content": [{ "type": "content", "content": { "type": "text", "text": std::fs::read_to_string(&arquivo).unwrap_or_default() } }],
            } } }));
        }
        if let Some(f) = mandou("falar").map(partes) {
            self.ferramenta("falar", json!({ "onde": f[0], "assunto": f.get(1), "texto": f.get(2) }));
        }
        if let Some(f) = mandou("pergunta").map(partes) {
            self.ferramenta("perguntar", json!({ "pergunta": f[0], "opcoes": f[1..] }));
        }
        self.dizer(&p["sessionId"], mandou("diz").or(self.sempre.as_deref()).unwrap_or("entendido"));
        fim("end_turn");
    }
}

fn main() {
    // chamado como `claude` (a leitura da cota, a lista de MCP): só há o que contar na lista
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        if args == ["mcp", "list"] {
            print!("{}", std::fs::read_to_string("mcp-list").unwrap_or_default());
        }
        return;
    }
    if let Ok(t) = std::fs::read_to_string("nao-abre") {
        eprintln!("{}", if t.is_empty() { "banco de sessões de outra versão" } else { &t });
        std::process::exit(1);
    }
    let (tx, entrada) = channel();
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&l) {
                let _ = tx.send(v);
            }
            #[cfg(unix)]
            if l.contains("{{surdo}}") {
                // continua de pé, mas com a entrada fechada: escrever para ele falha
                drop(unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(0) });
                loop { std::thread::park(); }
            }
        }
    });
    let mut eu = Falso { entrada, pasta: String::new(), conversa: "tarefa".into(), modelo: "opus".into(), esforco: None, mcp: Value::Null, sempre: None, lento: None };
    while let Ok(m) = eu.entrada.recv() {
        let (id, p) = (&m["id"], &m["params"]);
        match m["method"].as_str().unwrap_or("") {
            "initialize" => responder(id, json!({ "protocolVersion": 1, "agentCapabilities": { "sessionCapabilities": { "resume": {} } } })),
            "session/resume" if std::path::Path::new("sem-retomar").exists() => {
                mandar(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32002, "message": "sessão não encontrada" } }));
            }
            abriu @ ("session/new" | "session/resume") => {
                if let Some(c) = p["mcpServers"][0]["args"][1].as_str() {
                    eu.conversa = c.into();
                }
                eu.mcp = p["mcpServers"][0]["env"].clone();
                let cwd = p["cwd"].as_str().unwrap_or("");
                eu.pasta = std::path::Path::new(cwd).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                eu.carregar_esforco(cwd);
                eu.anotar(&abriu[8..], p["sessionId"].as_str().unwrap_or(""));
                eu.anotar("pid", &std::process::id().to_string());
                let modos: Vec<Value> = ["default", "plan", "bypassPermissions"].iter().map(|m| json!({ "id": m, "name": m })).collect();
                responder(id, json!({
                    "sessionId": p["sessionId"].as_str().map(String::from).unwrap_or(format!("falsa-{}", eu.conversa)),
                    "configOptions": eu.opcoes(), "modes": { "currentModeId": "default", "availableModes": modos },
                }));
            }
            "session/set_mode" => {
                eu.anotar("modo", p["modeId"].as_str().unwrap_or(""));
                responder(id, json!({}));
            }
            "session/set_config_option" => {
                let cid = p["configId"].as_str().unwrap_or("");
                let val = p["value"].as_str().unwrap_or("");
                if cid == "model" {
                    eu.modelo = val.into();
                } else {
                    let anotado = eu.esforco.as_mut().filter(|e| e.id == cid).map(|e| {
                        if !e.recusar.iter().any(|r| r == val) {
                            e.atual = val.into();
                        }
                        e.atual.clone()
                    });
                    if let Some(a) = anotado {
                        eu.anotar("esforco", &a);
                    }
                }
                responder(id, json!({ "configOptions": eu.opcoes() }));
            }
            "session/prompt" => eu.turno(id, p),
            // a resposta ao pedido de login feito fora do turno
            "" if *id == 9002 => {
                eu.anotar("login", m["result"]["action"].as_str().unwrap_or(""));
                if m["result"]["action"] == "accept" {
                    avisar("elicitation/complete", json!({ "elicitationId": "mcp-oauth-9002" }));
                }
            }
            "" => {}
            _ if id.is_null() => {}
            _ => mandar(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "não sei" } })),
        }
    }
}
