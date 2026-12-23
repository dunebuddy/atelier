//! Regras Cross-OS (`Linux ↔ Windows`) para conversas, `Assumir aqui` e hardening de processos (§6.4).
//!
//! - Resolução segura de `cwd` sem `create_dir_all` cego para pastas externas à bancada;
//! - Inspeção de `.mcp.json` e `.claude/settings.json` quanto a caminhos/comandos de outro SO;
//! - Pré-checagem local de CLI, MCPs e mapeamento de `cwd` antes de concluir `Assumir aqui`;
//! - Bloco de contexto automático de retomada (SO anterior → SO atual, shell, `cwd`, aviso sobre
//!   terminais/`localhost:porta` locais e lista discreta de arquivos ainda em download);
//! - Helpers de hardening no Windows (`NoDefaultCurrentDirectoryInExePath=1` + UTF-8 no PowerShell).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agentes;

/// Limite máximo de tamanho ao inspecionar `.mcp.json` e `.claude/settings.json` (512 KiB).
pub const MAX_BYTES_CONFIG_CROSS_OS: u64 = 512 * 1024;

/// Normaliza uma chave de `cwd` (trim, `\` → `/`, sem barras finais supérfluas) para comparação
/// estável em `[local.mapeamento_cwd]`.
pub fn normalizar_chave_cwd(raw: &str) -> String {
    let s = raw.trim().replace('\\', "/");
    if s.is_empty() {
        return String::new();
    }

    // Colapsa barras duplicadas internas preservando prefixo UNC `//` se presente.
    let prefixo_unc = s.starts_with("//");
    let mut out = String::with_capacity(s.len());
    if prefixo_unc {
        out.push_str("//");
    }
    let resto = if prefixo_unc {
        s.trim_start_matches('/')
    } else {
        s.as_str()
    };
    let mut ult_barra = false;
    for ch in resto.chars() {
        if ch == '/' {
            if !ult_barra {
                out.push('/');
            }
            ult_barra = true;
        } else {
            out.push(ch);
            ult_barra = false;
        }
    }

    // Normaliza letra de drive Windows (`c:/...` -> `C:/...`).
    let bytes = out.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive_up = (bytes[0] as char).to_ascii_uppercase();
        out.replace_range(0..1, &drive_up.to_string());
    }

    // Remove barras finais, exceto raiz POSIX `/` ou raiz de drive `C:/`.
    while out.ends_with('/') {
        let eh_raiz_posix = out == "/";
        let eh_raiz_drive = out.len() == 3
            && out.as_bytes()[0].is_ascii_alphabetic()
            && out.as_bytes()[1] == b':'
            && out.as_bytes()[2] == b'/';
        if eh_raiz_posix || eh_raiz_drive {
            break;
        }
        out.pop();
    }
    out
}

/// Resultado da resolução local de um `cwd` de conversa (sem jamais criar pastas externas).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolucaoCwd {
    /// Pasta dentro da própria bancada (pode ser criada com `create_dir_all` se ainda não existir).
    InternoWorkspace(PathBuf),
    /// Pasta externa que já existe localmente como diretório.
    LocalExistente(PathBuf),
    /// Pasta externa resolvida via `[local.mapeamento_cwd]` e existente como diretório no disco.
    MapeadoExistente(PathBuf),
    /// Pasta externa inexistente ou sem mapeamento válido (ou rejeitada por path traversal).
    PrecisaMapear { cwd_origem: String },
}

impl ResolucaoCwd {
    pub fn caminho_resolvido(&self) -> Option<&Path> {
        match self {
            ResolucaoCwd::InternoWorkspace(p)
            | ResolucaoCwd::LocalExistente(p)
            | ResolucaoCwd::MapeadoExistente(p) => Some(p.as_path()),
            ResolucaoCwd::PrecisaMapear { .. } => None,
        }
    }
}

