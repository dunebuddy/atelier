//! Guarda leve contra comandos bloqueantes e subagentes nativos no modo Orquestrar (`atelier-mcp hook pre-tool <agente>`).
//!
//! Princípio: manter o orquestrador responsivo para o Paulo falar com ele a qualquer momento,
//! sem engessar leituras rápidas nem git.
//! - Fora do atelier (`ATELIER_CONVERSA` ausente) ou em workers (`ATELIER_FILHA=1`): allow imediato (0 ms, sem rede).
//! - Qualquer falha/timeout na consulta ao app: fail-open (allow).
//! - Escape hatches: `run_in_background: true`, `IsDaemon: true`, `# atelier:ok`, `ATELIER_PERMITIR_BLOQUEIO=1`.
//! - Edição direta de arquivo (`Edit`/`Write`/`MultiEdit`/`NotebookEdit` no Claude Code) não é bloqueada: só um aviso
//!   suave (`Decisao::Avisar`), que entra como contexto e preserva a permissão normal.
//! - Antigravity: o `PreToolUse` não aceita contexto extra; o empurrão suave vai pelo `PreInvocation`
//!   (`atelier-mcp hook trabalhando antigravity`), uma vez por turno, depois da 3ª rodada do agente.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

const MOTIVO_CI: &str = "[Orquestrar] O atelier vigia o CI automaticamente para você. Próximo passo: registre com `esperando` passando o link `/actions/runs/<id>` e encerre o turno; você será acordado quando terminar.";
const MOTIVO_ESPERA: &str = "[Orquestrar] Esperar com sleep/loop trava o seu turno e impede o Paulo de falar com você. Próximo passo: use `esperando` (com `acordar_em_min` ou o link do que vigiar) e encerre o turno.";
const MOTIVO_BUILD: &str = "[Orquestrar] Isto roda build/teste pesado e trava o seu turno — quem executa é a equipe. Próximo passo: chame `despachar` (ou continue com `tarefa_id`) passando o comando exato e peça a saída resumida; depois avise o Paulo e encerre o turno.";
const MOTIVO_SUBAGENTE: &str = "[Orquestrar] Subagente nativo trava o seu turno e compete com a equipe do atelier. Próximo passo: use `despachar` com o mesmo pedido (`escreve: false` se for só leitura), informe o Paulo e encerre o turno.";

const AVISO_EDICAO: &str = "[Orquestrar] Você está editando arquivo diretamente com o Modo Orquestrar ligado. Se não for resolução de conflito de merge, prefira delegar com `despachar` (mesmo ajuste pequeno) para ficar livre para o Paulo.";
const NUDGE_INTRA_TURNO: &str = "[Orquestrar] Você já acumulou ações diretas neste turno sem despachar. Se isso virou investigação ou edição de código, pare agora, delegue com `despachar` e encerre o turno para ficar livre para o Paulo.";
/// A resposta vazia do `PreInvocation`: segue como está.
const SEM_NUDGE: &str = "{}";
/// A partir de qual rodada (`invocationNum`) do agente o `PreInvocation` consulta o app: as duas primeiras são as leituras
/// rápidas do começo do turno.
const RODADA_MINIMA_NUDGE: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgenteHook {
    Claude,
    Antigravity,
}

