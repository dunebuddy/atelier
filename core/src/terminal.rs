//! Terminal embutido: um shell de verdade (ConPTY no Windows, PTY no Linux) ligado à tela por websocket.
//! Serve para rodar os agentes (claude, codex...) na pasta do item, com a assinatura do próprio usuário.
//!
//! Segurança: só aceita conexão vinda da janela do atelier (cabeçalho Origin) e só roda o shell ou um agente da
//! lista abaixo; nada de comando livre pela URL.

use axum::{
    Json,
    extract::{
        Query,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

pub const ORIGENS: &[&str] = &["http://localhost:1420", "http://tauri.localhost", "tauri://localhost"];

/// A tela do app, ou a do teste sem janela (`ATELIER_ORIGEM`, o Vite de teste em outra porta).
pub fn origem_permitida(o: &str) -> bool {
    ORIGENS.contains(&o) || std::env::var("ATELIER_ORIGEM").is_ok_and(|x| x == o)
}

/// O que o botão de terminal oferece: os shells da máquina e os agentes ligados como "Terminal" (com o MCP).
pub async fn programas() -> Json<Value> {
    let prefs = crate::workspace::carregar().preferencias;
    let r = tokio::task::spawn_blocking(move || {
        let agentes: Vec<Value> = crate::agentes::listar(&prefs)
            .into_iter()
            .filter(|a| a["terminal"] == true)
            .map(|a| json!({ "id": a["id"], "nome": a["nome"], "comando": a["executavel"], "instalado": true }))
            .collect();
        let shells: Vec<Value> = crate::agentes::shells().into_iter().map(|(id, nome, _)| json!({ "id": id, "nome": nome })).collect();
        json!({ "shell": shell().0, "shells": shells, "agentes": agentes })
    })
    .await
    .unwrap_or_default();
    Json(r)
}

/// Qual ConPTY os terminais usam, para a tela contar a largura dos caracteres igual a ele:
/// - "novo": `conpty.dll` + `OpenConsole.exe` ao lado do exe (o instalador do Windows leva os dois; ver
///   `src-tauri/conpty/LEIAME.md`). O `portable-pty` carrega essa dll antes da do sistema; ela repassa a saída do
///   programa sem redesenhar e conta por grapheme.
/// - "sistema": o ConPTY do Windows, que redesenha a tela contando cada codepoint numa coluna.
/// - "nenhum": fora do Windows (PTY de verdade, a saída passa direto).
pub fn conpty() -> &'static str {
    if !cfg!(windows) {
        return "nenhum";
    }
    let pasta = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()));
    // só a dll não basta: sem o OpenConsole.exe ao lado ela cai no conhost do sistema
    match pasta {
        Some(p) if p.join("conpty.dll").is_file() && p.join("OpenConsole.exe").is_file() => "novo",
        _ => "sistema",
    }
}

fn shell() -> (String, bool) {
    if cfg!(windows) {
        let pwsh = crate::integracoes::no_path("pwsh");
        (if pwsh { "pwsh".into() } else { "powershell".into() }, true)
    } else {
        (std::env::var("SHELL").unwrap_or_else(|_| "bash".into()), false)
    }
}

/// O programa e os argumentos, cada um entre aspas simples, do jeito de cada shell.
fn linha_do_agente(programa: &str, args: &[String], windows: bool) -> String {
    let aspas = |a: &str| format!("'{}'", a.replace('\'', if windows { "''" } else { "'\\''" }));
    std::iter::once(programa).chain(args.iter().map(String::as_str)).map(aspas).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn linha_do_agente_entre_aspas() {
        assert_eq!(linha_do_agente("/a/gemini", &["-i".into(), "/mcp auth x".into()], false), "'/a/gemini' '-i' '/mcp auth x'");
        assert_eq!(linha_do_agente("/a/d'x", &[], false), "'/a/d'\\''x'");
        assert_eq!(linha_do_agente(r"C:\d'x", &[], true), r"'C:\d''x'");
    }
}

