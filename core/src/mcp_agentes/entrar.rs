//! O login de um MCP rodado pelo atelier: o comando do próprio agente num pseudoterminal (o do Claude Code exige um).
//! O comando abre o navegador, espera a volta e guarda o token onde ele guarda; o atelier só acompanha, mostra o
//! endereço (para abrir de novo) e confere o estado no fim. A saída não vai para log nenhum.

use super::{comandos, conferir, lista, Estado};
use crate::conversa::agentes;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, PtySize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Quanto se espera a autorização no navegador.
const PRAZO: Duration = Duration::from_secs(600);

struct Entrada {
    agente: String,
    nome: String,
    /// "abrindo" | "esperando" | "conferindo" | "conectado" | "terminou" | "falhou" | "venceu" | "cancelado"
    estado: &'static str,
    url: Option<String>,
    erro: Option<String>,
    matador: Box<dyn ChildKiller + Send + Sync>,
    pid: Option<u32>,
    comecou: Instant,
}

static ENTRADAS: LazyLock<Mutex<HashMap<u64, Entrada>>> = LazyLock::new(Default::default);
static PROXIMA: AtomicU64 = AtomicU64::new(1);

fn entradas() -> std::sync::MutexGuard<'static, HashMap<u64, Entrada>> {
    ENTRADAS.lock().unwrap_or_else(|e| e.into_inner())
}

fn matar(e: &mut Entrada) {
    if let Some(pid) = e.pid {
        let l = crate::sistema::descendentes(pid);
        crate::sistema::matar(&l);
    }
    let _ = e.matador.kill();
}

fn em_andamento(estado: &str) -> bool {
    matches!(estado, "abrindo" | "esperando")
}

pub fn situacao(id: u64) -> Option<Value> {
    entradas().get(&id).map(|e| json!({ "estado": e.estado, "url": e.url, "erro": e.erro }))
}

pub fn cancelar(id: u64) {
    if let Some(e) = entradas().get_mut(&id).filter(|e| em_andamento(e.estado)) {
        e.estado = "cancelado";
        matar(e);
    }
}

pub fn comecar(agente: &str, nome: &str, cwd: &Path) -> Result<u64, String> {
    // vai como argumento, sem shell; só não pode parecer uma opção
    if nome.is_empty() || nome.starts_with('-') || nome.chars().any(char::is_control) {
        return Err("nome de servidor inválido".into());
    }
    let args = comandos::entrar(agente, nome).ok_or("este agente não tem login por comando: entre pelo terminal dele")?;
    let exe = comandos::cli(agente).ok_or_else(|| format!("{} não está instalado nesta máquina", agentes::nome(agente)))?;
    // largo o bastante para o endereço sair numa linha só
    let par = native_pty_system().openpty(PtySize { rows: 50, cols: 4000, pixel_width: 0, pixel_height: 0 }).map_err(|e| e.to_string())?;
    let mut cmd = CommandBuilder::new(&exe);
    for (k, v) in crate::sistema::ajustes_de_ambiente() {
        match v {
            Some(v) => cmd.env(k, v),
            None => cmd.env_remove(k),
        }
    }
    if let Some(p) = agentes::path_com(&exe) {
        cmd.env("PATH", p);
    }
    cmd.args(&args);
    cmd.cwd(cwd);
    cmd.env("TERM", "xterm-256color");
    cmd.env("NO_COLOR", "1");
    let filho = par.slave.spawn_command(cmd).map_err(|e| format!("não rodei o {}: {e}", agentes::nome(agente)))?;
    drop(par.slave);
    let leitor = par.master.try_clone_reader().map_err(|e| e.to_string())?;
    let escritor = par.master.take_writer().map_err(|e| e.to_string())?;

    let id = PROXIMA.fetch_add(1, Ordering::Relaxed);
    {
        let mut l = entradas();
        // um login por servidor: o anterior sai
        for e in l.values_mut().filter(|e| e.agente == agente && e.nome == nome && em_andamento(e.estado)) {
            e.estado = "cancelado";
            matar(e);
        }
        l.retain(|_, e| em_andamento(e.estado) || e.comecou.elapsed() < PRAZO * 6);
        l.insert(id, Entrada {
            agente: agente.into(), nome: nome.into(), estado: "abrindo", url: None, erro: None,
            matador: filho.clone_killer(), pid: filho.process_id(), comecou: Instant::now(),
        });
    }
    let dito = Arc::new(Mutex::new(Vec::<u8>::new()));
    ler(id, leitor, escritor, dito.clone());
    esperar(id, agente.into(), nome.into(), cwd.into(), filho, par.master, dito);
    Ok(id)
}

