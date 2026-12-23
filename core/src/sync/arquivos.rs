//! Manifesto de arquivos (`sync_arquivos`), validação cross-OS, exclusões embutidas,
//! parser `.atelierignore` em Rust puro, colisão de caixa, proteção `MOVE/DELETE vs. EDIT`
//! (`.atelier-versoes/`) e persistência atômica no Row-State Log (§7).
//!
//! Este módulo permanece fora de `#[cfg(feature = "rede")]` para que `log.rs`, `aplicador.rs`,
//! `explorador.rs`, `aposentar.rs` e `atelier-mcp` compilem limpos em ambos os builds.

use crate::db::{self, Erro, Res, TxGuard};
use crate::sync::identidade::{Autor, comparar_lww};
use crate::sync::log::{self as sync_log, ChaveLocal};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Tamanho padrão de chunk para fatiamento e hash BLAKE3 (512 KiB).
pub const TAMANHO_CHUNK_PADRAO: usize = 512 * 1024;

/// Pasta estritamente local para preservação de edições locais em conflito (`MOVE/DELETE/OVERWRITE vs. EDIT`).
pub const PASTA_VERSOES_CONFLITO: &str = ".atelier-versoes";

/// `estado_local` de arquivo de terceiro retido na quarentena (bytes fora da bancada; ver `sync::quarentena`).
pub const ESTADO_QUARENTENA: &str = "quarentena";

/// Pasta estritamente local de staging para montagem atômica de downloads P0/P2.
pub const PASTA_STAGING_LOCAL: &str = ".atelier-staging";

/// Metadado de um chunk de arquivo no manifesto (`chunks_json`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChunkInfo {
    pub indice: u32,
    pub blake3: String,
    pub tamanho: u32,
}

/// Espelho tipado de uma linha da tabela `sync_arquivos`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyncArquivo {
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub tamanho_bytes: u64,
    pub sha256_total: String,
    pub chunks: Vec<ChunkInfo>,
    pub executavel: bool,
    pub hlc: String,
    pub device_id: String,
    pub modificado_em: Option<String>,
    pub apagado_em: Option<String>,
    pub ultimo_sha256_sincronizado: Option<String>,
    pub estado_local: String,
    pub staging_baixados: u32,
    /// Caminho relativo efetivo no disco local quando houve renomeação por colisão de caixa
    /// (estritamente local; nunca exportado no payload P1).
    #[serde(default)]
    pub caminho_local_efetivo: Option<String>,
    /// Marca que o arquivo local em disco tem conflito causal/local pendente de preservação em
    /// `.atelier-versoes/` antes de ser sobrescrito na finalização do staging (estritamente local).
    #[serde(default)]
    pub conflito_local_pendente: bool,
    /// `dono_id` de quem originou a versão atual do arquivo (derivado da autoria autenticada da op;
    /// estritamente local, persistido em `sync_meta`). `None` = legado/próprio dono.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origem_dono_id: Option<String>,
    /// `true` quando o arquivo está retido na quarentena (`estado_local = 'quarentena'`);
    /// derivado do estado, nunca exportado como autoridade pela rede.
    #[serde(default)]
    pub em_quarentena: bool,
}

impl SyncArquivo {
    /// Caminho relativo efetivo no disco local (`caminho_local_efetivo` quando houve renomeação
    /// por colisão de caixa, ou `caminho_relativo` no caso normal).
    pub fn caminho_disco_rel(&self) -> &str {
        self.caminho_local_efetivo
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.caminho_relativo)
    }
}

/// Ação de disco pendente de reconciliação pós-commit de uma operação remota em `sync_arquivos` (M3).
/// Acumulada dentro da transação SQLite `BEGIN IMMEDIATE` (sem I/O de disco nem hashing sob o lock)
/// e executada somente após o `COMMIT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcaoDiscoArquivoPendente {
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub caminho_anterior: Option<String>,
    pub caminho_local_anterior: Option<String>,
    pub sha256_total: String,
    pub ultimo_sha256_sincronizado: Option<String>,
    pub foi_apagado: bool,
    pub conflito_causal: bool,
    pub device_id_op: String,
}

/// Resultado da leitura e hash de um arquivo regular em disco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestoDisco {
    pub tamanho_bytes: u64,
    pub sha256_total: String,
    pub chunks: Vec<ChunkInfo>,
    pub modificado_em: Option<String>,
    /// `Some(bool)` em POSIX; `None` no Windows (preserva bit remoto existente).
    pub executavel: Option<bool>,
}

// ---------- Escopo sincronizável ----------

/// Retorna `true` se `caminho_rel` for um pacote `.zip` diretamente dentro de `aposentados/`
/// (sem subpastas).
pub fn eh_arquivo_aposentado_zip(caminho_rel: &str) -> bool {
    if validar_caminho_relativo_arquivo(caminho_rel).is_err() {
        return false;
    }
    let Some(resto) = caminho_rel.strip_prefix("aposentados/") else {
        return false;
    };
    if resto.is_empty() || resto.contains('/') {
        return false;
    }
    let lower = resto.to_ascii_lowercase();
    lower.ends_with(".zip") && resto.len() > 4
}

/// Retorna `true` se `caminho_rel` pertencer ao escopo sincronizável do manifesto:
/// - `itens/<subcaminho>`
/// - `conversas/<conversa_uuid>/<subcaminho>`
/// - `aposentados/<arquivo>.zip` (sem subpastas)
pub fn caminho_no_escopo_manifesto(caminho_rel: &str) -> bool {
    if validar_caminho_relativo_arquivo(caminho_rel).is_err() {
        return false;
    }
    if let Some(resto) = caminho_rel.strip_prefix("itens/") {
        return !resto.is_empty();
    }
    if let Some(resto) = caminho_rel.strip_prefix("conversas/") {
        let Some((conversa_uuid, sub)) = resto.split_once('/') else {
            return false;
        };
        return !conversa_uuid.is_empty() && !sub.is_empty();
    }
    eh_arquivo_aposentado_zip(caminho_rel)
}

// ---------- Sanitização e validação cross-OS ----------

fn eh_nome_reservado_windows(segmento: &str) -> bool {
    let base = segmento.split('.').next().unwrap_or(segmento);
    let upper = base.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Valida um caminho relativo de arquivo para portabilidade segura Linux ↔ Windows:
/// rejeita vazio, absoluto (`/` ou `C:`), `\`, segmentos vazios (`//`), `.`, `..`, `\0`,
/// caracteres inválidos do Windows (`< > : " | ? *` e `< 0x20`), drive letter / ADS (`:`),
/// segmentos terminando em espaço ou `.` e nomes reservados do Windows (case-insensitive,
/// com ou sem extensão).
pub fn validar_caminho_relativo_arquivo(caminho_rel: &str) -> Result<(), String> {
    if caminho_rel.is_empty() {
        return Err("caminho relativo vazio".into());
    }
    if caminho_rel.as_bytes().contains(&0) {
        return Err("caminho contém byte nulo".into());
    }
    if caminho_rel.starts_with('/') {
        return Err("caminho absoluto não é permitido".into());
    }
    if caminho_rel.contains('\\') {
        return Err("barra invertida '\\' não é permitida; use '/'".into());
    }
    if caminho_rel.ends_with('/') {
        return Err("caminho de arquivo não pode terminar com '/'".into());
    }

    for seg in caminho_rel.split('/') {
        if seg.is_empty() {
            return Err("caminho contém segmento vazio ('//')".into());
        }
        if seg == "." || seg == ".." {
            return Err(format!("segmento proibido '{seg}' no caminho"));
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return Err(format!(
                "segmento '{seg}' não pode terminar com espaço ou ponto (incompatível com Windows)"
            ));
        }
        for ch in seg.chars() {
            if (ch as u32) < 0x20
                || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*')
            {
                return Err(format!(
                    "caractere inválido {:?} no segmento '{seg}' (incompatível com Windows)",
                    ch
                ));
            }
        }
        if eh_nome_reservado_windows(seg) {
            return Err(format!(
                "nome reservado do Windows não permitido no segmento '{seg}'"
            ));
        }
    }

    Ok(())
}

/// Aplica prefixo de caminho longo `\\?\` no Windows quando aplicável (evitando falhas de `MAX_PATH`);
/// no-op em Unix.
#[cfg(windows)]
pub fn caminho_longo_disco(caminho: &Path) -> PathBuf {
    let s = caminho.to_string_lossy();
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        return caminho.to_path_buf();
    }
    let normalizado = s.replace('/', r"\");
    if let Some(resto_unc) = normalizado.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{resto_unc}"));
    }
    if caminho.is_absolute() {
        return PathBuf::from(format!(r"\\?\{normalizado}"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        let abs = cwd.join(caminho);
        let abs_s = abs.to_string_lossy().replace('/', r"\");
        if abs_s.starts_with(r"\\?\") || abs_s.starts_with(r"\\.\") {
            return PathBuf::from(abs_s);
        }
        if let Some(resto_unc) = abs_s.strip_prefix(r"\\") {
            return PathBuf::from(format!(r"\\?\UNC\{resto_unc}"));
        }
        return PathBuf::from(format!(r"\\?\{abs_s}"));
    }
    caminho.to_path_buf()
}

/// Aplica prefixo de caminho longo `\\?\` no Windows quando aplicável; no-op em Unix.
#[cfg(not(windows))]
pub fn caminho_longo_disco(caminho: &Path) -> PathBuf {
    caminho.to_path_buf()
}

fn sem_prefixo_win(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(r) if !r.starts_with(r"UNC\") => PathBuf::from(r),
        _ => p,
    }
}

/// Resolve um caminho relativo dentro de `pasta_bancada` garantindo estritamente (A3):
/// 1. `caminho_rel` passa em [`validar_caminho_relativo_arquivo`];
/// 2. `pasta_bancada` é canonicalizada;
/// 3. **Cada componente intermediário e final** já existente no disco é verificado com
///    `fs::symlink_metadata` — qualquer symlink em qualquer nível é rejeitado imediatamente;
/// 4. O ancestral existente mais profundo canonicalizado permanece estritamente dentro de
///    `pasta_bancada` canonicalizada.
pub fn resolver_caminho_seguro_no_workspace(
    pasta_workspace: &Path,
    caminho_rel: &str,
) -> Res<PathBuf> {
    validar_caminho_relativo_arquivo(caminho_rel).map_err(Erro::Invalido)?;
    let raiz_canon = sem_prefixo_win(
        std::fs::canonicalize(caminho_longo_disco(pasta_workspace)).map_err(|e| {
            Erro::Invalido(format!(
                "pasta da bancada inacessível ({}): {e}",
                pasta_workspace.display()
            ))
        })?,
    );

    let mut atual = raiz_canon.clone();
    let mut ultimo_existente = raiz_canon.clone();
    let mut checando_existencia = true;

    for seg in caminho_rel.split('/') {
        atual.push(seg);
        if checando_existencia {
            let longo = caminho_longo_disco(&atual);
            match std::fs::symlink_metadata(&longo) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(Erro::Invalido(format!(
                            "symlink não permitido no caminho da bancada: '{caminho_rel}'"
                        )));
                    }
                    ultimo_existente = atual.clone();
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    checando_existencia = false;
                }
                Err(e) => {
                    return Err(Erro::Invalido(format!(
                        "falha ao inspecionar caminho '{}' na bancada: {e}",
                        caminho_rel
                    )));
                }
            }
        }
    }

    let anc_canon = sem_prefixo_win(
        std::fs::canonicalize(caminho_longo_disco(&ultimo_existente)).map_err(|e| {
            Erro::Invalido(format!(
                "falha ao canonicalizar ancestral de '{caminho_rel}': {e}"
            ))
        })?,
    );
    if !anc_canon.starts_with(&raiz_canon) {
        return Err(Erro::Invalido(format!(
            "caminho '{caminho_rel}' escapa da pasta da bancada"
        )));
    }

    Ok(atual)
}

