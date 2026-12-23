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
use std::io::Read;
use std::path::{Path, PathBuf};

pub const CLAUDE_ACP_VERSAO: &str = "0.117.1";
pub const CODEX_ACP_VERSAO: &str = "2.14.1";

pub const PI_ACP_VERSAO: &str = "0.0.36";

/// Versão fixa do Bun gerenciado pelo atelier (baixado automaticamente quando a máquina não tem Bun).
pub const BUN_VERSAO: &str = "1.2.15";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtefatoBun {
    pub arquivo: &'static str,
    pub url: String,
    pub sha256: &'static str,
}

/// Artefato oficial do Bun (versão fixa + SHA-256) para cada plataforma suportada.
pub fn artefato_bun(os: &str, arch: &str) -> Option<ArtefatoBun> {
    let (arquivo, sha256) = match (os, arch) {
        ("linux", "x86_64") => (
            "bun-linux-x64.zip",
            "a261626367835bb3754a01ae07f884484ed17b0886b01e417b799591fa4d7901",
        ),
        ("linux", "aarch64") => (
            "bun-linux-aarch64.zip",
            "3c3d006148f37200f967fd8070eefb340468287bacb44524a31cad1ee9d3bb7b",
        ),
        ("windows", "x86_64") | ("windows", "aarch64") => (
            "bun-windows-x64.zip",
            "3cbfc2668aebd86718b9414fd4a4b4b1ec34a21ca544517310833563a937272f",
        ),
        ("macos", "aarch64") => (
            "bun-darwin-aarch64.zip",
            "ab0cd6fc7fc8d1ee4f8166d99b71086d4793c5aee0d0b5c73fdf9b70fa47ded4",
        ),
        ("macos", "x86_64") => (
            "bun-darwin-x64.zip",
            "a4d26f5f3c9e066493d7402d45a201defcde8f8f415cc1b54fb874d02d15940f",
        ),
        _ => return None,
    };
    Some(ArtefatoBun {
        arquivo,
        url: format!("https://github.com/oven-sh/bun/releases/download/bun-v{BUN_VERSAO}/{arquivo}"),
        sha256,
    })
}

pub fn pasta_bun() -> PathBuf {
    if let Ok(p) = std::env::var("ATELIER_BUN") {
        return p.into();
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| crate::workspace::pasta_atelier())
        .join("atelier")
        .join("ferramentas")
        .join("bun")
}

/// Retorna o executável do Bun gerenciado dentro de `pasta`, se existir.
pub fn bun_gerenciado_em(pasta: &Path) -> Option<PathBuf> {
    let bin = pasta.join(exe("bun"));
    bin.is_file().then_some(bin)
}

/// Resolve o Bun: prefere o do sistema se existir, senão usa o Bun gerenciado na pasta do atelier.
pub fn achar_bun_com(do_sistema: Option<PathBuf>, pasta_gerenciada: &Path) -> Option<PathBuf> {
    do_sistema.or_else(|| bun_gerenciado_em(pasta_gerenciada))
}

pub fn achar_bun() -> Option<PathBuf> {
    achar_bun_com(achar_sistema("bun"), &pasta_bun())
}

