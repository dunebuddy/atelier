//! Agentes com janela própria (apps desktop) que o atelier abre numa pasta, como faz com o gerenciador de arquivos:
//! o app sai fora do atelier, já na pasta do workspace. Funciona no Windows e no Linux; os que não estão instalados
//! não aparecem, e CLIs puros de terminal (`claude`, `codex`, `goose`, `opencode`) não são confundidos com apps desktop.

use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

struct App {
    id: &'static str,
    nome: &'static str,
    /// Se o app aceita receber o caminho da pasta na linha de comando. Quando `false`, a interface copia o caminho
    /// para a área de transferência e avisa o usuário.
    pasta: bool,
}

const APPS: &[App] = &[
    App { id: "claude", nome: "Claude (app)", pasta: true },
    App { id: "codex", nome: "ChatGPT / Codex", pasta: true },
    App { id: "deepseek", nome: "DeepSeek Harness", pasta: false },
    App { id: "cursor", nome: "Cursor", pasta: true },
    App { id: "goose", nome: "Goose", pasta: false },
    App { id: "opencode", nome: "OpenCode (app)", pasta: true },
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Alvo {
    Executavel { programa: PathBuf, prefixo: Vec<String> },
    Flatpak(String),
    Protocolo(String),
}

impl Alvo {
    fn exec(programa: PathBuf) -> Self {
        Self::Executavel { programa, prefixo: vec![] }
    }
}

struct Ambiente {
    windows: bool,
    local_appdata: Option<PathBuf>,
    program_files: Option<PathBuf>,
    path_dirs: Vec<PathBuf>,
    opt_dirs: Vec<PathBuf>,
    desktop_dirs: Vec<PathBuf>,
    appimage_dirs: Vec<PathBuf>,
    flatpak_dirs: Vec<PathBuf>,
    /// Override para testes (evita consultar registro do Windows ou `xdg-mime` do sistema).
    tem_dsh: Option<bool>,
}

impl Ambiente {
    fn atual() -> Self {
        let windows = cfg!(windows);
        let home = dirs::home_dir();
        let path_dirs = std::env::var_os("PATH")
            .map(|p| {
                std::env::split_paths(&p)
                    .filter(|d| !eh_montagem_appimage(d))
                    .collect()
            })
            .unwrap_or_default();

        let (opt_dirs, desktop_dirs, appimage_dirs, flatpak_dirs) = if windows {
            (vec![], vec![], vec![], vec![])
        } else {
            let mut d_dirs = vec![];
            if let Some(data_home) = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".local/share")))
            {
                d_dirs.push(data_home.join("applications"));
            }
            let xdg_data_dirs = std::env::var("XDG_DATA_DIRS")
                .unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
            for dir in xdg_data_dirs.split(':').filter(|s| !s.is_empty()) {
                let p = PathBuf::from(dir);
                if !eh_montagem_appimage(&p) {
                    d_dirs.push(p.join("applications"));
                }
            }
            if let Some(h) = &home {
                d_dirs.push(h.join(".local/share/flatpak/exports/share/applications"));
            }
            d_dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
            d_dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));

            let mut ai_dirs = vec![];
            if let Some(h) = &home {
                ai_dirs.push(h.join("Applications"));
                ai_dirs.push(h.join(".local/bin"));
            }
            ai_dirs.push(PathBuf::from("/opt"));

            let mut fp_dirs = vec![];
            if let Some(h) = &home {
                fp_dirs.push(h.join(".local/share/flatpak/app"));
            }
            fp_dirs.push(PathBuf::from("/var/lib/flatpak/app"));

            (vec![PathBuf::from("/opt")], d_dirs, ai_dirs, fp_dirs)
        };

        Self {
            windows,
            local_appdata: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            program_files: std::env::var_os("ProgramFiles").map(PathBuf::from),
            path_dirs,
            opt_dirs,
            desktop_dirs,
            appimage_dirs,
            flatpak_dirs,
            tem_dsh: None,
        }
    }
}

fn eh_montagem_appimage(p: &Path) -> bool {
    p.to_string_lossy()
        .split('/')
        .any(|c| c.starts_with(".mount_") || c.starts_with("appimage_extracted_"))
}

