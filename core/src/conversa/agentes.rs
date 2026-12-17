//! Os agentes da conversa e como abrir o adaptador ACP de cada um.
//!
//! - Claude Code: `claude-agent-acp`, o executável pronto do release oficial (não precisa de Node), apontando para o
//!   `claude` já instalado (`CLAUDE_CODE_EXECUTABLE`). YOLO: modo `bypassPermissions` logo depois de abrir a sessão.
//! - Codex: `@agentclientprotocol/codex-acp` (TypeScript), rodado pelo Bun, apontando para o `codex` instalado
//!   (`CODEX_PATH`). YOLO: `INITIAL_AGENT_MODE=agent-full-access`.
//! - Antigravity: nativo, `agy acp`. YOLO: `--dangerously-skip-permissions`. As instruções do atelier vão no
//!   `_meta.antigravity.systemPrompt.append` (ele ignora o `systemPrompt` padrão; testado em 1.5.30).
//!
//! - Gemini CLI (`gemini --acp`), OpenCode (`opencode acp`), Kiro CLI (`kiro-cli acp`) e GitHub Copilot CLI
//!   (`copilot --acp --stdio`): nativos. YOLO: o modo ou a opção de permissão que cada um anuncia (ver
//!   `aplicar_yolo` em mod.rs); de todo jeito, no YOLO o atelier aprova sozinho os pedidos de licença.
//! - pi: pelo adaptador da comunidade `pi-acp` (npm, rodado pelo Bun), que chama o `pi` instalado.
//!
//! Os CLIs feitos em Node (Gemini, Copilot, pi) rodam sem o Node instalado: o atelier põe no PATH deles um `node`
//! que é o Bun (o Bun se comporta como Node quando chamado por esse nome).
//!
//! Os adaptadores baixados ficam em `<dados locais>/atelier/acp/` (Linux `~/.local/share`, Windows
//! `%LOCALAPPDATA%`), fora da pasta do app, e sobrevivem às atualizações.

use super::acp::Lancamento;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const CLAUDE_ACP_VERSAO: &str = "0.117.1";
pub const CODEX_ACP_VERSAO: &str = "2.14.1";

pub const PI_ACP_VERSAO: &str = "0.0.36";

pub const AGENTES: [(&str, &str); 8] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("antigravity", "Antigravity"),
    ("gemini", "Gemini CLI"),
    ("opencode", "OpenCode"),
    ("kiro", "Kiro"),
    ("copilot", "GitHub Copilot"),
    ("pi", "pi"),
];

/// O comando do CLI de cada agente e como instalar e entrar (para a tela dizer o que falta).
fn cli_e_ajuda(id: &str) -> (&'static str, &'static str) {
    match id {
        "claude" => ("claude", "Instale o Claude Code (comando `claude`) e faça o login nele."),
        "codex" => ("codex", "Instale o Codex (comando `codex`) e faça o login nele."),
        "antigravity" => ("agy", "Instale o Antigravity CLI (comando `agy`) e faça o login nele."),
        "gemini" => ("gemini", "Instale o Gemini CLI (`bun add -g @google/gemini-cli`) e faça o login: rode `gemini` no terminal uma vez."),
        "opencode" => ("opencode", "Instale o OpenCode (`curl -fsSL https://opencode.ai/install | bash`). Ele já vem com modelos grátis; para outros, `opencode auth login`."),
        "kiro" => ("kiro-cli", "Instale o Kiro CLI (`curl -fsSL https://cli.kiro.dev/install | bash`) e faça o login: `kiro-cli login`."),
        "copilot" => ("copilot", "Instale o GitHub Copilot CLI (`bun add -g @github/copilot`) e faça o login: `copilot login`."),
        "pi" => ("pi", "Instale o pi (`bun add -g @earendil-works/pi-coding-agent`) e configure: rode `pi` no terminal e use /login."),
        _ => ("", ""),
    }
}

