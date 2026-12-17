//! Entrar num servidor MCP sem sair da conversa: o cartão "Entrar no MCP x".
//!
//! O endereço de autorização vem do agente (`elicitation/create` por url no Claude Code e no Codex, um aviso próprio no
//! Kiro); quem espera a volta do navegador e guarda o token é ele. O atelier só mostra o cartão e, quando o agente diz
//! que terminou, pergunta a ele se o servidor entrou (o "terminei" do ACP chega também quando o login falha).
//!
//! Estados do cartão (`estado` no evento): `precisa` → `abrindo` (mandou o `/mcp reconnect`) → `pronto` (há um
//! endereço) → `esperando` (o Paulo abriu) → `conferindo` → `conectado` | `terminou` | `falhou`. Fora do caminho:
//! `recusado`, `cancelado`, `venceu`.

use super::{acp::Cliente, Ator, Cmd};
use crate::mcp_agentes::{self, Estado};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Os adaptadores desistem da autorização em 10 minutos; a folga é para o aviso deles chegar antes.
const AUTORIZAR: Duration = Duration::from_secs(630);

/// Cartões parados à espera do Paulo: se o servidor aparece conectado (ele entrou por outro lado), se resolvem.
const SEM_ENTRAR: [&str; 3] = ["precisa", "falhou", "venceu"];

/// Um login em andamento, pelo evento do cartão dele.
pub(super) struct Login {
    servidor: String,
    /// o pedido do agente ainda sem resposta (`elicitation/create`)
    pedido: Option<Value>,
    /// o `elicitationId`, que volta no `elicitation/complete`
    eid: Option<String>,
    prazo: Instant,
    /// o que o agente escreveu no turno do `/mcp reconnect` (não aparece no fio)
    dito: String,
}

impl Login {
    fn novo(servidor: &str, prazo: Duration) -> Login {
        Login { servidor: servidor.into(), pedido: None, eid: None, prazo: Instant::now() + prazo, dito: String::new() }
    }
}

/// O servidor de um `elicitation/create` que é login de MCP (Claude Code e Codex).
pub(super) fn servidor_do_pedido(p: &Value) -> Option<String> {
    if !p["url"].is_string() || !p["elicitationId"].as_str()?.starts_with("mcp-oauth-") {
        return None;
    }
    p["message"].as_str()?.strip_prefix("Authenticate with MCP server ").map(str::trim).filter(|n| !n.is_empty()).map(String::from)
}

/// O comando que faz o agente abrir o login de um servidor da configuração dele. O Codex não aceita o nome: entra em
/// todos os que pedem.
pub(super) fn reconnect(agente: &str, servidor: &str) -> Option<String> {
    match agente {
        "claude" => Some(format!("/mcp reconnect {servidor}")),
        "codex" => Some("/mcp reconnect".into()),
        _ => None,
    }
}

/// Uma mensagem da fila que é o comando de um botão do cartão.
pub(super) fn comando_na_fila(m: &Value) -> bool {
    m["oculto"] == true && m["texto"].as_str().is_some_and(|t| t.starts_with("/mcp "))
}

/// Dos servidores sem login, os que a resposta do agente cita falando em autorização.
fn citados(resposta: &str, sem_login: &BTreeSet<String>) -> Vec<String> {
    let r = resposta.to_lowercase();
    if !["autoriz", "autentic", "authoriz", "authentic", "login", "oauth"].iter().any(|p| r.contains(p)) {
        return vec![];
    }
    let letra = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-');
    sem_login
        .iter()
        .filter(|n| {
            let n = n.to_lowercase();
            r.match_indices(&n).any(|(i, _)| !letra(r[..i].chars().next_back()) && !letra(r[i + n.len()..].chars().next()))
        })
        .cloned()
        .collect()
}

impl Ator {
    /// Os logins em andamento cujo cartão está num destes estados.
    fn mcp_em(&self, estados: &[&str]) -> Vec<usize> {
        self.q(|q| {
            self.mcp_logins.keys().copied()
                .filter(|i| q.eventos.get(*i).is_some_and(|e| estados.contains(&e["estado"].as_str().unwrap_or(""))))
                .collect()
        })
    }

    fn mcp_cartao(&self, servidor: &str, estados: &[&str]) -> Option<usize> {
        self.q(|q| q.eventos.iter().rposition(|e| e["tipo"] == "mcp_login" && e["servidor"] == servidor && estados.contains(&e["estado"].as_str().unwrap_or(""))))
    }

