//! A lista de MCP de cada agente, lida da saída do comando dele. Nada aqui abre arquivo de credencial.

use super::{comandos, memoria, Entrar, Estado, Servidor};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// Os MCP do agente, com o estado.
pub async fn listar(agente: &str, cwd: &Path) -> Result<Vec<Servidor>, String> {
    let args = comandos::listar(agente).ok_or("não sei listar os MCP deste agente")?;
    let (ok, saida, erros) = comandos::rodar(agente, args, cwd, Duration::from_secs(90)).await?;
    if !ok {
        let fim: Vec<&str> = erros.lines().chain(saida.lines()).filter(|l| !l.trim().is_empty()).collect();
        return Err(format!("o comando de listar falhou: {}", sem_enderecos(&sem_ansi(&fim[fim.len().saturating_sub(3)..].join(" ")))));
    }
    let mut l = match agente {
        "claude" => claude(&saida),
        "codex" => codex(&saida)?,
        "opencode" => opencode(&saida),
        // o Gemini escreve a lista na saída de erro
        "gemini" => gemini(&format!("{saida}\n{erros}")),
        "antigravity" => antigravity(&saida),
        _ => vec![],
    };
    for s in &mut l {
        lembrar(agente, s);
    }
    Ok(l)
}

/// O estado de um servidor agora. None: o agente não o lista, ou não deu para perguntar.
pub async fn conferir(agente: &str, nome: &str, cwd: &Path) -> Option<Estado> {
    listar(agente, cwd).await.ok()?.into_iter().find(|s| s.nome == nome).map(|s| s.estado)
}

/// Conectado fica anotado; precisando entrar quem já esteve conectado, o login venceu.
fn lembrar(agente: &str, s: &mut Servidor) {
    if s.dominio.is_none() {
        return;
    }
    match s.estado {
        Estado::Conectado => memoria::visto(agente, &s.nome),
        Estado::Precisa => {
            if let Some(desde) = memoria::quando(agente, &s.nome) {
                s.estado = Estado::Venceu;
                s.desde = Some(desde);
            }
        }
        _ => {}
    }
}

fn novo(nome: &str, alvo: &str, estado: Estado, entrar: Option<Entrar>) -> Servidor {
    Servidor { nome: nome.to_string(), dominio: dominio(alvo), estado, detalhe: None, desde: None, entrar }
}

/// `host[:porta]` de um endereço http; None se não for um endereço (um comando local).
pub(super) fn dominio(alvo: &str) -> Option<String> {
    let r = alvo.trim().strip_prefix("https://").or_else(|| alvo.trim().strip_prefix("http://"))?;
    let h = r.split(['/', '?', '#', ' ']).next()?;
    let h = h.rsplit_once('@').map_or(h, |x| x.1);
    (!h.is_empty()).then(|| h.to_string())
}