/// Como entrar no agente, para quando ele recusar abrir a sessão por falta de login.
pub fn dica_login(id: &str) -> &'static str {
    match id {
        "gemini" => "Rode `gemini` no terminal uma vez e faça o login (ou configure a GEMINI_API_KEY).",
        "opencode" => "Rode `opencode auth login` no terminal.",
        "kiro" => "Rode `kiro-cli login` no terminal.",
        "copilot" => "Rode `copilot login` no terminal.",
        "pi" => "Rode `pi` no terminal e use /login (ou configure a chave de API do provedor).",
        "claude" => "Rode `claude` no terminal e faça o login.",
        "codex" => "Rode `codex login` no terminal.",
        "antigravity" => "Rode `agy` no terminal e faça o login.",
        _ => "",
    }
}

pub fn nome(id: &str) -> &'static str {
    AGENTES.iter().find(|a| a.0 == id).map(|a| a.1).unwrap_or("Agente")
}

pub fn pasta_acp() -> PathBuf {
    if let Ok(p) = std::env::var("ATELIER_ACP") {
        return p.into();
    }
    dirs::data_local_dir().unwrap_or_else(|| crate::bancada::pasta_atelier()).join("atelier").join("acp")
}

fn exe(nome: &str) -> String {
    if cfg!(windows) { format!("{nome}.exe") } else { nome.to_string() }
}

/// Acha um programa no PATH ou nos lugares de costume (o app aberto pelo menu nem sempre tem o PATH do shell).
pub fn achar(bin: &str) -> Option<PathBuf> {
    if let Some(p) = crate::agentes::onde(bin) {
        return Some(p);
    }
    let casa = dirs::home_dir()?;
    let mut lugares = vec![
        casa.join(".local/bin"), casa.join(".bun/bin"), casa.join("bin"), PathBuf::from("/usr/local/bin"),
        casa.join(".opencode/bin"), casa.join(".npm-global/bin"), casa.join(".kiro/bin"),
    ];
    if cfg!(windows) {
        if let Some(l) = dirs::data_local_dir() {
            lugares.push(l.join("Programs").join("claude"));
            lugares.push(l.join("agy").join("bin"));
        }
        lugares.push(casa.join(".bun").join("bin"));
        lugares.push(casa.join("AppData").join("Roaming").join("npm"));
    }
    let nomes: Vec<String> = if cfg!(windows) { vec![exe(bin), format!("{bin}.cmd")] } else { vec![bin.to_string()] };
    lugares.into_iter().find_map(|d| nomes.iter().map(|n| d.join(n)).find(|p| p.is_file()))
}

/// O CLI do agente, se estiver instalado.
pub fn cli(id: &str) -> Option<PathBuf> {
    let (bin, _) = cli_e_ajuda(id);
    if bin.is_empty() { None } else { achar(bin) }
}

fn adaptador_pi() -> PathBuf {
    pasta_acp().join("pi").join("node_modules").join("pi-acp").join("dist").join("index.js")
}

/// Uma pasta com um `node` que é o Bun, para os CLIs feitos em Node rodarem sem o Node instalado (Linux e Mac;
/// no Windows quem instala pelo npm já tem o Node). None: não precisa (já há Node) ou não dá (sem Bun).
fn pasta_node() -> Option<PathBuf> {
    if cfg!(windows) || achar("node").is_some() {
        return None;
    }
    let bun = achar("bun")?;
    let d = pasta_acp().join("bin");
    let n = d.join("node");
    if !n.exists() {
        std::fs::create_dir_all(&d).ok()?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&bun, &n).ok()?;
    }
    Some(d)
}

fn adaptador_claude() -> PathBuf {
    pasta_acp().join("claude").join(exe("claude-agent-acp"))
}

fn adaptador_codex() -> PathBuf {
    pasta_acp().join("codex").join("node_modules").join("@agentclientprotocol").join("codex-acp").join("dist").join("index.js")
}