fn unir(base: &Path, partes: &[&str]) -> PathBuf {
    let mut p = base.to_path_buf();
    for parte in partes {
        p.push(parte);
    }
    p
}

fn arquivo_executavel(p: &Path, windows: bool) -> bool {
    if !p.is_file() {
        return false;
    }
    if windows {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn achar_no_path(env: &Ambiente, nomes: &[&str]) -> Option<PathBuf> {
    for dir in &env.path_dirs {
        for nome in nomes {
            let p = dir.join(nome);
            if arquivo_executavel(&p, env.windows) {
                return Some(p);
            }
        }
    }
    None
}

fn achar_em_base(base: &Option<PathBuf>, candidatos: &[&[&str]], windows: bool) -> Option<PathBuf> {
    let base = base.as_ref()?;
    for partes in candidatos {
        let p = unir(base, partes);
        if arquivo_executavel(&p, windows) {
            return Some(p);
        }
    }
    None
}

fn achar_em_opt(env: &Ambiente, candidatos: &[&[&str]]) -> Option<PathBuf> {
    for opt in &env.opt_dirs {
        for partes in candidatos {
            let p = unir(opt, partes);
            if arquivo_executavel(&p, false) {
                return Some(p);
            }
        }
    }
    None
}

fn alvo_windows(id: &str, env: &Ambiente) -> Option<Alvo> {
    match id {
        // o mesmo "Open in Claude Code" que o instalador do Claude põe no menu do Explorer
        "claude" => achar_em_base(&env.local_appdata, &[&["AnthropicClaude", "claude.exe"]], true).map(Alvo::exec),
        // o app da Microsoft Store (ChatGPT e Codex viraram um só) expõe este apelido
        "codex" => achar_em_base(&env.local_appdata, &[&["Microsoft", "WindowsApps", "chatgpt-desktop.exe"]], true).map(Alvo::exec),
        "deepseek" => tem_dsh_windows(env).then(|| Alvo::Protocolo("dsh://open".into())),
        "cursor" => achar_em_base(&env.local_appdata, &[&["Programs", "cursor", "Cursor.exe"]], true)
            .or_else(|| achar_em_base(&env.program_files, &[&["cursor", "Cursor.exe"]], true))
            .or_else(|| achar_no_path(env, &["cursor.exe", "Cursor.exe"]))
            .map(Alvo::exec),
        // Nunca procurar `goose.exe` no PATH: esse é o Goose CLI de terminal.
        "goose" => achar_em_base(
            &env.local_appdata,
            &[&["Programs", "Goose", "Goose.exe"], &["Goose", "Goose.exe"]],
            true,
        )
        .or_else(|| achar_em_base(&env.program_files, &[&["Goose", "Goose.exe"]], true))
        .or_else(|| achar_no_path(env, &["goose-desktop.exe"]))
        .map(Alvo::exec),
        // Nunca procurar `opencode.exe` no PATH: esse é o OpenCode CLI (TUI de terminal).
        "opencode" => achar_em_base(
            &env.local_appdata,
            &[&["OpenCode", "OpenCode.exe"], &["Programs", "OpenCode", "OpenCode.exe"]],
            true,
        )
        .or_else(|| achar_em_base(&env.program_files, &[&["OpenCode", "OpenCode.exe"]], true))
        .or_else(|| achar_no_path(env, &["opencode-desktop.exe"]))
        .map(Alvo::exec),
        _ => None,
    }
}

struct RegrasLinux {
    /// Binários inequívocos no PATH (nunca incluir CLIs de terminal como `claude`, `codex`, `goose`, `opencode`).
    bins_path: &'static [&'static str],
    /// Caminhos relativos dentro de `/opt` (ou `opt_dirs` em testes).
    bins_opt: &'static [&'static [&'static str]],
    /// Nomes de arquivos `.desktop` (minúsculos).
    desktops: &'static [&'static str],
    /// Prefixos de arquivos `*.AppImage` (minúsculos).
    appimages: &'static [&'static str],
    /// IDs Flatpak conhecidos.
    flatpaks: &'static [&'static str],
    /// Nome do CLI puro de terminal que NÃO pode ser aceito se vier de um `.desktop` suspeito.
    cli_proibido: Option<&'static str>,
}