pub(super) fn sem_ansi(t: &str) -> String {
    let mut r = String::with_capacity(t.len());
    let mut c = t.chars().peekable();
    while let Some(x) = c.next() {
        if x != '\u{1b}' {
            if x != '\r' && x != '\u{7}' {
                r.push(x);
            }
            continue;
        }
        match c.next() {
            // CSI: termina numa letra
            Some('[') => { while c.next().is_some_and(|y| !('\u{40}'..='\u{7e}').contains(&y)) {} }
            // OSC (os links clicáveis): termina em BEL ou ESC \
            Some(']') => {
                while let Some(y) = c.next() {
                    if y == '\u{7}' || (y == '\u{1b}' && c.next() == Some('\\')) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    r
}

/// Tira os endereços de um texto de erro: eles podem levar código ou token.
pub(super) fn sem_enderecos(t: &str) -> String {
    t.split_whitespace().map(|p| if p.contains("://") { "<endereço>" } else { p }).collect::<Vec<_>>().join(" ")
}

/// `nome: alvo (HTTP) - ✔ Connected`
fn claude(saida: &str) -> Vec<Servidor> {
    sem_ansi(saida)
        .lines()
        .filter_map(|l| {
            let (nome, resto) = l.trim().split_once(": ")?;
            let (alvo, situacao) = resto.rsplit_once(" - ")?;
            let s = situacao.to_lowercase();
            let (estado, detalhe) = if s.contains("needs authentication") {
                (Estado::Precisa, None)
            } else if s.contains("connected") && !s.contains("failed") {
                (Estado::Conectado, None)
            } else if s.contains("failed") {
                (Estado::Falhou, None)
            } else if s.contains("pending approval") {
                (Estado::NaoSei, Some("Esperando você aprovar no Claude Code."))
            } else {
                (Estado::NaoSei, None)
            };
            let mut x = novo(nome, alvo, estado, (estado == Estado::Precisa).then_some(Entrar::App));
            x.detalhe = detalhe.map(String::from);
            Some(x)
        })
        .collect()
}

fn codex(saida: &str) -> Result<Vec<Servidor>, String> {
    let json = saida.find('[').map(|i| &saida[i..]).unwrap_or("");
    let l: Vec<Value> = serde_json::from_str(json).map_err(|_| "não entendi a lista do Codex".to_string())?;
    Ok(l.iter()
        .filter_map(|v| {
            let nome = v["name"].as_str()?;
            let http = v["transport"]["url"].as_str().unwrap_or("");
            let (estado, detalhe) = match v["auth_status"].as_str() {
                _ if v["enabled"] == false => (Estado::Desligado, None),
                Some("not_logged_in") => (Estado::Precisa, None),
                Some("o_auth" | "oauth") => (Estado::Conectado, None),
                Some("bearer_token") => (Estado::NaoSei, Some("Usa um token fixo, posto na configuração do Codex.")),
                Some("unsupported") => (Estado::SemLogin, None),
                _ => (Estado::NaoSei, None),
            };
            let mut x = novo(nome, http, estado, (estado == Estado::Precisa).then_some(Entrar::App));
            x.detalhe = detalhe.map(String::from);
            Some(x)
        })
        .collect())
}

/// `●  ✓ nome connected` e, nas linhas de baixo, o erro (se houver) e o endereço ou comando.
fn opencode(saida: &str) -> Vec<Servidor> {
    const SITUACOES: [(&str, Estado); 6] = [
        ("needs authentication", Estado::Precisa),
        ("needs client registration", Estado::Falhou),
        ("not initialized", Estado::NaoSei),
        ("disabled", Estado::Desligado),
        ("connected", Estado::Conectado),
        ("failed", Estado::Falhou),
    ];
    let mut l: Vec<Servidor> = vec![];
    for linha in sem_ansi(saida).lines() {
        let t = linha.trim_start_matches(['│', '●', '┌', '└', '◇', '▲', '■', ' ']).trim();
        if let Some(r) = t.strip_prefix(['✓', '⚠', '✗', '○']) {
            let r = r.trim().trim_end_matches(" (OAuth)");
            let Some((nome, estado)) = SITUACOES.iter().find_map(|(s, e)| r.strip_suffix(s).map(|n| (n.trim(), *e))) else { continue };
            let mut x = novo(nome, "", estado, (estado == Estado::Precisa).then_some(Entrar::App));
            if r.ends_with("needs client registration") {
                x.detalhe = Some("O servidor não aceita registro automático: falta um clientId na configuração do OpenCode.".into());
            }
            l.push(x);
        } else if let Some(x) = l.last_mut() {
            if x.dominio.is_none() {
                x.dominio = dominio(t);
            }
        }
    }
    l
}

/// `✓ nome: alvo (http) - Connected`
fn gemini(saida: &str) -> Vec<Servidor> {
    sem_ansi(saida)
        .lines()
        .filter_map(|l| {
            let r = l.trim().strip_prefix(['✓', '✗', '…'])?.trim();
            let (nome, resto) = r.split_once(": ")?;
            let (alvo, situacao) = resto.rsplit_once(" - ")?;
            let estado = match situacao.trim() {
                "Connected" => Estado::Conectado,
                "Disabled" => Estado::Desligado,
                // "Disconnected" não diz se falta o login ou se o servidor está fora
                _ => Estado::NaoSei,
            };
            let entra = (estado == Estado::NaoSei && dominio(alvo).is_some()).then_some(Entrar::Terminal);
            Some(novo(nome.split(" (from ").next().unwrap_or(nome), alvo, estado, entra))
        })
        .collect()
}

/// A tabela `NAME TYPE STATUS COMMAND/URL`: só diz se está ligado, não se entrou.
fn antigravity(saida: &str) -> Vec<Servidor> {
    sem_ansi(saida)
        .lines()
        .skip_while(|l| !l.starts_with("NAME"))
        .skip(1)
        .filter_map(|l| {
            let mut p = l.split_whitespace();
            let (nome, tipo, situacao) = (p.next()?, p.next()?, p.next()?);
            let alvo = p.next().unwrap_or("");
            let estado = if situacao == "disabled" { Estado::Desligado } else if tipo == "stdio" { Estado::SemLogin } else { Estado::NaoSei };
            Some(novo(nome, alvo, estado, (estado == Estado::NaoSei).then_some(Entrar::Terminal)))
        })
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    fn resumo(l: &[Servidor]) -> Vec<(&str, Option<&str>, Estado, Option<Entrar>)> {
        l.iter().map(|s| (s.nome.as_str(), s.dominio.as_deref(), s.estado, s.entrar)).collect()
    }

    #[test]
    fn lista_do_claude() {
        let s = "Checking MCP server health…\n\n\
                 exemplo: https://mcp.exemplo.com/mcp?chave=abc (HTTP) - ! Needs authentication\n\
                 plugin:um:dois: https://b.exemplo.com/sse (SSE) - ✔ Connected\n\
                 local: npx servidor --token abc - ✘ Failed to connect\n\
                 novo: npx outro - ⏸ Pending approval (run `claude` to approve)\n";
        let l = claude(s);
        assert_eq!(resumo(&l), [
            ("exemplo", Some("mcp.exemplo.com"), Estado::Precisa, Some(Entrar::App)),
            ("plugin:um:dois", Some("b.exemplo.com"), Estado::Conectado, None),
            ("local", None, Estado::Falhou, None),
            ("novo", None, Estado::NaoSei, None),
        ]);
        // nada de argumento de comando nem de parâmetro de endereço na tela
        assert!(!serde_json::to_string(&l).unwrap().contains("abc"));
        assert!(claude("No MCP servers configured. Use `claude mcp add` to add a server.").is_empty());
    }

    #[test]
    fn lista_do_codex() {
        let s = r#"WARNING: aviso
        [ {"name":"a","enabled":true,"transport":{"type":"streamable_http","url":"http://127.0.0.1:1/mcp"},"auth_status":"not_logged_in"},
          {"name":"b","enabled":true,"transport":{"type":"streamable_http","url":"https://b.exemplo.com"},"auth_status":"o_auth"},
          {"name":"c","enabled":true,"transport":{"type":"stdio","command":"echo","args":["segredo"]},"auth_status":"unsupported"},
          {"name":"d","enabled":false,"transport":{"type":"stdio","command":"echo"},"auth_status":"unsupported"} ]"#;
        assert_eq!(resumo(&codex(s).unwrap()), [
            ("a", Some("127.0.0.1:1"), Estado::Precisa, Some(Entrar::App)),
            ("b", Some("b.exemplo.com"), Estado::Conectado, None),
            ("c", None, Estado::SemLogin, None),
            ("d", None, Estado::Desligado, None),
        ]);
        assert!(codex("erro").is_err());
    }

    #[test]
    fn lista_do_opencode() {
        let s = "\u{1b}[0m\n┌  MCP Servers\n│\n●  ⚠ exemplo \u{1b}[90mneeds authentication\n│      \u{1b}[90mhttp://127.0.0.1:7711/mcp\n│\n\
                 ●  ✗ local \u{1b}[90mfailed\n│      MCP error -32000: Connection closed\n│      \u{1b}[90mecho oi\n│\n\
                 ●  ✓ outro \u{1b}[90mconnected (OAuth)\n│      https://o.exemplo.com\n│\n└  3 server(s)\n";
        assert_eq!(resumo(&opencode(s)), [
            ("exemplo", Some("127.0.0.1:7711"), Estado::Precisa, Some(Entrar::App)),
            ("local", None, Estado::Falhou, None),
            ("outro", Some("o.exemplo.com"), Estado::Conectado, None),
        ]);
    }

    #[test]
    fn listas_do_gemini_e_do_antigravity() {
        let g = "Configured MCP servers:\n\n✓ a: https://a.exemplo.com/mcp (http) - Connected\n✗ b (from ext): https://b.exemplo.com (sse) - Disconnected\n✗ c: npx x (stdio) - Disconnected\n";
        assert_eq!(resumo(&gemini(g)), [
            ("a", Some("a.exemplo.com"), Estado::Conectado, None),
            ("b", Some("b.exemplo.com"), Estado::NaoSei, Some(Entrar::Terminal)),
            ("c", None, Estado::NaoSei, None),
        ]);
        let a = "NAME     TYPE   STATUS    COMMAND/URL\nexemplo  http   enabled   http://127.0.0.1:7711/mcp\nlocal    stdio  disabled  echo oi\n";
        assert_eq!(resumo(&antigravity(a)), [
            ("exemplo", Some("127.0.0.1:7711"), Estado::NaoSei, Some(Entrar::Terminal)),
            ("local", None, Estado::Desligado, None),
        ]);
        assert!(antigravity("No MCP servers configured.").is_empty());
    }

    #[test]
    fn links_e_cores_somem() {
        assert_eq!(sem_ansi("\u{1b}]8;;http://a/x?y=1\u{7}http://a/x?y=1\u{1b}]8;;\u{7} \u{1b}[1mfim\u{1b}[0m\r"), "http://a/x?y=1 fim");
        assert_eq!(sem_enderecos("falhou em https://a/x?code=1 agora"), "falhou em <endereço> agora");
    }
}