fn extrair_versao(saida: &str) -> Option<String> {
    let linha = saida.lines().map(str::trim).find(|l| !l.is_empty())?;
    let tok = linha
        .split_whitespace()
        .map(|t| t.trim_start_matches('v'))
        .find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| linha.trim_start_matches('v'));
    (!tok.is_empty()).then(|| tok.to_string())
}

fn versao_do_executavel(bin: &Path) -> Option<String> {
    if !bin.is_file() {
        return None;
    }
    let mut c = std::process::Command::new(bin);
    c.arg("--version");
    crate::sistema::ambiente_limpo(&mut c);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let s = c.output().ok()?;
    if !s.status.success() {
        return None;
    }
    extrair_versao(&String::from_utf8_lossy(&s.stdout))
}

fn versao_adaptador_em(pasta: &Path, id: &str) -> Option<String> {
    let pj = |p: PathBuf| {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["version"].as_str().map(|s| s.trim().to_string()))
            .filter(|v| !v.is_empty())
    };
    match id {
        "claude" => {
            let dir = pasta.join("claude");
            let arq = dir.join("VERSAO");
            if let Some(v) = std::fs::read_to_string(&arq).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
                return Some(v);
            }
            let v = versao_do_executavel(&dir.join(exe("claude-agent-acp")))?;
            let _ = std::fs::write(&arq, &v);
            Some(v)
        }
        "codex" => pj(pasta.join("codex").join("node_modules").join("@agentclientprotocol").join("codex-acp").join("package.json")),
        "pi" => pj(pasta.join("pi").join("node_modules").join("pi-acp").join("package.json")),
        _ => None,
    }
}

/// A versão do adaptador baixado (None: não há ou não foi possível ler).
fn versao_adaptador(id: &str) -> Option<String> {
    versao_adaptador_em(&pasta_acp(), id)
}

/// A versão do adaptador que esta versão do atelier usa.
fn versao_esperada(id: &str) -> Option<&'static str> {
    match id {
        "claude" => Some(CLAUDE_ACP_VERSAO),
        "codex" => Some(CODEX_ACP_VERSAO),
        "pi" => Some(PI_ACP_VERSAO),
        _ => None,
    }
}

/// Situação de cada agente para a tela: instalado (o CLI), pronto (o adaptador), e o que falta.
pub fn situacao() -> Vec<Value> {
    AGENTES
        .iter()
        .map(|(id, nome)| {
            let cli = cli(id);
            let (pronto, falta): (bool, Option<String>) = match *id {
                "claude" if cli.is_none() => (false, Some("Instale o Claude Code (comando `claude`) e faça o login nele.".into())),
                "claude" => (adaptador_claude().is_file(), (!adaptador_claude().is_file()).then(|| "Falta baixar o adaptador ACP do Claude Code (~110 MB).".into())),
                "codex" if cli.is_none() => (false, Some("Instale o Codex (comando `codex`) e faça o login nele.".into())),
                "codex" if achar("bun").is_none() => (false, Some("O adaptador do Codex roda pelo Bun: instale o Bun (bun.sh).".into())),
                "codex" => (adaptador_codex().is_file(), (!adaptador_codex().is_file()).then(|| "Falta baixar o adaptador ACP do Codex (~18 MB).".into())),
                _ if cli.is_none() => (false, Some(cli_e_ajuda(id).1.into())),
                "pi" if achar("bun").is_none() => (false, Some("O adaptador do pi roda pelo Bun: instale o Bun (bun.sh).".into())),
                "pi" => (adaptador_pi().is_file(), (!adaptador_pi().is_file()).then(|| "Falta baixar o adaptador ACP do pi (pi-acp, ~2 MB).".into())),
                _ => (true, None),
            };
            let baixa = matches!(*id, "claude" | "codex" | "pi");
            let versao = if pronto { versao_adaptador(id) } else { None };
            // baixado, mas de outra versão (ou de antes de o atelier anotar a versão): dá para atualizar
            let desatualizado = pronto && baixa && versao.as_deref() != versao_esperada(id);
            let pode = cli.is_some() && baixa && !(*id != "claude" && achar("bun").is_none());
            json!({ "id": id, "nome": nome, "instalado": cli.is_some(), "pronto": pronto, "falta": falta,
                    "adaptador": baixa, "versao": versao, "esperada": versao_esperada(id), "desatualizado": desatualizado,
                    "preparavel": pode && (!pronto || desatualizado) })
        })
        .collect()
}