/// `GET /api/terminal?cwd=<pasta>&programa=<id do agente ou vazio>&shell=<id>&cols=&rows=&mcp=<servidor>&mesa=<chave>` (websocket)
pub async fn terminal(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let origem = headers
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !origem_permitida(origem) {
        return (StatusCode::FORBIDDEN, "origem não permitida").into_response();
    }
    let programa = q.get("programa").cloned().unwrap_or_default();
    // agente: só os ligados como Terminal nas Configurações; shell: só os da lista
    let mut path_extra: Option<String> = None;
    let agente = if programa.is_empty() {
        None
    } else if q.get("login").is_some_and(|v| v == "1" || v == "true") {
        // entrar na conta de um agente da conversa pelo terminal embutido
        let Some(exe) = crate::conversa::agentes::cli(&programa) else {
            return (StatusCode::BAD_REQUEST, "agente não instalado").into_response();
        };
        path_extra = crate::conversa::agentes::path_com(&exe);
        Some((exe, crate::conversa::agentes::comando_login_args(&programa)))
    } else if let Some(nome) = q.get("mcp") {
        // entrar num MCP pelo terminal: qualquer agente instalado, com os argumentos montados aqui
        let Some(exe) = crate::mcp_agentes::comandos::cli(&programa) else {
            return (StatusCode::BAD_REQUEST, "agente não instalado").into_response();
        };
        Some((
            exe,
            crate::mcp_agentes::comandos::no_terminal(&programa, nome),
        ))
    } else {
        let prefs = crate::workspace::carregar().preferencias;
        let p = programa.clone();
        match tokio::task::spawn_blocking(move || {
            crate::agentes::habilitado(&prefs, &p, "terminal")
        })
        .await
        {
            Ok(Ok((_, exe, _))) => Some((exe, vec![])),
            _ => {
                return (StatusCode::BAD_REQUEST, "agente não ligado como terminal")
                    .into_response();
            }
        }
    };
    let escolhido = match q.get("shell").filter(|s| !s.is_empty()) {
        Some(s) => match crate::agentes::shells()
            .into_iter()
            .find(|(id, ..)| id == s)
        {
            Some((_, _, p)) => Some(p),
            None => return (StatusCode::BAD_REQUEST, "shell desconhecido").into_response(),
        },
        None => None,
    };
    let cwd = q
        .get("cwd")
        .cloned()
        .filter(|c| std::path::Path::new(c).is_dir());
    let cols = q.get("cols").and_then(|v| v.parse().ok()).unwrap_or(100);
    let rows = q.get("rows").and_then(|v| v.parse().ok()).unwrap_or(30);
    // número da sessão que a tela deu: a barra de status soma a memória por bancada
    let num: Option<u64> = q.get("sessao").and_then(|v| v.parse().ok());
    // o agente que nascer aqui fica preso à bancada desta janela (o MCP dele usa ATELIER_BANCADA, não a ativa)
    let banc = crate::api::workspace_do_pedido().or_else(|| {
        crate::workspace::carregar()
            .ativa()
            .map(|b| b.caminho.clone())
    });
    let mesa = q
        .get("mesa")
        .filter(|m| chave_mesa_valida(m))
        .cloned()
        .unwrap_or_else(|| "geral".into());
    ws.on_upgrade(move |s| {
        sessao(
            s, num, banc, agente, path_extra, escolhido, cwd, cols, rows, mesa,
        )
    })
}

pub const MAX_ESCRITA_TERMINAL: usize = 8 * 1024;
const MAX_HISTORICO: usize = 64 * 1024;
const MAX_TERMINAIS: usize = 16;

#[derive(Clone, Debug)]
pub struct InfoTerminal {
    pub id: String,
    pub workspace_caminho: String,
    pub mesa_chave: String,
    pub titulo: String,
    pub cwd: String,
    pub cwd_relativo: String,
    pub criado_por_companion: bool,
    /// O `num` da sessão que a tela do Desktop deu (`None` nos terminais do Companion): é o `ref_id` da aba de
    /// terminal na foto da tela.
    pub sessao: Option<u64>,
}

enum ComandoTerminal {
    Escrever(Vec<u8>),
    Redimensionar { cols: u16, rows: u16 },
    Fechar,
}

struct SaidaTerminal {
    historico: VecDeque<u8>,
    ao_vivo: Option<broadcast::Sender<Vec<u8>>>,
}

struct TerminalAtivo {
    info: InfoTerminal,
    saida: Mutex<SaidaTerminal>,
    comandos: mpsc::Sender<ComandoTerminal>,
    fechando: AtomicBool,
}

impl TerminalAtivo {
    fn fechar(&self) {
        self.fechando.store(true, Ordering::Release);
        let _ = self.comandos.try_send(ComandoTerminal::Fechar);
    }