// ---------- Exclusões obrigatórias embutidas e parser `.atelierignore` ----------

/// Retorna `true` se qualquer segmento do caminho corresponder às exclusões obrigatórias embutidas:
/// `.git`, `node_modules`, `.venv`, `__pycache__`, `target`, `.atelier-versoes`, `.atelier-staging`,
/// `backups`, `.aposentando-*`, `.restaurando-*`, `atelier.db*`, `cofre.db*`, `*.local.*`,
/// `*.tmp`, `*.part`, `*.parcial`.
pub fn eh_excluido_embutido(caminho_rel: &str) -> bool {
    for seg in caminho_rel.split(['/', '\\']) {
        if seg.is_empty() {
            continue;
        }
        let low = seg.to_ascii_lowercase();
        let excluido = matches!(
            low.as_str(),
            ".git"
                | "node_modules"
                | ".venv"
                | "__pycache__"
                | "target"
                | ".atelier-versoes"
                | ".atelier-staging"
                | "backups"
        ) || low.starts_with(".aposentando-")
            || low.starts_with(".restaurando-")
            || low.starts_with("atelier.db")
            || low.starts_with("cofre.db")
            || (low.contains(".local.") && !low.ends_with(".local."))
            || low.ends_with(".tmp")
            || low.ends_with(".part")
            || low.ends_with(".parcial");
        if excluido {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug)]
struct RegraIgnore {
    padrao: String,
    negada: bool,
    ancorada: bool,
    so_dir: bool,
}

/// Conjunto de regras lidas de `.atelierignore` (parser em Rust puro estilo `.gitignore`).
/// Exclusões obrigatórias embutidas ([`eh_excluido_embutido`]) sempre vencem, mesmo diante de `!`.
#[derive(Clone, Debug, Default)]
pub struct RegrasIgnore {
    regras: Vec<RegraIgnore>,
}

impl RegrasIgnore {
    /// Analisa o texto de um arquivo `.atelierignore`.
    pub fn de_texto(texto: &str) -> Self {
        let mut regras = Vec::new();
        for linha_raw in texto.lines() {
            let linha = linha_raw.trim_end_matches(['\r', ' ', '\t']);
            let trimmed = linha.trim_start_matches([' ', '\t']);
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut s = trimmed;
            let negada = if let Some(resto) = s.strip_prefix('!') {
                s = resto;
                true
            } else {
                false
            };
            if s.is_empty() {
                continue;
            }
            let so_dir = if let Some(resto) = s.strip_suffix('/') {
                s = resto;
                true
            } else {
                false
            };
            if s.is_empty() {
                continue;
            }
            let (ancorada, padrao) = if let Some(resto) = s.strip_prefix('/') {
                (true, resto.to_string())
            } else {
                let tem_barra = s.contains('/');
                (tem_barra, s.to_string())
            };
            if padrao.is_empty() {
                continue;
            }
            regras.push(RegraIgnore {
                padrao,
                negada,
                ancorada,
                so_dir,
            });
        }
        Self { regras }
    }

    /// Carrega `<pasta_bancada>/.atelierignore`. Se ausente ou ilegível, devolve regras vazias.
    pub fn carregar(pasta_workspace: &Path) -> Self {
        let arq = caminho_longo_disco(&pasta_workspace.join(".atelierignore"));
        match std::fs::read_to_string(arq) {
            Ok(txt) => Self::de_texto(&txt),
            Err(_) => Self::default(),
        }
    }

    /// Indica se `caminho_rel` deve ser ignorado. Exclusões obrigatórias embutidas sempre retornam `true`.
    pub fn ignora(&self, caminho_rel: &str, eh_dir: bool) -> bool {
        if eh_excluido_embutido(caminho_rel) {
            return true;
        }
        let norm = caminho_rel
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();
        if norm.is_empty() || self.regras.is_empty() {
            return false;
        }

        // Verifica se algum diretório ancestral está ignorado (semântica .gitignore).
        let partes: Vec<&str> = norm.split('/').collect();
        if partes.len() > 1 {
            let mut prefixo = String::new();
            for parte in &partes[..partes.len() - 1] {
                if !prefixo.is_empty() {
                    prefixo.push('/');
                }
                prefixo.push_str(parte);
                if self.avaliar_unico(&prefixo, true) {
                    return true;
                }
            }
        }

        self.avaliar_unico(&norm, eh_dir)
    }

    fn avaliar_unico(&self, caminho_norm: &str, eh_dir: bool) -> bool {
        let basename = caminho_norm.rsplit('/').next().unwrap_or(caminho_norm);
        let mut ignorado = false;
        for r in &self.regras {
            if r.so_dir && !eh_dir {
                continue;
            }
            let casou = if r.ancorada {
                casar_glob(&r.padrao, caminho_norm)
            } else {
                casar_glob(&r.padrao, basename)
            };
            if casou {
                ignorado = !r.negada;
            }
        }
        ignorado
    }
}

/// Matcher glob O(P × T) com memoização suportando `*` (exceto `/`), `?` (exceto `/`)
/// e `**` (incluindo `/`, inclusive zero diretórios para `**/`, `/**/` e `/**`).
fn casar_glob(padrao: &str, texto: &str) -> bool {
    let p: Vec<char> = padrao.chars().collect();
    let t: Vec<char> = texto.chars().collect();
    let plen = p.len();
    let tlen = t.len();
    let mut memo: Vec<Option<bool>> = vec![None; (plen + 1) * (tlen + 1)];

    fn rec(p: &[char], t: &[char], pi: usize, ti: usize, tlen: usize, memo: &mut [Option<bool>]) -> bool {
        let idx = pi * (tlen + 1) + ti;
        if let Some(v) = memo[idx] {
            return v;
        }
        let res = if pi == p.len() {
            ti == t.len()
        } else if pi + 1 < p.len() && p[pi] == '*' && p[pi + 1] == '*' {
            // `**/` casa zero diretórios ou consome até o próximo `/`
            if pi + 2 < p.len() && p[pi + 2] == '/' {
                rec(p, t, pi + 3, ti, tlen, memo)
                    || (ti < t.len() && rec(p, t, pi, ti + 1, tlen, memo))
            } else {
                rec(p, t, pi + 2, ti, tlen, memo)
                    || (ti < t.len() && rec(p, t, pi, ti + 1, tlen, memo))
            }
        } else if p[pi] == '*' {
            rec(p, t, pi + 1, ti, tlen, memo)
                || (ti < t.len() && t[ti] != '/' && rec(p, t, pi, ti + 1, tlen, memo))
        } else if p[pi] == '?' {
            ti < t.len() && t[ti] != '/' && rec(p, t, pi + 1, ti + 1, tlen, memo)
        } else {
            ti < t.len() && p[pi] == t[ti] && rec(p, t, pi + 1, ti + 1, tlen, memo)
        };
        memo[idx] = Some(res);
        res
    }

    rec(&p, &t, 0, 0, tlen, &mut memo)
}

// ---------- Colisão de caixa case-insensitive ----------

/// Comparação determinística para desempate de arquivos por `(hlc DESC, device_id DESC, arquivo_uuid DESC)`.
/// Retorna `Ordering::Greater` quando `a` vence `b`.
pub fn comparar_vencedor_arquivo(
    hlc_a: &str,
    dev_a: &str,
    uuid_a: &str,
    hlc_b: &str,
    dev_b: &str,
    uuid_b: &str,
) -> Ordering {
    comparar_lww(hlc_a, dev_a, hlc_b, dev_b).then_with(|| uuid_a.cmp(uuid_b))
}

fn sufixo_uuid_8(arquivo_uuid: &str) -> String {
    let limpo: String = arquivo_uuid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if limpo.is_empty() {
        "00000000".to_string()
    } else {
        limpo
    }
}

fn separar_base_extensao(nome: &str) -> (&str, &str) {
    match nome.rfind('.') {
        Some(i) if i > 0 => (&nome[..i], &nome[i..]),
        _ => (nome, ""),
    }
}

/// Gera o caminho renomeado para o perdedor de uma colisão de caixa case-insensitive:
/// acrescenta `.<uuid_8chars>` antes da extensão (ou ao final se não houver extensão).
pub fn resolver_nome_colisao_caixa(caminho_rel: &str, arquivo_uuid: &str) -> String {
    let suf = sufixo_uuid_8(arquivo_uuid);
    let (dir, nome) = match caminho_rel.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, caminho_rel),
    };
    let (base, ext) = separar_base_extensao(nome);
    let novo_nome = if ext.is_empty() {
        format!("{base}.{suf}")
    } else {
        format!("{base}.{suf}{ext}")
    };
    match dir {
        Some(d) => format!("{d}/{novo_nome}"),
        None => novo_nome,
    }
}

/// Retorna `true` nas plataformas cujo sistema de arquivos padrão é case-insensitive (Windows/macOS).
pub const fn fs_case_insensitive_padrao() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
}

