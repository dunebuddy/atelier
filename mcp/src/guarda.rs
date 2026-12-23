//! Guarda leve contra comandos bloqueantes no modo Orquestrar (`atelier-mcp hook pre-tool <agente>`).
//!
//! Princípio: manter o orquestrador responsivo para o Paulo falar com ele a qualquer momento,
//! sem engessar leituras rápidas nem git.
//! - Fora do atelier (`ATELIER_CONVERSA` ausente) ou em workers (`ATELIER_FILHA=1`): allow imediato (0 ms, sem rede).
//! - Qualquer falha/timeout na consulta ao app: fail-open (allow).
//! - Escape hatches: `run_in_background: true`, `IsDaemon: true`, `# atelier:ok`, `ATELIER_PERMITIR_BLOQUEIO=1`.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const MOTIVO_CI: &str = "Este comando trava o turno esperando o CI. Registre com `esperando` passando o link do run do GitHub Actions — o atelier vigia automaticamente em segundo plano e acorda você quando terminar (ou adicione `# atelier:ok` se precisar rodar agora).";
const MOTIVO_ESPERA: &str = "Não bloqueie o turno esperando com sleep/loop — mantenha o orquestrador livre para o Paulo falar com você. Encerre o turno ou use `esperando` (ou adicione `# atelier:ok` se for pontual).";
const MOTIVO_BUILD: &str = "Build ou teste pesado trava o turno do orquestrador. Delegue a um worker com `despachar` para continuar responsivo ao Paulo (ou adicione `# atelier:ok` se for pontual e rápido).";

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
    // 0 ms, sem rede: fora do atelier ou em conversa filha (worker) nunca bloqueia
    if std::env::var("ATELIER_FILHA").ok().as_deref() == Some("1") {
        return Decisao::Permitir;
    }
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
    let Ok((orquestrando, guarda)) = consultar_orquestrando(porta, conversa_id, workspace.as_deref()) else {
        return Decisao::Permitir;
    };
    if !orquestrando || !guarda {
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
fn consultar_orquestrando(porta: u16, conversa_id: i64, workspace: Option<&str>) -> Result<(bool, bool), ()> {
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
    let orq = v["orquestrando"].as_bool().unwrap_or(false);
    let guarda = v["guarda"].as_bool().unwrap_or(true);
    Ok((orq, guarda))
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
        (AgenteHook::Antigravity, Decisao::Permitir) => Some(r#"{"decision":"allow"}"#.to_string()),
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
            Decisao::Permitir => {}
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
            Decisao::Permitir => panic!("deveria bloquear: {cmd}"),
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
    fn suporta_payloads_claude_powershell_e_antigravity_e_formata_protocolo() {
        // Claude PowerShell bloqueado
        let d_ps = avaliar_payload(&json!({
            "tool_name": "PowerShell",
            "tool_input": { "command": "Start-Sleep -Seconds 30" }
        }));
        assert!(matches!(d_ps, Decisao::Bloquear(_)));
        let out_claude: Value = serde_json::from_str(&formatar_saida(AgenteHook::Claude, &d_ps).unwrap()).unwrap();
        assert_eq!(out_claude["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(out_claude["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("esperando"));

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
        assert!(out_agy["reason"].as_str().unwrap().contains("despachar"));

        // Antigravity allow emite protojson válido
        let allow_agy: Value =
            serde_json::from_str(&formatar_saida(AgenteHook::Antigravity, &Decisao::Permitir).unwrap()).unwrap();
        assert_eq!(allow_agy["decision"], "allow");
        assert_eq!(formatar_saida(AgenteHook::Claude, &Decisao::Permitir), None);

        // Ferramenta que não é shell sempre liberada
        assert_eq!(
            avaliar_payload(&json!({
                "tool_name": "Read",
                "tool_input": { "file_path": "/tmp/cargo test" }
            })),
            Decisao::Permitir
        );
    }
}