    fn enviar(&self, comando: ComandoTerminal) -> Result<(), String> {
        if self.fechando.load(Ordering::Acquire) {
            return Err("terminal encerrado".into());
        }
        self.comandos.try_send(comando).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => "fila do terminal cheia".into(),
            mpsc::error::TrySendError::Closed(_) => "terminal encerrado".into(),
        })
    }
}

type RegistroTerminais = HashMap<(String, String), Arc<TerminalAtivo>>;

fn registro() -> &'static Mutex<RegistroTerminais> {
    static REGISTRO: OnceLock<Mutex<RegistroTerminais>> = OnceLock::new();
    REGISTRO.get_or_init(Mutex::default)
}

pub(crate) fn caminho_canonico(caminho: &str) -> Option<String> {
    if caminho.is_empty() {
        return None;
    }
    Some(
        Path::new(caminho)
            .canonicalize()
            .ok()?
            .to_string_lossy()
            .into_owned(),
    )
}

pub(crate) fn chave_mesa_valida(chave: &str) -> bool {
    chave == "geral" || item_da_mesa(chave).is_some()
}

pub(crate) fn item_da_mesa(chave: &str) -> Option<i64> {
    let id = chave.strip_prefix("item:")?.parse::<i64>().ok()?;
    (id > 0 && chave == format!("item:{id}")).then_some(id)
}

fn terminal_do_workspace(id: &str, caminho: &str) -> Result<Arc<TerminalAtivo>, String> {
    let raiz = caminho_canonico(caminho).ok_or("workspace indisponível")?;
    registro()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(raiz, id.to_owned()))
        .cloned()
        .ok_or_else(|| "terminal não encontrado".into())
}

pub fn listar_por_workspace(
    workspace_caminho: &str,
    mesa_chave: Option<&str>,
) -> Vec<InfoTerminal> {
    let Some(raiz) = caminho_canonico(workspace_caminho) else {
        return Vec::new();
    };
    let mut terminais: Vec<_> = registro()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|t| {
            t.info.workspace_caminho == raiz
                && !t.fechando.load(Ordering::Acquire)
                && mesa_chave.is_none_or(|m| m == t.info.mesa_chave)
        })
        .map(|t| t.info.clone())
        .collect();
    terminais.sort_by(|a, b| a.id.cmp(&b.id));
    terminais
}

pub fn assinar(
    terminal_id: &str,
    workspace_caminho: &str,
) -> Result<(Vec<u8>, broadcast::Receiver<Vec<u8>>), String> {
    let terminal = terminal_do_workspace(terminal_id, workspace_caminho)?;
    // O mesmo lock cobre o histórico e o broadcast, para a assinatura não perder nem repetir bytes na transição.
    let saida = terminal.saida.lock().unwrap_or_else(|e| e.into_inner());
    let tx = saida.ao_vivo.as_ref().ok_or("terminal encerrado")?;
    Ok((saida.historico.iter().copied().collect(), tx.subscribe()))
}

pub fn escrever(terminal_id: &str, workspace_caminho: &str, dados: &[u8]) -> Result<(), String> {
    if dados.len() > MAX_ESCRITA_TERMINAL {
        return Err("a escrita excede 8 KiB".into());
    }
    terminal_do_workspace(terminal_id, workspace_caminho)?
        .enviar(ComandoTerminal::Escrever(dados.to_vec()))
}

pub fn redimensionar(
    terminal_id: &str,
    workspace_caminho: &str,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    terminal_do_workspace(terminal_id, workspace_caminho)?.enviar(ComandoTerminal::Redimensionar {
        cols: cols.clamp(20, 300),
        rows: rows.clamp(5, 120),
    })
}

pub fn fechar(terminal_id: &str, workspace_caminho: &str) -> Result<(), String> {
    terminal_do_workspace(terminal_id, workspace_caminho)?.fechar();
    Ok(())
}

pub fn abrir_para_companion(
    workspace_caminho: &str,
    mesa_chave: &str,
    cwd: PathBuf,
    titulo: String,
    cols: u16,
    rows: u16,
) -> Result<InfoTerminal, String> {
    if !chave_mesa_valida(mesa_chave) {
        return Err("chave de bancada inválida".into());
    }
    let raiz = caminho_canonico(workspace_caminho).ok_or("workspace indisponível")?;
    let cwd = cwd
        .canonicalize()
        .map_err(|_| "pasta de trabalho indisponível")?;
    if !cwd.is_dir() || !cwd.starts_with(&raiz) {
        return Err("pasta de trabalho fora do workspace".into());
    }
    let (cmd, nome) = comando_shell(None, Some(workspace_caminho), None, None, None, Some(&cwd));
    let info = info_terminal(
        raiz,
        mesa_chave.into(),
        &cwd,
        if titulo.is_empty() { nome } else { titulo },
        true,
        None,
    );
    let t = iniciar_pty(
        info,
        cmd,
        None,
        cols.clamp(20, 300),
        rows.clamp(5, 120),
        None,
    )?;
    Ok(t.info.clone())
}