impl AgenteHook {
    pub fn de_arg(s: Option<&str>) -> Self {
        match s.map(|x| x.trim().to_ascii_lowercase()).as_deref() {
            Some("antigravity" | "agy" | "gemini") => AgenteHook::Antigravity,
            _ => AgenteHook::Claude,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decisao {
    Permitir,
    Bloquear(&'static str),
    /// Segue normalmente (a permissão de sempre), com um aviso como contexto para o agente. Nunca bloqueia.
    Avisar(&'static str),
}

/// O que `GET /api/conversas/{id}/orquestrando` responde (o app antigo só manda os dois primeiros campos).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EstadoOrquestrando {
    pub orquestrando: bool,
    pub guarda: bool,
    pub turno_id: u64,
    pub executando_direto: bool,
    pub chamadas_diretas: u64,
    pub segundos_direto: u64,
    pub edicao_direta: bool,
}

impl EstadoOrquestrando {
    fn do_corpo(v: &Value) -> Self {
        Self {
            orquestrando: v["orquestrando"].as_bool().unwrap_or(false),
            guarda: v["guarda"].as_bool().unwrap_or(true),
            turno_id: v["turno_id"].as_u64().unwrap_or(0),
            executando_direto: v["executando_direto"].as_bool().unwrap_or(false),
            chamadas_diretas: v["chamadas_diretas"].as_u64().unwrap_or(0),
            segundos_direto: v["segundos_direto"].as_u64().unwrap_or(0),
            edicao_direta: v["edicao_direta"].as_bool().unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChamadaShell {
    pub comando: String,
    pub segundo_plano: bool,
}

/// Ponto de entrada de `atelier-mcp hook pre-tool [claude|antigravity]`.
pub fn executar_hook(agente_arg: Option<&str>) {
    let agente = AgenteHook::de_arg(agente_arg);
    let decisao = avaliar_no_ambiente();
    if let Some(saida) = formatar_saida(agente, &decisao) {
        println!("{saida}");
    }
}

fn avaliar_no_ambiente() -> Decisao {
    let filha = std::env::var("ATELIER_FILHA").ok();
    avaliar_se_principal(filha.as_deref(), avaliar_no_ambiente_principal)
}

fn avaliar_se_principal(filha: Option<&str>, avaliar: impl FnOnce() -> Decisao) -> Decisao {
    // Conversas filhas passam imediatamente, sem rede nem leitura de stdin.
    if filha == Some("1") {
        return Decisao::Permitir;
    }
    avaliar()
}

fn avaliar_no_ambiente_principal() -> Decisao {
    let Some(conversa_id) = std::env::var("ATELIER_CONVERSA")
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&id| id > 0)
    else {
        return Decisao::Permitir;
    };
    if std::env::var("ATELIER_PERMITIR_BLOQUEIO").ok().as_deref() == Some("1") {
        return Decisao::Permitir;
    }

    // Consulta ultraleve ao backend; qualquer erro/timeout -> fail-open
    let porta = std::env::var("ATELIER_PORTA")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or_else(atelier_core::api::porta);
    // conflito entre ATELIER_WORKSPACE e ATELIER_BANCADA: o hook não decide nada (fail-open)
    let Ok(workspace) = crate::workspace_do_ambiente() else {
        return Decisao::Permitir;
    };
    let Ok(estado) = consultar_orquestrando(porta, conversa_id, workspace.as_deref()) else {
        return Decisao::Permitir;
    };
    if !estado.orquestrando || !estado.guarda {
        return Decisao::Permitir;
    }

    // Lê payload JSON do stdin (máx 256 KB)
    let mut texto = String::new();
    if std::io::stdin().take(256 * 1024).read_to_string(&mut texto).is_err() {
        return Decisao::Permitir;
    }
    let Ok(payload) = serde_json::from_str::<Value>(&texto) else {
        return Decisao::Permitir;
    };
    avaliar_payload(&payload)
}

/// Consulta `GET http://127.0.0.1:{porta}/api/conversas/{id}/orquestrando` com timeout curto (~250-300 ms).
fn consultar_orquestrando(porta: u16, conversa_id: i64, workspace: Option<&str>) -> Result<EstadoOrquestrando, ()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], porta));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(250)).map_err(|_| ())?;
    let _ = s.set_write_timeout(Some(Duration::from_millis(250)));
    let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
    let cab_ws = workspace.map(crate::cabecalho_workspace).unwrap_or_default();
    let req = format!(
        "GET /api/conversas/{conversa_id}/orquestrando HTTP/1.1\r\nHost: 127.0.0.1\r\n{cab_ws}Connection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).map_err(|_| ())?;
    let mut resp = String::new();
    let _ = s.take(16 * 1024).read_to_string(&mut resp);
    let body = resp.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
    let v: Value = serde_json::from_str(body.trim()).map_err(|_| ())?;
    Ok(EstadoOrquestrando::do_corpo(&v))
}

/// Ponto de entrada do `PreInvocation` do Antigravity (`atelier-mcp hook trabalhando antigravity`): devolve sempre um JSON
/// válido para o stdout — `{}` em qualquer dúvida (fora do atelier, tarefa filha, rede, timeout, erro) — ou, uma vez por
/// turno, o empurrão suave (`injectSteps`) quando o orquestrador já acumulou execução direta sem despachar.
/// Esgota a entrada do agente (como o hook sempre fez), para ele nunca travar escrevendo.
pub fn avaliar_pre_invocation_antigravity() -> String {
    let mut entrada = Vec::new();
    let _ = std::io::stdin().take(4 << 20).read_to_end(&mut entrada);
    avaliar_pre_invocation_no_ambiente(&entrada)
}

fn avaliar_pre_invocation_no_ambiente(entrada: &[u8]) -> String {
    // sem rede nem leitura do JSON: tarefa filha, fora do atelier ou com a guarda desligada à mão
    if std::env::var("ATELIER_FILHA").ok().as_deref() == Some("1") {
        return SEM_NUDGE.to_string();
    }
    let Some(conversa_id) = std::env::var("ATELIER_CONVERSA")
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&id| id > 0)
    else {
        return SEM_NUDGE.to_string();
    };
    if std::env::var("ATELIER_PERMITIR_BLOQUEIO").ok().as_deref() == Some("1") {
        return SEM_NUDGE.to_string();
    }
    let Some(rodada) = rodada_do_pre_invocation(entrada) else {
        return SEM_NUDGE.to_string();
    };
    // início do turno e as duas primeiras rodadas rápidas de leitura: sem rede
    if rodada < RODADA_MINIMA_NUDGE {
        return SEM_NUDGE.to_string();
    }
    let porta = std::env::var("ATELIER_PORTA")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or_else(atelier_core::api::porta);
    let Ok(workspace) = crate::workspace_do_ambiente() else {
        return SEM_NUDGE.to_string();
    };
    let Ok(estado) = consultar_orquestrando(porta, conversa_id, workspace.as_deref()) else {
        return SEM_NUDGE.to_string();
    };
    decidir_nudge(&estado, conversa_id, &std::env::temp_dir())
}

/// A rodada (`invocationNum`) do JSON do `PreInvocation`; `None` se a entrada é grande demais (> 256 KB) ou não é o JSON esperado.
fn rodada_do_pre_invocation(entrada: &[u8]) -> Option<u64> {
    if entrada.len() > 256 * 1024 {
        return None;
    }
    serde_json::from_slice::<Value>(entrada).ok()?["invocationNum"].as_u64()
}

/// O nudge, uma vez por `(conversa, turno)`: o `turno_id` já avisado fica em `atelier-nudge-<conversa>.txt` em `dir`.
fn decidir_nudge(estado: &EstadoOrquestrando, conversa_id: i64, dir: &Path) -> String {
    if !(estado.orquestrando && estado.guarda && estado.executando_direto && estado.turno_id > 0) {
        return SEM_NUDGE.to_string();
    }
    let arquivo = dir.join(format!("atelier-nudge-{conversa_id}.txt"));
    let turno = estado.turno_id.to_string();
    if std::fs::read_to_string(&arquivo).is_ok_and(|t| t.trim() == turno) {
        return SEM_NUDGE.to_string();
    }
    // sem conseguir lembrar que já avisou, não avisa (repetiria a cada rodada)
    if std::fs::write(&arquivo, &turno).is_err() {
        return SEM_NUDGE.to_string();
    }
    json!({ "injectSteps": [{ "systemMessage": { "systemMessage": NUDGE_INTRA_TURNO } }] }).to_string()
}

/// Formata a resposta esperada pelo protocolo de hooks de cada agente.
pub fn formatar_saida(agente: AgenteHook, decisao: &Decisao) -> Option<String> {
    match (agente, decisao) {
        (AgenteHook::Claude, Decisao::Permitir) => None,
        (AgenteHook::Claude, Decisao::Bloquear(motivo)) => Some(
            json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": motivo
                }
            })
            .to_string(),
        ),
        // permissão normal preservada (sem `permissionDecision`): só injeta contexto
        (AgenteHook::Claude, Decisao::Avisar(msg)) => Some(
            json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "additionalContext": msg
                }
            })
            .to_string(),
        ),
        (AgenteHook::Antigravity, Decisao::Permitir | Decisao::Avisar(_)) => Some(r#"{"decision":"allow"}"#.to_string()),
        (AgenteHook::Antigravity, Decisao::Bloquear(motivo)) => {
            Some(json!({ "decision": "deny", "reason": motivo }).to_string())
        }
    }
}