fn regras_linux(id: &str) -> Option<RegrasLinux> {
    match id {
        "cursor" => Some(RegrasLinux {
            bins_path: &["cursor"],
            bins_opt: &[&["cursor", "cursor"], &["Cursor", "cursor"], &["Cursor", "Cursor"]],
            desktops: &["cursor.desktop", "com.cursor.cursor.desktop"],
            appimages: &["cursor"],
            flatpaks: &["com.cursor.Cursor"],
            cli_proibido: None,
        }),
        "goose" => Some(RegrasLinux {
            bins_path: &["goose-desktop"],
            bins_opt: &[&["Goose", "goose"], &["Goose", "Goose"], &["goose", "goose"], &["goose-desktop", "goose-desktop"]],
            desktops: &["goose.desktop", "goose-desktop.desktop", "io.github.block.goose.desktop"],
            appimages: &["goose"],
            flatpaks: &["io.github.block.Goose"],
            cli_proibido: Some("goose"),
        }),
        "opencode" => Some(RegrasLinux {
            bins_path: &["opencode-desktop"],
            bins_opt: &[
                &["OpenCode", "opencode-desktop"],
                &["OpenCode", "OpenCode"],
                &["opencode-desktop", "opencode-desktop"],
                &["opencode", "opencode-desktop"],
            ],
            desktops: &["opencode.desktop", "opencode-desktop.desktop", "ai.opencode.opencode.desktop"],
            appimages: &["opencode"],
            flatpaks: &["ai.opencode.OpenCode"],
            cli_proibido: Some("opencode"),
        }),
        "claude" => Some(RegrasLinux {
            bins_path: &["claude-desktop"],
            bins_opt: &[&["Claude", "claude-desktop"], &["claude-desktop", "claude-desktop"]],
            desktops: &["claude-desktop.desktop", "claude.desktop", "com.anthropic.claudedesktop.desktop"],
            appimages: &["claude-desktop", "claude_desktop"],
            flatpaks: &["com.anthropic.ClaudeDesktop", "io.github.aaddrick.claude-desktop"],
            cli_proibido: Some("claude"),
        }),
        "codex" => Some(RegrasLinux {
            bins_path: &["chatgpt-desktop", "codex-desktop"],
            bins_opt: &[&["ChatGPT", "chatgpt-desktop"], &["Codex", "codex-desktop"]],
            desktops: &["chatgpt-desktop.desktop", "codex-desktop.desktop", "chatgpt.desktop", "com.openai.chatgpt.desktop"],
            appimages: &["chatgpt", "codex-desktop", "codex_desktop"],
            flatpaks: &["com.openai.ChatGPT"],
            cli_proibido: Some("codex"),
        }),
        _ => None,
    }
}

fn alvo_linux(id: &str, env: &Ambiente) -> Option<Alvo> {
    if id == "deepseek" {
        return (achar_no_path(env, &["xdg-open"]).is_some() && tem_dsh_linux(env))
            .then(|| Alvo::Protocolo("dsh://open".into()));
    }
    let r = regras_linux(id)?;
    achar_no_path(env, r.bins_path)
        .or_else(|| achar_em_opt(env, r.bins_opt))
        .map(Alvo::exec)
        .or_else(|| achar_em_desktop(env, r.desktops, r.cli_proibido))
        .or_else(|| achar_appimage(env, r.appimages).map(Alvo::exec))
        .or_else(|| achar_flatpak(env, r.flatpaks).map(Alvo::Flatpak))
}

fn alvo_em(id: &str, env: &Ambiente) -> Option<Alvo> {
    if env.windows {
        alvo_windows(id, env)
    } else {
        alvo_linux(id, env)
    }
}

