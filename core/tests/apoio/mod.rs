//! O que os testes do chat usam: a API de verdade numa pasta e numa porta de teste, com um agente falso
//! (`examples/agente_falso.rs`) no lugar do Claude Code.
#![allow(dead_code)]

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

pub const TELA: &str = "http://localhost:1420";

pub struct Casa {
    pub porta: u16,
    pub pasta: PathBuf,
    log: PathBuf,
    runtime: tokio::runtime::Runtime,
}

pub static CASA: LazyLock<Casa> = LazyLock::new(|| {
    let casa = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(env!("CARGO_CRATE_NAME"));
    let _ = std::fs::remove_dir_all(&casa);
    let falso = exemplo("agente_falso");
    for (pasta, nome) in [("acp/claude", "claude-agent-acp"), ("bin", "claude")] {
        std::fs::create_dir_all(casa.join(pasta)).unwrap();
        std::fs::copy(&falso, casa.join(pasta).join(exe(nome))).unwrap();
    }
    let porta = porta_livre();
    for (k, v) in ambiente(&casa, porta) {
        // os outros testes esperam por esta casa antes de ler o ambiente
        unsafe { std::env::set_var(k, v) };
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let estado = atelier_core::api::Estado::iniciar().unwrap();
    runtime.spawn(atelier_core::api::servir(estado));
    esperar("a API subir", || TcpStream::connect(("127.0.0.1", porta)).ok());
    Casa { porta, log: casa.join("log"), pasta: casa, runtime }
});

fn exe(nome: &str) -> String {
    if cfg!(windows) { format!("{nome}.exe") } else { nome.to_string() }
}

/// Um dos `examples/`, que o `cargo test -p atelier-core` compila junto. Fica em `<perfil>/examples`, e o binário do teste em
/// algum lugar abaixo de `<perfil>`, que muda com a versão do Rust: sobe daqui até achar, sem sair da pasta de compilação.
pub fn exemplo(nome: &str) -> PathBuf {
    let antes = format!("Para rodar só um dos testes, antes: cargo build -p atelier-core --example {nome}");
    let (teste, alvo) = (std::env::current_exe().unwrap(), Path::new(env!("CARGO_TARGET_TMPDIR")).parent().unwrap());
    let achado = teste.ancestors().skip(1).take_while(|p| p.starts_with(alvo)).map(|p| p.join("examples").join(exe(nome))).find(|p| p.is_file())
        .unwrap_or_else(|| panic!("não achei o exemplo {nome} a partir de {teste:?}. {antes}"));
    // sem compilar de novo, ele seria o de antes: o .d diz de que fontes saiu
    let quando = |p: &Path| p.metadata().and_then(|m| m.modified()).ok();
    let fontes = std::fs::read_to_string(achado.with_extension("d")).unwrap_or_default();
    let mudou = fontes.split_whitespace().skip(1).find(|f| quando(Path::new(f)) > quando(&achado));
    assert!(mudou.is_none(), "o exemplo {nome} é mais velho que {}. {antes}", mudou.unwrap_or_default());
    achado
}

pub fn porta_livre() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Nada do computador: nem a pasta do Paulo, nem a porta do app dele.
pub fn ambiente(casa: &Path, porta: u16) -> Vec<(&'static str, OsString)> {
    let caminhos = std::env::join_paths([casa.join("bin")].into_iter().chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
    let em = |p: &str| casa.join(p).into_os_string();
    vec![
        ("ATELIER_HOME", em("atelier")), ("HOME", em("home")), ("PATH", caminhos), ("ATELIER_ACP", em("acp")), ("ATELIER_MCP", "atelier-mcp".into()),
        ("ATELIER_PORTA", porta.to_string().into()), ("FALSO_LOG", em("log")),
    ]
}

#[track_caller]
pub fn esperar<T>(oque: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "esperei demais: {oque}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn http(metodo: &str, caminho: &str, origem: Option<&str>, corpo: &Value) -> (u16, String) {
    http_em("", metodo, caminho, origem, corpo)
}

/// `bancada`: o caminho da bancada da janela; vazio, a que está aberta.
pub fn http_em(workspace: &str, metodo: &str, caminho: &str, origem: Option<&str>, corpo: &Value) -> (u16, String) {
    http_na(CASA.porta, workspace, metodo, caminho, origem, corpo)
}

pub fn http_na(porta: u16, workspace: &str, metodo: &str, caminho: &str, origem: Option<&str>, corpo: &Value) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", porta)).unwrap();
    let corpo = corpo.to_string();
    let origem = origem.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    let workspace = if workspace.is_empty() { String::new() } else { format!("x-atelier-bancada: {workspace}\r\n") };
    write!(s, "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1:{porta}\r\n{origem}{workspace}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}", corpo.len()).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let (cab, corpo) = r.split_once("\r\n\r\n").unwrap();
    (cab[9..12].parse().unwrap(), corpo.to_string())
}

/// Um pedido da tela que tem de dar certo.
#[track_caller]
pub fn pedir(metodo: &str, caminho: &str, corpo: Value) -> Value {
    let (s, r) = http(metodo, caminho, Some(TELA), &corpo);
    assert_eq!(s, 200, "{metodo} {caminho}: {r}");
    serde_json::from_str(&r).unwrap()
}

/// Um pedido da tela que tem de ser recusado: devolve o porquê.
#[track_caller]
pub fn recusa(caminho: &str, corpo: Value) -> String {
    let (s, r) = http("POST", caminho, Some(TELA), &corpo);
    assert!(s == 400 || s == 404, "{caminho}: {s} {r}");
    r
}

// ---------- uma aba ----------

/// Uma ligação de WebSocket, guardando o que chegou. Solta, fecha a aba.
pub struct Aba {
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    rx: std::sync::mpsc::Receiver<Value>,
    pub chegou: Vec<Value>,
}

impl Aba {
    pub fn abrir(caminho: &str) -> Aba {
        let mut pedido = format!("ws://127.0.0.1:{}{caminho}", CASA.porta).into_client_request().unwrap();
        pedido.headers_mut().insert("origin", TELA.parse().unwrap());
        let (tx, mut manda) = tokio::sync::mpsc::unbounded_channel::<String>();
        let (recebe, rx) = std::sync::mpsc::channel();
        CASA.runtime.spawn(async move {
            let (mut ws, _) = tokio_tungstenite::connect_async(pedido).await.unwrap();
            loop {
                tokio::select! {
                    m = manda.recv() => match m {
                        Some(m) => ws.send(Message::text(m)).await.unwrap(),
                        None => { let _ = ws.close(None).await; return; }
                    },
                    m = ws.next() => match m {
                        Some(Ok(Message::Text(t))) => { let _ = recebe.send(serde_json::from_str(&t).unwrap()); }
                        Some(Ok(_)) => {}
                        _ => return,
                    },
                }
            }
        });
        let mut aba = Aba { tx, rx, chegou: vec![] };
        aba.espera("a foto", |m| m["op"] == "tudo");
        aba
    }

    pub fn manda(&self, v: Value) {
        self.tx.send(v.to_string()).unwrap();
    }

    #[track_caller]
    pub fn espera(&mut self, oque: &str, serve: impl Fn(&Value) -> bool) -> Value {
        esperar(oque, || {
            self.chegou.extend(self.rx.try_iter());
            self.chegou.iter().find(|m| serve(m)).cloned()
        })
    }
}

// ---------- conversas e canais ----------

pub struct Conversa {
    pub id: i64,
    pub endereco: String,
    /// a pasta da bancada: o agente falso separa por ela o que cada um recebeu
    pub pasta: String,
}

impl Conversa {
    pub fn nova() -> Conversa {
        Self::em("")
    }

    /// Uma conversa de outra bancada, nascida numa janela dela. O endereço é o que a lista mostra.
    pub fn em(workspace: &str) -> Conversa {
        let da_janela = |metodo, rota, corpo: &Value| {
            let (s, r) = http_em(workspace, metodo, rota, Some(TELA), corpo);
            assert_eq!(s, 200, "{r}");
            serde_json::from_str::<Value>(&r).unwrap()
        };
        let id = da_janela("POST", "/api/conversas", &json!({ "agente": "claude" }))["id"].as_i64().unwrap();
        let chat = da_janela("GET", "/api/chat", &Value::Null);
        let eu = chat["agentes"].as_array().unwrap().iter().find(|a| a["conversa"] == id && a["bancada"]["caminho"] == chat["bancada"]).unwrap();
        let pasta = std::path::Path::new(chat["bancada"].as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned();
        Conversa { id, endereco: eu["id"].as_str().unwrap().into(), pasta }
    }

    pub fn aba(&self) -> Aba {
        Aba::abrir(&format!("/api/conversas/{}/ws", self.id))
    }

    pub fn mudar(&self, d: Value) {
        pedir("PATCH", &format!("/api/conversas/{}", self.id), d);
    }

    pub fn ferramenta(&self, nome: &str, args: Value) -> Value {
        let r = pedir("POST", &format!("/api/conversas/{}/ferramenta", self.id), json!({ "nome": nome, "args": args }));
        assert_eq!(r["ok"], true, "{r}");
        r["resultado"].clone()
    }

    /// Uma ferramenta que tem de ser recusada: devolve o porquê.
    #[track_caller]
    pub fn recusada(&self, nome: &str, args: Value) -> String {
        let r = pedir("POST", &format!("/api/conversas/{}/ferramenta", self.id), json!({ "nome": nome, "args": args }));
        assert_eq!(r["ok"], false, "{r}");
        r["erro"].as_str().unwrap().into()
    }

    /// O Paulo escreve na conversa dele.
    pub fn diz(&self, texto: &str) {
        self.aba().manda(json!({ "op": "enviar", "texto": texto }));
    }

    /// Uma conversa com a pasta só dela, para os arquivos que mudam o agente falso (`nao-abre`, `sem-retomar`).
    pub fn na_propria_pasta() -> (Conversa, PathBuf) {
        let item = pedir("POST", "/api/itens", json!({ "titulo": "Pasta própria", "tipo": "nota" }))["id"].clone();
        let id = pedir("POST", "/api/conversas", json!({ "agente": "claude", "item_id": item }))["id"].as_i64().unwrap();
        let l = pedir("GET", "/api/chat", Value::Null)["agentes"].clone();
        let endereco = l.as_array().unwrap().iter().find(|a| a["conversa"] == id).unwrap()["id"].as_str().unwrap().to_string();
        let mut c = Conversa { id, endereco, pasta: String::new() };
        let pasta = PathBuf::from(c.aba().chegou[0]["conversa"]["cwd"].as_str().unwrap());
        c.pasta = pasta.file_name().unwrap().to_string_lossy().into_owned();
        (c, pasta)
    }

    /// O que o agente recebeu deste tipo ("new", "resume", "pid", "modo", "prompt"), em ordem.
    pub fn recebeu(&self, oque: &str) -> Vec<String> {
        let t = std::fs::read_to_string(CASA.log.join(&self.pasta).join(format!("{}.jsonl", self.id))).unwrap_or_default();
        t.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["oque"] == oque).map(|v| v["texto"].as_str().unwrap().to_string()).collect()
    }

    #[track_caller]
    pub fn espera_prompt(&self, trecho: &str) -> String {
        esperar(&format!("o agente receber \"{trecho}\""), || self.recebeu("prompt").into_iter().find(|t| t.contains(trecho)))
    }

    /// Em que ordem o agente recebeu estes pedidos.
    pub fn ordem<'a>(&self, trechos: &[&'a str]) -> Vec<&'a str> {
        let pedido = |t: &str| t.split("--- a seguir").next().unwrap().to_string();
        self.recebeu("prompt").iter().flat_map(|p| { let p = pedido(p); trechos.iter().filter(move |t| p.contains(**t)).copied().collect::<Vec<_>>() }).collect()
    }

    pub fn no_chat(&self) -> Value {
        let l = pedir("GET", "/api/chat", Value::Null)["agentes"].clone();
        l.as_array().unwrap().iter().find(|a| a["id"] == self.endereco.as_str()).cloned().unwrap_or(Value::Null)
    }

    #[track_caller]
    pub fn espera_situacao(&self, s: &str) {
        esperar(&format!("{} ficar {s}", self.endereco), || (self.no_chat()["situacao"] == s).then_some(()));
    }
}