/// Extrai a chamada de shell do JSON do Claude Code ou do Antigravity.
pub fn extrair_chamada_shell(payload: &Value) -> Option<ChamadaShell> {
    // Formato Claude Code: { tool_name: "Bash"|"PowerShell", tool_input: { command|CommandLine, run_in_background } }
    if let Some(nome) = payload.get("tool_name").and_then(|v| v.as_str()) {
        if !eh_ferramenta_shell(nome) {
            return None;
        }
        let inp = payload.get("tool_input")?;
        let comando = inp
            .get("command")
            .or_else(|| inp.get("CommandLine"))
            .or_else(|| inp.get("cmd"))
            .and_then(|v| v.as_str())?
            .to_string();
        let segundo_plano = inp.get("run_in_background").and_then(|v| v.as_bool()).unwrap_or(false)
            || inp.get("IsDaemon").and_then(|v| v.as_bool()).unwrap_or(false);
        return Some(ChamadaShell { comando, segundo_plano });
    }
    // Formato Antigravity: { toolCall: { name: "run_command", args: { CommandLine|command, IsDaemon|run_in_background } } }
    if let Some(tc) = payload.get("toolCall") {
        let nome = tc.get("name").and_then(|v| v.as_str())?;
        if !eh_ferramenta_shell(nome) {
            return None;
        }
        let args = tc.get("args")?;
        let comando = args
            .get("CommandLine")
            .or_else(|| args.get("command"))
            .or_else(|| args.get("cmd"))
            .and_then(|v| v.as_str())?
            .to_string();
        let segundo_plano = args.get("run_in_background").and_then(|v| v.as_bool()).unwrap_or(false)
            || args.get("IsDaemon").and_then(|v| v.as_bool()).unwrap_or(false);
        return Some(ChamadaShell { comando, segundo_plano });
    }
    None
}

fn eh_ferramenta_shell(nome: &str) -> bool {
    matches!(
        nome.trim().to_ascii_lowercase().as_str(),
        "bash" | "powershell" | "run_command" | "pwsh" | "shell"
    )
}

/// Avalia o JSON completo do evento `PreToolUse`.
pub fn avaliar_payload(payload: &Value) -> Decisao {
    let subagente = if let Some(nome) = payload["tool_name"].as_str() {
        ["Agent", "Task"].iter().any(|n| nome.eq_ignore_ascii_case(n))
    } else {
        payload["toolCall"]["name"].as_str().is_some_and(|nome| {
            ["invoke_subagent", "run_workflow", "swarm"].iter().any(|n| nome.eq_ignore_ascii_case(n))
        })
    };
    if subagente {
        return Decisao::Bloquear(MOTIVO_SUBAGENTE);
    }
    // editar arquivo direto: só um aviso (nunca bloqueia: conflito de merge e ajuste pequeno são legítimos)
    if payload["tool_name"].as_str().is_some_and(|nome| {
        ["Edit", "Write", "MultiEdit", "NotebookEdit"].iter().any(|n| nome.eq_ignore_ascii_case(n))
    }) {
        return Decisao::Avisar(AVISO_EDICAO);
    }
    let Some(chamada) = extrair_chamada_shell(payload) else {
        return Decisao::Permitir;
    };
    if chamada.segundo_plano {
        return Decisao::Permitir;
    }
    classificar_comando(&chamada.comando)
}

/// Classificação cirúrgica do comando de shell.
pub fn classificar_comando(cmd: &str) -> Decisao {
    classificar_rec(cmd, 0)
}

fn tem_escape_hatch(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.contains("# atelier:ok")
        || lower.contains("#atelier:ok")
        || cmd.contains("ATELIER_PERMITIR_BLOQUEIO=1")
}

fn classificar_rec(cmd: &str, profundidade: u8) -> Decisao {
    if profundidade > 2 || cmd.trim().is_empty() || tem_escape_hatch(cmd) {
        return Decisao::Permitir;
    }
    let segmentos = quebrar_segmentos(cmd);
    if segmentos.is_empty() {
        return Decisao::Permitir;
    }

    // Detecta se há laço (while/until/for) combinado com sleep/Start-Sleep em qualquer segmento
    let tem_laco = segmentos.iter().any(|seg| {
        seg.first()
            .is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "while" | "until" | "for"))
    });

    for seg in &segmentos {
        match classificar_segmento(seg, tem_laco, profundidade) {
            Decisao::Bloquear(m) => return Decisao::Bloquear(m),
            Decisao::Permitir | Decisao::Avisar(_) => {}
        }
    }
    Decisao::Permitir
}

/// O delimitador de um heredoc, sem as aspas (`'EOF'`, `"EOF"`, `\EOF`), até um espaço ou operador do shell.
fn ler_delimitador_heredoc(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut delim = String::new();
    let mut aspa: Option<char> = None;
    while let Some(&c) = chars.peek() {
        match aspa {
            Some(q) => {
                chars.next();
                if c == q {
                    aspa = None;
                } else {
                    delim.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    aspa = Some(c);
                    chars.next();
                }
                '\\' => {
                    chars.next();
                }
                ' ' | '\t' | '\n' | '\r' | ';' | '&' | '|' | '(' | ')' | '<' | '>' => break,
                _ => {
                    delim.push(c);
                    chars.next();
                }
            },
        }
    }
    delim
}

/// Consome as linhas do corpo de um heredoc, inclusive a do delimitador final (ou até o fim do texto).
fn pular_corpo_heredoc(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, delim: &str, tabs: bool) {
    loop {
        let mut linha = String::new();
        let mut leu = false;
        for c in chars.by_ref() {
            leu = true;
            if c == '\n' {
                break;
            }
            linha.push(c);
        }
        if !leu {
            return;
        }
        let linha = linha.trim_end_matches('\r');
        let linha = if tabs { linha.trim_start_matches('\t') } else { linha };
        if linha == delim {
            return;
        }
    }
}

