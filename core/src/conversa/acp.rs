//! Cliente ACP (Agent Client Protocol, v1) mínimo: JSON-RPC 2.0, uma mensagem por linha, no stdin/stdout do
//! adaptador do agente (Claude Code, Codex, Antigravity). Feito à mão, sem o crate do protocolo: a API do crate muda
//! a cada versão maior e cada agente manda campos a mais; aqui tudo é `serde_json::Value`.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

/// O que chega do agente sem ter sido pedido.
pub enum Entrada {
    /// notificação (`session/update` e outras)
    Aviso { metodo: String, params: Value },
    /// pedido que espera resposta (`session/request_permission`...)
    Pedido { id: Value, metodo: String, params: Value },
    /// o processo terminou; `erro` traz o fim da saída de erro
    Saiu { erro: String },
}

pub type Resposta = Result<Value, String>;

/// Como abrir o adaptador de um agente.
pub struct Lancamento {
    pub programa: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
}

pub struct Cliente {
    escrita: tokio::sync::Mutex<ChildStdin>,
    /// os pedidos à espera de resposta; `None` depois que a saída do agente fechou: ninguém mais responde
    pendentes: Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Resposta>>>>>,
    proximo: AtomicU64,
    filho: Mutex<Option<Child>>,
    /// as últimas linhas da saída de erro (para explicar quando o agente cai)
    pub erros: Arc<Mutex<VecDeque<String>>>,
    /// a saída de erro acabou: o agente saiu, e tudo o que ele escreveu nela já está em `erros`
    erros_acabaram: tokio::sync::watch::Receiver<bool>,
}