/// Procura um `.desktop` gráfico (não `Terminal=true`, não `NoDisplay=true`, não `Hidden=true`) cujo `Exec=` aponte
/// para um executável existente.
fn achar_em_desktop(env: &Ambiente, nomes: &[&str], cli_proibido: Option<&str>) -> Option<Alvo> {
    for dir in &env.desktop_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut arquivos: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        arquivos.sort();
        for arq in arquivos {
            let Some(nome) = arq.file_name().and_then(|n| n.to_str()) else { continue };
            if !nomes.iter().any(|esperado| nome.eq_ignore_ascii_case(esperado)) {
                continue;
            }
            let Ok(conteudo) = std::fs::read_to_string(&arq) else { continue };
            if let Some(alvo) = parse_desktop_entry(&conteudo, env, cli_proibido) {
                return Some(alvo);
            }
        }
    }
    None
}

fn parse_desktop_entry(conteudo: &str, env: &Ambiente, cli_proibido: Option<&str>) -> Option<Alvo> {
    let mut na_secao = false;
    let mut exec_raw: Option<&str> = None;
    let mut tipo: Option<&str> = None;
    let mut terminal = false;
    let mut oculto = false;

    for linha in conteudo.lines() {
        let l = linha.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') && l.ends_with(']') {
            na_secao = l == "[Desktop Entry]";
            continue;
        }
        if !na_secao {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Exec" => exec_raw = Some(v),
            "Type" => tipo = Some(v),
            "Terminal" => terminal = v.eq_ignore_ascii_case("true"),
            "NoDisplay" | "Hidden" => {
                if v.eq_ignore_ascii_case("true") {
                    oculto = true;
                }
            }
            _ => {}
        }
    }

    if terminal || oculto || tipo.is_some_and(|t| t != "Application") {
        return None;
    }

    let tokens = dividir_exec(exec_raw?);
    let mut limpos: Vec<String> = tokens
        .into_iter()
        .filter(|t| !eh_field_code_desktop(t))
        .collect();
    if limpos.is_empty() {
        return None;
    }

    // Se começar com `env VAR=VAL <programa>`, valida o programa real e mantém `env` + prefixo.
    let (programa, prefixo) = if limpos[0] == "env" || limpos[0].ends_with("/env") {
        let idx_cmd = limpos.iter().enumerate().skip(1).find(|(_, t)| !t.contains('=')).map(|(i, _)| i)?;
        let cmd_real = resolver_binario(&limpos[idx_cmd], env)?;
        if parece_cli_proibido(&cmd_real, cli_proibido) {
            return None;
        }
        let env_bin = resolver_binario(&limpos[0], env)?;
        let pref = limpos.split_off(1);
        (env_bin, pref)
    } else {
        let cmd = resolver_binario(&limpos[0], env)?;
        if parece_cli_proibido(&cmd, cli_proibido) {
            return None;
        }
        let pref = limpos.split_off(1);
        (cmd, pref)
    };

    Some(Alvo::Executavel { programa, prefixo })
}

fn resolver_binario(cmd: &str, env: &Ambiente) -> Option<PathBuf> {
    let p = PathBuf::from(cmd);
    if p.is_absolute() || cmd.contains('/') {
        arquivo_executavel(&p, env.windows).then_some(p)
    } else {
        achar_no_path(env, &[cmd])
    }
}

fn parece_cli_proibido(caminho: &Path, cli_proibido: Option<&str>) -> bool {
    let Some(cli) = cli_proibido else { return false };
    let Some(nome) = caminho.file_name().and_then(|n| n.to_str()) else { return false };
    if nome != cli {
        return false;
    }
    let s = caminho.to_string_lossy().to_lowercase();
    // Aceita só se morar num diretório de bundle gráfico (/opt/, /usr/lib/, .appimage)
    !(s.contains("/opt/") || s.contains("/usr/lib/") || s.ends_with(".appimage"))
}

fn eh_field_code_desktop(tok: &str) -> bool {
    matches!(tok, "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%i" | "%c" | "%k" | "%v" | "%m")
}