    fn mcp_novo(&mut self, servidor: &str, estado: &str) -> usize {
        let agente = self.agente_vivo.clone();
        let venceu = mcp_agentes::ja_conectou(&agente, servidor);
        self.corrente = None;
        let i = self.novo_evento(json!({ "tipo": "mcp_login", "agente": agente, "servidor": servidor, "estado": estado, "venceu_antes": venceu }));
        self.ver_pendencias();
        i
    }

    fn mcp_estado(&mut self, i: usize, estado: &str) {
        self.mudar_evento(i, |e| e["estado"] = json!(estado));
    }

    /// Acabou (bem ou mal): o cartão fica com o resultado e a conversa deixa de esperar por ele.
    async fn mcp_fechar(&mut self, i: usize, estado: &str) {
        if let Some(pedido) = self.mcp_logins.remove(&i).and_then(|l| l.pedido) {
            if let Some(c) = &self.cliente {
                let _ = c.responder(pedido, json!({ "action": "cancel" })).await;
            }
        }
        self.mcp_estado(i, estado);
        if !self.q(|q| q.trabalhando) && self.ocupado() != Some("esperando") {
            self.avisar("parado");
        }
        self.gravar();
    }

    /// O agente pediu que se abra um endereço para entrar num servidor MCP.
    pub(super) async fn mcp_pediu(&mut self, c: &Arc<Cliente>, pedido: Option<Value>, servidor: &str, url: &str, eid: Option<&str>) {
        let i = match self.mcp_cartao(servidor, &["precisa", "abrindo", "pronto", "esperando"]) {
            Some(i) => i,
            None => self.mcp_novo(servidor, "abrindo"),
        };
        if let Some(velho) = self.mcp_logins.remove(&i).and_then(|l| l.pedido) {
            let _ = c.responder(velho, json!({ "action": "cancel" })).await;
        }
        let mut login = Login::novo(servidor, AUTORIZAR);
        login.pedido = pedido;
        login.eid = eid.map(String::from);
        self.mcp_logins.insert(i, login);
        self.mudar_evento(i, |e| {
            e["estado"] = json!("pronto");
            e["url"] = json!(url);
        });
        self.mandar(json!({ "op": "fim", "motivo": "pergunta" }));
        self.gravar();
    }

    /// Os avisos do agente que não são `session/update`.
    pub(super) async fn mcp_aviso(&mut self, c: &Arc<Cliente>, metodo: &str, p: &Value) {
        match metodo {
            "elicitation/complete" => {
                let Some(eid) = p["elicitationId"].as_str() else { return };
                if let Some(i) = self.mcp_logins.iter().find(|(_, l)| l.eid.as_deref() == Some(eid)).map(|(i, _)| *i) {
                    if let Some(pedido) = self.mcp_logins.get_mut(&i).and_then(|l| l.pedido.take()) {
                        let _ = c.responder(pedido, json!({ "action": "cancel" })).await;
                    }
                    self.mcp_conferir(i);
                } else if let Some(i) = self.q(|q| q.eventos.iter().rposition(|e| e["tipo"] == "formulario" && e["eid"] == eid && e["resposta"].is_null())) {
                    // um endereço que não é login de MCP (a conta do Codex, um servidor que pede uma página)
                    if let Some(pedido) = self.formularios.remove(&i) {
                        let _ = c.responder(pedido, json!({ "action": "accept" })).await;
                    }
                    self.mudar_evento(i, |e| e["resposta"] = json!({ "acao": "accept" }));
                    self.gravar();
                }
            }
            // o agente desistiu do pedido: venceu o prazo, ou o turno foi parado
            "$/cancel_request" => {
                let id = &p["requestId"];
                if let Some(i) = self.mcp_logins.iter().find(|(_, l)| l.pedido.as_ref() == Some(id)).map(|(i, _)| *i) {
                    self.mcp_fechar(i, "venceu").await;
                } else if let Some(i) = self.formularios.iter().find(|(_, x)| *x == id).map(|(i, _)| *i) {
                    self.formularios.remove(&i);
                    let _ = c.responder(id.clone(), json!({ "action": "cancel" })).await;
                    self.mudar_evento(i, |e| e["resposta"] = json!({ "acao": "cancel" }));
                    self.gravar();
                }
            }
            "_kiro.dev/mcp/oauth_request" => {
                if let (Some(nome), Some(url)) = (p["serverName"].as_str(), p["oauthUrl"].as_str()) {
                    self.mcp_pediu(c, None, nome, url, None).await;
                }
            }
            "_kiro.dev/mcp/server_initialized" => {
                let Some(n) = p["serverName"].as_str() else { return };
                if let Some(i) = self.mcp_logins.iter().find(|(_, l)| l.servidor == n).map(|(i, _)| *i) {
                    self.mcp_fechar(i, "conectado").await;
                } else if let Some(i) = self.mcp_cartao(n, &SEM_ENTRAR) {
                    self.mcp_estado(i, "conectado");
                }
            }
            // o começo de um turno do Claude Code: o estado de cada servidor
            "_claude/sdkMessage" if p["message"]["subtype"] == "init" => {
                let Some(l) = p["message"]["mcp_servers"].as_array() else { return };
                self.mcp_sem_login = l.iter().filter(|s| s["status"] == "needs-auth").filter_map(|s| s["name"].as_str().map(String::from)).collect();
                for nome in l.iter().filter(|s| s["status"] == "connected").filter_map(|s| s["name"].as_str()) {
                    if let Some(i) = self.mcp_cartao(nome, &SEM_ENTRAR) {
                        self.mcp_estado(i, "conectado");
                    }
                }
            }
            _ => {}
        }
    }