impl Cliente {
    pub fn abrir(l: &Lancamento) -> Result<(Arc<Cliente>, mpsc::UnboundedReceiver<Entrada>), String> {
        let mut c = Command::new(&l.programa);
        c.args(&l.args)
            .current_dir(&l.cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        // rodando de um AppImage: o agente não herda as bibliotecas da imagem
        crate::sistema::ambiente_limpo_tokio(&mut c);
        // garante que uma conversa raiz nunca herde ATELIER_FILHA de um processo pai
        c.env_remove("ATELIER_FILHA");
        for (k, v) in &l.env {
            c.env(k, v);
        }
        #[cfg(windows)]
        {
            let (k, v) = super::cross_os::env_hardening_windows();
            c.env(k, v);
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut filho = c.spawn().map_err(|e| format!("não consegui abrir {}: {e}", l.programa.display()))?;
        let stdin = filho.stdin.take().ok_or("sem stdin")?;
        let stdout = filho.stdout.take().ok_or("sem stdout")?;
        let stderr = filho.stderr.take().ok_or("sem stderr")?;
        let pendentes: Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Resposta>>>>> = Arc::new(Mutex::new(Some(HashMap::new())));
        let erros: Arc<Mutex<VecDeque<String>>> = Default::default();
        let (tx, rx) = mpsc::unbounded_channel();

        let e2 = erros.clone();
        let (acabou, erros_acabaram) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            let mut linhas = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = linhas.next_line().await {
                let mut e = e2.lock().unwrap_or_else(|x| x.into_inner());
                if e.len() >= 40 {
                    e.pop_front();
                }
                e.push_back(l);
            }
            let _ = acabou.send(true);
        });

        let p2 = pendentes.clone();
        let e3 = erros.clone();
        tokio::spawn(async move {
            let mut leitor = BufReader::with_capacity(1 << 16, stdout);
            let mut linha = String::new();
            loop {
                linha.clear();
                match leitor.read_line(&mut linha).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(m) = serde_json::from_str::<Value>(linha.trim()) else { continue };
                let metodo = m.get("method").and_then(|x| x.as_str()).map(String::from);
                let id = m.get("id").filter(|i| !i.is_null()).cloned();
                match (metodo, id) {
                    (None, Some(id)) => {
                        let Some(n) = id.as_u64() else { continue };
                        let s = p2.lock().unwrap_or_else(|x| x.into_inner()).as_mut().and_then(|p| p.remove(&n));
                        if let Some(s) = s {
                            let r = match m.get("error") {
                                Some(e) => Err(e.get("message").and_then(|x| x.as_str()).map(String::from).unwrap_or_else(|| e.to_string())),
                                None => Ok(m.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = s.send(r);
                        }
                    }
                    (Some(metodo), Some(id)) => {
                        let _ = tx.send(Entrada::Pedido { id, metodo, params: m.get("params").cloned().unwrap_or(Value::Null) });
                    }
                    (Some(metodo), None) => {
                        let _ = tx.send(Entrada::Aviso { metodo, params: m.get("params").cloned().unwrap_or(Value::Null) });
                    }
                    _ => {}
                }
            }
            // no mesmo lock em que se registra um pedido: o que vier depois falha na hora (`enviar`)
            let fechados = p2.lock().unwrap_or_else(|x| x.into_inner()).take().unwrap_or_default();
            for (_, s) in fechados {
                let _ = s.send(Err("o agente fechou".into()));
            }
            // dá um instante para a saída de erro terminar de chegar
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let erro = e3.lock().unwrap_or_else(|x| x.into_inner()).iter().rev().take(8).rev().cloned().collect::<Vec<_>>().join("\n");
            let _ = tx.send(Entrada::Saiu { erro });
        });

        Ok((
            Arc::new(Cliente { escrita: tokio::sync::Mutex::new(stdin), pendentes, proximo: AtomicU64::new(1), filho: Mutex::new(Some(filho)), erros, erros_acabaram }),
            rx,
        ))
    }

    async fn escrever(&self, v: &Value) -> Result<(), String> {
        let mut s = v.to_string();
        s.push('\n');
        let mut w = self.escrita.lock().await;
        w.write_all(s.as_bytes()).await.map_err(|e| format!("o agente não está ouvindo: {e}"))?;
        w.flush().await.map_err(|e| e.to_string())
    }

    /// Manda um pedido e devolve onde a resposta vai chegar (sem esperar).
    pub async fn enviar(&self, metodo: &str, params: Value) -> Result<oneshot::Receiver<Resposta>, String> {
        let id = self.proximo.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.pendentes.lock().unwrap_or_else(|x| x.into_inner()).as_mut() {
            Some(p) => p.insert(id, tx),
            None => return Err("o agente fechou".into()),
        };
        if let Err(e) = self.escrever(&json!({ "jsonrpc": "2.0", "id": id, "method": metodo, "params": params })).await {
            if let Some(p) = self.pendentes.lock().unwrap_or_else(|x| x.into_inner()).as_mut() {
                p.remove(&id);
            }
            return Err(e);
        }
        Ok(rx)
    }

    /// Pedido com espera pela resposta (com limite de tempo).
    pub async fn pedir(&self, metodo: &str, params: Value, segundos: u64) -> Resposta {
        let rx = self.enviar(metodo, params).await?;
        match tokio::time::timeout(std::time::Duration::from_secs(segundos), rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("o agente fechou".into()),
            Err(_) => Err(format!("o agente não respondeu a {metodo} em {segundos} s")),
        }
    }

    pub async fn notificar(&self, metodo: &str, params: Value) -> Result<(), String> {
        self.escrever(&json!({ "jsonrpc": "2.0", "method": metodo, "params": params })).await
    }

    pub async fn responder(&self, id: Value, resultado: Value) -> Result<(), String> {
        self.escrever(&json!({ "jsonrpc": "2.0", "id": id, "result": resultado })).await
    }

    pub async fn recusar(&self, id: Value, mensagem: &str) -> Result<(), String> {
        self.escrever(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": mensagem } })).await
    }

    /// O fim da saída de erro. Um pedido falha assim que o agente cai, e o que ele escreveu antes de cair (o porquê) ainda
    /// pode estar a caminho: espera um instante por ela.
    pub async fn ultimo_erro(&self) -> String {
        let mut acabou = self.erros_acabaram.clone();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), acabou.wait_for(|a| *a)).await;
        self.erros.lock().unwrap_or_else(|x| x.into_inner()).iter().rev().take(8).rev().cloned().collect::<Vec<_>>().join("\n")
    }

    /// PID do processo do adaptador do agente, enquanto ainda está aberto.
    pub fn pid(&self) -> Option<u32> {
        self.filho
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .as_ref()
            .and_then(|c| c.id())
    }

    /// Encerra o processo do agente (e o que ele abriu, no que der).
    pub fn encerrar(&self) {
        if let Some(mut f) = self.filho.lock().unwrap_or_else(|x| x.into_inner()).take() {
            let resto = f.id().map(crate::sistema::descendentes).unwrap_or_default();
            let _ = f.start_kill();
            // os de baixo saem sozinhos quando a entrada deles fecha; quem não sair logo, sai à força
            if !resto.is_empty() {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    crate::sistema::matar(&resto);
                });
            }
        }
    }
}