pub fn sha256_arquivo(caminho: &Path) -> Result<String, String> {
    use sha2::Digest;
    let mut arq = std::fs::File::open(caminho).map_err(|e| format!("não consegui ler o arquivo baixado: {e}"))?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = arq.read(&mut buf).map_err(|e| format!("erro ao ler o arquivo baixado: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub fn verificar_sha256(caminho: &Path, esperado: &str) -> Result<(), String> {
    let veio = sha256_arquivo(caminho)?;
    if !veio.eq_ignore_ascii_case(esperado) {
        return Err(format!(
            "o arquivo baixado veio corrompido ou incompleto (SHA-256 não confere: esperado {esperado}, recebido {veio}). Tente novamente."
        ));
    }
    Ok(())
}

/// Valida o SHA-256 de `zip_path`, extrai o binário `bun` numa pasta temporária e move atomicamente para `pasta_destino`.
/// Em caso de erro (hash inválido, zip truncado, erro de disco), nada é deixado em `pasta_destino`.
pub fn instalar_bun_de_zip(zip_path: &Path, sha256_esperado: &str, pasta_destino: &Path) -> Result<PathBuf, String> {
    verificar_sha256(zip_path, sha256_esperado)?;

    let pai = pasta_destino.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(pai).map_err(|e| format!("não consegui criar a pasta de ferramentas: {e}"))?;
    let carimbo = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = pai.join(format!("bun-novo-{}-{carimbo}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).map_err(|e| format!("não consegui criar pasta temporária: {e}"))?;

    let resultado = (|| -> Result<PathBuf, String> {
        let arq = std::fs::File::open(zip_path).map_err(|e| format!("não consegui abrir o pacote do Bun: {e}"))?;
        let mut zip = zip::ZipArchive::new(arq).map_err(|e| format!("pacote do Bun inválido ou incompleto: {e}"))?;
        let alvo_nome = exe("bun");
        let mut achou = false;
        let bin_temp = temp.join(&alvo_nome);
        for i in 0..zip.len() {
            let mut entrada = zip.by_index(i).map_err(|e| format!("erro ao ler o pacote do Bun: {e}"))?;
            if entrada.is_dir() {
                continue;
            }
            let nome = entrada.name().replace('\\', "/");
            if nome == alvo_nome || nome.ends_with(&format!("/{alvo_nome}")) {
                let mut saida = std::fs::File::create(&bin_temp).map_err(|e| format!("não consegui extrair o Bun: {e}"))?;
                std::io::copy(&mut entrada, &mut saida).map_err(|e| format!("erro ao extrair o Bun: {e}"))?;
                achou = true;
                break;
            }
        }
        if !achou {
            return Err("o pacote baixado não contém o executável do Bun.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&bin_temp).map_err(|e| e.to_string())?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin_temp, perms).map_err(|e| e.to_string())?;
        }
        let _ = std::fs::write(temp.join("VERSAO"), BUN_VERSAO);

        // Troca atômica: remove destino antigo se existir e renomeia temp -> pasta_destino
        if pasta_destino.exists() {
            let _ = std::fs::remove_dir_all(pasta_destino);
        }
        std::fs::rename(&temp, pasta_destino).map_err(|e| format!("não consegui finalizar a instalação do Bun: {e}"))?;
        Ok(pasta_destino.join(&alvo_nome))
    })();

    if resultado.is_err() {
        let _ = std::fs::remove_dir_all(&temp);
    }
    resultado
}

/// Garante que existe um Bun utilizável (do sistema ou baixado e verificado pelo próprio atelier).
pub fn garantir_bun(progresso: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    if let Some(p) = achar_bun() {
        return Ok(p);
    }
    let artefato = artefato_bun(std::env::consts::OS, std::env::consts::ARCH).ok_or_else(|| {
        format!(
            "não há pacote automático do Bun para {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let destino = pasta_bun();
    let pai = destino.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(pai).map_err(|e| format!("não consegui criar a pasta de ferramentas: {e}"))?;
    let carimbo = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let zip_temp = pai.join(format!("bun-download-{}-{carimbo}.zip", std::process::id()));

    progresso(&format!("Baixando componente interno (Bun v{BUN_VERSAO})…"));
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let dl = rodar(
        std::process::Command::new(curl)
            .args(["-fsSL", "--connect-timeout", "20", "--retry", "2", "-o"])
            .arg(&zip_temp)
            .arg(&artefato.url),
        "baixar o componente interno (Bun)",
    );
    if let Err(e) = dl {
        let _ = std::fs::remove_file(&zip_temp);
        return Err(format!(
            "Não foi possível baixar o componente interno (Bun). Verifique sua conexão com a internet e tente novamente. ({e})"
        ));
    }

    progresso("Conferindo integridade (SHA-256)…");
    let res = instalar_bun_de_zip(&zip_temp, artefato.sha256, &destino);
    let _ = std::fs::remove_file(&zip_temp);
    let bin = res?;
    progresso("Componente interno pronto.");
    Ok(bin)
}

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

/// O comando do CLI de cada agente e o aviso curto quando não está instalado.
fn cli_e_ajuda(id: &str) -> (&'static str, &'static str) {
    match id {
        "claude" => ("claude", "O Claude Code ainda não está instalado nesta máquina."),
        "codex" => ("codex", "O Codex ainda não está instalado nesta máquina."),
        "antigravity" => ("agy", "Instale o Antigravity CLI (comando `agy`) e faça o login nele."),
        "gemini" => ("gemini", "O Gemini CLI ainda não está instalado nesta máquina."),
        "opencode" => ("opencode", "O OpenCode ainda não está instalado nesta máquina."),
        "kiro" => ("kiro-cli", "O Kiro CLI ainda não está instalado nesta máquina."),
        "copilot" => ("copilot", "O GitHub Copilot CLI ainda não está instalado nesta máquina."),
        "pi" => ("pi", "O pi ainda não está instalado nesta máquina."),
        _ => ("", ""),
    }
}

/// Se o atelier consegue instalar o CLI do agente automaticamente nesta plataforma.
pub fn instalavel(id: &str) -> bool {
    match id {
        "claude" | "codex" | "gemini" | "copilot" | "pi" | "opencode" => true,
        "kiro" => !cfg!(windows),
        _ => false,
    }
}

/// Argumentos passados ao CLI do agente para abrir o fluxo de login no terminal embutido.
pub fn comando_login_args(id: &str) -> Vec<String> {
    match id {
        "codex" | "kiro" | "copilot" => vec!["login".into()],
        "opencode" => vec!["auth".into(), "login".into()],
        _ => vec![],
    }
}

/// Texto amigável do comando de login de cada agente.
pub fn comando_login_texto(id: &str) -> Option<&'static str> {
    match id {
        "claude" => Some("claude"),
        "codex" => Some("codex login"),
        "antigravity" => Some("agy"),
        "gemini" => Some("gemini"),
        "opencode" => Some("opencode auth login"),
        "kiro" => Some("kiro-cli login"),
        "copilot" => Some("copilot login"),
        "pi" => Some("pi"),
        _ => None,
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

/// Verificação conservadora e local (sem rede e sem ler segredos) se há indício de login do agente.
/// Retorna `false` apenas quando sabemos onde o agente guarda a sessão e nenhum arquivo/chave existe.
pub fn parece_logado_em(id: &str, home: Option<&Path>, env_tem: impl Fn(&str) -> bool) -> bool {
    match id {
        // OpenCode já vem com modelos gratuitos sem exigir login
        "opencode" => true,
        "claude" => {
            if env_tem("ANTHROPIC_API_KEY") || env_tem("CLAUDE_CODE_OAUTH_TOKEN") {
                return true;
            }
            home.is_some_and(|h| {
                h.join(".claude").join(".credentials.json").is_file() || h.join(".claude.json").is_file()
            })
        }
        "codex" => {
            if env_tem("OPENAI_API_KEY") || env_tem("CODEX_API_KEY") {
                return true;
            }
            let codex_dir = std::env::var_os("CODEX_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| home.map(|h| h.join(".codex")));
            codex_dir.is_some_and(|d| d.join("auth.json").is_file())
        }
        "gemini" => {
            if env_tem("GEMINI_API_KEY") || env_tem("GOOGLE_API_KEY") {
                return true;
            }
            home.is_some_and(|h| {
                h.join(".gemini").join("oauth_creds.json").is_file()
                    || h.join(".gemini").join("google_accounts.json").is_file()
            })
        }
        "pi" => {
            if env_tem("ANTHROPIC_API_KEY")
                || env_tem("OPENAI_API_KEY")
                || env_tem("GEMINI_API_KEY")
                || env_tem("OPENROUTER_API_KEY")
            {
                return true;
            }
            home.is_some_and(|h| h.join(".pi").join("agent").join("auth.json").is_file())
        }
        "copilot" => {
            if env_tem("COPILOT_GITHUB_TOKEN") || env_tem("GH_TOKEN") || env_tem("GITHUB_TOKEN") {
                return true;
            }
            home.is_some_and(|h| {
                h.join(".copilot").join("config.json").is_file()
                    || h.join(".config").join("github-copilot").join("hosts.json").is_file()
                    || h.join(".config").join("gh").join("hosts.yml").is_file()
            })
        }
        "kiro" => home.is_some_and(|h| h.join(".kiro").exists() || h.join(".aws").join("sso").join("cache").exists()),
        "antigravity" => home.is_some_and(|h| {
            h.join(".gemini").join("antigravity").exists()
                || h.join(".config").join("antigravity").exists()
                || h.join(".antigravity").exists()
        }),
        _ => true,
    }
}

fn parece_logado(id: &str) -> bool {
    if std::env::var_os("FALSO_LOG").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    parece_logado_em(id, dirs::home_dir().as_deref(), |k| {
        std::env::var_os(k).is_some_and(|v| !v.is_empty())
    })
}

pub fn nome(id: &str) -> &'static str {
    AGENTES.iter().find(|a| a.0 == id).map(|a| a.1).unwrap_or("Agente")
}

pub fn pasta_acp() -> PathBuf {
    if let Ok(p) = std::env::var("ATELIER_ACP") {
        return p.into();
    }
    dirs::data_local_dir().unwrap_or_else(|| crate::workspace::pasta_atelier()).join("atelier").join("acp")
}

fn exe(nome: &str) -> String {
    if cfg!(windows) { format!("{nome}.exe") } else { nome.to_string() }
}

/// Procura um executável no PATH ou nos diretórios padrão do sistema (sem incluir o Bun gerenciado).
fn achar_sistema(bin: &str) -> Option<PathBuf> {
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

/// Acha um programa no PATH, nos lugares de costume ou, no caso do Bun, na pasta gerenciada do atelier.
pub fn achar(bin: &str) -> Option<PathBuf> {
    if bin == "bun" {
        return achar_bun();
    }
    achar_sistema(bin)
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
    let bun = achar_bun()?;
    let d = pasta_acp().join("bin");
    let n = d.join("node");
    if !n.is_file() {
        let _ = std::fs::remove_file(&n);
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
        let (k, v) = super::cross_os::env_hardening_windows();
        c.env(k, v);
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

/// Monta os metadados de situação de um agente para a tela (seletor, aviso na conversa e configurações).
pub fn montar_situacao(
    id: &str,
    nome_agente: &str,
    tem_cli: bool,
    tem_adaptador: bool,
    versao_atual: Option<String>,
    logado: bool,
) -> Value {
    let baixa = matches!(id, "claude" | "codex" | "pi");
    let adaptador_ok = !baixa || tem_adaptador;
    let pode_instalar = !tem_cli && instalavel(id);
    let precisa_login = tem_cli && adaptador_ok && !logado;

    let (acao, pronto, falta): (&str, bool, Option<String>) = if !tem_cli {
        ("instalar", false, Some(cli_e_ajuda(id).1.into()))
    } else if !adaptador_ok {
        let msg = match id {
            "claude" => "Falta baixar o adaptador do Claude Code (~110 MB).",
            "codex" => "Falta baixar o adaptador do Codex (~18 MB).",
            "pi" => "Falta baixar o adaptador do pi (~2 MB).",
            _ => "Falta baixar o adaptador deste agente.",
        };
        ("preparar", false, Some(msg.into()))
    } else if precisa_login {
        // heurística local não-bloqueante: CLI + adaptador estão instalados (pronto = true),
        // mas oferecemos o atalho de login no seletor e no aviso sem bloquear Keyring ou o Orquestrador
        ("login", true, Some(format!("Falta entrar na sua conta do {nome_agente}.")))
    } else {
        ("pronto", true, None)
    };

    let versao = if adaptador_ok && baixa { versao_atual } else { None };
    let desatualizado = adaptador_ok && baixa && versao.as_deref() != versao_esperada(id);
    let preparavel = tem_cli && baixa && (!tem_adaptador || desatualizado);

    json!({
        "id": id,
        "nome": nome_agente,
        "instalado": tem_cli,
        "pronto": pronto,
        "acao": acao,
        "falta": falta,
        "instalavel": pode_instalar,
        "precisa_login": precisa_login,
        "comando_login": comando_login_texto(id),
        "adaptador": baixa,
        "versao": versao,
        "esperada": versao_esperada(id),
        "desatualizado": desatualizado,
        "preparavel": preparavel,
    })
}

/// Situação de cada agente para a tela: instalado (o CLI), pronto (o adaptador e login), e o que falta.
pub fn situacao() -> Vec<Value> {
    AGENTES
        .iter()
        .map(|(id, nome_agente)| {
            let tem_cli = cli(id).is_some();
            let tem_adaptador = match *id {
                "claude" => adaptador_claude().is_file(),
                "codex" => adaptador_codex().is_file(),
                "pi" => adaptador_pi().is_file(),
                _ => true,
            };
            let versao = if tem_cli && tem_adaptador { versao_adaptador(id) } else { None };
            let logado = if tem_cli { parece_logado(id) } else { false };
            montar_situacao(id, nome_agente, tem_cli, tem_adaptador, versao, logado)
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
            let bun = achar_bun().ok_or("o componente interno do Codex ainda não foi baixado: use o botão Baixar agora, logo acima da caixa de escrever")?;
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
            let bun = achar_bun().ok_or("o componente interno do pi ainda não foi baixado: use o botão Baixar agora, logo acima da caixa de escrever")?;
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
        let (k, v) = super::cross_os::env_hardening_windows();
        c.env(k, v);
        c.creation_flags(0x0800_0000);
    }
    let s = c.output().map_err(|e| format!("{o_que}: {e}"))?;
    if !s.status.success() {
        let err = String::from_utf8_lossy(&s.stderr);
        return Err(format!("{o_que}: {}", err.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ")));
    }
    Ok(())
}

/// Baixa o adaptador do agente (bloqueia; rodar fora do runtime), informando progresso em português.
/// Para adaptadores que precisam de Bun (Codex e pi), baixa o Bun gerenciado automaticamente se não houver na máquina.
pub fn preparar_com_progresso(id: &str, progresso: &mut dyn FnMut(&str)) -> Result<(), String> {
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
                progresso("Baixando adaptador do Claude Code…");
                rodar(
                    std::process::Command::new(curl).args(["-fsSL", "--connect-timeout", "20", "--retry", "2", "-o"]).arg(&arquivo).arg(&url),
                    "baixar o adaptador do Claude",
                )?;
                progresso("Descompactando adaptador do Claude Code…");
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
            let bun = garantir_bun(progresso)?;
            let pasta = pasta_acp().join("codex");
            std::fs::create_dir_all(&pasta).map_err(|e| e.to_string())?;
            let pj = pasta.join("package.json");
            if !pj.exists() {
                std::fs::write(&pj, r#"{ "name": "atelier-codex-acp", "private": true }"#).map_err(|e| e.to_string())?;
            }
            progresso("Baixando adaptador do Codex…");
            rodar(
                std::process::Command::new(bun).arg("add").arg(format!("@agentclientprotocol/codex-acp@{CODEX_ACP_VERSAO}")).args(["--omit", "optional"]).current_dir(&pasta),
                "baixar o adaptador do Codex",
            )
        }
        "pi" => {
            let bun = garantir_bun(progresso)?;
            let pasta = pasta_acp().join("pi");
            std::fs::create_dir_all(&pasta).map_err(|e| e.to_string())?;
            let pj = pasta.join("package.json");
            if !pj.exists() {
                std::fs::write(&pj, r#"{ "name": "atelier-pi-acp", "private": true }"#).map_err(|e| e.to_string())?;
            }
            progresso("Baixando adaptador do pi…");
            rodar(std::process::Command::new(bun).arg("add").arg(format!("pi-acp@{PI_ACP_VERSAO}")).current_dir(&pasta), "baixar o adaptador do pi")
        }
        _ if AGENTES.iter().any(|a| a.0 == id) => Ok(()),
        _ => Err(format!("agente desconhecido: {id}")),
    }
}

pub fn preparar(id: &str) -> Result<(), String> {
    preparar_com_progresso(id, &mut |_| {})
}

/// Instala o CLI do agente (usando o Bun gerenciado quando precisar de runtime JS) e, se o agente usa adaptador ACP,
/// baixa o adaptador em seguida.
pub fn instalar_com_progresso(id: &str, progresso: &mut dyn FnMut(&str)) -> Result<(), String> {
    if !AGENTES.iter().any(|a| a.0 == id) {
        return Err(format!("agente desconhecido: {id}"));
    }
    if cli(id).is_none() {
        let pacote_npm = match id {
            "claude" => Some("@anthropic-ai/claude-code"),
            "codex" => Some("@openai/codex"),
            "gemini" => Some("@google/gemini-cli"),
            "copilot" => Some("@github/copilot"),
            "pi" => Some("@earendil-works/pi-coding-agent"),
            "opencode" if cfg!(windows) => Some("opencode-ai"),
            _ => None,
        };
        if let Some(pkg) = pacote_npm {
            let bun = garantir_bun(progresso)?;
            progresso(&format!("Instalando {}…", nome(id)));
            rodar(
                std::process::Command::new(&bun).args(["add", "-g", pkg]),
                &format!("instalar {}", nome(id)),
            )
            .map_err(|e| {
                format!(
                    "Não foi possível instalar o {}. Verifique sua conexão com a internet e tente novamente. ({e})",
                    nome(id)
                )
            })?;
        } else if id == "opencode" {
            progresso("Instalando OpenCode…");
            rodar(
                std::process::Command::new("sh").args(["-c", "curl -fsSL https://opencode.ai/install | bash"]),
                "instalar OpenCode",
            )
            .map_err(|e| format!("Não foi possível instalar o OpenCode. Verifique sua conexão e tente novamente. ({e})"))?;
        } else if id == "kiro" && !cfg!(windows) {
            progresso("Instalando Kiro CLI…");
            rodar(
                std::process::Command::new("sh").args(["-c", "curl -fsSL https://cli.kiro.dev/install | bash"]),
                "instalar Kiro CLI",
            )
            .map_err(|e| format!("Não foi possível instalar o Kiro CLI. Verifique sua conexão e tente novamente. ({e})"))?;
        } else {
            return Err(format!("O {} não tem instalador automático nesta máquina.", nome(id)));
        }

        if cli(id).is_none() {
            return Err(format!(
                "A instalação do {} terminou, mas o executável não foi encontrado. Tente reiniciar o atelier.",
                nome(id)
            ));
        }
    }

    // Se o agente usa adaptador ACP e ele ainda não está pronto, já baixa na sequência
    let precisa_adaptador = match id {
        "claude" => !adaptador_claude().is_file(),
        "codex" => !adaptador_codex().is_file(),
        "pi" => !adaptador_pi().is_file(),
        _ => false,
    };
    if precisa_adaptador {
        preparar_com_progresso(id, progresso)?;
    }

    progresso(&format!("{} pronto!", nome(id)));
    Ok(())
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

    #[test]
    fn artefato_bun_plataformas_suportadas() {
        let lx64 = artefato_bun("linux", "x86_64").expect("linux x64");
        assert_eq!(lx64.arquivo, "bun-linux-x64.zip");
        assert!(lx64.url.contains(&format!("bun-v{BUN_VERSAO}/bun-linux-x64.zip")));
        assert_eq!(lx64.sha256.len(), 64);

        let larm = artefato_bun("linux", "aarch64").expect("linux aarch64");
        assert_eq!(larm.arquivo, "bun-linux-aarch64.zip");
        assert!(larm.url.contains(&format!("bun-v{BUN_VERSAO}/bun-linux-aarch64.zip")));
        assert_eq!(larm.sha256.len(), 64);

        let win = artefato_bun("windows", "x86_64").expect("windows x64");
        assert_eq!(win.arquivo, "bun-windows-x64.zip");
        assert!(win.url.contains(&format!("bun-v{BUN_VERSAO}/bun-windows-x64.zip")));
        assert_eq!(win.sha256.len(), 64);

        assert_ne!(lx64.sha256, larm.sha256);
        assert_ne!(lx64.sha256, win.sha256);
        assert!(artefato_bun("freebsd", "x86_64").is_none());
    }

    fn criar_zip_bun_teste(caminho: &Path, conteudo: &[u8]) {
        use std::io::Write;
        let arq = std::fs::File::create(caminho).unwrap();
        let mut z = zip::ZipWriter::new(arq);
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file(format!("bun-linux-x64/{}", exe("bun")), opts).unwrap();
        z.write_all(conteudo).unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn verificar_sha256_e_instalacao_atomica_do_bun() {
        let base = pasta_temp("bun-sha");
        let zip_ok = base.join("bun-ok.zip");
        criar_zip_bun_teste(&zip_ok, b"#!/bin/sh\necho bun-fake\n");
        let hash_real = sha256_arquivo(&zip_ok).unwrap();

        // 1) SHA-256 inválido ou arquivo truncado é rejeitado e NÃO deixa lixo no destino final
        let destino_falha = base.join("ferramentas").join("bun-falha");
        let err = instalar_bun_de_zip(&zip_ok, "0000000000000000000000000000000000000000000000000000000000000000", &destino_falha).unwrap_err();
        assert!(err.contains("SHA-256"), "erro inesperado: {err}");
        assert!(!destino_falha.exists(), "destino final não deve existir após falha de SHA-256");

        let zip_truncado = base.join("bun-truncado.zip");
        let bytes = std::fs::read(&zip_ok).unwrap();
        std::fs::write(&zip_truncado, &bytes[..bytes.len() / 2]).unwrap();
        let err_trunc = instalar_bun_de_zip(&zip_truncado, &hash_real, &destino_falha).unwrap_err();
        assert!(err_trunc.contains("SHA-256"), "erro inesperado no truncado: {err_trunc}");
        assert!(!destino_falha.exists(), "destino final não deve existir após zip truncado");

        // 2) SHA-256 válido extrai e move atomicamente para o destino final
        let destino_ok = base.join("ferramentas").join("bun-ok");
        let bin = instalar_bun_de_zip(&zip_ok, &hash_real, &destino_ok).unwrap();
        assert!(bin.is_file());
        assert_eq!(bin, destino_ok.join(exe("bun")));
        assert_eq!(std::fs::read_to_string(destino_ok.join("VERSAO")).unwrap().trim(), BUN_VERSAO);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn deteccao_bun_gerenciado_antes_de_falhar() {
        let base = pasta_temp("bun-deteccao");
        let pasta_gerenciada = base.join("ferramentas").join("bun");
        std::fs::create_dir_all(&pasta_gerenciada).unwrap();

        // Sem Bun no sistema e sem Bun gerenciado -> None
        assert!(achar_bun_com(None, &pasta_gerenciada).is_none());

        // Com Bun gerenciado na pasta do atelier -> encontra antes de falhar
        let bin_gerenciado = pasta_gerenciada.join(exe("bun"));
        std::fs::write(&bin_gerenciado, b"bun").unwrap();
        assert_eq!(achar_bun_com(None, &pasta_gerenciada), Some(bin_gerenciado.clone()));

        // Com Bun no sistema -> usa o do sistema
        let bin_sistema = base.join("sys-bun");
        assert_eq!(achar_bun_com(Some(bin_sistema.clone()), &pasta_gerenciada), Some(bin_sistema));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn metadados_de_acao_para_seletor_e_aviso() {
        // 1) Sem CLI -> acao = "instalar", instalavel = true, nunca pede Bun
        let s_instalar = montar_situacao("codex", "Codex", false, false, None, false);
        assert_eq!(s_instalar["acao"], "instalar");
        assert_eq!(s_instalar["pronto"], false);
        assert_eq!(s_instalar["instalavel"], true);
        assert!(!s_instalar["falta"].as_str().unwrap().contains("bun.sh"));

        // 2) Com CLI mas sem adaptador -> acao = "preparar", preparavel = true (sem exigir Bun prévio)
        let s_prep = montar_situacao("codex", "Codex", true, false, None, true);
        assert_eq!(s_prep["acao"], "preparar");
        assert_eq!(s_prep["pronto"], false);
        assert_eq!(s_prep["preparavel"], true);
        assert!(!s_prep["falta"].as_str().unwrap().contains("bun.sh"));

        // 3) Com CLI e adaptador, mas sem login detectado -> acao = "login", pronto = true (não-bloqueante), precisa_login = true
        let s_login = montar_situacao("codex", "Codex", true, true, Some(CODEX_ACP_VERSAO.into()), false);
        assert_eq!(s_login["acao"], "login");
        assert_eq!(s_login["pronto"], true);
        assert_eq!(s_login["precisa_login"], true);
        assert_eq!(s_login["comando_login"], "codex login");

        // 4) Tudo certo -> acao = "pronto", pronto = true
        let s_pronto = montar_situacao("codex", "Codex", true, true, Some(CODEX_ACP_VERSAO.into()), true);
        assert_eq!(s_pronto["acao"], "pronto");
        assert_eq!(s_pronto["pronto"], true);
        assert_eq!(s_pronto["precisa_login"], false);
        assert!(s_pronto["falta"].is_null());
    }
}