/// Divide a linha `Exec=` de um arquivo `.desktop` respeitando aspas e escapes `\\`.
fn dividir_exec(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut atual = String::new();
    let mut aspas: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match aspas {
            Some(q) if c == q => aspas = None,
            Some('"') if c == '\\' => {
                if let Some(prox) = chars.next() {
                    atual.push(prox);
                }
            }
            Some(_) => atual.push(c),
            None => match c {
                '"' | '\'' => aspas = Some(c),
                '\\' => {
                    if let Some(prox) = chars.next() {
                        atual.push(prox);
                    }
                }
                c if c.is_whitespace() => {
                    if !atual.is_empty() {
                        out.push(std::mem::take(&mut atual));
                    }
                }
                _ => atual.push(c),
            },
        }
    }
    if !atual.is_empty() {
        out.push(atual);
    }
    out
}

fn achar_appimage(env: &Ambiente, prefixos: &[&str]) -> Option<PathBuf> {
    let mut candidatos = vec![];
    for dir in &env.appimage_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if !arquivo_executavel(&p, false) {
                continue;
            }
            let Some(nome) = p.file_name().and_then(|n| n.to_str()) else { continue };
            let low = nome.to_lowercase();
            if !low.ends_with(".appimage") {
                continue;
            }
            if prefixos.iter().any(|pref| low.starts_with(pref)) {
                candidatos.push(p);
            }
        }
    }
    // Ordem decrescente pelo nome para escolher a versão mais recente de forma determinística.
    candidatos.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    candidatos.into_iter().next()
}

fn achar_flatpak(env: &Ambiente, ids: &[&str]) -> Option<String> {
    achar_no_path(env, &["flatpak"])?;
    for dir in &env.flatpak_dirs {
        for id in ids {
            if dir.join(id).is_dir() {
                return Some((*id).to_string());
            }
        }
    }
    None
}

fn tem_dsh_linux(env: &Ambiente) -> bool {
    if let Some(v) = env.tem_dsh {
        return v;
    }
    // Primeiro verifica nos `.desktop` locais (rápido e testável; URL handlers podem ter NoDisplay=true).
    for dir in &env.desktop_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Ok(conteudo) = std::fs::read_to_string(&p) {
                if conteudo.lines().any(|l| {
                    let t = l.trim();
                    t.starts_with("MimeType=") && t.contains("x-scheme-handler/dsh")
                }) {
                    return true;
                }
            }
        }
    }
    // Fallback: pergunta ao xdg-mime com ambiente limpo.
    let mut c = std::process::Command::new("xdg-mime");
    c.args(["query", "default", "x-scheme-handler/dsh"]);
    crate::sistema::ambiente_limpo(&mut c);
    c.output()
        .ok()
        .is_some_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
}

fn tem_dsh_windows(env: &Ambiente) -> bool {
    if let Some(v) = env.tem_dsh {
        return v;
    }
    tem_protocolo("dsh")
}

#[cfg(windows)]
fn tem_protocolo(nome: &str) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CLASSES_ROOT, RRF_RT_ANY};
    let mut tam = 0u32;
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, &HSTRING::from(nome), &HSTRING::from("URL Protocol"), RRF_RT_ANY, None, None, Some(&mut tam)).is_ok() }
}

#[cfg(not(windows))]
fn tem_protocolo(_: &str) -> bool {
    false
}

fn args_pasta(id: &str, pasta: &Path) -> Vec<OsString> {
    match id {
        "claude" => vec![OsString::from("--os-entry=folder_verb"), pasta.as_os_str().to_os_string()],
        "codex" => vec![OsString::from("--open-project"), pasta.as_os_str().to_os_string()],
        "cursor" | "opencode" => vec![pasta.as_os_str().to_os_string()],
        _ => vec![],
    }
}

fn montar_comando(id: &str, alvo: &Alvo, pasta: &Path, windows: bool) -> (PathBuf, Vec<OsString>) {
    match alvo {
        Alvo::Protocolo(url) => {
            if windows {
                // protocolo: o Windows decide quem abre (sem passar pelo cmd, que estragaria o link)
                (
                    PathBuf::from("rundll32"),
                    vec![OsString::from("url.dll,FileProtocolHandler"), OsString::from(url)],
                )
            } else {
                (PathBuf::from("xdg-open"), vec![OsString::from(url)])
            }
        }
        Alvo::Flatpak(app_id) => {
            let mut args = vec![OsString::from("run"), OsString::from(app_id)];
            args.extend(args_pasta(id, pasta));
            (PathBuf::from("flatpak"), args)
        }
        Alvo::Executavel { programa, prefixo } => {
            let mut args: Vec<OsString> = prefixo.iter().map(OsString::from).collect();
            args.extend(args_pasta(id, pasta));
            (programa.clone(), args)
        }
    }
}