/// O PATH com que um CLI de agente roda: o `node` de mentira (o Bun) e a pasta do próprio CLI na frente.
pub fn path_com(cli: &Path) -> Option<String> {
    let mut extra: Vec<PathBuf> = vec![];
    if let Some(d) = pasta_node() { extra.push(d); }
    if let Some(d) = cli.parent() { extra.push(d.to_path_buf()); }
    if let Some(b) = achar("bun").and_then(|b| b.parent().map(|p| p.to_path_buf())) { extra.push(b); }
    let atual = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(extra.into_iter().chain(std::env::split_paths(&atual))).ok().map(|p| p.to_string_lossy().into_owned())
}

/// Como abrir o agente `id` na pasta `cwd`.
pub fn lancamento(id: &str, yolo: bool, cwd: &Path) -> Result<Lancamento, String> {
    let cli = cli(id).ok_or_else(|| format!("{} não está instalado nesta máquina", nome(id)))?;
    let mut env = vec![];
    let (programa, mut args) = match id {
        "claude" => {
            let a = adaptador_claude();
            if !a.is_file() {
                return Err("o adaptador do Claude Code ainda não foi baixado: use o botão Baixar agora, logo acima da caixa de escrever".into());
            }
            env.push(("CLAUDE_CODE_EXECUTABLE".into(), cli.to_string_lossy().into_owned()));
            // a lista de tarefas (TodoWrite) vira o plano do ACP; nos modelos novos ela vem desligada
            env.push(("CLAUDE_CODE_ENABLE_TODO_TOOLS".into(), "1".into()));
            (a, vec![])
        }
        "codex" => {
            let a = adaptador_codex();
            if !a.is_file() {
                return Err("o adaptador do Codex ainda não foi baixado: use o botão Baixar agora, logo acima da caixa de escrever".into());
            }
            let bun = achar("bun").ok_or("o adaptador do Codex roda pelo Bun, que não está instalado")?;
            env.push(("CODEX_PATH".into(), cli.to_string_lossy().into_owned()));
            if yolo {
                env.push(("INITIAL_AGENT_MODE".into(), "agent-full-access".into()));
            }
            (bun, vec![a.to_string_lossy().into_owned()])
        }
        "antigravity" => (cli.clone(), vec!["acp".to_string()]),
        "gemini" => (cli.clone(), vec!["--acp".to_string()]),
        "opencode" => (cli.clone(), vec!["acp".to_string()]),
        "kiro" => (cli.clone(), vec!["acp".to_string()]),
        "copilot" => (cli.clone(), vec!["--acp".to_string(), "--stdio".to_string()]),
        "pi" => {
            let a = adaptador_pi();
            if !a.is_file() {
                return Err("o adaptador do pi ainda não foi baixado: use o botão Baixar agora, logo acima da caixa de escrever".into());
            }
            let bun = achar("bun").ok_or("o adaptador do pi roda pelo Bun, que não está instalado")?;
            // o pi-acp chama o `pi` instalado
            env.push(("PI_ACP_PI_COMMAND".into(), cli.to_string_lossy().into_owned()));
            (bun, vec![a.to_string_lossy().into_owned()])
        }
        _ => return Err(format!("agente desconhecido: {id}")),
    };
    if let Some(p) = path_com(&cli) {
        env.push(("PATH".into(), p));
    }
    if id == "antigravity" && yolo {
        args.push("--dangerously-skip-permissions".into());
    }
    Ok(Lancamento { programa, args, env, cwd: cwd.to_path_buf() })
}