/// Guarda o que o comando diz e pega o endereço de autorização.
fn ler(id: u64, mut leitor: Box<dyn Read + Send>, mut escritor: Box<dyn Write + Send>, dito: Arc<Mutex<Vec<u8>>>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = leitor.read(&mut buf) {
            // o ConPTY pergunta onde está o cursor e espera a resposta antes de seguir
            if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                let _ = escritor.write_all(b"\x1b[1;1R");
                let _ = escritor.flush();
            }
            let mut d = dito.lock().unwrap_or_else(|e| e.into_inner());
            d.extend_from_slice(&buf[..n]);
            let sobra = d.len().saturating_sub(64 * 1024);
            d.drain(..sobra);
            if let Some(u) = endereco(&lista::sem_ansi(&String::from_utf8_lossy(&d))) {
                if let Some(e) = entradas().get_mut(&id).filter(|e| e.estado == "abrindo") {
                    e.url = Some(u);
                    e.estado = "esperando";
                }
            }
        }
    });
}

/// O endereço de autorização na saída: o primeiro `http(s)` com parâmetros, já com a linha completa.
fn endereco(t: &str) -> Option<String> {
    t.match_indices("http").find_map(|(i, _)| {
        let r = &t[i..];
        let fim = r.find(|c: char| c.is_whitespace() || c.is_control())?;
        let u = &r[..fim];
        ((u.starts_with("https://") || u.starts_with("http://")) && u.contains('?')).then(|| u.to_string())
    })
}

#[allow(clippy::too_many_arguments)]
fn esperar(id: u64, agente: String, nome: String, cwd: PathBuf, mut filho: Box<dyn portable_pty::Child + Send + Sync>, mestre: Box<dyn portable_pty::MasterPty + Send>, dito: Arc<Mutex<Vec<u8>>>) {
    tokio::spawn(async move {
        let ate = Instant::now() + PRAZO;
        let saiu = loop {
            match filho.try_wait() {
                Ok(Some(s)) => break Some(s.success()),
                Err(_) => break Some(false),
                Ok(None) if Instant::now() >= ate => break None,
                Ok(None) => tokio::time::sleep(Duration::from_millis(300)).await,
            }
        };
        {
            let mut l = entradas();
            let Some(e) = l.get_mut(&id) else { return };
            if !em_andamento(e.estado) {
                return;
            }
            if saiu.is_none() {
                e.estado = "venceu";
                matar(e);
                return;
            }
            e.estado = "conferindo";
        }
        // a última leitura do que ele disse
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(mestre);
        // o código de saída não basta (o OpenCode sai com 0 quando falha): vale o que o agente diz agora
        let agora = conferir(&agente, &nome, &cwd).await;
        let ok = match agora {
            Some(Estado::Conectado) => true,
            Some(Estado::Precisa | Estado::Venceu | Estado::Falhou) => false,
            _ => saiu == Some(true),
        };
        let mut l = entradas();
        let Some(e) = l.get_mut(&id) else { return };
        if ok {
            e.estado = if agora == Some(Estado::Conectado) { "conectado" } else { "terminou" };
        } else {
            e.estado = "falhou";
            let t = lista::sem_ansi(&String::from_utf8_lossy(&dito.lock().unwrap_or_else(|e| e.into_inner())));
            let fim: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            e.erro = Some(lista::sem_enderecos(&fim[fim.len().saturating_sub(3)..].join(" "))).filter(|t| !t.is_empty());
        }
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn acha_o_endereco_na_saida() {
        assert_eq!(endereco("abra:\n  https://a.exemplo.com/authorize?x=1&y=2\nespere"), Some("https://a.exemplo.com/authorize?x=1&y=2".into()));
        // ainda chegando
        assert_eq!(endereco("https://a.exemplo.com/authorize?x=1"), None);
        assert_eq!(endereco("servidor http://127.0.0.1:1/mcp pronto\n"), None);
    }
}