fn listar_em(env: &Ambiente) -> Vec<Value> {
    APPS.iter()
        .filter(|a| alvo_em(a.id, env).is_some())
        .map(|a| json!({ "id": a.id, "nome": a.nome, "pasta": a.pasta }))
        .collect()
}

/// Os apps instalados: `{ id, nome, pasta }`; `pasta: false` quando o app não aceita abrir numa pasta (abre a janela
/// e a pessoa escolhe a pasta lá dentro).
pub fn listar() -> Vec<Value> {
    listar_em(&Ambiente::atual())
}

/// Abre o app na pasta. Devolve se a pasta foi junto (em apps que não aceitam argumento de pasta, devolve `false`).
pub fn abrir(id: &str, pasta: &Path) -> Result<bool, String> {
    let app = APPS
        .iter()
        .find(|a| a.id == id)
        .ok_or_else(|| format!("o app \"{id}\" não é conhecido"))?;
    let env = Ambiente::atual();
    let alvo = alvo_em(id, &env).ok_or_else(|| format!("o app \"{id}\" não está instalado"))?;
    let (programa, args) = montar_comando(id, &alvo, pasta, env.windows);
    let mut c = std::process::Command::new(programa);
    c.args(args);
    c.current_dir(pasta);
    crate::sistema::ambiente_limpo(&mut c);
    c.spawn().map_err(|e| e.to_string())?;
    Ok(app.pasta)
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct PastaTemp(PathBuf);

    impl PastaTemp {
        fn nova() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("atelier-apps-teste-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for PastaTemp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn criar_exec(p: &Path) {
        if let Some(pai) = p.parent() {
            fs::create_dir_all(pai).unwrap();
        }
        fs::write(p, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn env_linux_vazio(tmp: &PastaTemp) -> Ambiente {
        let base = tmp.path();
        let path_dir = base.join("bin");
        let opt_dir = base.join("opt");
        let desktop_dir = base.join("applications");
        let appimage_dir = base.join("Applications");
        let flatpak_dir = base.join("flatpak/app");
        for d in [&path_dir, &opt_dir, &desktop_dir, &appimage_dir, &flatpak_dir] {
            fs::create_dir_all(d).unwrap();
        }
        Ambiente {
            windows: false,
            local_appdata: None,
            program_files: None,
            path_dirs: vec![path_dir],
            opt_dirs: vec![opt_dir],
            desktop_dirs: vec![desktop_dir],
            appimage_dirs: vec![appimage_dir],
            flatpak_dirs: vec![flatpak_dir],
            tem_dsh: Some(false),
        }
    }

    fn env_windows_vazio(tmp: &PastaTemp) -> Ambiente {
        let base = tmp.path();
        let local = base.join("LocalAppData");
        let prog = base.join("ProgramFiles");
        let path_dir = base.join("Path");
        for d in [&local, &prog, &path_dir] {
            fs::create_dir_all(d).unwrap();
        }
        Ambiente {
            windows: true,
            local_appdata: Some(local),
            program_files: Some(prog),
            path_dirs: vec![path_dir],
            opt_dirs: vec![],
            desktop_dirs: vec![],
            appimage_dirs: vec![],
            flatpak_dirs: vec![],
            tem_dsh: Some(false),
        }
    }

    #[test]
    fn linux_vazio_nao_lista_nada() {
        let tmp = PastaTemp::nova();
        let env = env_linux_vazio(&tmp);
        assert!(listar_em(&env).is_empty());
    }

    #[test]
    fn linux_nao_confunde_clis_de_terminal_com_apps_desktop() {
        let tmp = PastaTemp::nova();
        let mut env = env_linux_vazio(&tmp);
        let local_bin = tmp.path().join(".local/bin");
        let opencode_bin = tmp.path().join(".opencode/bin");
        criar_exec(&local_bin.join("claude"));
        criar_exec(&local_bin.join("codex"));
        criar_exec(&local_bin.join("goose"));
        criar_exec(&opencode_bin.join("opencode"));
        env.path_dirs.push(local_bin.clone());
        env.path_dirs.push(opencode_bin.clone());

        // URL handler oculto do Claude Code CLI (como existe em máquinas Linux reais)
        fs::write(
            env.desktop_dirs[0].join("claude-code-url-handler.desktop"),
            "[Desktop Entry]\nType=Application\nName=Claude Code\nExec=claude %u\nNoDisplay=true\n",
        )
        .unwrap();

        // `.desktop` de terminal para opencode TUI
        fs::write(
            env.desktop_dirs[0].join("opencode.desktop"),
            format!("[Desktop Entry]\nType=Application\nName=OpenCode\nExec={}\nTerminal=true\n", opencode_bin.join("opencode").display()),
        )
        .unwrap();

        // `.desktop` gráfico que aponta para o CLI puro em ~/.local/bin/claude
        fs::write(
            env.desktop_dirs[0].join("claude.desktop"),
            format!("[Desktop Entry]\nType=Application\nName=Claude\nExec={}\nTerminal=false\n", local_bin.join("claude").display()),
        )
        .unwrap();

        assert!(listar_em(&env).is_empty(), "nenhum CLI de terminal deve aparecer como app desktop");
    }

    #[test]
    fn linux_detecta_cursor_goose_opencode_claude_codex_e_deepseek() {
        let tmp = PastaTemp::nova();
        let mut env = env_linux_vazio(&tmp);

        // Cursor via binário no PATH
        let cursor_bin = env.path_dirs[0].join("cursor");
        criar_exec(&cursor_bin);

        // Goose via Flatpak
        criar_exec(&env.path_dirs[0].join("flatpak"));
        fs::create_dir_all(env.flatpak_dirs[0].join("io.github.block.Goose")).unwrap();

        // OpenCode via AppImage
        let opencode_ai = env.appimage_dirs[0].join("OpenCode-1.2.3-x86_64.AppImage");
        criar_exec(&opencode_ai);

        // Claude Desktop via `.desktop` apontando para /opt
        let claude_bin = env.opt_dirs[0].join("Claude/claude-desktop");
        criar_exec(&claude_bin);
        fs::write(
            env.desktop_dirs[0].join("claude-desktop.desktop"),
            format!("[Desktop Entry]\nType=Application\nName=Claude\nExec=\"{}\" --ozone-platform-hint=auto %U\nTerminal=false\n", claude_bin.display()),
        )
        .unwrap();

        // ChatGPT/Codex via binário desktop
        let codex_bin = env.path_dirs[0].join("chatgpt-desktop");
        criar_exec(&codex_bin);

        // DeepSeek via handler x-scheme-handler/dsh + xdg-open
        criar_exec(&env.path_dirs[0].join("xdg-open"));
        fs::write(
            env.desktop_dirs[0].join("dsh-handler.desktop"),
            "[Desktop Entry]\nType=Application\nName=DeepSeek Harness\nExec=/opt/dsh/dsh %u\nMimeType=x-scheme-handler/dsh;\nNoDisplay=true\n",
        )
        .unwrap();
        env.tem_dsh = None;

        let ids: Vec<String> = listar_em(&env)
            .iter()
            .filter_map(|v| v["id"].as_str().map(String::from))
            .collect();
        assert_eq!(ids, vec!["claude", "codex", "deepseek", "cursor", "goose", "opencode"]);

        assert_eq!(alvo_em("cursor", &env), Some(Alvo::exec(cursor_bin.clone())));
        assert_eq!(alvo_em("goose", &env), Some(Alvo::Flatpak("io.github.block.Goose".into())));
        assert_eq!(alvo_em("opencode", &env), Some(Alvo::exec(opencode_ai.clone())));
        assert_eq!(alvo_em("deepseek", &env), Some(Alvo::Protocolo("dsh://open".into())));

        // Conferir montagem de comandos sem shell
        let pasta = Path::new("/tmp/meu projeto");
        assert_eq!(
            montar_comando("cursor", &Alvo::exec(cursor_bin.clone()), pasta, false),
            (cursor_bin, vec![OsString::from("/tmp/meu projeto")])
        );
        assert_eq!(
            montar_comando("goose", &Alvo::Flatpak("io.github.block.Goose".into()), pasta, false),
            (PathBuf::from("flatpak"), vec![OsString::from("run"), OsString::from("io.github.block.Goose")])
        );
        assert_eq!(
            montar_comando("opencode", &Alvo::exec(opencode_ai.clone()), pasta, false),
            (opencode_ai, vec![OsString::from("/tmp/meu projeto")])
        );
        assert_eq!(
            montar_comando("deepseek", &Alvo::Protocolo("dsh://open".into()), pasta, false),
            (PathBuf::from("xdg-open"), vec![OsString::from("dsh://open")])
        );
    }

    #[test]
    fn windows_detecta_existentes_e_novos_sem_confundir_clis() {
        let tmp = PastaTemp::nova();
        let mut env = env_windows_vazio(&tmp);

        // CLIs no PATH não devem disparar goose nem opencode
        criar_exec(&env.path_dirs[0].join("goose.exe"));
        criar_exec(&env.path_dirs[0].join("opencode.exe"));
        criar_exec(&env.path_dirs[0].join("claude.exe"));
        criar_exec(&env.path_dirs[0].join("codex.exe"));
        assert!(listar_em(&env).is_empty());

        // Instala os apps desktop nos locais padrão do Windows
        let local = env.local_appdata.clone().unwrap();
        let claude = local.join("AnthropicClaude/claude.exe");
        let codex = local.join("Microsoft/WindowsApps/chatgpt-desktop.exe");
        let cursor = local.join("Programs/cursor/Cursor.exe");
        let goose = local.join("Programs/Goose/Goose.exe");
        let opencode = local.join("OpenCode/OpenCode.exe");
        for p in [&claude, &codex, &cursor, &goose, &opencode] {
            criar_exec(p);
        }
        env.tem_dsh = Some(true);

        let lista = listar_em(&env);
        let ids: Vec<&str> = lista.iter().filter_map(|v| v["id"].as_str()).collect();
        assert_eq!(ids, vec!["claude", "codex", "deepseek", "cursor", "goose", "opencode"]);

        let pasta = Path::new(r"C:\Projetos\teste");
        assert_eq!(
            montar_comando("claude", &Alvo::exec(claude.clone()), pasta, true),
            (claude, vec![OsString::from("--os-entry=folder_verb"), OsString::from(r"C:\Projetos\teste")])
        );
        assert_eq!(
            montar_comando("codex", &Alvo::exec(codex.clone()), pasta, true),
            (codex, vec![OsString::from("--open-project"), OsString::from(r"C:\Projetos\teste")])
        );
        assert_eq!(
            montar_comando("deepseek", &Alvo::Protocolo("dsh://open".into()), pasta, true),
            (PathBuf::from("rundll32"), vec![OsString::from("url.dll,FileProtocolHandler"), OsString::from("dsh://open")])
        );
        assert_eq!(
            montar_comando("cursor", &Alvo::exec(cursor.clone()), pasta, true),
            (cursor, vec![OsString::from(r"C:\Projetos\teste")])
        );
        assert_eq!(
            montar_comando("goose", &Alvo::exec(goose.clone()), pasta, true),
            (goose, vec![])
        );
        assert_eq!(
            montar_comando("opencode", &Alvo::exec(opencode.clone()), pasta, true),
            (opencode, vec![OsString::from(r"C:\Projetos\teste")])
        );
    }

    #[test]
    fn parse_exec_desktop_respeita_aspas_e_tira_field_codes() {
        assert_eq!(
            dividir_exec(r#""/opt/My App/cursor" --flag="a b" %F"#),
            vec!["/opt/My App/cursor", "--flag=a b", "%F"]
        );
    }
}