/// Verifica se uma string de caminho contém qualquer componente de path traversal (`..`) ou byte nulo.
pub fn contem_path_traversal(raw: &str) -> bool {
    if raw.contains('\0') {
        return true;
    }
    let norm = raw.replace('\\', "/");
    for seg in norm.split('/') {
        if seg == ".." {
            return true;
        }
    }
    false
}

/// Extrai e valida um caminho relativo seguro (sem `..`, sem raiz, sem prefixo/drive, sem `\0`).
fn caminho_relativo_seguro(rel: &str) -> Option<PathBuf> {
    if rel.contains('\0') || rel.contains(':') {
        return None;
    }
    let norm = rel.replace('\\', "/");
    let mut out = PathBuf::new();
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(s) => {
                let st = s.to_str()?;
                if st.is_empty() || st == "." || st == ".." {
                    return None;
                }
                out.push(st);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// Checa se `alvo_norm` (já normalizado com `normalizar_chave_cwd`) está dentro de `base_norm`
/// (igual ou descendente direto/indireto), retornando o sufixo relativo se estiver.
fn extrair_relativo_se_interno<'a>(alvo_norm: &'a str, base_norm: &str) -> Option<&'a str> {
    if base_norm.is_empty() {
        return None;
    }
    let igual = if cfg!(windows) {
        alvo_norm.eq_ignore_ascii_case(base_norm)
    } else {
        alvo_norm == base_norm
    };
    if igual {
        return Some("");
    }
    let prefixo = if base_norm.ends_with('/') {
        base_norm.to_string()
    } else {
        format!("{base_norm}/")
    };
    let bate = if cfg!(windows) {
        alvo_norm.len() > prefixo.len()
            && alvo_norm[..prefixo.len()].eq_ignore_ascii_case(&prefixo)
    } else {
        alvo_norm.starts_with(&prefixo)
    };
    if bate {
        Some(&alvo_norm[prefixo.len()..])
    } else {
        None
    }
}

/// Resolve um `cwd` de conversa para o filesystem local sem jamais criar diretórios externos.
pub fn resolver_cwd_para_local(
    cwd_origem: &str,
    workspace_dir: &Path,
    mapeamentos: &BTreeMap<String, String>,
) -> ResolucaoCwd {
    let raw = cwd_origem.trim();
    if raw.is_empty() {
        return ResolucaoCwd::InternoWorkspace(workspace_dir.to_path_buf());
    }

    // Bloqueia qualquer tentativa de path traversal (`..`) ou byte nulo.
    if contem_path_traversal(raw) {
        return ResolucaoCwd::PrecisaMapear {
            cwd_origem: raw.to_string(),
        };
    }

    // 1. Prefixo portátil `@bancada` ou `@bancada/...`
    if raw == "@bancada" || raw.starts_with("@bancada/") || raw.starts_with("@bancada\\") {
        let sufixo = raw
            .strip_prefix("@bancada")
            .unwrap_or("")
            .trim_start_matches(['/', '\\']);
        if sufixo.is_empty() {
            return ResolucaoCwd::InternoWorkspace(workspace_dir.to_path_buf());
        }
        return match caminho_relativo_seguro(sufixo) {
            Some(rel) => ResolucaoCwd::InternoWorkspace(workspace_dir.join(rel)),
            None => ResolucaoCwd::PrecisaMapear {
                cwd_origem: raw.to_string(),
            },
        };
    }

    // 2. Caminho absoluto interno à `bancada_dir` (ou sua forma canonicalizada)
    let alvo_norm = normalizar_chave_cwd(raw);
    let mut bases_workspace = vec![normalizar_chave_cwd(&workspace_dir.to_string_lossy())];
    if let Ok(canon) = workspace_dir.canonicalize() {
        let canon_norm = normalizar_chave_cwd(&canon.to_string_lossy());
        if !bases_workspace.contains(&canon_norm) {
            bases_workspace.push(canon_norm);
        }
    }
    for base in &bases_workspace {
        if let Some(rel_str) = extrair_relativo_se_interno(&alvo_norm, base) {
            if rel_str.is_empty() {
                return ResolucaoCwd::InternoWorkspace(workspace_dir.to_path_buf());
            }
            return match caminho_relativo_seguro(rel_str) {
                Some(rel) => ResolucaoCwd::InternoWorkspace(workspace_dir.join(rel)),
                None => ResolucaoCwd::PrecisaMapear {
                    cwd_origem: raw.to_string(),
                },
            };
        }
    }

    // 3. Caminho absoluto já existente localmente como diretório
    let p_local = Path::new(raw);
    if p_local.is_absolute() && p_local.is_dir() {
        return ResolucaoCwd::LocalExistente(p_local.to_path_buf());
    }

    // 4. Mapeamento local explícito (`[local.mapeamento_cwd]`) apontando para diretório existente
    let destino_mapeado = mapeamentos.get(&alvo_norm).or_else(|| {
        mapeamentos
            .iter()
            .find(|(k, _)| normalizar_chave_cwd(k) == alvo_norm)
            .map(|(_, v)| v)
    });
    if let Some(dest) = destino_mapeado {
        let dest_trim = dest.trim();
        if !dest_trim.is_empty() && !contem_path_traversal(dest_trim) {
            let p_dest = Path::new(dest_trim);
            if p_dest.is_dir() {
                return ResolucaoCwd::MapeadoExistente(p_dest.to_path_buf());
            }
        }
    }

    // 5. Qualquer outro caminho externo inexistente precisa de mapeamento explícito
    ResolucaoCwd::PrecisaMapear {
        cwd_origem: raw.to_string(),
    }
}