/// Quebra uma linha de comando em segmentos (`&&`, `||`, `;`, `|`, `&`, `\n`) respeitando aspas simples/duplas,
/// ignorando comentários `# ...` fora de aspas e o corpo de heredocs (`<<EOF`, `<<-EOF`, `<<'EOF'`), que é texto e não comando.
fn quebrar_segmentos(cmd: &str) -> Vec<Vec<String>> {
    let mut segmentos: Vec<Vec<String>> = Vec::new();
    let mut atual: Vec<String> = Vec::new();
    let mut tok = String::new();
    let mut aspa: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    // heredocs abertos na linha de agora: (delimitador, `<<-` aceita tabs antes do delimitador final)
    let mut heredocs: Vec<(String, bool)> = Vec::new();

    let fechar_tok = |tok: &mut String, atual: &mut Vec<String>| {
        if !tok.is_empty() {
            atual.push(std::mem::take(tok));
        }
    };
    let fechar_seg = |tok: &mut String, atual: &mut Vec<String>, segmentos: &mut Vec<Vec<String>>| {
        fechar_tok(tok, atual);
        if !atual.is_empty() {
            segmentos.push(std::mem::take(atual));
        }
    };

    while let Some(c) = chars.next() {
        match aspa {
            Some('\'') => {
                if c == '\'' {
                    aspa = None;
                } else {
                    tok.push(c);
                }
            }
            Some(_) => {
                if c == '\\' {
                    if let Some(&prox) = chars.peek() {
                        if matches!(prox, '"' | '\\' | '$' | '`') {
                            tok.push(chars.next().unwrap());
                        } else {
                            tok.push(c);
                        }
                    } else {
                        tok.push(c);
                    }
                } else if c == '"' {
                    aspa = None;
                } else {
                    tok.push(c);
                }
            }
            None => match c {
                '\'' | '"' => aspa = Some(c),
                '\\' => {
                    if let Some(&prox) = chars.peek() {
                        if matches!(prox, ' ' | '\t' | '"' | '\'' | ';' | '&' | '|' | '#' | '\n' | '\r') {
                            let p = chars.next().unwrap();
                            if p != '\n' && p != '\r' {
                                tok.push(p);
                            }
                        } else {
                            // preserva barra invertida em caminhos Windows (ex.: C:\Users\...)
                            tok.push(c);
                        }
                    } else {
                        tok.push(c);
                    }
                }
                '<' if chars.peek() == Some(&'<') => {
                    chars.next();
                    if chars.peek() == Some(&'<') {
                        // here-string (`<<<`): não é heredoc
                        chars.next();
                        tok.push_str("<<<");
                    } else {
                        let tabs = chars.peek() == Some(&'-');
                        if tabs {
                            chars.next();
                        }
                        while matches!(chars.peek(), Some(' ' | '\t')) {
                            chars.next();
                        }
                        let delim = ler_delimitador_heredoc(&mut chars);
                        fechar_tok(&mut tok, &mut atual);
                        if !delim.is_empty() {
                            heredocs.push((delim, tabs));
                        }
                    }
                }
                '\n' if !heredocs.is_empty() => {
                    fechar_seg(&mut tok, &mut atual, &mut segmentos);
                    for (delim, tabs) in std::mem::take(&mut heredocs) {
                        pular_corpo_heredoc(&mut chars, &delim, tabs);
                    }
                }
                '#' if tok.is_empty() => {
                    // comentário até o fim da linha
                    while let Some(&prox) = chars.peek() {
                        if prox == '\n' || prox == '\r' {
                            break;
                        }
                        chars.next();
                    }
                }
                ' ' | '\t' => fechar_tok(&mut tok, &mut atual),
                '\n' | '\r' | ';' => fechar_seg(&mut tok, &mut atual, &mut segmentos),
                '&' => {
                    if chars.peek() == Some(&'&') {
                        chars.next();
                    }
                    fechar_seg(&mut tok, &mut atual, &mut segmentos);
                }
                '|' => {
                    if chars.peek() == Some(&'|') {
                        chars.next();
                    }
                    fechar_seg(&mut tok, &mut atual, &mut segmentos);
                }
                '(' | ')' => {
                    // subshell / agrupamento em shell ou PowerShell: separa sem engolir comando interno
                    if tok.is_empty() {
                        fechar_seg(&mut tok, &mut atual, &mut segmentos);
                    } else {
                        tok.push(c);
                    }
                }
                '{' | '}' if tok.is_empty() => {
                    fechar_seg(&mut tok, &mut atual, &mut segmentos);
                }
                _ => tok.push(c),
            },
        }
    }
    fechar_seg(&mut tok, &mut atual, &mut segmentos);
    segmentos
}

fn eh_atribuicao_env(tok: &str) -> bool {
    let Some((nome, _)) = tok.split_once('=') else { return false };
    !nome.is_empty()
        && nome.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && nome.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn normalizar_executavel(tok: &str) -> String {
    let base = tok.rsplit(['/', '\\']).next().unwrap_or(tok);
    let lower = base.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(sem) = lower.strip_suffix(ext) {
            return sem.to_string();
        }
    }
    lower
}