/// Resolve deterministicamente colisões de caixa sobre uma coleção de arquivos ativos:
/// - Quando `case_insensitive == false` (ex.: Linux), mantém todos os caminhos originais sem renomear;
/// - Quando `case_insensitive == true` (Windows/macOS ou testes determinísticos), o vencedor por
///   `(hlc DESC, device_id DESC, arquivo_uuid DESC)` mantém o nome original e cada perdedor recebe
///   `.<uuid_8chars>` via [`resolver_nome_colisao_caixa`].
/// Retorna mapa `arquivo_uuid -> caminho_efetivo_em_disco`.
pub fn resolver_colisoes_caixa_com_modo(
    ativos: &[SyncArquivo],
    case_insensitive: bool,
) -> HashMap<String, String> {
    if !case_insensitive {
        return ativos
            .iter()
            .map(|a| (a.arquivo_uuid.clone(), a.caminho_relativo.clone()))
            .collect();
    }

    let mut grupos: HashMap<String, Vec<&SyncArquivo>> = HashMap::new();
    for arq in ativos {
        grupos
            .entry(arq.caminho_relativo.to_lowercase())
            .or_default()
            .push(arq);
    }

    let mut resultado = HashMap::with_capacity(ativos.len());
    for mut lista in grupos.into_values() {
        if lista.len() == 1 {
            let a = lista[0];
            resultado.insert(a.arquivo_uuid.clone(), a.caminho_relativo.clone());
            continue;
        }
        // Ordena vencedor primeiro: (hlc DESC, device_id DESC, arquivo_uuid DESC)
        lista.sort_by(|a, b| {
            comparar_vencedor_arquivo(
                &b.hlc,
                &b.device_id,
                &b.arquivo_uuid,
                &a.hlc,
                &a.device_id,
                &a.arquivo_uuid,
            )
        });
        let vencedor = lista[0];
        resultado.insert(
            vencedor.arquivo_uuid.clone(),
            vencedor.caminho_relativo.clone(),
        );
        for perdedor in &lista[1..] {
            resultado.insert(
                perdedor.arquivo_uuid.clone(),
                resolver_nome_colisao_caixa(&perdedor.caminho_relativo, &perdedor.arquivo_uuid),
            );
        }
    }
    resultado
}

/// Resolve deterministicamente colisões de caixa case-insensitive sobre uma coleção de arquivos ativos
/// (equivalente a `resolver_colisoes_caixa_com_modo(ativos, true)`).
pub fn resolver_colisoes_caixa(ativos: &[SyncArquivo]) -> HashMap<String, String> {
    resolver_colisoes_caixa_com_modo(ativos, true)
}

// ---------- Proteção MOVE/DELETE/OVERWRITE vs. EDIT ----------

/// Calcula o SHA-256 hexadecimal (64 chars minúsculos) de um arquivo regular em disco (rejeita symlink).
pub fn calcular_sha256_arquivo(caminho_disco: &Path) -> Res<String> {
    let p = caminho_longo_disco(caminho_disco);
    let meta = std::fs::symlink_metadata(&p)
        .map_err(|e| Erro::Invalido(format!("não li metadados de {}: {e}", caminho_disco.display())))?;
    if meta.file_type().is_symlink() {
        return Err(Erro::Invalido(format!(
            "symlink não permitido: {}",
            caminho_disco.display()
        )));
    }
    if !meta.is_file() {
        return Err(Erro::Invalido(format!(
            "não é um arquivo regular: {}",
            caminho_disco.display()
        )));
    }
    let mut f = File::open(&p)
        .map_err(|e| Erro::Invalido(format!("não abri {}: {e}", caminho_disco.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| Erro::Invalido(format!("erro lendo {}: {e}", caminho_disco.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(bytes_para_hex(&hasher.finalize()))
}

fn bytes_para_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Variante completa de [`preservar_edicao_local_em_versoes`] com suporte a preservação forçada
/// por conflito causal (C1) e validação de symlinks em todos os segmentos intermediários (A3):
///
/// - Valida `caminho_rel` e todos os componentes intermediários via [`resolver_caminho_seguro_na_bancada`];
/// - Quando `forcar_preservar == true`, preserva o arquivo em disco independentemente de
///   `ultimo_sha256_sincronizado`, exceto se `sha_destino_novo` for `Some(sha)` e o arquivo em
///   disco já possuir exatamente o mesmo SHA-256;
/// - Quando `forcar_preservar == false`, preserva se o SHA-256 atual diferir de
///   `ultimo_sha256_sincronizado` (ou se este for `None`).
pub fn preservar_edicao_local_em_versoes_com_forca(
    pasta_workspace: &Path,
    caminho_rel: &str,
    ultimo_sha256_sincronizado: Option<&str>,
    forcar_preservar: bool,
    sha_destino_novo: Option<&str>,
    device_id: &str,
) -> Res<Option<PathBuf>> {
    let origem_logico = resolver_caminho_seguro_no_workspace(pasta_workspace, caminho_rel)?;
    let origem = caminho_longo_disco(&origem_logico);

    let meta = match std::fs::symlink_metadata(&origem) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Erro::Invalido(format!(
                "não li metadados de {}: {e}",
                origem_logico.display()
            )));
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(None);
    }

    let sha_atual = calcular_sha256_arquivo(&origem_logico)?;
    if let Some(sha_novo) = sha_destino_novo
        && sha_novo.eq_ignore_ascii_case(&sha_atual)
    {
        return Ok(None);
    }
    if !forcar_preservar
        && ultimo_sha256_sincronizado.is_some_and(|u| u.eq_ignore_ascii_case(&sha_atual))
    {
        return Ok(None);
    }

    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let dev8: String = {
        let limpo: String = device_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        if limpo.is_empty() {
            "local".to_string()
        } else {
            limpo
        }
    };

    let (dir_rel, nome) = match caminho_rel.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, caminho_rel),
    };
    let (base, ext) = separar_base_extensao(nome);

    let pasta_dest_rel = match dir_rel {
        Some(d) => format!("{PASTA_VERSOES_CONFLITO}/{d}"),
        None => PASTA_VERSOES_CONFLITO.to_string(),
    };
    let pasta_dest_base = resolver_caminho_seguro_no_workspace(pasta_workspace, &pasta_dest_rel)?;
    std::fs::create_dir_all(caminho_longo_disco(&pasta_dest_base)).map_err(|e| {
        Erro::Invalido(format!(
            "não criei pasta de versões {}: {e}",
            pasta_dest_base.display()
        ))
    })?;

    let mut tentativa: u32 = 0;
    let destino_logico = loop {
        let nome_backup = if tentativa == 0 {
            format!("{base}.{ts}-{dev8}{ext}")
        } else {
            format!("{base}.{ts}-{dev8}-{tentativa}{ext}")
        };
        let cand = pasta_dest_base.join(&nome_backup);
        if std::fs::symlink_metadata(caminho_longo_disco(&cand)).is_err() {
            break cand;
        }
        tentativa = tentativa
            .checked_add(1)
            .ok_or_else(|| Erro::Invalido("limite de backups de conflito excedido".into()))?;
    };
    let destino = caminho_longo_disco(&destino_logico);

    if std::fs::rename(&origem, &destino).is_err() {
        std::fs::copy(&origem, &destino).map_err(|e| {
            let _ = std::fs::remove_file(&destino);
            Erro::Invalido(format!(
                "não preservei edição local em {}: {e}",
                destino_logico.display()
            ))
        })?;
        std::fs::remove_file(&origem).map_err(|e| {
            Erro::Invalido(format!(
                "cópia salva em {}, mas falhei ao remover original {}: {e}",
                destino_logico.display(),
                origem_logico.display()
            ))
        })?;
    }

    Ok(Some(destino_logico))
}

/// Se o arquivo em `<pasta_bancada>/<caminho_rel>` existir em disco (sem symlink em nenhum
/// componente) e seu SHA-256 atual diferir de `ultimo_sha256_sincronizado` (ou se este for `None`),
/// move o arquivo atomicamente (com fallback copy+remove) para
/// `<pasta_bancada>/.atelier-versoes/<rel_sem_ext>.<YYYYMMDD-HHMMSS>-<dev8><ext>`,
/// sem jamais sobrescrever um backup já existente.
pub fn preservar_edicao_local_em_versoes(
    pasta_workspace: &Path,
    caminho_rel: &str,
    ultimo_sha256_sincronizado: Option<&str>,
    device_id: &str,
) -> Res<Option<PathBuf>> {
    preservar_edicao_local_em_versoes_com_forca(
        pasta_workspace,
        caminho_rel,
        ultimo_sha256_sincronizado,
        false,
        None,
        device_id,
    )
}

// ---------- Leitura de manifesto em disco e validação de chunks ----------

fn eh_hex_64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Valida coerência de `tamanho_bytes`, `sha256_total` (64 hex) e lista de `ChunkInfo`
/// (índices sequenciais `0..N`, hashes BLAKE3 hex de 64 chars, cada chunk `1..=TAMANHO_CHUNK_PADRAO`
/// e soma exata igual a `tamanho_bytes`).
pub fn validar_chunks_e_hashes(
    tamanho_bytes: u64,
    sha256_total: &str,
    chunks: &[ChunkInfo],
) -> Result<(), String> {
    if !eh_hex_64(sha256_total) {
        return Err("sha256_total deve ter 64 caracteres hexadecimais".into());
    }
    if tamanho_bytes == 0 {
        if !chunks.is_empty() {
            return Err("arquivo de 0 bytes não pode ter chunks".into());
        }
        return Ok(());
    }
    if chunks.is_empty() {
        return Err("arquivo não-vazio exige ao menos um chunk".into());
    }
    let mut soma: u64 = 0;
    for (idx, chunk) in chunks.iter().enumerate() {
        if chunk.indice as usize != idx {
            return Err(format!(
                "índice de chunk fora de ordem: esperado {idx}, recebido {}",
                chunk.indice
            ));
        }
        if !eh_hex_64(&chunk.blake3) {
            return Err(format!(
                "hash blake3 inválido no chunk {}",
                chunk.indice
            ));
        }
        if chunk.tamanho == 0 || (chunk.tamanho as usize) > TAMANHO_CHUNK_PADRAO {
            return Err(format!(
                "tamanho inválido ({}) no chunk {} (máx. {TAMANHO_CHUNK_PADRAO})",
                chunk.tamanho, chunk.indice
            ));
        }
        soma = soma
            .checked_add(chunk.tamanho as u64)
            .ok_or_else(|| "overflow na soma dos tamanhos de chunks".to_string())?;
    }
    if soma != tamanho_bytes {
        return Err(format!(
            "soma dos chunks ({soma}) diverge de tamanho_bytes ({tamanho_bytes})"
        ));
    }
    Ok(())
}

/// Lê um arquivo regular em disco em blocos de `TAMANHO_CHUNK_PADRAO` (512 KiB), rejeitando symlinks,
/// e calcula `chunks` (BLAKE3 hex), `sha256_total`, `tamanho_bytes`, `modificado_em` (RFC3339) e
/// `executavel` (`Some(bool)` em Unix; `None` no Windows).
pub fn calcular_manifesto_disco(caminho_disco: &Path) -> Res<ManifestoDisco> {
    let p = caminho_longo_disco(caminho_disco);
    let meta = std::fs::symlink_metadata(&p)
        .map_err(|e| Erro::Invalido(format!("não li metadados de {}: {e}", caminho_disco.display())))?;
    if meta.file_type().is_symlink() {
        return Err(Erro::Invalido(format!(
            "symlink não é sincronizado: {}",
            caminho_disco.display()
        )));
    }
    if !meta.is_file() {
        return Err(Erro::Invalido(format!(
            "não é um arquivo regular: {}",
            caminho_disco.display()
        )));
    }

    let mut f = File::open(&p)
        .map_err(|e| Erro::Invalido(format!("não abri {}: {e}", caminho_disco.display())))?;
    let mut sha = Sha256::new();
    let mut chunks = Vec::new();
    let mut buf = vec![0u8; TAMANHO_CHUNK_PADRAO];
    let mut total: u64 = 0;
    let mut indice: u32 = 0;

    loop {
        let mut lido = 0usize;
        while lido < TAMANHO_CHUNK_PADRAO {
            let n = f.read(&mut buf[lido..]).map_err(|e| {
                Erro::Invalido(format!("erro lendo {}: {e}", caminho_disco.display()))
            })?;
            if n == 0 {
                break;
            }
            lido += n;
        }
        if lido == 0 {
            break;
        }
        let fatia = &buf[..lido];
        sha.update(fatia);
        let blake3_hex = blake3::hash(fatia).to_hex().to_string();
        chunks.push(ChunkInfo {
            indice,
            blake3: blake3_hex,
            tamanho: lido as u32,
        });
        total += lido as u64;
        indice = indice
            .checked_add(1)
            .ok_or_else(|| Erro::Invalido("arquivo excede o limite de chunks".into()))?;
    }

    let modificado_em = meta.modified().ok().map(|t| {
        chrono::DateTime::<chrono::Utc>::from(t)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    });

    #[cfg(unix)]
    let executavel = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o111 != 0)
    };
    #[cfg(not(unix))]
    let executavel = None;

    Ok(ManifestoDisco {
        tamanho_bytes: total,
        sha256_total: bytes_para_hex(&sha.finalize()),
        chunks,
        modificado_em,
        executavel,
    })
}