/// Lê um arquivo relativo dentro de `cwd` com proteção contra symlinks e limite de tamanho (512 KiB).
fn ler_arquivo_config_seguro(cwd: &Path, partes: &[&str]) -> Option<String> {
    let mut atual = cwd.to_path_buf();
    for (idx, parte) in partes.iter().enumerate() {
        atual.push(parte);
        let meta = std::fs::symlink_metadata(&atual).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        let eh_ultimo = idx + 1 == partes.len();
        if eh_ultimo {
            if !meta.file_type().is_file() || meta.len() > MAX_BYTES_CONFIG_CROSS_OS {
                return None;
            }
        } else if !meta.file_type().is_dir() {
            return None;
        }
    }
    let bytes = std::fs::read(&atual).ok()?;
    if bytes.len() as u64 > MAX_BYTES_CONFIG_CROSS_OS {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn eh_delimitador_antes(b: Option<u8>) -> bool {
    match b {
        None => true,
        Some(c) => matches!(
            c,
            b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b'=' | b',' | b'[' | b'{' | b'(' | b';'
        ),
    }
}

fn eh_delimitador_depois(b: Option<u8>) -> bool {
    match b {
        None => true,
        Some(c) => matches!(
            c,
            b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b']' | b'}' | b')' | b';'
        ),
    }
}

fn contem_drive_windows(texto: &str) -> bool {
    let bytes = texto.as_bytes();
    if bytes.len() < 3 {
        return false;
    }
    for i in 0..bytes.len() - 2 {
        if bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && bytes[i + 2] == b'\\'
            && eh_delimitador_antes(if i == 0 { None } else { Some(bytes[i - 1]) })
        {
            return true;
        }
    }
    false
}

fn contem_extensao(texto_lower: &str, ext: &str) -> bool {
    let bytes = texto_lower.as_bytes();
    let mut inicio = 0usize;
    while let Some(pos) = texto_lower[inicio..].find(ext) {
        let abs = inicio + pos;
        let fim = abs + ext.len();
        let depois = bytes.get(fim).copied();
        if eh_delimitador_depois(depois) {
            return true;
        }
        inicio = abs + 1;
    }
    false
}

fn contem_token_palavra(texto_lower: &str, palavra: &str) -> bool {
    let bytes = texto_lower.as_bytes();
    let mut inicio = 0usize;
    while let Some(pos) = texto_lower[inicio..].find(palavra) {
        let abs = inicio + pos;
        let antes = if abs == 0 { None } else { Some(bytes[abs - 1]) };
        let depois = bytes.get(abs + palavra.len()).copied();
        let antes_ok = eh_delimitador_antes(antes) || matches!(antes, Some(b'/' | b'\\'));
        let depois_ok = eh_delimitador_depois(depois) || matches!(depois, Some(b'.'));
        if antes_ok && depois_ok {
            return true;
        }
        inicio = abs + 1;
    }
    false
}

fn detectar_padroes_outro_so(conteudo: &str, os_atual: &str) -> Vec<&'static str> {
    let lower = conteudo.to_ascii_lowercase();
    let mut achados: Vec<&'static str> = Vec::new();

    if !os_atual.eq_ignore_ascii_case("windows") {
        if contem_drive_windows(conteudo) {
            achados.push("caminho com letra de drive Windows (ex.: C:\\)");
        }
        if contem_extensao(&lower, ".exe") {
            achados.push(".exe");
        }
        if contem_extensao(&lower, ".bat") {
            achados.push(".bat");
        }
        if contem_extensao(&lower, ".cmd") {
            achados.push(".cmd");
        }
        if contem_extensao(&lower, ".ps1") {
            achados.push(".ps1");
        }
        if contem_token_palavra(&lower, "powershell") {
            achados.push("powershell");
        }
        if contem_token_palavra(&lower, "pwsh.exe") {
            achados.push("pwsh.exe");
        }
    } else {
        if conteudo.contains("/usr/bin/env") {
            achados.push("/usr/bin/env");
        }
        if conteudo.contains("/usr/") {
            achados.push("/usr/");
        }
        if conteudo.contains("/home/") {
            achados.push("/home/");
        }
        if conteudo.contains("/bin/") {
            achados.push("/bin/");
        }
        if conteudo.contains("/opt/") {
            achados.push("/opt/");
        }
        if contem_extensao(&lower, ".sh") {
            achados.push(".sh");
        }
        if contem_token_palavra(&lower, "bash") {
            achados.push("bash");
        }
    }

    achados
}

/// Inspeciona `<cwd>/.mcp.json` e `<cwd>/.claude/settings.json` (se existirem, forem arquivos
/// regulares sem symlinks e `<= 512 KiB`) detectando caminhos/comandos específicos de outro SO.
pub fn inspecionar_configs_cross_os(cwd: &Path, os_atual: &str) -> Vec<String> {
    let alvos: [(&str, &[&str]); 2] = [
        (".mcp.json", &[".mcp.json"]),
        (".claude/settings.json", &[".claude", "settings.json"]),
    ];
    let mut avisos = Vec::new();
    for (rotulo, partes) in alvos {
        let Some(conteudo) = ler_arquivo_config_seguro(cwd, partes) else {
            continue;
        };
        let padroes = detectar_padroes_outro_so(&conteudo, os_atual);
        if !padroes.is_empty() {
            avisos.push(format!(
                "O arquivo '{rotulo}' contém caminhos ou comandos específicos de outro sistema operacional ({}). Revise antes de executar ferramentas/hooks nesta máquina.",
                padroes.join(", ")
            ));
        }
    }
    avisos
}

/// Verifica servidores stdio declarados em `<cwd>/.mcp.json` cujos executáveis não estão
/// disponíveis localmente nesta máquina.
///
/// Comandos claramente específicos de outro SO (ex.: `C:\tools\srv.exe` no Linux ou
/// `/home/paulo/srv.sh` no Windows) são sinalizados como aviso explícito em
/// [`inspecionar_configs_cross_os`] em vez de travar permanentemente a assunção cross-OS.
fn verificar_mcps_faltando_em_cwd(cwd: &Path, os_atual: &str) -> Vec<String> {
    let Some(conteudo) = ler_arquivo_config_seguro(cwd, &[".mcp.json"]) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&conteudo) else {
        return Vec::new();
    };
    let Some(servidores) = json.get("mcpServers").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut faltando = BTreeSet::new();
    for (nome, cfg) in servidores {
        let Some(cmd) = cfg.get("command").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if cmd.is_empty() {
            continue;
        }
        if !detectar_padroes_outro_so(cmd, os_atual).is_empty() {
            continue;
        }
        let tem_separador = cmd.contains('/') || cmd.contains('\\') || cmd.contains(':');
        let existe = if tem_separador {
            Path::new(cmd).is_file()
        } else {
            agentes::achar(cmd).is_some()
        };
        if !existe {
            faltando.insert(nome.clone());
        }
    }
    faltando.into_iter().collect()
}