pub struct Canal(pub i64);

impl Canal {
    pub fn novo(quem: &[&Conversa]) -> Canal {
        let membros: Vec<&str> = quem.iter().map(|c| c.endereco.as_str()).collect();
        Canal(pedir("POST", "/api/chat/canais", json!({ "nome": "Busca", "assunto": "achar receita", "membros": membros }))["id"].as_i64().unwrap())
    }

    pub fn rota(&self) -> String {
        format!("/api/chat/canais/{}", self.0)
    }

    #[track_caller]
    pub fn fala(&self, texto: &str, para: &[&Conversa]) {
        let para: Vec<&str> = para.iter().map(|c| c.endereco.as_str()).collect();
        pedir("POST", &format!("{}/mensagens", self.rota()), json!({ "texto": texto, "para": para }));
    }

    #[track_caller]
    pub fn faz(&self, d: Value) {
        pedir("POST", &self.rota(), d);
    }

    pub fn ver(&self) -> Value {
        let l = pedir("GET", "/api/chat", Value::Null)["canais"].clone();
        l.as_array().unwrap().iter().find(|k| k["id"] == self.0).unwrap().clone()
    }

    pub fn mensagens(&self) -> Vec<Value> {
        pedir("GET", &format!("{}/mensagens", self.rota()), Value::Null).as_array().unwrap().clone()
    }

    /// Uma resposta ou um aviso com este texto.
    pub fn tem(&self, texto: &str) -> Option<Value> {
        self.mensagens().into_iter().find(|m| !(m["autor"] == "paulo" && m["tipo"] == "fala") && m["texto"].as_str().unwrap().contains(texto))
    }

    #[track_caller]
    pub fn espera(&self, texto: &str) -> Value {
        esperar(&format!("o canal ter \"{texto}\""), || self.tem(texto))
    }

    #[track_caller]
    pub fn espera_lista(&self, campo: &str, n: usize) -> Value {
        esperar(&format!("{campo} com {n}"), || Some(self.ver()).filter(|k| k[campo].as_array().unwrap().len() == n))
    }
}

/// Tempo para algo que não deveria acontecer ter acontecido.
pub fn folga() {
    std::thread::sleep(Duration::from_millis(1500));
}