    /// Pergunta ao próprio agente, em segundo plano, se o servidor entrou.
    fn mcp_conferir(&mut self, i: usize) {
        let Some(l) = self.mcp_logins.get_mut(&i) else { return };
        l.prazo = Instant::now() + Duration::from_secs(100);
        l.eid = None;
        let servidor = l.servidor.clone();
        let agente = self.q(|q| q.eventos.get(i).and_then(|e| e["agente"].as_str().map(String::from))).unwrap_or_default();
        let cwd = self.q(|q| q.linha.cwd.clone()).unwrap_or_default();
        self.mcp_estado(i, "conferindo");
        let tx = self.viva.cmd.clone();
        tokio::spawn(async move {
            let estado = mcp_agentes::conferir(&agente, &servidor, std::path::Path::new(&cwd)).await;
            let _ = tx.send(Cmd::McpConferido { evento: i, estado });
        });
    }

    pub(super) async fn mcp_conferido(&mut self, i: usize, estado: Option<Estado>) {
        let Some(l) = self.mcp_logins.get(&i) else { return };
        let dito = l.dito.trim().to_string();
        let abriu = self.q(|q| q.eventos.get(i).is_some_and(|e| e["url"].is_string()));
        let fim = match estado {
            Some(Estado::Conectado) => "conectado",
            Some(Estado::Precisa | Estado::Venceu | Estado::Falhou) => "falhou",
            // o agente não diz: se houve endereço o login andou; sem endereço, o reconnect não fez nada
            _ if abriu => "terminou",
            _ => "falhou",
        };
        if fim == "falhou" && !dito.is_empty() {
            self.mudar_evento(i, |e| e["detalhes"] = json!(super::cortar(&dito, 2000)));
        }
        self.mcp_fechar(i, fim).await;
    }

    /// Os botões do cartão: `entrar` (pede o endereço ao agente), `abrir` (o Paulo abriu no navegador) e `recusar`.
    pub(super) async fn mcp_acao(&mut self, i: usize, acao: &str) {
        let Some(e) = self.q(|q| q.eventos.get(i).filter(|e| e["tipo"] == "mcp_login").cloned()) else { return };
        let (estado, servidor) = (e["estado"].as_str().unwrap_or(""), e["servidor"].as_str().unwrap_or("").to_string());
        match acao {
            "abrir" if estado == "pronto" => {
                if let (Some(c), Some(pedido)) = (self.cliente.clone(), self.mcp_logins.get_mut(&i).and_then(|l| l.pedido.take())) {
                    // no ACP, aceitar quer dizer só "abri o endereço"
                    let _ = c.responder(pedido, json!({ "action": "accept" })).await;
                }
                self.mcp_estado(i, "esperando");
                self.gravar();
            }
            "recusar" if matches!(estado, "precisa" | "pronto") => {
                if let (Some(c), Some(pedido)) = (self.cliente.clone(), self.mcp_logins.get_mut(&i).and_then(|l| l.pedido.take())) {
                    let _ = c.responder(pedido, json!({ "action": "decline" })).await;
                }
                self.mcp_fechar(i, "recusado").await;
            }
            "entrar" if matches!(estado, "precisa" | "falhou" | "venceu" | "recusado" | "cancelado") => {
                let agente = self.q(|q| q.linha.agente.clone());
                let Some(comando) = reconnect(&agente, &servidor).filter(|_| e["agente"] == agente.as_str()) else {
                    self.mudar_evento(i, |e| e["detalhes"] = json!("A conversa agora é com outro agente. Entre pela tela dos MCPs, em Configurações."));
                    self.mcp_estado(i, "cancelado");
                    self.gravar();
                    return;
                };
                self.mudar_evento(i, |e| {
                    e["estado"] = json!("abrindo");
                    // mexeu nele: volta a contar
                    e.as_object_mut().map(|o| { o.remove("url"); o.remove("detalhes"); o.remove("ignorada"); });
                });
                self.mcp_logins.insert(i, Login::novo(&servidor, AUTORIZAR));
                self.enviar(comando, vec![], true, None).await;
            }
            _ => {}
        }
    }