/// Resultado da pré-checagem local de CLI, MCPs e `cwd` antes de assumir uma conversa.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PreChecagemLocal {
    pub cli_ok: bool,
    pub cli_motivo: Option<String>,
    pub mcps_faltando: Vec<String>,
    pub precisa_mapear_cwd: bool,
    pub cwd_origem: Option<String>,
    pub cwd_resolvido: Option<PathBuf>,
    pub avisos_cross_os: Vec<String>,
}

/// Executa a pré-checagem local de CLI, MCPs, resolução de `cwd` e avisos cross-OS.
pub fn pre_checar_local(
    agente_id: &str,
    cwd_origem: Option<&str>,
    workspace_dir: &Path,
    mapeamentos: &BTreeMap<String, String>,
    os_atual: &str,
    ultimo_os: &str,
) -> PreChecagemLocal {
    pre_checar_local_com_override(
        agente_id,
        cwd_origem,
        workspace_dir,
        mapeamentos,
        os_atual,
        ultimo_os,
        None,
    )
}

/// Variante de [`pre_checar_local`] com `cli_disponivel_override` para testes determinísticos.
pub fn pre_checar_local_com_override(
    agente_id: &str,
    cwd_origem: Option<&str>,
    workspace_dir: &Path,
    mapeamentos: &BTreeMap<String, String>,
    os_atual: &str,
    ultimo_os: &str,
    cli_disponivel_override: Option<bool>,
) -> PreChecagemLocal {
    let (cli_ok, cli_motivo) = match cli_disponivel_override {
        Some(true) => (true, None),
        Some(false) => (
            false,
            Some(format!(
                "O CLI do agente {} não está instalado ou pronto nesta máquina.",
                agentes::nome(agente_id)
            )),
        ),
        None => {
            let sit = agentes::situacao();
            match sit.into_iter().find(|s| s["id"].as_str() == Some(agente_id)) {
                Some(s) => {
                    let instalado = s["instalado"].as_bool().unwrap_or(false);
                    let pronto = s["pronto"].as_bool().unwrap_or(false);
                    if instalado && pronto {
                        (true, None)
                    } else {
                        let falta = s["falta"]
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| {
                                format!(
                                    "O agente {} não está pronto nesta máquina.",
                                    agentes::nome(agente_id)
                                )
                            });
                        (false, Some(falta))
                    }
                }
                None => (
                    false,
                    Some(format!("Agente desconhecido nesta máquina: '{agente_id}'.")),
                ),
            }
        }
    };

    let cwd_origem_limpo = cwd_origem
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let resolucao = resolver_cwd_para_local(
        cwd_origem_limpo.as_deref().unwrap_or(""),
        workspace_dir,
        mapeamentos,
    );
    let (precisa_mapear_cwd, cwd_resolvido) = match resolucao {
        ResolucaoCwd::PrecisaMapear { .. } => (true, None),
        outro => (false, outro.caminho_resolvido().map(Path::to_path_buf)),
    };

    let mut avisos_cross_os = Vec::new();
    let ultimo_os_limpo = ultimo_os.trim();
    if !ultimo_os_limpo.is_empty() && !ultimo_os_limpo.eq_ignore_ascii_case(os_atual) {
        avisos_cross_os.push(format!(
            "Esta conversa estava em {} e será retomada em {}. Revise caminhos locais, shell e scripts antes de executar comandos.",
            ultimo_os_limpo, os_atual
        ));
    }

    let mcps_faltando = if let Some(ref p) = cwd_resolvido {
        avisos_cross_os.extend(inspecionar_configs_cross_os(p, os_atual));
        verificar_mcps_faltando_em_cwd(p, os_atual)
    } else {
        Vec::new()
    };

    PreChecagemLocal {
        cli_ok,
        cli_motivo,
        mcps_faltando,
        precisa_mapear_cwd,
        cwd_origem: cwd_origem_limpo,
        cwd_resolvido,
        avisos_cross_os,
    }
}