/// Variante segura de [`calcular_manifesto_disco`] a partir de um `caminho_rel` dentro de
/// `pasta_bancada`: valida todos os segmentos intermediários contra symlinks via
/// [`resolver_caminho_seguro_na_bancada`] antes de abrir o arquivo (A3).
pub fn calcular_manifesto_disco_no_workspace(
    pasta_workspace: &Path,
    caminho_rel: &str,
) -> Res<ManifestoDisco> {
    let seguro = resolver_caminho_seguro_no_workspace(pasta_workspace, caminho_rel)?;
    calcular_manifesto_disco(&seguro)
}

// ---------- Persistência e consultas em `sync_arquivos` ----------

fn mapear_linha_sync_arquivo(r: &rusqlite::Row<'_>) -> rusqlite::Result<SyncArquivo> {
    let chunks_json: String = r.get(4)?;
    let chunks: Vec<ChunkInfo> = serde_json::from_str(&chunks_json).unwrap_or_default();
    let tamanho_raw: i64 = r.get(2)?;
    let staging_raw: i64 = r.get(12)?;
    let estado_local: String = r.get(11)?;
    Ok(SyncArquivo {
        arquivo_uuid: r.get(0)?,
        caminho_relativo: r.get(1)?,
        tamanho_bytes: tamanho_raw.max(0) as u64,
        sha256_total: r.get(3)?,
        chunks,
        executavel: r.get::<_, i64>(5)? != 0,
        hlc: r.get(6)?,
        device_id: r.get(7)?,
        modificado_em: r.get(8)?,
        apagado_em: r.get(9)?,
        ultimo_sha256_sincronizado: r.get(10)?,
        estado_local: estado_local.clone(),
        staging_baixados: staging_raw.max(0) as u32,
        caminho_local_efetivo: r.get(13)?,
        conflito_local_pendente: r.get::<_, i64>(14)? != 0,
        origem_dono_id: r.get(15)?,
        em_quarentena: estado_local == ESTADO_QUARENTENA,
    })
}

const SQL_SELECT_SYNC_ARQUIVO: &str = "\
    SELECT arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, \
           executavel, hlc, device_id, modificado_em, apagado_em, \
           ultimo_sha256_sincronizado, estado_local, staging_baixados, \
           caminho_local_efetivo, conflito_local_pendente, \
           (SELECT m.valor FROM sync_meta m \
             WHERE m.chave = 'quarentena_origem:' || sync_arquivos.arquivo_uuid) \
    FROM sync_arquivos";

/// Busca uma entrada de `sync_arquivos` pelo `arquivo_uuid` (incluindo apagadas).
pub fn buscar_por_uuid(conn: &Connection, arquivo_uuid: &str) -> Res<Option<SyncArquivo>> {
    let sql = format!("{SQL_SELECT_SYNC_ARQUIVO} WHERE arquivo_uuid = ?1");
    Ok(conn
        .query_row(&sql, [arquivo_uuid], mapear_linha_sync_arquivo)
        .optional()?)
}

/// Busca a entrada ativa (`apagado_em IS NULL`) de `sync_arquivos` pelo caminho lógico do manifesto (`caminho_relativo`).
pub fn buscar_ativo_por_caminho(conn: &Connection, caminho_rel: &str) -> Res<Option<SyncArquivo>> {
    let sql = format!(
        "{SQL_SELECT_SYNC_ARQUIVO} WHERE caminho_relativo = ?1 AND apagado_em IS NULL"
    );
    Ok(conn
        .query_row(&sql, [caminho_rel], mapear_linha_sync_arquivo)
        .optional()?)
}

/// Busca a entrada ativa (`apagado_em IS NULL`) de `sync_arquivos` pelo caminho relativo efetivo
/// no disco (`caminho_local_efetivo`, ou `caminho_relativo` quando `caminho_local_efetivo IS NULL`).
/// Usada pelo watcher e registro local para mapear arquivos renomeados por colisão de caixa (M1)
/// sem jamais criar UUID duplicado nem tombstone falso.
pub fn buscar_ativo_por_caminho_disco(
    conn: &Connection,
    caminho_disco_rel: &str,
) -> Res<Option<SyncArquivo>> {
    let sql = format!(
        "{SQL_SELECT_SYNC_ARQUIVO} \
         WHERE apagado_em IS NULL \
           AND (caminho_local_efetivo = ?1 OR (caminho_local_efetivo IS NULL AND caminho_relativo = ?1))"
    );
    Ok(conn
        .query_row(&sql, [caminho_disco_rel], mapear_linha_sync_arquivo)
        .optional()?)
}

/// Projeção mínima para desempate determinístico de colisão de caixa (M6 — sem `chunks_json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntradaColisaoCaixa {
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub hlc: String,
    pub device_id: String,
}

/// Projeção leve de `sync_arquivos` para listagem no Explorador (M6 — sem trazer nem parsear `chunks_json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumoArquivoExplorador {
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub caminho_local_efetivo: Option<String>,
    pub tamanho_bytes: u64,
    pub modificado_em: Option<String>,
    pub estado_local: String,
    pub staging_baixados: u32,
    pub total_chunks: u32,
}

impl ResumoArquivoExplorador {
    /// Caminho relativo efetivo no disco local (`caminho_local_efetivo` quando houve renomeação
    /// por colisão de caixa, ou `caminho_relativo` no caso normal).
    pub fn caminho_disco_rel(&self) -> &str {
        self.caminho_local_efetivo
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.caminho_relativo)
    }

    /// Total de chunks do arquivo (calculado no SQLite apenas quando `estado_local = 'baixando'`,
    /// com fallback O(1) por `tamanho_bytes / TAMANHO_CHUNK_PADRAO`).
    pub fn total_chunks_efetivo(&self) -> u32 {
        if self.total_chunks > 0 {
            self.total_chunks
        } else if self.tamanho_bytes == 0 {
            0
        } else {
            self.tamanho_bytes.div_ceil(TAMANHO_CHUNK_PADRAO as u64) as u32
        }
    }
}