    /// Começou o turno do `/mcp reconnect`: o que o agente disser fica guardado, sem aparecer.
    pub(super) fn mcp_reconnect_saiu(&mut self) {
        self.mudo = Some(String::new());
        for i in self.mcp_em(&["abrindo"]) {
            if let Some(l) = self.mcp_logins.get_mut(&i) {
                l.prazo = Instant::now() + Duration::from_secs(90);
            }
        }
    }

    /// Sessão do Codex aberta: ele não conta por aqui quais servidores da configuração dele estão sem login (nem ao
    /// modelo), então se pergunta ao `codex mcp list`, que só lê a configuração.
    pub(super) fn mcp_procurar_sem_login(&mut self) {
        if self.agente_vivo != "codex" || self.filha() {
            return;
        }
        let cwd = self.q(|q| q.linha.cwd.clone()).unwrap_or_default();
        let tx = self.viva.cmd.clone();
        tokio::spawn(async move {
            let nomes = mcp_agentes::sem_login("codex", std::path::Path::new(&cwd)).await;
            if !nomes.is_empty() {
                let _ = tx.send(Cmd::McpSemLogin { nomes });
            }
        });
    }

    /// Um cartão por servidor sem login, uma vez por conversa (volta só se ele já tinha entrado aqui e venceu).
    pub(super) fn mcp_faltam(&mut self, nomes: Vec<String>) {
        for nome in nomes {
            let ultimo = self.q(|q| q.eventos.iter().rev().find(|e| e["tipo"] == "mcp_login" && e["servidor"] == nome.as_str()).map(|e| e["estado"].as_str().unwrap_or("").to_string()));
            if ultimo.is_none_or(|e| e == "conectado" || e == "terminou") {
                self.mcp_novo(&nome, "precisa");
            }
        }
        self.gravar();
    }

    /// Depois do fim de um turno (o fim passa na frente das últimas falas, por isso não é na hora): o do reconnect tem
    /// pouco tempo para o endereço aparecer; num turno comum do Claude Code, se o agente falou que um servidor precisa de
    /// autorização, o cartão dele entra.
    pub(super) fn mcp_turno_acabou(&mut self) {
        let Some((motivo, _)) = self.mcp_fim.take() else { return };
        if let Some(dito) = self.mudo.take() {
            // o Claude Code pede o endereço depois do turno; o Codex, durante
            let resta = if self.agente_vivo == "claude" { 20 } else { 3 };
            for i in self.mcp_em(&["abrindo"]) {
                if let Some(l) = self.mcp_logins.get_mut(&i) {
                    l.dito = dito.clone();
                    l.prazo = Instant::now() + Duration::from_secs(resta);
                }
            }
            return;
        }
        if motivo != "end_turn" || self.mcp_sem_login.is_empty() || self.filha() {
            return;
        }
        let resposta = self.q(|q| {
            let desde = q.eventos.iter().rposition(|e| matches!(e["tipo"].as_str(), Some("usuario" | "retorno" | "chamado"))).unwrap_or(0);
            q.eventos[desde..].iter().filter(|e| e["tipo"] == "texto" && e["pai"].is_null()).filter_map(|e| e["texto"].as_str()).collect::<Vec<_>>().join("\n")
        });
        for nome in citados(&resposta, &self.mcp_sem_login) {
            // quem o Paulo deixou para depois não volta a cada resposta
            if self.mcp_cartao(&nome, &["precisa", "abrindo", "pronto", "esperando", "conferindo", "recusado", "cancelado"]).is_none() {
                self.mcp_novo(&nome, "precisa");
            }
        }
    }