/// Monta o bloco curto de contexto automático de retomada injetado no primeiro prompt após
/// `Assumir aqui` ou troca de SO/dispositivo (§6.4).
pub fn montar_contexto_retomada_cross_os(
    ultimo_os: &str,
    os_atual: &str,
    shell_atual: &str,
    cwd_local: &str,
    arquivos_em_download: &[String],
) -> String {
    let mut linhas = Vec::new();
    let ult = ultimo_os.trim();
    let atual = os_atual.trim();
    let trocou_so = !ult.is_empty() && !ult.eq_ignore_ascii_case(atual);

    if trocou_so {
        linhas.push(format!(
            "- Ambiente retomado: {ult} → {atual} | shell atual: {shell_atual} | pasta local: {cwd_local}"
        ));
        linhas.push(format!(
            "- Troca de sistema operacional: adapte caminhos, comandos do shell e scripts (.sh ↔ .ps1) para {atual}."
        ));
    } else {
        linhas.push(format!(
            "- Ambiente local: {atual} | shell atual: {shell_atual} | pasta local: {cwd_local}"
        ));
    }

    linhas.push(
        "- Importante: terminais abertos, processos em segundo plano e servidores locais (localhost:porta) do outro computador não vieram junto."
            .to_string(),
    );

    let pendentes: Vec<&str> = arquivos_em_download
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !pendentes.is_empty() {
        linhas.push(format!(
            "- Arquivos ainda em download neste computador: {}",
            pendentes.join(", ")
        ));
    }

    linhas.join("\n")
}