/// Busca apenas as entradas ativas (`apagado_em IS NULL`) que colidem em caixa com `caminho_rel`
/// (`lower(caminho_relativo) = lower(?1)`), sem carregar nem parsear `chunks_json` (M6).
pub fn buscar_colisoes_caixa_do_caminho(
    conn: &Connection,
    caminho_rel: &str,
) -> Res<Vec<EntradaColisaoCaixa>> {
    let mut st = conn.prepare(
        "SELECT arquivo_uuid, caminho_relativo, hlc, device_id \
         FROM sync_arquivos \
         WHERE apagado_em IS NULL AND lower(caminho_relativo) = lower(?1)",
    )?;
    let lista = st
        .query_map([caminho_rel], |r| {
            Ok(EntradaColisaoCaixa {
                arquivo_uuid: r.get(0)?,
                caminho_relativo: r.get(1)?,
                hlc: r.get(2)?,
                device_id: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lista)
}

/// Resolve o caminho efetivo em disco para `arquivo_uuid` consultando apenas as colisões de
/// caixa do mesmo caminho (`buscar_colisoes_caixa_do_caminho`), evitando carregar a tabela
/// inteira e parsear `chunks_json` a cada arquivo finalizado (elimina O(N²) — M6).
pub fn resolver_caminho_colisao_caixa_no_banco(
    conn: &Connection,
    arquivo_uuid: &str,
    caminho_relativo: &str,
    case_insensitive: bool,
) -> Res<String> {
    if !case_insensitive {
        return Ok(caminho_relativo.to_string());
    }
    let mut candidatos = buscar_colisoes_caixa_do_caminho(conn, caminho_relativo)?;
    if candidatos.len() <= 1 {
        return Ok(caminho_relativo.to_string());
    }
    candidatos.sort_by(|a, b| {
        comparar_vencedor_arquivo(
            &b.hlc,
            &b.device_id,
            &b.arquivo_uuid,
            &a.hlc,
            &a.device_id,
            &a.arquivo_uuid,
        )
    });
    if candidatos[0].arquivo_uuid == arquivo_uuid {
        Ok(caminho_relativo.to_string())
    } else {
        Ok(resolver_nome_colisao_caixa(caminho_relativo, arquivo_uuid))
    }
}

/// Lista entradas ativas (`apagado_em IS NULL`) sob `prefixo_rel` em projeção leve para o
/// Explorador (M6 — sem trazer nem parsear `chunks_json`).
pub fn listar_ativos_resumo_sob_prefixo(
    conn: &Connection,
    prefixo_rel: &str,
) -> Res<Vec<ResumoArquivoExplorador>> {
    let mapear = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ResumoArquivoExplorador> {
        let tamanho_raw: i64 = r.get(3)?;
        let staging_raw: i64 = r.get(6)?;
        let total_chunks_raw: i64 = r.get(7)?;
        Ok(ResumoArquivoExplorador {
            arquivo_uuid: r.get(0)?,
            caminho_relativo: r.get(1)?,
            caminho_local_efetivo: r.get(2)?,
            tamanho_bytes: tamanho_raw.max(0) as u64,
            modificado_em: r.get(4)?,
            estado_local: r.get(5)?,
            staging_baixados: staging_raw.max(0) as u32,
            total_chunks: total_chunks_raw.max(0) as u32,
        })
    };

    let clean = prefixo_rel.replace('\\', "/");
    let clean = clean.trim_matches('/');
    if clean.is_empty() {
        let mut st = conn.prepare(
            "SELECT arquivo_uuid, caminho_relativo, caminho_local_efetivo, tamanho_bytes, \
                    modificado_em, estado_local, staging_baixados, \
                    CASE WHEN estado_local = 'baixando' \
                         THEN COALESCE(json_array_length(chunks_json), 0) \
                         ELSE 0 END \
             FROM sync_arquivos \
             WHERE apagado_em IS NULL \
             ORDER BY caminho_relativo ASC",
        )?;
        let lista = st.query_map([], mapear)?.collect::<Result<Vec<_>, _>>()?;
        return Ok(lista);
    }
    let inicio = format!("{clean}/");
    let fim = format!("{clean}0");
    let mut st = conn.prepare(
        "SELECT arquivo_uuid, caminho_relativo, caminho_local_efetivo, tamanho_bytes, \
                modificado_em, estado_local, staging_baixados, \
                CASE WHEN estado_local = 'baixando' \
                     THEN COALESCE(json_array_length(chunks_json), 0) \
                     ELSE 0 END \
         FROM sync_arquivos \
         WHERE apagado_em IS NULL \
           AND caminho_relativo >= ?1 AND caminho_relativo < ?2 \
         ORDER BY caminho_relativo ASC",
    )?;
    let lista = st
        .query_map(params![inicio, fim], mapear)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lista)
}

/// Lista todas as entradas ativas (`apagado_em IS NULL`) sob `prefixo_rel`.
/// Se `prefixo_rel` estiver vazio, lista todas as entradas ativas da bancada.
pub fn listar_ativos_sob_prefixo(conn: &Connection, prefixo_rel: &str) -> Res<Vec<SyncArquivo>> {
    let clean = prefixo_rel.replace('\\', "/");
    let clean = clean.trim_matches('/');
    if clean.is_empty() {
        let sql = format!(
            "{SQL_SELECT_SYNC_ARQUIVO} WHERE apagado_em IS NULL ORDER BY caminho_relativo ASC"
        );
        let mut st = conn.prepare(&sql)?;
        let lista = st
            .query_map([], mapear_linha_sync_arquivo)?
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(lista);
    }
    // Faixa `[clean/, clean0)` usa diretamente o índice `sync_arquivos_prefixo` (`'/'` = 47, `'0'` = 48).
    let inicio = format!("{clean}/");
    let fim = format!("{clean}0");
    let sql = format!(
        "{SQL_SELECT_SYNC_ARQUIVO} \
         WHERE apagado_em IS NULL \
           AND caminho_relativo >= ?1 AND caminho_relativo < ?2 \
         ORDER BY caminho_relativo ASC"
    );
    let mut st = conn.prepare(&sql)?;
    let lista = st
        .query_map(params![inicio, fim], mapear_linha_sync_arquivo)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lista)
}

/// Atualiza apenas as colunas estritamente locais (`estado_local`, `staging_baixados` e,
/// opcionalmente, `ultimo_sha256_sincronizado`) de uma entrada em `sync_arquivos`.
pub fn atualizar_estado_local(
    conn: &Connection,
    arquivo_uuid: &str,
    estado_local: &str,
    staging_baixados: u32,
    ultimo_sha256_sincronizado: Option<&str>,
) -> Res<()> {
    if !matches!(estado_local, "local" | "remoto" | "baixando" | ESTADO_QUARENTENA) {
        return Err(Erro::Invalido(format!(
            "estado_local inválido para sync_arquivos: '{estado_local}'"
        )));
    }
    match ultimo_sha256_sincronizado {
        Some(sha) => {
            conn.execute(
                "UPDATE sync_arquivos \
                 SET estado_local = ?1, staging_baixados = ?2, ultimo_sha256_sincronizado = ?3 \
                 WHERE arquivo_uuid = ?4",
                params![estado_local, staging_baixados as i64, sha, arquivo_uuid],
            )?;
        }
        None => {
            conn.execute(
                "UPDATE sync_arquivos \
                 SET estado_local = ?1, staging_baixados = ?2 \
                 WHERE arquivo_uuid = ?3",
                params![estado_local, staging_baixados as i64, arquivo_uuid],
            )?;
        }
    }
    Ok(())
}

/// Marca o arquivo como retido na quarentena (`estado_local = 'quarentena'`): os bytes ficam fora da
/// bancada (ver `sync::quarentena`), não são servidos a outros pares nem lidos como "removidos" pelo watcher.
pub fn marcar_quarentena(conn: &Connection, arquivo_uuid: &str, staging_baixados: u32) -> Res<()> {
    conn.execute(
        "UPDATE sync_arquivos \
         SET estado_local = ?1, staging_baixados = ?2 \
         WHERE arquivo_uuid = ?3",
        params![ESTADO_QUARENTENA, staging_baixados as i64, arquivo_uuid],
    )?;
    Ok(())
}

/// Atualiza atomicamente o estado estritamente local após a finalização do staging no disco:
/// define `estado_local = 'local'`, `staging_baixados`, `ultimo_sha256_sincronizado`,
/// `caminho_local_efetivo` (M1) e limpa `conflito_local_pendente = 0` (C1).
pub fn atualizar_pos_finalizacao_local(
    conn: &Connection,
    arquivo_uuid: &str,
    staging_baixados: u32,
    sha256_sincronizado: &str,
    caminho_local_efetivo: Option<&str>,
) -> Res<()> {
    conn.execute(
        "UPDATE sync_arquivos \
         SET estado_local = 'local', \
             staging_baixados = ?1, \
             ultimo_sha256_sincronizado = ?2, \
             caminho_local_efetivo = ?3, \
             conflito_local_pendente = 0 \
         WHERE arquivo_uuid = ?4",
        params![
            staging_baixados as i64,
            sha256_sincronizado,
            caminho_local_efetivo,
            arquivo_uuid
        ],
    )?;
    Ok(())
}

/// Atualiza apenas `caminho_local_efetivo` de uma entrada em `sync_arquivos` (M1).
pub fn atualizar_caminho_local_efetivo(
    conn: &Connection,
    arquivo_uuid: &str,
    caminho_local_efetivo: Option<&str>,
) -> Res<()> {
    conn.execute(
        "UPDATE sync_arquivos SET caminho_local_efetivo = ?1 WHERE arquivo_uuid = ?2",
        params![caminho_local_efetivo, arquivo_uuid],
    )?;
    Ok(())
}

/// Atualiza a flag estritamente local `conflito_local_pendente` de uma entrada em `sync_arquivos` (C1).
pub fn marcar_conflito_local_pendente(
    conn: &Connection,
    arquivo_uuid: &str,
    pendente: bool,
) -> Res<()> {
    conn.execute(
        "UPDATE sync_arquivos SET conflito_local_pendente = ?1 WHERE arquivo_uuid = ?2",
        params![i64::from(pendente), arquivo_uuid],
    )?;
    Ok(())
}

/// Registra ou atualiza um arquivo local em `sync_arquivos` e emite o `upsert` correspondente
/// em `sync_ops` **dentro da mesma transação** (`TxGuard`).
///
/// Regras críticas (C1, A3, M1):
/// - Valida todos os componentes do caminho contra symlinks via [`resolver_caminho_seguro_na_bancada`];
/// - Resolve arquivos renomeados por colisão de caixa via [`buscar_ativo_por_caminho_disco`],
///   preservando `arquivo_uuid`, `caminho_relativo` do manifesto e `caminho_local_efetivo`;
/// - **NUNCA** sobrescreve `ultimo_sha256_sincronizado` com `sha_local` ao registrar edição local
///   (preserva o `ultimo_sha256_sincronizado` anterior, ou `None` se arquivo novo local);
/// - Encadeia `(hlc_anterior, device_anterior)` da linha pré-existente em `sync_ops.contexto_causal`;
/// - No Windows (`executavel = None`), preserva o bit `executavel` pré-existente no banco.
pub fn registrar_arquivo_local(
    conn: &Connection,
    pasta_workspace: &Path,
    caminho_rel: &str,
) -> Res<SyncArquivo> {
    validar_caminho_relativo_arquivo(caminho_rel).map_err(Erro::Invalido)?;
    if !caminho_no_escopo_manifesto(caminho_rel) {
        return Err(Erro::Invalido(format!(
            "caminho fora do escopo do manifesto: '{caminho_rel}'"
        )));
    }
    if eh_excluido_embutido(caminho_rel) {
        return Err(Erro::Invalido(format!(
            "caminho bloqueado pelas exclusões obrigatórias: '{caminho_rel}'"
        )));
    }

    let caminho_disco = resolver_caminho_seguro_no_workspace(pasta_workspace, caminho_rel)?;
    let manifesto = calcular_manifesto_disco(&caminho_disco)?;
    let chunks_json = serde_json::to_string(&manifesto.chunks)
        .map_err(|e| Erro::Invalido(format!("erro serializando chunks_json: {e}")))?;

    let tx = TxGuard::iniciar(conn)?;
    let (device, _) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);

    let existente = buscar_ativo_por_caminho_disco(conn, caminho_rel)?;
    let (
        arquivo_uuid,
        caminho_manifesto,
        caminho_local_efetivo,
        executavel_final,
        ultimo_sync_preservado,
        hlc_ant,
        dev_ant,
        conflito_pendente_preservado,
    ) = match existente {
        Some(ex) => {
            let exec = manifesto.executavel.unwrap_or(ex.executavel);
            if ex.sha256_total == manifesto.sha256_total
                && ex.tamanho_bytes == manifesto.tamanho_bytes
                && ex.executavel == exec
                && ex.estado_local == "local"
            {
                tx.commit()?;
                return Ok(ex);
            }
            // C1-runtime (defesa em profundidade): se a entrada ainda está pendente de download
            // remoto (`estado_local != "local"`) ou com `conflito_local_pendente`, nunca encadeia
            // `(hlc_anterior, device_anterior)` com a op remota nem limpa `conflito_local_pendente`.
            let (hlc_a, dev_a) = if ex.conflito_local_pendente || ex.estado_local != "local" {
                (None, None)
            } else {
                (Some(ex.hlc), Some(ex.device_id))
            };
            (
                ex.arquivo_uuid,
                ex.caminho_relativo,
                ex.caminho_local_efetivo,
                exec,
                ex.ultimo_sha256_sincronizado,
                hlc_a,
                dev_a,
                ex.conflito_local_pendente,
            )
        }
        None => (
            Uuid::new_v4().to_string(),
            caminho_rel.to_string(),
            None,
            manifesto.executavel.unwrap_or(false),
            None,
            None,
            None,
            false,
        ),
    };

    let tamanho_i64 = i64::try_from(manifesto.tamanho_bytes)
        .map_err(|_| Erro::Invalido("tamanho do arquivo excede i64::MAX".into()))?;

    conn.execute(
        "INSERT INTO sync_arquivos \
         (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
          hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, \
          staging_baixados, caminho_local_efetivo, conflito_local_pendente) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, NULL, ?9, 'local', 0, ?10, ?11) \
         ON CONFLICT(arquivo_uuid) DO UPDATE SET \
             caminho_relativo = excluded.caminho_relativo, \
             tamanho_bytes = excluded.tamanho_bytes, \
             sha256_total = excluded.sha256_total, \
             chunks_json = excluded.chunks_json, \
             executavel = excluded.executavel, \
             device_id = excluded.device_id, \
             modificado_em = excluded.modificado_em, \
             apagado_em = NULL, \
             ultimo_sha256_sincronizado = excluded.ultimo_sha256_sincronizado, \
             estado_local = 'local', \
             staging_baixados = 0, \
             caminho_local_efetivo = excluded.caminho_local_efetivo, \
             conflito_local_pendente = excluded.conflito_local_pendente",
        params![
            arquivo_uuid,
            caminho_manifesto,
            tamanho_i64,
            manifesto.sha256_total,
            chunks_json,
            i64::from(executavel_final),
            device.device_id,
            manifesto.modificado_em,
            ultimo_sync_preservado,
            caminho_local_efetivo,
            i64::from(conflito_pendente_preservado),
        ],
    )?;

    sync_log::registrar_upsert(
        conn,
        "sync_arquivos",
        ChaveLocal::Uuid(arquivo_uuid.clone()),
        hlc_ant.as_deref(),
        dev_ant.as_deref(),
        &device,
        &autor,
        Some(pasta_workspace),
    )?;

    let atualizado = buscar_por_uuid(conn, &arquivo_uuid)?
        .ok_or_else(|| Erro::NaoEncontrado(format!("sync_arquivos {arquivo_uuid}")))?;
    tx.commit()?;
    Ok(atualizado)
}