    /// A cada batida do relógio: o que passou do prazo.
    pub(super) async fn mcp_vigiar(&mut self) {
        if self.mcp_fim.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_millis(300)) {
            self.mcp_turno_acabou();
        }
        let agora = Instant::now();
        let vencidos: Vec<usize> = self.mcp_logins.iter().filter(|(_, l)| agora >= l.prazo).map(|(i, _)| *i).collect();
        for i in vencidos {
            match self.q(|q| q.eventos.get(i).and_then(|e| e["estado"].as_str().map(String::from))).as_deref() {
                // o endereço não veio: pode ter conectado sem precisar de login
                Some("abrindo") => self.mcp_conferir(i),
                Some("conferindo") => self.mcp_fechar(i, "terminou").await,
                _ => self.mcp_fechar(i, "venceu").await,
            }
        }
    }

    /// O processo do agente vai embora, e com ele quem esperava a volta do navegador.
    pub(super) fn mcp_expirar(&mut self) {
        self.mcp_sem_login.clear();
        for i in self.mcp_em(&["pronto", "esperando"]) {
            self.mcp_logins.remove(&i);
            self.mcp_estado(i, "venceu");
        }
    }

    /// Parar a resposta cancela o que se esperava.
    pub(super) async fn mcp_parar(&mut self) {
        for i in self.mcp_logins.keys().copied().collect::<Vec<_>>() {
            self.mcp_fechar(i, "cancelado").await;
        }
    }

    /// Ao carregar a conversa: um login pela metade ficou de uma execução anterior do app.
    pub(super) fn mcp_retomar(&mut self) {
        let l: Vec<usize> = self.q(|q| {
            q.eventos.iter().enumerate()
                .filter(|(_, e)| e["tipo"] == "mcp_login" && matches!(e["estado"].as_str(), Some("abrindo" | "pronto" | "esperando" | "conferindo")))
                .map(|(i, _)| i)
                .collect()
        });
        for i in l {
            self.mcp_estado(i, "venceu");
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn pedido_de_login_de_mcp() {
        let p = json!({ "mode": "url", "url": "https://a.exemplo.com/x", "elicitationId": "mcp-oauth-1", "message": "Authenticate with MCP server exemplo" });
        assert_eq!(servidor_do_pedido(&p), Some("exemplo".into()));
        // outros pedidos de endereço (a conta do Codex, um servidor que pede uma página) ficam no cartão comum
        let mut outro = p.clone();
        outro["elicitationId"] = json!("abc");
        assert_eq!(servidor_do_pedido(&outro), None);
        assert_eq!(servidor_do_pedido(&json!({ "mode": "form", "message": "Authenticate with MCP server x" })), None);
    }

    #[test]
    fn comando_de_reconnect() {
        assert_eq!(reconnect("claude", "exemplo").as_deref(), Some("/mcp reconnect exemplo"));
        assert_eq!(reconnect("claude", "claude.ai Exemplo").as_deref(), Some("/mcp reconnect claude.ai Exemplo"));
        assert_eq!(reconnect("codex", "exemplo").as_deref(), Some("/mcp reconnect"));
        assert_eq!(reconnect("opencode", "exemplo"), None);
        // na fila, só o comando que o botão mandou fica separado; o que o Paulo digita é mensagem dele
        assert!(comando_na_fila(&json!({ "oculto": true, "texto": "/mcp reconnect" })));
        assert!(!comando_na_fila(&json!({ "oculto": false, "texto": "/mcp reconnect" })));
    }

    #[test]
    fn so_cita_quem_fala_em_autorizacao() {
        let l: BTreeSet<String> = ["exemplo", "docs"].iter().map(|s| s.to_string()).collect();
        assert_eq!(citados("O servidor `Exemplo` precisa de autorização antes.", &l), ["exemplo"]);
        assert!(citados("Vi os exemplos nos docs-internos, falta autorizar.", &l).is_empty());
        assert!(citados("Li o arquivo de exemplo.", &l).is_empty());
    }
}