fn classificar_segmento(seg: &[String], tem_laco: bool, profundidade: u8) -> Decisao {
    let mut i = 0;

    // PowerShell: atribuição de variável `$env:FOO = ...` ou `$x = ...`
    if seg.first().is_some_and(|t| t.starts_with("$env:") || t.starts_with("$ENV:")) {
        return Decisao::Permitir;
    }

    // Pula palavras estruturais e atribuições de env no início do segmento
    while i < seg.len() {
        let lower = seg[i].to_ascii_lowercase();
        if matches!(lower.as_str(), "do" | "then" | "else" | "elif" | "while" | "until" | "!") {
            i += 1;
            continue;
        }
        if eh_atribuicao_env(&seg[i]) {
            i += 1;
            continue;
        }
        // Wrappers transparentes
        if matches!(lower.as_str(), "env" | "time" | "command" | "exec" | "nohup") {
            i += 1;
            while i < seg.len() {
                if eh_atribuicao_env(&seg[i]) {
                    i += 1;
                } else if seg[i] == "-u" && i + 1 < seg.len() {
                    i += 2;
                } else if seg[i].starts_with('-') {
                    i += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        if lower == "nice" {
            i += 1;
            if i < seg.len() && seg[i] == "-n" && i + 1 < seg.len() {
                i += 2;
            }
            continue;
        }
        if lower == "sudo" {
            i += 1;
            while i < seg.len() && seg[i].starts_with('-') {
                if seg[i] == "-u" && i + 1 < seg.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        break;
    }

    if i >= seg.len() {
        return Decisao::Permitir;
    }

    let bin = normalizar_executavel(&seg[i]);
    let args = &seg[i + 1..];

    // 1) Sempre liberar: git e utilitários rápidos de leitura/inspeção
    if matches!(
        bin.as_str(),
        "git"
            | "ls"
            | "dir"
            | "cat"
            | "type"
            | "head"
            | "tail"
            | "rg"
            | "grep"
            | "egrep"
            | "fgrep"
            | "find"
            | "wc"
            | "stat"
            | "sqlite3"
            | "curl"
            | "echo"
            | "printf"
            | "pwd"
            | "cd"
            | "mkdir"
            | "cp"
            | "mv"
            | "rm"
            | "touch"
            | "date"
            | "uname"
            | "which"
            | "where"
            | "ps"
            | "printenv"
            | "jq"
            | "sed"
            | "awk"
            | "sort"
            | "uniq"
            | "cut"
            | "tr"
            | "diff"
            | "tree"
            | "file"
            | "du"
            | "df"
            | "id"
            | "whoami"
            | "true"
            | "false"
            | "test"
            | "["
            | "readlink"
            | "realpath"
            | "basename"
            | "dirname"
            | "tee"
            | "get-content"
            | "get-childitem"
            | "select-string"
            | "get-location"
            | "set-location"
    ) {
        return Decisao::Permitir;
    }

    // Subshell explícito: `bash -c "..."` / `sh -c "..."` / `pwsh -Command "..."`
    if matches!(bin.as_str(), "sh" | "bash" | "zsh" | "dash" | "pwsh" | "powershell" | "cmd") {
        if let Some(sub) = extrair_comando_subshell(args) {
            return classificar_rec(sub, profundidade + 1);
        }
        return Decisao::Permitir;
    }

    // 2) `gh`: só bloqueia comandos `--watch` / `run watch`; o resto (run list, run view, issue, pr, release, api) é livre
    if bin == "gh" {
        return classificar_gh(args);
    }

    // 3) `sleep` / `Start-Sleep`
    if bin == "sleep" {
        if tem_laco || duracao_sleep_unix(args).is_some_and(|s| s >= 15.0) {
            return Decisao::Bloquear(MOTIVO_ESPERA);
        }
        return Decisao::Permitir;
    }
    if bin == "start-sleep" {
        if tem_laco || duracao_start_sleep(args).is_some_and(|s| s >= 15.0) {
            return Decisao::Bloquear(MOTIVO_ESPERA);
        }
        return Decisao::Permitir;
    }

    // 4) Builds e testes pesados locais
    if eh_build_ou_teste_pesado(&bin, args) {
        return Decisao::Bloquear(MOTIVO_BUILD);
    }

    Decisao::Permitir
}

fn extrair_comando_subshell(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].to_ascii_lowercase();
        if matches!(a.as_str(), "-c" | "-lc" | "-ic" | "-command" | "/c") {
            return args.get(i + 1).map(String::as_str);
        }
        i += 1;
    }
    None
}

fn classificar_gh(args: &[String]) -> Decisao {
    let pos: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(|a| a.to_ascii_lowercase())
        .collect();
    let tem_watch = args.iter().any(|a| {
        let l = a.to_ascii_lowercase();
        l == "--watch" || l.starts_with("--watch=")
    });
    match (pos.first().map(String::as_str), pos.get(1).map(String::as_str)) {
        (Some("run"), Some("watch")) => Decisao::Bloquear(MOTIVO_CI),
        (Some("run"), Some("view")) if tem_watch => Decisao::Bloquear(MOTIVO_CI),
        (Some("pr"), Some("checks")) if tem_watch => Decisao::Bloquear(MOTIVO_CI),
        _ => Decisao::Permitir,
    }
}

fn parse_duracao_unix(tok: &str) -> Option<f64> {
    let s = tok.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let (num, mult) = if let Some(n) = s.strip_suffix('s') {
        (n, 1.0)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60.0)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600.0)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86400.0)
    } else {
        (s.as_str(), 1.0)
    };
    num.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(|v| v * mult)
}

fn duracao_sleep_unix(args: &[String]) -> Option<f64> {
    let mut total = 0.0;
    let mut algum = false;
    for a in args {
        if a.starts_with('-') {
            continue;
        }
        if let Some(v) = parse_duracao_unix(a) {
            total += v;
            algum = true;
        }
    }
    algum.then_some(total)
}

fn duracao_start_sleep(args: &[String]) -> Option<f64> {
    let mut i = 0;
    while i < args.len() {
        let l = args[i].to_ascii_lowercase();
        if matches!(l.as_str(), "-seconds" | "-s") {
            return args.get(i + 1).and_then(|v| v.parse::<f64>().ok());
        }
        if matches!(l.as_str(), "-milliseconds" | "-ms" | "-m") {
            return args.get(i + 1).and_then(|v| v.parse::<f64>().ok()).map(|ms| ms / 1000.0);
        }
        if !l.starts_with('-') {
            if let Ok(v) = l.parse::<f64>() {
                return Some(v);
            }
        }
        i += 1;
    }
    None
}