/// Registra a remoção de um arquivo local em `sync_arquivos` (marcando `apagado_em`) e emite
/// o `tombstone` correspondente em `sync_tombstones` + `sync_ops` **dentro da mesma transação**,
/// encadeando `(hlc_anterior, device_anterior)` da linha pré-existente.
/// Aceita tanto o caminho efetivo em disco (`caminho_local_efetivo`) quanto `caminho_relativo`.
/// Retorna `Ok(Some(arquivo_uuid))` se havia entrada ativa, ou `Ok(None)` se não existia.
pub fn registrar_remocao_local(conn: &Connection, caminho_rel: &str) -> Res<Option<String>> {
    let tx = TxGuard::iniciar(conn)?;
    let Some(arq) = buscar_ativo_por_caminho_disco(conn, caminho_rel)? else {
        tx.commit()?;
        return Ok(None);
    };

    let (device, _) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);

    let op = sync_log::registrar_tombstone(
        conn,
        "sync_arquivos",
        &arq.arquivo_uuid,
        Some(&arq.hlc),
        Some(&arq.device_id),
        &device,
        &autor,
    )?;

    let apagado_em = op
        .payload
        .get("apagado_em")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(db::agora);

    conn.execute(
        "UPDATE sync_arquivos \
         SET apagado_em = ?1, hlc = ?2, device_id = ?3, estado_local = 'remoto', \
             staging_baixados = 0, conflito_local_pendente = 0 \
         WHERE arquivo_uuid = ?4",
        params![apagado_em, op.hlc, device.device_id, arq.arquivo_uuid],
    )?;

    tx.commit()?;
    Ok(Some(arq.arquivo_uuid))
}

/// Executa os efeitos de disco de uma [`AcaoDiscoArquivoPendente`] **FORA** da transação SQLite
/// `BEGIN IMMEDIATE` (M3), garantindo:
/// - A3: validação de symlinks em todos os segmentos intermediários via [`resolver_caminho_seguro_na_bancada`];
/// - C1: preservação obrigatória em `.atelier-versoes/` quando `acao.conflito_causal` é `true` ou
///   quando o disco difere de `ultimo_sha256_sincronizado` (cobrindo inclusive edições dentro do debounce);
///   em `OVERWRITE` com conteúdo diferente, preserva a flag `conflito_local_pendente = 1` para que
///   `finalizar_arquivo_staging` salve em `.atelier-versoes/` atomicamente no instante da substituição;
/// - Dedup: se o disco já possui exatamente `acao.sha256_total`, promove `estado_local = 'local'` e
///   limpa `conflito_local_pendente = 0` em micro-UPDATE rápido.
pub fn executar_acao_disco_arquivo_pos_commit(
    conn: &Connection,
    pasta_workspace: &Path,
    acao: &AcaoDiscoArquivoPendente,
) -> Res<Option<PathBuf>> {
    let mut backup_salvo: Option<PathBuf> = None;

    if acao.foi_apagado {
        let alvo = acao
            .caminho_local_anterior
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(acao.caminho_anterior.as_deref())
            .unwrap_or(&acao.caminho_relativo);
        let caminho_seguro = resolver_caminho_seguro_no_workspace(pasta_workspace, alvo)?;
        if let Some(bk) = preservar_edicao_local_em_versoes_com_forca(
            pasta_workspace,
            alvo,
            acao.ultimo_sha256_sincronizado.as_deref(),
            acao.conflito_causal,
            None,
            &acao.device_id_op,
        )? {
            backup_salvo = Some(bk);
        } else {
            let p = caminho_longo_disco(&caminho_seguro);
            if let Ok(m) = std::fs::symlink_metadata(&p)
                && m.is_file()
                && !m.file_type().is_symlink()
            {
                let _ = std::fs::remove_file(&p);
            }
        }
        return Ok(backup_salvo);
    }

    // Se houve rename/move remoto, protege/move/limpa o caminho anterior antes de reconciliar o novo destino.
    if let Some(ant_manifesto) = acao.caminho_anterior.as_deref()
        && ant_manifesto != acao.caminho_relativo
    {
        let ant_disco = acao
            .caminho_local_anterior
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(ant_manifesto);
        let p_ant_seguro = resolver_caminho_seguro_no_workspace(pasta_workspace, ant_disco)?;
        let p_ant_longo = caminho_longo_disco(&p_ant_seguro);

        if let Ok(m) = std::fs::symlink_metadata(&p_ant_longo)
            && m.is_file()
            && !m.file_type().is_symlink()
        {
            let sha_ant = calcular_sha256_arquivo(&p_ant_seguro)?;
            let mesmo_conteudo = sha_ant.eq_ignore_ascii_case(&acao.sha256_total);
            let limpo_para_mover = !acao.conflito_causal
                && mesmo_conteudo
                && acao
                    .ultimo_sha256_sincronizado
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&sha_ant));

            // Quarentena (Fatia 4A): arquivo retido, ou de terceiro cujo novo nome/extensão/bit seria
            // suspeito, nunca é movido/promovido para o destino — e portanto nunca ganha `+x`.
            let bloqueia_por_quarentena = buscar_por_uuid(conn, &acao.arquivo_uuid)?
                .is_some_and(|arq| {
                    let dono_local = crate::sync::quarentena::ler_dono_local(conn).ok().flatten();
                    arq.em_quarentena
                        || crate::sync::quarentena::motivo_de_retencao(
                            arq.origem_dono_id.as_deref(),
                            dono_local.as_deref(),
                            &acao.caminho_relativo,
                            arq.executavel,
                            None,
                        )
                        .is_some()
                });
            if bloqueia_por_quarentena {
                marcar_quarentena(conn, &acao.arquivo_uuid, 0)?;
            } else if limpo_para_mover {
                let p_novo_seguro =
                    resolver_caminho_seguro_no_workspace(pasta_workspace, &acao.caminho_relativo)?;
                let p_novo_longo = caminho_longo_disco(&p_novo_seguro);
                if std::fs::symlink_metadata(&p_novo_longo).is_err() {
                    if let Some(pai) = p_novo_longo.parent() {
                        let _ = std::fs::create_dir_all(pai);
                    }
                    let _ = std::fs::rename(&p_ant_longo, &p_novo_longo);
                } else {
                    let _ = std::fs::remove_file(&p_ant_longo);
                }
            } else if let Some(bk) = preservar_edicao_local_em_versoes_com_forca(
                pasta_workspace,
                ant_disco,
                acao.ultimo_sha256_sincronizado.as_deref(),
                acao.conflito_causal,
                Some(&acao.sha256_total),
                &acao.device_id_op,
            )? {
                backup_salvo = Some(bk);
            } else {
                let _ = std::fs::remove_file(&p_ant_longo);
            }
        }
    }

    // Reconcilia o destino atual em disco (dedup rápido ou marcação de conflito para finalização).
    let destino_disco_rel = if acao.caminho_anterior.as_deref() == Some(acao.caminho_relativo.as_str())
        && let Some(loc_ant) = acao.caminho_local_anterior.as_deref().filter(|s| !s.is_empty())
    {
        loc_ant
    } else {
        acao.caminho_relativo.as_str()
    };

    let caminho_atual = resolver_caminho_seguro_no_workspace(pasta_workspace, destino_disco_rel)?;
    let p_atual = caminho_longo_disco(&caminho_atual);
    match std::fs::symlink_metadata(&p_atual) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => {
            let sha_disco = calcular_sha256_arquivo(&caminho_atual)?;
            if sha_disco.eq_ignore_ascii_case(&acao.sha256_total) {
                // Dedup: conteúdo em disco já coincide com o remoto — micro-UPDATE seguro.
                conn.execute(
                    "UPDATE sync_arquivos \
                     SET estado_local = 'local', staging_baixados = 0, \
                         ultimo_sha256_sincronizado = ?1, conflito_local_pendente = 0 \
                     WHERE arquivo_uuid = ?2 AND sha256_total = ?1 AND apagado_em IS NULL",
                    params![acao.sha256_total, acao.arquivo_uuid],
                )?;
            } else {
                let edicao_nao_sincronizada = acao.conflito_causal
                    || !acao
                        .ultimo_sha256_sincronizado
                        .as_deref()
                        .is_some_and(|u| u.eq_ignore_ascii_case(&sha_disco));
                if edicao_nao_sincronizada {
                    conn.execute(
                        "UPDATE sync_arquivos \
                         SET estado_local = 'remoto', staging_baixados = 0, conflito_local_pendente = 1 \
                         WHERE arquivo_uuid = ?1 AND apagado_em IS NULL",
                        params![acao.arquivo_uuid],
                    )?;
                } else {
                    conn.execute(
                        "UPDATE sync_arquivos \
                         SET estado_local = 'remoto', staging_baixados = 0 \
                         WHERE arquivo_uuid = ?1 AND estado_local = 'local' AND apagado_em IS NULL",
                        params![acao.arquivo_uuid],
                    )?;
                }
            }
        }
        _ => {
            conn.execute(
                "UPDATE sync_arquivos \
                 SET estado_local = 'remoto', staging_baixados = 0 \
                 WHERE arquivo_uuid = ?1 AND estado_local = 'local' AND apagado_em IS NULL",
                params![acao.arquivo_uuid],
            )?;
        }
    }

    Ok(backup_salvo)
}