/// Variável de ambiente de hardening no Windows (§6.4): impede sequestro de binário pela pasta atual.
pub fn env_hardening_windows() -> (&'static str, &'static str) {
    ("NoDefaultCurrentDirectoryInExePath", "1")
}

/// Comando de inicialização UTF-8 para sessões PowerShell / `pwsh` no Windows (§6.4).
pub fn comando_utf8_powershell() -> &'static str {
    "[Console]::InputEncoding=[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); if ($PSVersionTable.PSVersion.Major -ge 6) { $PSDefaultParameterValues['*:Encoding']='utf8' }"
}

#[cfg(test)]
mod testes {
    use super::*;

    struct PastaTemp(PathBuf);

    impl PastaTemp {
        fn nova(nome: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "atelier-cross-os-{nome}-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for PastaTemp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolver_cwd_interno_externo_mapeado_e_path_traversal() {
        let tmp = PastaTemp::nova("cwd");
        let workspace = tmp.0.join("bancada");
        std::fs::create_dir_all(&workspace).unwrap();
        let proj_local = tmp.0.join("meu-projeto");
        std::fs::create_dir_all(&proj_local).unwrap();

        let mut mapa = BTreeMap::new();

        // 1. Interno à bancada (vazio, @bancada/... e caminho absoluto dentro da bancada)
        assert_eq!(
            resolver_cwd_para_local("", &workspace, &mapa),
            ResolucaoCwd::InternoWorkspace(workspace.clone())
        );
        assert_eq!(
            resolver_cwd_para_local("@bancada/itens/doc-1", &workspace, &mapa),
            ResolucaoCwd::InternoWorkspace(workspace.join("itens").join("doc-1"))
        );
        let sub_workspace = workspace.join("itens").join("novo-doc");
        assert_eq!(
            resolver_cwd_para_local(&sub_workspace.to_string_lossy(), &workspace, &mapa),
            ResolucaoCwd::InternoWorkspace(sub_workspace.clone())
        );
        assert!(!sub_workspace.exists(), "resolver_cwd_para_local não deve criar diretórios");

        // 2. Externo inexistente retorna PrecisaMapear e NÃO cria nada no disco
        let externo_win = r"C:\Users\paulo\projetos\inexistente-xyz";
        assert_eq!(
            resolver_cwd_para_local(externo_win, &workspace, &mapa),
            ResolucaoCwd::PrecisaMapear {
                cwd_origem: externo_win.to_string()
            }
        );
        assert!(!Path::new(externo_win).exists());

        // 3. Externo já existente localmente retorna LocalExistente
        assert_eq!(
            resolver_cwd_para_local(&proj_local.to_string_lossy(), &workspace, &mapa),
            ResolucaoCwd::LocalExistente(proj_local.clone())
        );

        // 4. Mapeamento salvo resolve caminho de outro SO para diretório local existente
        mapa.insert(
            normalizar_chave_cwd(externo_win),
            proj_local.to_string_lossy().to_string(),
        );
        assert_eq!(
            resolver_cwd_para_local(r"c:/Users/paulo/projetos/inexistente-xyz/", &workspace, &mapa),
            ResolucaoCwd::MapeadoExistente(proj_local.clone())
        );

        // 5. Path traversal `../` é estritamente bloqueado
        let trav1 = "@bancada/../meu-projeto";
        assert!(matches!(
            resolver_cwd_para_local(trav1, &workspace, &mapa),
            ResolucaoCwd::PrecisaMapear { .. }
        ));
        let trav2 = format!("{}/../meu-projeto", workspace.display());
        assert!(matches!(
            resolver_cwd_para_local(&trav2, &workspace, &mapa),
            ResolucaoCwd::PrecisaMapear { .. }
        ));
    }