fn info_terminal(
    raiz: String,
    mesa_chave: String,
    cwd: &Path,
    titulo: String,
    criado_por_companion: bool,
    sessao: Option<u64>,
) -> InfoTerminal {
    let cwd_relativo = if raiz.is_empty() {
        None
    } else {
        cwd.strip_prefix(&raiz).ok()
    };
    let cwd_relativo = cwd_relativo
        .map(|p| {
            if p.as_os_str().is_empty() {
                ".".into()
            } else {
                let relativo = p.to_string_lossy();
                if cfg!(windows) {
                    relativo.replace('\\', "/")
                } else {
                    relativo.into_owned()
                }
            }
        })
        .unwrap_or_default();
    InfoTerminal {
        id: String::new(),
        workspace_caminho: raiz,
        mesa_chave,
        titulo,
        cwd: cwd.to_string_lossy().into_owned(),
        cwd_relativo,
        criado_por_companion,
        sessao,
    }
}

fn comando_shell(
    num: Option<u64>,
    banc: Option<&str>,
    agente: Option<&(PathBuf, Vec<String>)>,
    path_extra: Option<&str>,
    escolhido: Option<&Path>,
    cwd: Option<&Path>,
) -> (CommandBuilder, String) {
    let (sh, windows) = shell();
    // shell escolhido no botão de terminal: roda ele direto
    let sh = match (escolhido, agente) {
        (Some(p), None) => p.to_string_lossy().to_string(),
        _ => sh,
    };
    let mut cmd = CommandBuilder::new(&sh);
    #[cfg(windows)]
    {
        let (k, v) = crate::conversa::cross_os::env_hardening_windows();
        cmd.env(k, v);
    }
    // rodando de um AppImage: o shell não herda as bibliotecas e caminhos da imagem (ver sistema::ajustes_de_ambiente)
    for (k, v) in crate::sistema::ajustes_de_ambiente() {
        match v {
            Some(v) => cmd.env(k, v),
            None => cmd.env_remove(k),
        }
    }
    let nome_sh = Path::new(&sh)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let utf8_ps = crate::conversa::cross_os::comando_utf8_powershell();
    if let Some((a, args)) = agente {
        let linha = linha_do_agente(&a.to_string_lossy(), args, windows);
        if windows {
            cmd.args([
                "-NoLogo",
                "-NoExit",
                "-Command",
                &format!("{utf8_ps}; & {linha}"),
            ]);
        } else {
            // roda o agente e, quando ele sair, fica no shell
            cmd.args(["-lc", &format!("{linha}; exec {sh}")]);
        }
    } else if nome_sh == "pwsh" || nome_sh == "powershell" {
        if windows {
            cmd.args(["-NoLogo", "-NoExit", "-Command", utf8_ps]);
        } else {
            cmd.arg("-NoLogo");
        }
    } else if nome_sh == "bash" && windows {
        cmd.args(["--login", "-i"]);
    } else if !windows && escolhido.is_none() {
        cmd.arg("-l");
    }
    if let Some(c) = cwd {
        cmd.cwd(c);
    }
    cmd.env("TERM", "xterm-256color");
    if let Some(p) = path_extra {
        cmd.env("PATH", p);
    }
    // o hook do agente (atelier-mcp hook ...) diz à tela de qual terminal veio o aviso
    if let Some(n) = num {
        cmd.env("ATELIER_SESSAO", n.to_string());
    }
    if let Some(b) = banc {
        cmd.env("ATELIER_WORKSPACE", b);
        cmd.env("ATELIER_BANCADA", b);
    }
    // o `atelier-mcp` que o agente do terminal abre lê o modo daqui (Configurações → Agentes → Code Mode)
    cmd.env("ATELIER_MCP_MODO", crate::workspace::carregar().preferencias.modo_mcp());
    cmd.env("COLORTERM", "truecolor");
    (cmd, nome_sh)
}