impl Drop for Cliente {
    fn drop(&mut self) {
        self.encerrar();
    }
}

/// `initialize` com o que o atelier sabe receber (plano por id, compactação, avisos, sugestão da próxima mensagem, formulários: as perguntas
/// nativas dos agentes, como o AskUserQuestion do Claude Code, e os pedidos dos servidores MCP). Não anuncia `fs` nem
/// `terminal`: o agente lê, grava e roda comandos ele mesmo, direto na máquina.
pub async fn iniciar(c: &Cliente) -> Resposta {
    c.pedir(
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientInfo": { "name": "atelier", "title": "atelier", "version": env!("CARGO_PKG_VERSION") },
            "clientCapabilities": { "plan": {}, "session": { "compaction": {}, "notices": {}, "promptSuggestions": {} }, "elicitation": { "form": {}, "url": {} } },
        }),
        60,
    )
    .await
}

#[cfg(all(test, unix))]
mod testes {
    use super::*;

    fn que_cai(depois: &str) -> Lancamento {
        Lancamento { programa: "sh".into(), args: vec!["-c".into(), format!("exec 1>&-; {depois}")], env: vec![], cwd: std::env::temp_dir() }
    }

    /// O agente cai, e o porquê chega à saída de erro um pouco depois de a saída normal fechar.
    #[test]
    fn o_porque_de_cair_chega_ao_aviso() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let (c, _rx) = Cliente::abrir(&que_cai("sleep 0.2; echo banco de outra versão >&2")).unwrap();
            assert_eq!(iniciar(&c).await, Err("o agente fechou".into()));
            assert_eq!(c.ultimo_erro().await, "banco de outra versão");
        });
    }

    /// A saída do agente fechou antes do pedido: ninguém vai responder, e ele falha na hora, sem esperar o prazo.
    #[test]
    fn pedido_depois_de_cair_nao_espera_o_prazo() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            // o processo segue vivo e lendo a entrada: escrever ainda dá certo
            let (c, mut rx) = Cliente::abrir(&que_cai("sleep 3")).unwrap();
            while !matches!(rx.recv().await, Some(Entrada::Saiu { .. }) | None) {}
            let r = tokio::time::timeout(std::time::Duration::from_secs(2), c.pedir("session/new", json!({}), 120)).await;
            assert_eq!(r, Ok(Err("o agente fechou".into())));
        });
    }

    /// `pid()` devolve o PID enquanto o processo do agente está aberto e `None` depois de encerrar.
    #[test]
    fn pid_fica_disponivel_ate_encerrar() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let (c, _rx) = Cliente::abrir(&que_cai("sleep 5")).unwrap();
            let pid = c.pid();
            assert!(pid.is_some_and(|p| p > 0), "esperado PID válido, veio {pid:?}");
            c.encerrar();
            assert_eq!(c.pid(), None);
        });
    }
}