    #[test]
    fn inspecionar_configs_cross_os_detecta_windows_no_linux_e_linux_no_windows() {
        let tmp = PastaTemp::nova("configs");
        let claude_dir = tmp.0.join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();

        // Arquivos com padrões Windows -> avisados quando os_atual == "linux"
        std::fs::write(
            tmp.0.join(".mcp.json"),
            r#"{"mcpServers":{"local":{"command":"C:\\Tools\\srv.exe","args":["--run"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            claude_dir.join("settings.json"),
            r#"{"hooks":{"PreToolUse":[{"command":"powershell -File C:\\hooks\\check.ps1"}]}}"#,
        )
        .unwrap();

        let avisos_linux = inspecionar_configs_cross_os(&tmp.0, "linux");
        assert_eq!(avisos_linux.len(), 2, "esperava 2 avisos no Linux: {avisos_linux:?}");
        assert!(avisos_linux[0].contains(".mcp.json"));
        assert!(avisos_linux[1].contains(".claude/settings.json"));

        // Arquivos com padrões Linux -> avisados quando os_atual == "windows"
        std::fs::write(
            tmp.0.join(".mcp.json"),
            r#"{"mcpServers":{"local":{"command":"/usr/bin/env","args":["bash","/home/paulo/srv.sh"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            claude_dir.join("settings.json"),
            r#"{"hooks":{"PreToolUse":[{"command":"/home/paulo/hooks/pre.sh"}]}}"#,
        )
        .unwrap();

        let avisos_win = inspecionar_configs_cross_os(&tmp.0, "windows");
        assert_eq!(avisos_win.len(), 2, "esperava 2 avisos no Windows: {avisos_win:?}");
        assert!(avisos_win[0].contains(".mcp.json"));
        assert!(avisos_win[1].contains(".claude/settings.json"));
    }