fn tamanho(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[cfg(unix)]
fn preparar_leitura_cancelavel(
    mestre: &dyn portable_pty::MasterPty,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::BorrowedFd;

    let fd = mestre
        .as_raw_fd()
        .ok_or_else(|| std::io::Error::other("PTY sem descritor"))?;
    // A cópia pertence à leitora e permanece válida enquanto ela espera em poll.
    let copia = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(copia)
}

fn escrever_no_pty(
    escritor: &mut dyn Write,
    mut dados: &[u8],
    fechando: &AtomicBool,
) -> std::io::Result<()> {
    use std::io::ErrorKind;
    while !dados.is_empty() && !fechando.load(Ordering::Acquire) {
        match escritor.write(dados) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => dados = &dados[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e),
        }
    }
    escritor.flush()
}

fn iniciar_pty(
    mut info: InfoTerminal,
    cmd: CommandBuilder,
    num: Option<u64>,
    cols: u16,
    rows: u16,
    desktop: Option<mpsc::Sender<Vec<u8>>>,
) -> Result<Arc<TerminalAtivo>, String> {
    let mut mapa = registro().lock().unwrap_or_else(|e| e.into_inner());
    if mapa.len() >= MAX_TERMINAIS {
        return Err("limite de 16 terminais ativos atingido".into());
    }
    let raiz = info.workspace_caminho.clone();
    info.id = num.map(|n| n.to_string()).unwrap_or_default();
    while info.id.is_empty() || mapa.contains_key(&(raiz.clone(), info.id.clone())) {
        info.id = format!("term-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    }
    let chave = (raiz, info.id.clone());

    let par = native_pty_system()
        .openpty(tamanho(cols, rows))
        .map_err(|e| format!("não abri o terminal: {e}"))?;
    #[cfg(unix)]
    let fd_leitor = preparar_leitura_cancelavel(par.master.as_ref())
        .map_err(|e| format!("não configurei a leitura do terminal: {e}"))?;
    let mut leitor = par
        .master
        .try_clone_reader()
        .map_err(|e| format!("não liguei a leitura do terminal: {e}"))?;
    let mut escritor = par
        .master
        .take_writer()
        .map_err(|e| format!("não liguei a escrita do terminal: {e}"))?;
    let mut filho = par
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("não iniciei o terminal: {e}"))?;
    drop(par.slave);
    let pid = filho.process_id();
    let arvore = pid.and_then(crate::arvore::Arvore::prender);
    if let (Some(n), Some(pid)) = (num, pid) {
        crate::sistema::registrar_sessao(n, pid);
    }
    let (comandos, mut entrada) = mpsc::channel(64);
    let (ao_vivo, rx_desktop) = broadcast::channel(64);
    let mut desktop = desktop.map(|tx| (tx, rx_desktop));
    let terminal = Arc::new(TerminalAtivo {
        info,
        comandos,
        fechando: AtomicBool::new(false),
        saida: Mutex::new(SaidaTerminal {
            historico: VecDeque::with_capacity(MAX_HISTORICO),
            ao_vivo: Some(ao_vivo),
        }),
    });
    mapa.insert(chave.clone(), terminal.clone());
    drop(mapa);

    let mestre = par.master;
    let comandos = terminal.clone();
    std::thread::spawn(move || {
        while let Some(comando) = entrada.blocking_recv() {
            if comandos.fechando.load(Ordering::Acquire) {
                break;
            }
            match comando {
                ComandoTerminal::Escrever(dados) => {
                    if escrever_no_pty(escritor.as_mut(), &dados, &comandos.fechando).is_err() {
                        break;
                    }
                }
                ComandoTerminal::Redimensionar { cols, rows } => {
                    let _ = mestre.resize(tamanho(cols, rows));
                }
                ComandoTerminal::Fechar => break,
            }
        }
    });

    let leitura = terminal.clone();
    let parar_leitura = Arc::new(AtomicBool::new(false));
    let parar = parar_leitura.clone();
    let leitor = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while !parar.load(Ordering::Acquire) {
            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd;
                let mut fd = libc::pollfd {
                    fd: fd_leitor.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let pronto = unsafe { libc::poll(&mut fd, 1, 100) };
                if pronto == 0
                    || (pronto < 0
                        && std::io::Error::last_os_error().kind()
                            == std::io::ErrorKind::Interrupted)
                {
                    continue;
                }
                if pronto < 0 {
                    break;
                }
            }
            let n = match leitor.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(_) => break,
            };
            let dados = buf[..n].to_vec();
            {
                let mut saida = leitura.saida.lock().unwrap_or_else(|e| e.into_inner());
                let excesso = (saida.historico.len() + n).saturating_sub(MAX_HISTORICO);
                saida.historico.drain(..excesso);
                saida.historico.extend(&dados);
                let Some(tx) = &saida.ao_vivo else { break };
                let _ = tx.send(dados);
            }
            // A assinatura do Desktop escoa este quadro antes de ler outro do PTY.
            // A fila do WebSocket continua limitada e nunca pula quadros se a tela atrasar.
            if let Some((tx, rx)) = &mut desktop {
                let Ok(dados) = rx.try_recv() else { break };
                if tx.blocking_send(dados).is_err() {
                    break;
                }
            }
        }
    });

    let vigia = terminal.clone();
    std::thread::spawn(move || {
        let saiu = loop {
            match filho.try_wait() {
                Ok(Some(_)) => break true,
                Err(_) => break false,
                Ok(None) => {}
            }
            if vigia.fechando.load(Ordering::Acquire) || leitor.is_finished() {
                break false;
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        vigia.fechar();
        if !saiu {
            let _ = filho.kill();
            let _ = filho.wait();
        }
        drop(arvore);
        // Dá tempo à leitora de escoar a saída final, mesmo se outro processo ainda detiver o PTY.
        for _ in 0..10 {
            if leitor.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        parar_leitura.store(true, Ordering::Release);
        vigia
            .saida
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ao_vivo
            .take();
        registro()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&chave);
        if let (Some(n), Some(pid)) = (num, pid) {
            crate::sistema::esquecer_sessao(n, pid);
        }
    });
    Ok(terminal)
}

/// O fechamento da janela Desktop continua encerrando o PTY, inclusive se a tarefa do WebSocket for cancelada.
struct SessaoDesktop(Arc<TerminalAtivo>);

impl Drop for SessaoDesktop {
    fn drop(&mut self) {
        self.0.fechar();
    }
}

#[allow(clippy::too_many_arguments)]
async fn sessao(
    socket: WebSocket,
    num: Option<u64>,
    banc: Option<String>,
    agente: Option<(PathBuf, Vec<String>)>,
    path_extra: Option<String>,
    escolhido: Option<PathBuf>,
    cwd: Option<String>,
    cols: u16,
    rows: u16,
    mesa: String,
) {
    let (mut saida, mut entrada) = socket.split();
    let (tx, mut rx) = mpsc::channel(64);
    let sessao = tokio::task::spawn_blocking(move || {
        let (cmd, nome) = comando_shell(
            num,
            banc.as_deref(),
            agente.as_ref(),
            path_extra.as_deref(),
            escolhido.as_deref(),
            cwd.as_deref().map(Path::new),
        );
        let raiz = banc
            .as_deref()
            .and_then(caminho_canonico)
            .unwrap_or_default();
        let cwd = cwd
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let cwd = cwd.canonicalize().unwrap_or(cwd);
        let info = info_terminal(raiz, mesa, &cwd, nome, false, num);
        iniciar_pty(info, cmd, num, cols, rows, Some(tx)).map(SessaoDesktop)
    })
    .await;
    let sessao = match sessao.map_err(|e| e.to_string()).and_then(|s| s) {
        Ok(s) => s,
        Err(detalhe) => {
            let _ = saida
                .send(Message::Text(format!("\r\n{detalhe}\r\n").into()))
                .await;
            return;
        }
    };
    let comandos = &sessao.0.comandos;
    tokio::select! {
        _ = async {
            while let Some(b) = rx.recv().await {
                if saida.send(Message::Binary(b.into())).await.is_err() { return; }
            }
            let _ = saida.send(Message::Close(None)).await;
        } => {}
        _ = async {
            while let Some(Ok(msg)) = entrada.next().await {
                match msg {
                    Message::Text(t) => {
                        let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                        match v["t"].as_str() {
                            Some("i") => {
                                if let Some(d) = v["d"].as_str() {
                                    for parte in d.as_bytes().chunks(MAX_ESCRITA_TERMINAL) {
                                        if comandos.send(ComandoTerminal::Escrever(parte.to_vec())).await.is_err() { return; }
                                    }
                                }
                            }
                            Some("r") => {
                                let cols = v["c"].as_u64().unwrap_or(cols.into()) as u16;
                                let rows = v["l"].as_u64().unwrap_or(rows.into()) as u16;
                                if comandos.send(ComandoTerminal::Redimensionar { cols, rows }).await.is_err() { return; }
                            }
                            _ => {}
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        } => {}
    }
}