/// O modo "sem pedir permissão" de cada agente, quando ele vem por `session/set_mode` depois de abrir a sessão.
pub fn modo_yolo(id: &str) -> Option<&'static str> {
    match id {
        "claude" => Some("bypassPermissions"),
        "codex" => Some("agent-full-access"),
        _ => None,
    }
}

/// As instruções vão no `systemPrompt` (padrão do ACP) ou, no Antigravity, no `_meta` dele.
pub fn instrucoes_na_sessao(id: &str, texto: &str, params: &mut Value) {
    if id == "antigravity" {
        params["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": texto } } });
    } else {
        params["systemPrompt"] = json!({ "mode": "append", "content": [{ "type": "text", "text": texto }] });
    }
    // o início de cada turno do Claude diz quais servidores MCP estão esperando login (conversa/mcp_login.rs)
    if id == "claude" {
        params["_meta"] = json!({ "claudeCode": { "emitRawSDKMessages": [{ "type": "system", "subtype": "init" }] } });
    }
}

fn rodar(c: &mut std::process::Command, o_que: &str) -> Result<(), String> {
    crate::sistema::ambiente_limpo(c);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let s = c.output().map_err(|e| format!("{o_que}: {e}"))?;
    if !s.status.success() {
        let err = String::from_utf8_lossy(&s.stderr);
        return Err(format!("{o_que}: {}", err.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ")));
    }
    Ok(())
}

/// Baixa o adaptador do agente (bloqueia; rodar fora do runtime). O do Claude vem do release oficial no GitHub
/// (curl + tar, que o Windows 11 também tem); o do Codex, do npm pelo Bun, sem as dependências opcionais (que trariam
/// outra cópia do Codex: usamos a instalada).
pub fn preparar(id: &str) -> Result<(), String> {
    match id {
        "claude" => {
            let alvo = match (std::env::consts::OS, std::env::consts::ARCH) {
                ("linux", "x86_64") => "linux-x64.tar.gz",
                ("linux", "aarch64") => "linux-arm64.tar.gz",
                ("windows", "aarch64") => "windows-arm64.zip",
                ("windows", _) => "windows-x64.zip",
                ("macos", "aarch64") => "darwin-arm64.zip",
                ("macos", _) => "darwin-x64.zip",
                (os, arch) => return Err(format!("sem adaptador do Claude para {os}/{arch}")),
            };
            let url = format!("https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v{CLAUDE_ACP_VERSAO}/claude-agent-acp-{alvo}");
            let pasta = pasta_acp().join("claude");
            let temp = pasta_acp().join(format!("claude-novo-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&temp);
            std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
            let arquivo = temp.join(format!("pacote.{}", if alvo.ends_with(".zip") { "zip" } else { "tar.gz" }));
            let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
            let r = (|| {
                rodar(std::process::Command::new(curl).args(["-fsSL", "--retry", "2", "-o"]).arg(&arquivo).arg(&url), "baixar o adaptador do Claude")?;
                let tar = if cfg!(windows) { "tar.exe" } else { "tar" };
                rodar(std::process::Command::new(tar).arg("-xf").arg(&arquivo).arg("-C").arg(&temp), "descompactar o adaptador do Claude")?;
                let _ = std::fs::remove_file(&arquivo);
                // o pacote traz uma cópia do `claude`: com o instalado, ela só ocupa espaço
                if achar("claude").is_some() {
                    let _ = std::fs::remove_file(temp.join(exe("claude")));
                }
                if !temp.join(exe("claude-agent-acp")).is_file() {
                    return Err("o pacote do adaptador do Claude não trouxe o executável".to_string());
                }
                let _ = std::fs::write(temp.join("VERSAO"), CLAUDE_ACP_VERSAO);
                let _ = std::fs::remove_dir_all(&pasta);
                std::fs::rename(&temp, &pasta).map_err(|e| e.to_string())
            })();
            if r.is_err() {
                let _ = std::fs::remove_dir_all(&temp);
            }
            r
        }
        "codex" => {
            let bun = achar("bun").ok_or("o adaptador do Codex precisa do Bun (bun.sh)")?;
            let pasta = pasta_acp().join("codex");
            std::fs::create_dir_all(&pasta).map_err(|e| e.to_string())?;
            let pj = pasta.join("package.json");
            if !pj.exists() {
                std::fs::write(&pj, r#"{ "name": "atelier-codex-acp", "private": true }"#).map_err(|e| e.to_string())?;
            }
            rodar(
                std::process::Command::new(bun).arg("add").arg(format!("@agentclientprotocol/codex-acp@{CODEX_ACP_VERSAO}")).args(["--omit", "optional"]).current_dir(&pasta),
                "baixar o adaptador do Codex",
            )
        }
        "pi" => {
            let bun = achar("bun").ok_or("o adaptador do pi precisa do Bun (bun.sh)")?;
            let pasta = pasta_acp().join("pi");
            std::fs::create_dir_all(&pasta).map_err(|e| e.to_string())?;
            let pj = pasta.join("package.json");
            if !pj.exists() {
                std::fs::write(&pj, r#"{ "name": "atelier-pi-acp", "private": true }"#).map_err(|e| e.to_string())?;
            }
            rodar(std::process::Command::new(bun).arg("add").arg(format!("pi-acp@{PI_ACP_VERSAO}")).current_dir(&pasta), "baixar o adaptador do pi")
        }
        _ if AGENTES.iter().any(|a| a.0 == id) => Ok(()),
        _ => Err(format!("agente desconhecido: {id}")),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn pasta_temp(nome: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("atelier-teste-agentes-{nome}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn extrair_versao_formatos() {
        assert_eq!(extrair_versao("0.117.1\n").as_deref(), Some("0.117.1"));
        assert_eq!(extrair_versao("v0.117.1\n").as_deref(), Some("0.117.1"));
        assert_eq!(extrair_versao("claude-agent-acp 0.117.1\n").as_deref(), Some("0.117.1"));
        assert_eq!(extrair_versao("   \n  "), None);
    }

    #[test]
    fn versao_adaptador_claude_e_outros() {
        let base = pasta_temp("versao");
        let claude = base.join("claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(claude.join("VERSAO"), "0.117.1\n").unwrap();
        assert_eq!(versao_adaptador_em(&base, "claude").as_deref(), Some("0.117.1"));

        // codex e pi continuam lendo package.json
        let codex = base.join("codex/node_modules/@agentclientprotocol/codex-acp");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex.join("package.json"), r#"{ "version": "2.14.1" }"#).unwrap();
        assert_eq!(versao_adaptador_em(&base, "codex").as_deref(), Some("2.14.1"));

        let pi = base.join("pi/node_modules/pi-acp");
        std::fs::create_dir_all(&pi).unwrap();
        std::fs::write(pi.join("package.json"), r#"{ "version": "0.0.36" }"#).unwrap();
        assert_eq!(versao_adaptador_em(&base, "pi").as_deref(), Some("0.0.36"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn versao_claude_sem_arquivo_versao_usa_executavel() {
        use std::os::unix::fs::PermissionsExt;

        let base = pasta_temp("claude-exec");
        let claude = base.join("claude");
        std::fs::create_dir_all(&claude).unwrap();
        let bin = claude.join(exe("claude-agent-acp"));
        std::fs::write(&bin, "#!/bin/sh\necho 0.117.1\n").unwrap();
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();

        // sem arquivo VERSAO: lê do executável e grava VERSAO
        assert_eq!(versao_adaptador_em(&base, "claude").as_deref(), Some("0.117.1"));
        assert_eq!(std::fs::read_to_string(claude.join("VERSAO")).unwrap().trim(), "0.117.1");

        // com arquivo VERSAO vazio: também cai no executável
        std::fs::write(claude.join("VERSAO"), "  \n").unwrap();
        assert_eq!(versao_adaptador_em(&base, "claude").as_deref(), Some("0.117.1"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