    #[test]
    fn montar_contexto_retomada_cross_os_inclui_troca_so_shell_cwd_localhost_e_downloads() {
        let txt = montar_contexto_retomada_cross_os(
            "linux",
            "windows",
            "powershell",
            r"C:\Users\paulo\projects\atelier",
            &["itens/doc-1/video.mp4".into(), "itens/doc-1/dados.bin".into()],
        );
        assert!(txt.contains("linux → windows"), "faltou troca de SO: {txt}");
        assert!(txt.contains("powershell"), "faltou shell: {txt}");
        assert!(txt.contains(r"C:\Users\paulo\projects\atelier"), "faltou cwd: {txt}");
        assert!(txt.contains("localhost:porta"), "faltou aviso localhost: {txt}");
        assert!(txt.contains(".sh ↔ .ps1"), "faltou orientação de scripts: {txt}");
        assert!(
            txt.contains("itens/doc-1/video.mp4, itens/doc-1/dados.bin"),
            "faltou lista de arquivos em download: {txt}"
        );
    }

    #[test]
    fn helpers_hardening_windows_e_utf8_powershell() {
        assert_eq!(
            env_hardening_windows(),
            ("NoDefaultCurrentDirectoryInExePath", "1")
        );
        let ps = comando_utf8_powershell();
        assert!(ps.contains("[Console]::InputEncoding=[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false)"));
        assert!(ps.contains("if ($PSVersionTable.PSVersion.Major -ge 6) { $PSDefaultParameterValues['*:Encoding']='utf8' }"));
    }

    #[test]
    fn pre_checar_local_bloqueia_cli_ausente_e_cwd_nao_mapeado() {
        let tmp = PastaTemp::nova("precheck");
        let workspace = tmp.0.join("bancada");
        std::fs::create_dir_all(&workspace).unwrap();
        let mapa = BTreeMap::new();

        let r = pre_checar_local_com_override(
            "claude",
            Some(r"C:\Users\paulo\nao-existe-aqui"),
            &workspace,
            &mapa,
            "linux",
            "windows",
            Some(false),
        );
        assert!(!r.cli_ok);
        assert!(r.cli_motivo.is_some());
        assert!(r.precisa_mapear_cwd);
        assert!(r.cwd_resolvido.is_none());
        assert!(r.avisos_cross_os.iter().any(|a| a.contains("windows") && a.contains("linux")));
    }

    #[test]
    fn mcp_de_outro_so_vira_aviso_cross_os_enquanto_mcp_nativo_ausente_continua_bloqueando() {
        let tmp = PastaTemp::nova("mcp-cross-os");
        let workspace = tmp.0.join("bancada");
        let proj_win_mcp = tmp.0.join("proj-win-mcp");
        let proj_linux_mcp = tmp.0.join("proj-linux-mcp");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&proj_win_mcp).unwrap();
        std::fs::create_dir_all(&proj_linux_mcp).unwrap();

        std::fs::write(
            proj_win_mcp.join(".mcp.json"),
            r#"{"mcpServers":{"win_only":{"command":"C:\\tools\\srv.exe"}}}"#,
        )
        .unwrap();
        std::fs::write(
            proj_linux_mcp.join(".mcp.json"),
            r#"{"mcpServers":{"linux_missing":{"command":"binario-mcp-inexistente-atelier-xyz"}}}"#,
        )
        .unwrap();

        let mapa = BTreeMap::new();
        let r_win = pre_checar_local_com_override(
            "claude",
            Some(&proj_win_mcp.to_string_lossy()),
            &workspace,
            &mapa,
            "linux",
            "windows",
            Some(true),
        );
        assert!(
            r_win.mcps_faltando.is_empty(),
            "comando específico de outro SO não deve travar assunção em mcps_faltando: {:?}",
            r_win.mcps_faltando
        );
        assert!(
            r_win.avisos_cross_os.iter().any(|a| a.contains(".mcp.json")),
            "deve gerar aviso explícito citando .mcp.json: {:?}",
            r_win.avisos_cross_os
        );

        let r_linux = pre_checar_local_com_override(
            "claude",
            Some(&proj_linux_mcp.to_string_lossy()),
            &workspace,
            &mapa,
            "linux",
            "linux",
            Some(true),
        );
        assert_eq!(r_linux.mcps_faltando, vec!["linux_missing"]);
    }
}
