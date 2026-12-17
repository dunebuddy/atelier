//! O que rodar em cada agente para listar os MCP e entrar neles.

use crate::conversa::agentes;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// O CLI do agente, se estiver instalado.
pub fn cli(agente: &str) -> Option<PathBuf> {
    agentes::cli(agente)
}

/// Os agentes cujo comando de listar o atelier sabe ler. Os demais (Kiro, Copilot, pi) só pelo terminal.
pub fn sabe_listar(agente: &str) -> bool {
    matches!(agente, "claude" | "codex" | "opencode" | "gemini" | "antigravity")
}

pub fn listar(agente: &str) -> Option<&'static [&'static str]> {
    match agente {
        "codex" => Some(&["mcp", "list", "--json"]),
        _ if sabe_listar(agente) => Some(&["mcp", "list"]),
        _ => None,
    }
}

/// O comando de login que o atelier roda sozinho (ele abre o navegador e espera a volta).
pub fn entrar(agente: &str, nome: &str) -> Option<Vec<String>> {
    let verbo = match agente {
        "claude" | "codex" => "login",
        "opencode" => "auth",
        _ => return None,
    };
    Some(vec!["mcp".into(), verbo.into(), nome.into()])
}

/// Um nome de servidor que pode ir numa linha de comando do terminal sem surpresa.
fn nome_simples(nome: &str) -> bool {
    !nome.is_empty() && !nome.starts_with('-') && nome.len() <= 100 && nome.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
}

/// Os argumentos com que o terminal do atelier abre o agente já no login do MCP `nome`. Nome estranho: abre só o agente.
pub fn no_terminal(agente: &str, nome: &str) -> Vec<String> {
    if let Some(a) = entrar(agente, nome).filter(|_| nome_simples(nome)) {
        return a;
    }
    let l: Vec<String> = match agente {
        "gemini" if nome_simples(nome) => vec!["-i".into(), format!("/mcp auth {nome}")],
        "antigravity" => vec!["-i".into(), "/mcp".into()],
        _ => vec![],
    };
    l
}

/// Roda o CLI do agente na pasta `cwd` e devolve (deu certo, saída, erros).
pub async fn rodar(agente: &str, args: &[&str], cwd: &Path, prazo: Duration) -> Result<(bool, String, String), String> {
    let exe = cli(agente).ok_or_else(|| format!("{} não está instalado nesta máquina", agentes::nome(agente)))?;
    let mut c = tokio::process::Command::new(&exe);
    crate::sistema::ambiente_limpo_tokio(&mut c);
    if let Some(p) = agentes::path_com(&exe) {
        c.env("PATH", p);
    }
    c.args(args).current_dir(cwd).env("NO_COLOR", "1").stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    let filho = c.spawn().map_err(|e| format!("não rodei o {}: {e}", agentes::nome(agente)))?;
    let pid = filho.id();
    match tokio::time::timeout(prazo, filho.wait_with_output()).await {
        Ok(Ok(s)) => Ok((s.status.success(), String::from_utf8_lossy(&s.stdout).into_owned(), String::from_utf8_lossy(&s.stderr).into_owned())),
        Ok(Err(e)) => Err(format!("o {} falhou: {e}", agentes::nome(agente))),
        Err(_) => {
            // o que ele abriu (servidores MCP locais) não fica para trás
            if let Some(pid) = pid {
                let l = crate::sistema::descendentes(pid);
                crate::sistema::matar(&l);
            }
            Err(format!("o {} demorou demais para responder", agentes::nome(agente)))
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn login_de_cada_um() {
        assert_eq!(entrar("claude", "exemplo").unwrap(), ["mcp", "login", "exemplo"]);
        assert_eq!(entrar("codex", "exemplo").unwrap(), ["mcp", "login", "exemplo"]);
        assert_eq!(entrar("opencode", "exemplo").unwrap(), ["mcp", "auth", "exemplo"]);
        assert!(entrar("gemini", "exemplo").is_none() && entrar("antigravity", "exemplo").is_none());
    }

    #[test]
    fn no_terminal_so_vai_nome_simples() {
        assert_eq!(no_terminal("gemini", "exemplo"), ["-i", "/mcp auth exemplo"]);
        assert_eq!(no_terminal("antigravity", "exemplo"), ["-i", "/mcp"]);
        assert_eq!(no_terminal("claude", "exemplo"), ["mcp", "login", "exemplo"]);
        for ruim in ["a'; rm -rf /", "-x", "a b", "$(x)", ""] {
            assert!(no_terminal("claude", ruim).is_empty() && no_terminal("gemini", ruim).is_empty(), "{ruim}");
        }
        assert!(no_terminal("kiro", "exemplo").is_empty());
    }
}