/// Reconcilia o arquivo em disco após a aplicação de um upsert ou tombstone remoto em `sync_arquivos`.
///
/// Wrapper de conveniência sobre [`executar_acao_disco_arquivo_pos_commit`] (valida symlinks em
/// todos os segmentos intermediários via [`resolver_caminho_seguro_na_bancada`]).
pub fn reconciliar_arquivo_em_disco_pos_remoto(
    conn: &Connection,
    pasta_workspace: &Path,
    arquivo_uuid: &str,
    caminho_anterior: Option<&str>,
    foi_apagado: bool,
    device_id: &str,
) -> Res<Option<PathBuf>> {
    let Some(arq) = buscar_por_uuid(conn, arquivo_uuid)? else {
        return Ok(None);
    };
    let acao = AcaoDiscoArquivoPendente {
        arquivo_uuid: arq.arquivo_uuid,
        caminho_relativo: arq.caminho_relativo,
        caminho_anterior: caminho_anterior.map(String::from),
        caminho_local_anterior: arq.caminho_local_efetivo,
        sha256_total: arq.sha256_total,
        ultimo_sha256_sincronizado: arq.ultimo_sha256_sincronizado,
        foi_apagado: foi_apagado || arq.apagado_em.is_some(),
        conflito_causal: arq.conflito_local_pendente,
        device_id_op: device_id.to_string(),
    };
    executar_acao_disco_arquivo_pos_commit(conn, pasta_workspace, &acao)
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::db::abrir_em_memoria_com_device;
    use crate::sync::DeviceLocal;

    struct PastaTemp(PathBuf);
    impl PastaTemp {
        fn nova(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "atelier-{prefixo}-{}-{}",
                std::process::id(),
                Uuid::new_v4()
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
    fn escopo_manifesto_e_aposentados_zip() {
        assert!(caminho_no_escopo_manifesto("itens/abc/notas.md"));
        assert!(caminho_no_escopo_manifesto("itens/solto.txt"));
        assert!(caminho_no_escopo_manifesto("conversas/uuid-1/anexos/anexo-123.png"));
        assert!(caminho_no_escopo_manifesto("aposentados/proj-antigo.zip"));
        assert!(eh_arquivo_aposentado_zip("aposentados/proj-antigo.zip"));
        assert!(eh_arquivo_aposentado_zip("aposentados/PROJ.ZIP"));

        assert!(!eh_arquivo_aposentado_zip("aposentados/sub/proj.zip"));
        assert!(!eh_arquivo_aposentado_zip("aposentados/proj.txt"));
        assert!(!eh_arquivo_aposentado_zip("aposentados/.zip"));
        assert!(!caminho_no_escopo_manifesto("aposentados/sub/proj.zip"));
        assert!(!caminho_no_escopo_manifesto("conversas/solto.txt"));
        assert!(!caminho_no_escopo_manifesto("atelier.db"));
        assert!(!caminho_no_escopo_manifesto("backups/x.db"));
        assert!(!caminho_no_escopo_manifesto("itens/../fora.txt"));
    }

    #[test]
    fn validacao_cross_os_rejeita_traversal_windows_e_reservados() {
        assert!(validar_caminho_relativo_arquivo("itens/doc/leia-me.md").is_ok());
        assert!(validar_caminho_relativo_arquivo("itens/doc/.env").is_ok());
        assert!(validar_caminho_relativo_arquivo("itens/doc/console.txt").is_ok());

        for invalido in [
            "",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "itens\\a.txt",
            "itens//a.txt",
            "itens/a/",
            "itens/./a.txt",
            "itens/../a.txt",
            "itens/a\0b.txt",
            "itens/a<b.txt",
            "itens/a>b.txt",
            "itens/a:stream",
            "itens/a\"b.txt",
            "itens/a|b.txt",
            "itens/a?b.txt",
            "itens/a*b.txt",
            "itens/ctrl\x07.txt",
            "itens/espaco ",
            "itens/ponto.",
            "itens/CON",
            "itens/con.txt",
            "itens/Prn.tar.gz",
            "itens/AUX",
            "itens/nul.md",
            "itens/COM1",
            "itens/com9.log",
            "itens/LPT1.txt",
            "itens/lpt9",
        ] {
            assert!(
                validar_caminho_relativo_arquivo(invalido).is_err(),
                "deveria rejeitar '{invalido}'"
            );
        }
    }

    #[test]
    fn exclusoes_embutidas_e_atelierignore() {
        for excl in [
            ".git/config",
            "itens/proj/.git/HEAD",
            "itens/proj/node_modules/pkg/index.js",
            "itens/proj/.venv/bin/python",
            "itens/proj/__pycache__/a.pyc",
            "itens/proj/target/debug/app",
            ".atelier-versoes/a.md",
            "itens/proj/.atelier-staging/x",
            "backups/atelier-2026.db",
            "itens/.aposentando-abc/x.md",
            "itens/.restaurando-abc/x.md",
            "atelier.db",
            "atelier.db-wal",
            "cofre.db-shm",
            "itens/proj/.claude/settings.local.json",
            "itens/proj/rascunho.tmp",
            "itens/proj/download.part",
            "aposentados/x.zip.parcial",
        ] {
            assert!(eh_excluido_embutido(excl), "deveria excluir embutido: {excl}");
        }
        assert!(!eh_excluido_embutido("itens/proj/src/main.rs"));
        assert!(!eh_excluido_embutido("itens/proj/localizacao.md"));

        let regras = RegrasIgnore::de_texto(
            "
            # comentário
            *.log
            !importante.log
            /itens/segredo.txt
            build/
            docs/**/rascunho?.md
            !itens/proj/.git/HEAD
            !itens/proj/settings.local.json
            ",
        );

        assert!(regras.ignora("itens/app/erro.log", false));
        assert!(!regras.ignora("itens/app/importante.log", false));
        assert!(regras.ignora("itens/segredo.txt", false));
        assert!(!regras.ignora("itens/sub/segredo.txt", false));
        assert!(regras.ignora("itens/proj/build", true));
        assert!(!regras.ignora("itens/proj/build", false));
        assert!(regras.ignora("itens/proj/build/out.bin", false));
        assert!(regras.ignora("docs/a/b/rascunho1.md", false));
        assert!(regras.ignora("docs/rascunhoA.md", false));
        assert!(!regras.ignora("docs/rascunho12.md", false));
        // Embutidos SEMPRE vencem mesmo diante de `!`
        assert!(regras.ignora("itens/proj/.git/HEAD", false));
        assert!(regras.ignora("itens/proj/settings.local.json", false));
    }

    #[test]
    fn colisao_caixa_e_desempate_deterministico() {
        assert_eq!(
            resolver_nome_colisao_caixa("itens/p/Notas.md", "12345678-aaaa-4bbb-8ccc-dddddddddddd"),
            "itens/p/Notas.12345678.md"
        );
        assert_eq!(
            resolver_nome_colisao_caixa("itens/p/README", "abcdef12-0000-0000-0000-000000000000"),
            "itens/p/README.abcdef12"
        );
        assert_eq!(
            resolver_nome_colisao_caixa("itens/p/.env", "deadbeef-0000-0000-0000-000000000000"),
            "itens/p/.env.deadbeef"
        );

        let a = SyncArquivo {
            arquivo_uuid: "aaaaaaaa-1111-4111-8111-111111111111".into(),
            caminho_relativo: "itens/p/Guia.md".into(),
            tamanho_bytes: 10,
            sha256_total: "a".repeat(64),
            chunks: vec![],
            executavel: false,
            hlc: "0000000000002-0000-dev-a".into(),
            device_id: "dev-a".into(),
            modificado_em: None,
            apagado_em: None,
            ultimo_sha256_sincronizado: None,
            estado_local: "local".into(),
            staging_baixados: 0,
            caminho_local_efetivo: None,
            conflito_local_pendente: false,
            origem_dono_id: None,
            em_quarentena: false,
        };
        let b = SyncArquivo {
            arquivo_uuid: "bbbbbbbb-2222-4222-8222-222222222222".into(),
            caminho_relativo: "itens/p/guia.md".into(),
            hlc: "0000000000001-0000-dev-b".into(),
            device_id: "dev-b".into(),
            ..a.clone()
        };
        let mapa = resolver_colisoes_caixa(&[b.clone(), a.clone()]);
        assert_eq!(mapa[&a.arquivo_uuid], "itens/p/Guia.md");
        assert_eq!(mapa[&b.arquivo_uuid], "itens/p/guia.bbbbbbbb.md");
    }

    #[test]
    fn preservar_edicao_local_em_versoes_sem_sobrescrever() {
        let dir = PastaTemp::nova("versoes");
        let arq = dir.0.join("itens/p/nota.md");
        std::fs::create_dir_all(arq.parent().unwrap()).unwrap();
        std::fs::write(&arq, b"versao sincronizada").unwrap();
        let sha_sync = calcular_sha256_arquivo(&arq).unwrap();

        // Sem edição local: nada movido
        let nada =
            preservar_edicao_local_em_versoes(&dir.0, "itens/p/nota.md", Some(&sha_sync), "dev-12345678")
                .unwrap();
        assert!(nada.is_none());
        assert!(arq.exists());

        // Com edição local: move para .atelier-versoes
        std::fs::write(&arq, b"edicao local nao enviada").unwrap();
        let bk1 =
            preservar_edicao_local_em_versoes(&dir.0, "itens/p/nota.md", Some(&sha_sync), "dev-12345678")
                .unwrap()
                .expect("deveria criar backup");
        assert!(!arq.exists());
        assert_eq!(std::fs::read(&bk1).unwrap(), b"edicao local nao enviada");
        assert!(bk1.starts_with(dir.0.join(PASTA_VERSOES_CONFLITO)));

        // Nova edição no mesmo segundo não sobrescreve backup anterior
        std::fs::write(&arq, b"segunda edicao local").unwrap();
        let bk2 =
            preservar_edicao_local_em_versoes(&dir.0, "itens/p/nota.md", Some(&sha_sync), "dev-12345678")
                .unwrap()
                .expect("deveria criar segundo backup");
        assert_ne!(bk1, bk2);
        assert_eq!(std::fs::read(&bk1).unwrap(), b"edicao local nao enviada");
        assert_eq!(std::fs::read(&bk2).unwrap(), b"segunda edicao local");
    }

    #[test]
    fn manifesto_disco_multichunk_e_rejeicao_symlink() {
        let dir = PastaTemp::nova("manifesto");
        let arq = dir.0.join("itens/p/grande.bin");
        std::fs::create_dir_all(arq.parent().unwrap()).unwrap();
        let dados = vec![0x5Au8; TAMANHO_CHUNK_PADRAO + 123];
        std::fs::write(&arq, &dados).unwrap();

        let m = calcular_manifesto_disco(&arq).unwrap();
        assert_eq!(m.tamanho_bytes, (TAMANHO_CHUNK_PADRAO + 123) as u64);
        assert_eq!(m.chunks.len(), 2);
        assert_eq!(m.chunks[0].indice, 0);
        assert_eq!(m.chunks[0].tamanho, TAMANHO_CHUNK_PADRAO as u32);
        assert_eq!(m.chunks[1].indice, 1);
        assert_eq!(m.chunks[1].tamanho, 123);
        assert!(validar_chunks_e_hashes(m.tamanho_bytes, &m.sha256_total, &m.chunks).is_ok());

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let mut perm = std::fs::metadata(&arq).unwrap().permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&arq, perm).unwrap();
            let m_exec = calcular_manifesto_disco(&arq).unwrap();
            assert_eq!(m_exec.executavel, Some(true));

            let link = dir.0.join("itens/p/atalho.bin");
            symlink(&arq, &link).unwrap();
            assert!(calcular_manifesto_disco(&link).is_err());
        }
    }

    #[test]
    fn registrar_arquivo_local_e_remocao_atomicos_com_sync_ops() {
        let dir = PastaTemp::nova("reg-local");
        let dev = DeviceLocal::para_teste("dev-arq-1", "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();

        let rel = "itens/proj/doc.md";
        let full = dir.0.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, b"ola mundo").unwrap();

        let reg = registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        assert_eq!(reg.caminho_relativo, rel);
        assert_eq!(reg.estado_local, "local");
        // C1: criação/edição local NUNCA grava ultimo_sha256_sincronizado = sha_local
        assert_eq!(reg.ultimo_sha256_sincronizado, None);
        assert!(!reg.hlc.is_empty());
        assert_eq!(reg.device_id, "dev-arq-1");

        // Segunda chamada sem alteração não emite sync_op duplicada
        let reg_noop = registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        assert_eq!(reg_noop.hlc, reg.hlc);

        // Deve ter emitido 1 sync_op sem campos estritamente locais
        let ops = sync_log::ler_ops_desde(&conn, 0, 10).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].tabela, "sync_arquivos");
        assert_eq!(ops[0].tipo_op, "upsert");
        assert!(ops[0].payload.get("estado_local").is_none());
        assert!(ops[0].payload.get("ultimo_sha256_sincronizado").is_none());
        assert!(ops[0].payload.get("staging_baixados").is_none());
        assert!(ops[0].payload.get("caminho_local_efetivo").is_none());
        assert!(ops[0].payload.get("conflito_local_pendente").is_none());

        // Simula versão sincronizada e edição local: preserva ultimo_sha256_sincronizado anterior
        // e encadeia (hlc_anterior, device_anterior) em contexto_causal
        atualizar_pos_finalizacao_local(&conn, &reg.arquivo_uuid, 1, &reg.sha256_total, None)
            .unwrap();
        std::fs::write(&full, b"ola mundo editado").unwrap();
        let reg_edit = registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        assert_eq!(reg_edit.arquivo_uuid, reg.arquivo_uuid);
        assert_eq!(
            reg_edit.ultimo_sha256_sincronizado.as_deref(),
            Some(reg.sha256_total.as_str()),
            "edição local deve preservar o ultimo_sha256_sincronizado anterior"
        );
        let ops_edit = sync_log::ler_ops_desde(&conn, 0, 10).unwrap();
        assert_eq!(ops_edit.len(), 2);
        assert_eq!(
            ops_edit[1].contexto_causal["hlc_anterior"].as_str(),
            Some(reg.hlc.as_str())
        );
        assert_eq!(
            ops_edit[1].contexto_causal["device_anterior"].as_str(),
            Some("dev-arq-1")
        );

        // Remoção emite tombstone encadeando (hlc_anterior, device_anterior) e libera o caminho
        let uuid_antigo = registrar_remocao_local(&conn, rel).unwrap().unwrap();
        assert_eq!(uuid_antigo, reg.arquivo_uuid);
        assert!(buscar_ativo_por_caminho(&conn, rel).unwrap().is_none());
        let ops_tomb = sync_log::ler_ops_desde(&conn, 0, 10).unwrap();
        assert_eq!(ops_tomb.len(), 3);
        assert_eq!(ops_tomb[2].tipo_op, "tombstone");
        assert_eq!(
            ops_tomb[2].contexto_causal["hlc_anterior"].as_str(),
            Some(reg_edit.hlc.as_str())
        );
        assert_eq!(
            ops_tomb[2].contexto_causal["device_anterior"].as_str(),
            Some("dev-arq-1")
        );

        // Recriação no mesmo caminho não colide no índice parcial
        std::fs::write(&full, b"novo conteudo").unwrap();
        let reg2 = registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        assert_ne!(reg2.arquivo_uuid, uuid_antigo);
        assert_eq!(listar_ativos_sob_prefixo(&conn, "itens/proj").unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a3_rejeita_symlink_em_diretorio_intermediario_no_workspace() {
        use std::os::unix::fs::symlink;

        let dir_workspace = PastaTemp::nova("a3-banc");
        let dir_fora = PastaTemp::nova("a3-fora");
        std::fs::write(dir_fora.0.join("precioso.txt"), b"nao tocar").unwrap();
        std::fs::create_dir_all(dir_workspace.0.join("itens")).unwrap();
        symlink(&dir_fora.0, dir_workspace.0.join("itens/dados")).unwrap();

        assert!(
            resolver_caminho_seguro_no_workspace(&dir_workspace.0, "itens/dados/precioso.txt").is_err(),
            "diretório intermediário symlink deve ser rejeitado"
        );
        assert!(
            preservar_edicao_local_em_versoes(
                &dir_workspace.0,
                "itens/dados/precioso.txt",
                None,
                "dev-a3"
            )
            .is_err()
        );
        assert!(
            calcular_manifesto_disco_no_workspace(&dir_workspace.0, "itens/dados/precioso.txt")
                .is_err()
        );
        // Arquivo fora da bancada permanece intacto
        assert_eq!(
            std::fs::read(dir_fora.0.join("precioso.txt")).unwrap(),
            b"nao tocar"
        );
    }

    #[test]
    fn c1_runtime_registrar_arquivo_local_nao_encadeia_hlc_remoto_nem_zera_conflito_pendente() {
        let dir = PastaTemp::nova("c1-defesa");
        let dev = DeviceLocal::para_teste("dev-c1-local", "linux");
        let conn = crate::db::abrir_em_memoria_com_device(&dev).unwrap();

        let rel = "itens/proj/concorrente.md";
        let full = dir.0.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, b"versao local inicial").unwrap();

        let reg0 = registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        let hlc_remoto = "0000000009999-0000-dev-remoto";
        // Simula aplicador remoto gravando manifesto remoto com estado_local='remoto' e conflito_local_pendente=1
        conn.execute(
            "UPDATE sync_arquivos \
             SET hlc = ?1, device_id = 'dev-remoto', sha256_total = ?2, \
                 estado_local = 'remoto', conflito_local_pendente = 1 \
             WHERE arquivo_uuid = ?3",
            params![
                hlc_remoto,
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                reg0.arquivo_uuid,
            ],
        )
        .unwrap();

        // Chamada direta forçada com nova edição no disco:
        // NÃO pode encadear (hlc_anterior, device_anterior) com o HLC remoto nem zerar conflito_local_pendente!
        std::fs::write(&full, b"nova edicao local durante download").unwrap();
        let reg1 = registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        assert!(
            reg1.conflito_local_pendente,
            "registrar_arquivo_local não pode zerar conflito_local_pendente silenciosamente"
        );
        let ops = sync_log::ler_ops_desde(&conn, 0, 10).unwrap();
        let ultima = ops.last().unwrap();
        assert!(
            ultima.contexto_causal["hlc_anterior"].is_null(),
            "não pode encadear hlc_anterior com HLC remoto quando pendente/conflito: {:?}",
            ultima.contexto_causal
        );
        assert!(
            ultima.contexto_causal["device_anterior"].is_null(),
            "não pode encadear device_anterior com device remoto quando pendente/conflito: {:?}",
            ultima.contexto_causal
        );
    }
}