fn eh_build_ou_teste_pesado(bin: &str, args: &[String]) -> bool {
    match bin {
        "cargo" => {
            // pula +toolchain e flags globais antes do subcomando
            let mut i = 0;
            while i < args.len() {
                let a = &args[i];
                if a.starts_with('+') {
                    i += 1;
                    continue;
                }
                if a == "--manifest-path" || a == "--config" || a == "-C" || a == "--color" {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            let sub = args.get(i).map(|s| s.to_ascii_lowercase());
            let sub2 = args.get(i + 1).map(|s| s.to_ascii_lowercase());
            match sub.as_deref() {
                Some("build" | "b" | "test" | "t" | "check" | "c" | "clippy") => true,
                Some("tauri") => matches!(sub2.as_deref(), Some("build")),
                _ => false,
            }
        }
        "bun" => {
            let mut pos = args.iter().filter(|a| !a.starts_with('-')).map(|a| a.to_ascii_lowercase());
            match (pos.next().as_deref(), pos.next().as_deref(), pos.next().as_deref()) {
                (Some("test" | "build"), _, _) => true,
                (Some("run"), Some("build" | "test"), _) => true,
                (Some("x"), Some("vite"), Some("build")) => true,
                _ => false,
            }
        }
        "bunx" | "npx" => {
            let mut pos = args.iter().filter(|a| !a.starts_with('-')).map(|a| a.to_ascii_lowercase());
            matches!((pos.next().as_deref(), pos.next().as_deref()), (Some("vite"), Some("build")))
        }
        "npm" => {
            let mut pos = args.iter().filter(|a| !a.starts_with('-')).map(|a| a.to_ascii_lowercase());
            match (pos.next().as_deref(), pos.next().as_deref()) {
                (Some("test" | "t"), _) => true,
                (Some("run" | "run-script"), Some("build" | "test")) => true,
                _ => false,
            }
        }
        "pnpm" | "yarn" => {
            let mut pos = args.iter().filter(|a| !a.starts_with('-')).map(|a| a.to_ascii_lowercase());
            match (pos.next().as_deref(), pos.next().as_deref()) {
                (Some("build" | "test"), _) => true,
                (Some("run"), Some("build" | "test")) => true,
                _ => false,
            }
        }
        "vite" => args
            .iter()
            .find(|a| !a.starts_with('-'))
            .is_some_and(|a| a.eq_ignore_ascii_case("build")),
        "pytest" => true,
        "python" | "python3" | "py" => {
            args.windows(2)
                .any(|w| w[0] == "-m" && w[1].eq_ignore_ascii_case("pytest"))
        }
        "uv" => {
            let mut pos = args.iter().filter(|a| !a.starts_with('-')).map(|a| a.to_ascii_lowercase());
            matches!((pos.next().as_deref(), pos.next().as_deref()), (Some("run"), Some("pytest")))
        }
        "go" => args
            .iter()
            .find(|a| !a.starts_with('-'))
            .is_some_and(|a| matches!(a.to_ascii_lowercase().as_str(), "test" | "build")),
        "dotnet" => args
            .iter()
            .find(|a| !a.starts_with('-'))
            .is_some_and(|a| matches!(a.to_ascii_lowercase().as_str(), "build" | "test")),
        "mvn" | "mvnw" => {
            !args.iter().any(|a| matches!(a.as_str(), "-v" | "--version" | "-h" | "--help"))
                && args.iter().any(|a| !a.starts_with('-'))
        }
        "gradle" | "gradlew" => {
            !args.iter().any(|a| matches!(a.as_str(), "-v" | "--version" | "-h" | "--help"))
                && args.iter().any(|a| !a.starts_with('-') && !matches!(a.to_ascii_lowercase().as_str(), "tasks" | "projects"))
        }
        _ => false,
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn permitido(cmd: &str) {
        assert_eq!(classificar_comando(cmd), Decisao::Permitir, "deveria permitir: {cmd}");
    }

    fn bloqueado(cmd: &str, esperado: &str) {
        match classificar_comando(cmd) {
            Decisao::Bloquear(m) => assert!(m.contains(esperado), "motivo inesperado para `{cmd}`: {m}"),
            outra => panic!("deveria bloquear: {cmd} ({outra:?})"),
        }
    }

    #[test]
    fn sempre_libera_git_gh_rapidos_e_leituras() {
        for cmd in [
            "git status --short",
            "git diff HEAD~1",
            "git log -n 10 --oneline",
            "git commit -m \"fix cargo test and sleep 60\"",
            "git commit -m 'gh run watch && bun run build'",
            "git push origin master",
            "git tag v0.9.0",
            "git fetch --all && git pull --ff-only",
            "git branch -a",
            "git worktree list",
            "git add -A && git show --stat",
            "git rev-parse HEAD",
            "gh run list --limit 5",
            "gh run view 123456 --repo dunebuddy/atelier",
            "gh issue list -R dunebuddy/atelier",
            "gh issue create -t \"bug\"",
            "gh pr view 42",
            "gh pr list",
            "gh pr status",
            "gh release list",
            "gh api repos/dunebuddy/atelier/actions/runs/123",
            "ls -la",
            "cat core/src/bancada.rs | head -n 20",
            "rg -n \"cargo test\" core/src",
            "grep -rn \"bun test\" src/",
            "find . -maxdepth 2",
            "wc -l core/src/hooks.rs",
            "stat Cargo.toml",
            "sqlite3 ~/atelier/bancadas/principal/atelier.db \"SELECT count(*) FROM itens\"",
            "curl -s http://127.0.0.1:7477/api/preferencias",
            "node scripts/conferir-nomes.mjs",
            "echo \"cargo build && sleep 30\"",
        ] {
            permitido(cmd);
        }
    }

    #[test]
    fn gh_w_e_web_nao_e_watch() {
        // no `gh` oficial `-w` é `--web`
        permitido("gh run view 123 -w");
        permitido("gh pr checks 12 -w");
        bloqueado("gh run view 123 --watch", "esperando");
        bloqueado("gh pr checks 12 --watch", "esperando");
    }

    #[test]
    fn corpo_de_heredoc_e_texto_nao_comando() {
        permitido("gh issue create --title \"x\" --body-file - <<'EOF'\ncargo test\nEOF");
        permitido("cat <<-EOF\ngit status\nsleep 30\nEOF");
        permitido("cat <<-EOF\n\tsleep 30\n\tEOF");
        permitido("cat <<\"FIM\" > /tmp/x.md\ncargo build\nFIM\n");
        permitido("git commit -F - <<'EOF'\nbun run build\ngh run watch 1\nEOF");
        // here-string não é heredoc: o comando em si continua sendo visto
        bloqueado("cat <<< oi; cargo test", "despachar");
        // o que vem depois do heredoc continua valendo
        bloqueado("cat <<'EOF'\noi\nEOF\ncargo test", "despachar");
        bloqueado("cat <<'EOF' && cargo test\noi\nEOF", "despachar");
        // delimitador que não fecha: o resto é corpo
        permitido("cat <<EOF\ncargo test");
        // `<<` dentro de aspas não abre heredoc
        bloqueado("echo \"<<EOF\"; cargo test", "despachar");
    }

    #[test]
    fn bloqueia_comandos_demorados_com_orientacao_certa() {
        bloqueado("gh run watch 123456", "esperando");
        bloqueado("gh run watch --exit-status", "esperando");
        bloqueado("gh pr checks 42 --watch", "esperando");
        bloqueado("gh pr checks 12 --watch", "esperando");
        bloqueado("gh run view 123 --watch", "esperando");

        bloqueado("sleep 15", "esperando");
        bloqueado("sleep 30", "esperando");
        bloqueado("sleep 2m", "esperando");
        bloqueado("Start-Sleep 30", "esperando");
        bloqueado("Start-Sleep -Seconds 20", "esperando");
        bloqueado("Start-Sleep -Milliseconds 20000", "esperando");
        bloqueado("while true; do gh run list; sleep 5; done", "esperando");
        bloqueado("while ($true) { gh run list; Start-Sleep 5 }", "esperando");

        bloqueado("cargo test -p atelier-core", "despachar");
        bloqueado("CARGO_TARGET_DIR=/cache cargo build --release", "despachar");
        bloqueado("cargo check --workspace", "despachar");
        bloqueado("cargo clippy --all-targets", "despachar");
        bloqueado("cargo tauri build", "despachar");
        bloqueado("bun run build", "despachar");
        bloqueado("bun test", "despachar");
        bloqueado("npm run build", "despachar");
        bloqueado("pnpm build", "despachar");
        bloqueado("yarn build", "despachar");
        bloqueado("vite build", "despachar");
        bloqueado("pytest tests/", "despachar");
        bloqueado("python3 -m pytest", "despachar");
        bloqueado("go test ./...", "despachar");
        bloqueado("dotnet build", "despachar");
        bloqueado("dotnet test", "despachar");
        bloqueado("mvn test", "despachar");
        bloqueado("./gradlew build", "despachar");
        bloqueado("git status && cargo test -p atelier-core", "despachar");
        bloqueado("bash -c \"cargo test\"", "despachar");
    }

    #[test]
    fn sleep_curto_e_escape_hatches_sao_liberados() {
        permitido("sleep 3");
        permitido("sleep 14");
        permitido("sleep 0.5");
        permitido("Start-Sleep 5");
        permitido("Start-Sleep -s 10");
        permitido("Start-Sleep -Milliseconds 1500");

        // escape hatches no comando
        permitido("cargo test -p atelier-core # atelier:ok");
        permitido("gh run watch 123 # atelier:ok");
        permitido("sleep 60 # atelier:ok");
        permitido("ATELIER_PERMITIR_BLOQUEIO=1 cargo build");
        assert_eq!(
            avaliar_payload(&json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test # atelier:ok" } })),
            Decisao::Permitir
        );

        // run_in_background: true (Claude) e IsDaemon: true (Antigravity)
        assert_eq!(
            avaliar_payload(&json!({
                "tool_name": "Bash",
                "tool_input": { "command": "cargo test", "run_in_background": true }
            })),
            Decisao::Permitir
        );
        assert_eq!(
            avaliar_payload(&json!({
                "toolCall": {
                    "name": "run_command",
                    "args": { "CommandLine": "cargo test", "IsDaemon": true }
                }
            })),
            Decisao::Permitir
        );
    }

    #[test]
    fn claude_bloqueia_so_os_nomes_exatos_de_subagente() {
        for nome in ["Agent", "Task", "aGeNt", "tAsK"] {
            assert_eq!(
                avaliar_payload(&json!({ "tool_name": nome })),
                Decisao::Bloquear(MOTIVO_SUBAGENTE),
                "{nome}"
            );
        }
        for nome in ["TaskCreate", "TaskUpdate", "TaskList", "TaskGet", "TodoWrite", "Read", "Grep"] {
            assert_eq!(avaliar_payload(&json!({ "tool_name": nome })), Decisao::Permitir, "{nome}");
        }
    }

    #[test]
    fn antigravity_bloqueia_so_os_nomes_exatos_de_subagente() {
        for nome in ["invoke_subagent", "run_workflow", "swarm", "INVOKE_SUBAGENT", "Run_Workflow", "SWARM"] {
            assert_eq!(
                avaliar_payload(&json!({ "toolCall": { "name": nome } })),
                Decisao::Bloquear(MOTIVO_SUBAGENTE),
                "{nome}"
            );
        }
        for nome in ["edit_file", "write_file", "read_file", "view_file", "swarm_status"] {
            assert_eq!(avaliar_payload(&json!({ "toolCall": { "name": nome } })), Decisao::Permitir, "{nome}");
        }
    }

    #[test]
    fn motivos_nao_expoem_os_escapes() {
        for motivo in [MOTIVO_CI, MOTIVO_ESPERA, MOTIVO_BUILD, MOTIVO_SUBAGENTE] {
            assert!(!tem_escape_hatch(motivo), "{motivo}");
        }
    }

    #[test]
    fn filha_passa_sem_consultar_nem_avaliar_o_payload() {
        assert_eq!(
            avaliar_se_principal(Some("1"), || panic!("uma conversa filha não avalia a guarda")),
            Decisao::Permitir
        );
        assert_eq!(
            avaliar_se_principal(None, || avaliar_payload(&json!({ "tool_name": "Agent" }))),
            Decisao::Bloquear(MOTIVO_SUBAGENTE)
        );
    }

    #[test]
    fn suporta_payloads_claude_powershell_e_antigravity_e_formata_protocolo() {
        // Claude PowerShell bloqueado
        let d_ps = avaliar_payload(&json!({
            "tool_name": "PowerShell",
            "tool_input": { "command": "Start-Sleep -Seconds 30" }
        }));
        assert!(matches!(d_ps, Decisao::Bloquear(_)));
        let out_claude: Value = serde_json::from_str(&formatar_saida(AgenteHook::Claude, &d_ps).unwrap()).unwrap();
        assert_eq!(out_claude["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(out_claude["hookSpecificOutput"]["permissionDecisionReason"], MOTIVO_ESPERA);

        // Antigravity run_command bloqueado
        let d_agy = avaliar_payload(&json!({
            "toolCall": {
                "id": "t1",
                "name": "run_command",
                "args": { "CommandLine": "cargo test -p atelier-core" }
            }
        }));
        assert!(matches!(d_agy, Decisao::Bloquear(_)));
        let out_agy: Value = serde_json::from_str(&formatar_saida(AgenteHook::Antigravity, &d_agy).unwrap()).unwrap();
        assert_eq!(out_agy["decision"], "deny");
        assert_eq!(out_agy["reason"], MOTIVO_BUILD);

        // Antigravity allow emite protojson válido
        let allow_agy: Value =
            serde_json::from_str(&formatar_saida(AgenteHook::Antigravity, &Decisao::Permitir).unwrap()).unwrap();
        assert_eq!(allow_agy["decision"], "allow");
        assert_eq!(formatar_saida(AgenteHook::Claude, &Decisao::Permitir), None);

        // Leituras passam mesmo quando o caminho contém um comando bloqueado.
        assert_eq!(
            avaliar_payload(&json!({
                "tool_name": "Read",
                "tool_input": { "file_path": "/tmp/cargo test" }
            })),
            Decisao::Permitir
        );
    }

    // ----- Fase 3: aviso suave de edição (Claude) e nudge intra-turno (Antigravity) -----

    #[test]
    fn edicao_direta_no_claude_avisa_sem_bloquear() {
        for nome in ["Edit", "Write", "MultiEdit", "NotebookEdit", "edit", "WRITE"] {
            let d = avaliar_payload(&json!({ "tool_name": nome, "tool_input": { "file_path": "/tmp/a.rs" } }));
            assert_eq!(d, Decisao::Avisar(AVISO_EDICAO), "{nome}");
            let saida = formatar_saida(AgenteHook::Claude, &d).expect("o Claude recebe o contexto");
            let v: Value = serde_json::from_str(&saida).unwrap();
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
            assert_eq!(v["hookSpecificOutput"]["additionalContext"], AVISO_EDICAO);
            assert!(v["hookSpecificOutput"].get("permissionDecision").is_none(), "{nome}: a permissão normal fica intacta");
            assert!(v["hookSpecificOutput"].get("permissionDecisionReason").is_none());
            assert!(!saida.contains("deny"), "{saida}");
        }
        assert!(AVISO_EDICAO.starts_with("[Orquestrar]") && AVISO_EDICAO.contains("`despachar`") && AVISO_EDICAO.contains("conflito de merge"));
        // leitura e ferramentas parecidas seguem livres
        for nome in ["Read", "Grep", "Glob", "EditorConfig", "WriteNote"] {
            assert_eq!(avaliar_payload(&json!({ "tool_name": nome })), Decisao::Permitir, "{nome}");
        }
        // o Antigravity não aceita contexto no PreToolUse: libera (o empurrão dele vai pelo PreInvocation)
        let agy: Value = serde_json::from_str(&formatar_saida(AgenteHook::Antigravity, &Decisao::Avisar(AVISO_EDICAO)).unwrap()).unwrap();
        assert_eq!(agy, json!({ "decision": "allow" }));
        // subagente e shell continuam como antes
        assert_eq!(avaliar_payload(&json!({ "tool_name": "Agent" })), Decisao::Bloquear(MOTIVO_SUBAGENTE));
    }

    fn estado_direto(turno_id: u64) -> EstadoOrquestrando {
        EstadoOrquestrando {
            orquestrando: true, guarda: true, turno_id, executando_direto: true, chamadas_diretas: 4, segundos_direto: 22, edicao_direta: false,
        }
    }

    fn pasta_temporaria(nome: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("atelier-teste-guarda-{nome}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn pre_invocation_so_olha_a_partir_da_terceira_rodada() {
        assert_eq!(rodada_do_pre_invocation(br#"{"invocationNum":0}"#), Some(0));
        assert_eq!(rodada_do_pre_invocation(br#"{"invocationNum":2,"outra":"x"}"#), Some(2));
        assert_eq!(rodada_do_pre_invocation(br#"{"invocationNum":3}"#), Some(3));
        for ruim in [&b""[..], b"nao e json", b"{}", br#"{"invocationNum":"3"}"#, br#"{"invocationNum":-1}"#] {
            assert_eq!(rodada_do_pre_invocation(ruim), None, "{}", String::from_utf8_lossy(ruim));
        }
        // entrada acima de 256 KB: fail-open
        let grande = format!(r#"{{"invocationNum":9,"lixo":"{}"}}"#, "x".repeat(300 * 1024));
        assert_eq!(rodada_do_pre_invocation(grande.as_bytes()), None);
        // rodadas 0, 1 e 2 e entradas ruins devolvem `{}` sem rede, em qualquer ambiente
        for entrada in [&br#"{"invocationNum":0}"#[..], br#"{"invocationNum":1}"#, br#"{"invocationNum":2}"#, b"lixo", b""] {
            assert_eq!(avaliar_pre_invocation_no_ambiente(entrada), "{}");
        }
    }

    #[test]
    fn nudge_so_com_execucao_direta_e_uma_vez_por_turno() {
        let dir = pasta_temporaria("nudge");
        let arquivo = dir.join("atelier-nudge-77.txt");
        // sem execução direta, fora do modo, com a guarda desligada ou sem turno: `{}` e nada gravado
        let mut quieto = estado_direto(5);
        quieto.executando_direto = false;
        let mut fora = estado_direto(5);
        fora.orquestrando = false;
        let mut sem_guarda = estado_direto(5);
        sem_guarda.guarda = false;
        for e in [quieto, fora, sem_guarda, estado_direto(0)] {
            assert_eq!(decidir_nudge(&e, 77, &dir), "{}", "{e:?}");
        }
        assert!(!arquivo.exists());

        // a primeira vez no turno 5: injeta a mensagem e lembra o turno
        let v: Value = serde_json::from_str(&decidir_nudge(&estado_direto(5), 77, &dir)).unwrap();
        assert_eq!(v["injectSteps"][0]["systemMessage"]["systemMessage"], NUDGE_INTRA_TURNO);
        assert_eq!(v["injectSteps"].as_array().unwrap().len(), 1);
        assert!(NUDGE_INTRA_TURNO.starts_with("[Orquestrar] Você já acumulou ações diretas neste turno sem despachar."));
        assert_eq!(std::fs::read_to_string(&arquivo).unwrap(), "5");

        // a segunda, no mesmo turno: `{}`
        assert_eq!(decidir_nudge(&estado_direto(5), 77, &dir), "{}");
        // turno novo: avisa de novo; outra conversa tem o próprio arquivo
        assert!(decidir_nudge(&estado_direto(6), 77, &dir).contains("injectSteps"));
        assert_eq!(std::fs::read_to_string(&arquivo).unwrap(), "6");
        assert!(decidir_nudge(&estado_direto(6), 78, &dir).contains("injectSteps"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nudge_nao_repete_quando_nao_consegue_lembrar() {
        // a pasta não existe: não dá para gravar o turno, então não avisa (repetiria a cada rodada)
        let sumiu = std::env::temp_dir().join(format!("atelier-teste-guarda-sumiu-{}", std::process::id())).join("x");
        assert_eq!(decidir_nudge(&estado_direto(9), 1, &sumiu), "{}");
    }

    #[test]
    fn consulta_traz_o_estado_novo_e_aceita_o_app_antigo() {
        fn servir(corpo: &'static str) -> u16 {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let porta = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                if let Ok((mut c, _)) = l.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = std::io::Read::read(&mut c, &mut buf);
                    let r = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}", corpo.len());
                    let _ = c.write_all(r.as_bytes());
                }
            });
            porta
        }
        let nova = servir(r#"{"orquestrando":true,"guarda":true,"turno_id":12,"executando_direto":true,"chamadas_diretas":4,"segundos_direto":22,"edicao_direta":false}"#);
        assert_eq!(
            consultar_orquestrando(nova, 3, None),
            Ok(EstadoOrquestrando { orquestrando: true, guarda: true, turno_id: 12, executando_direto: true, chamadas_diretas: 4, segundos_direto: 22, edicao_direta: false })
        );
        // app antigo (só os dois campos): sem execução direta, o nudge não acontece
        let antiga = servir(r#"{"orquestrando":true,"guarda":true}"#);
        let e = consultar_orquestrando(antiga, 3, None).unwrap();
        assert!(e.orquestrando && e.guarda && !e.executando_direto && e.turno_id == 0);
        // nada escutando: erro (o hook devolve `{}`)
        let morta = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(consultar_orquestrando(morta, 3, None).is_err());
    }
}
