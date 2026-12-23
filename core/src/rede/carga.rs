//! Fila de transferência P0/P2, staging persistido fora da bancada com retomada real,
//! finalização atômica anti-conflito (`.atelier-versoes/`) e métricas estilo Kazaa/Torrent (§7).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::sync::arquivos::{
    self, ChunkInfo, SyncArquivo, calcular_sha256_arquivo, caminho_longo_disco,
    eh_arquivo_aposentado_zip, fs_case_insensitive_padrao,
    preservar_edicao_local_em_versoes_com_forca, resolver_caminho_colisao_caixa_no_banco,
    resolver_caminho_seguro_no_workspace, validar_caminho_relativo_arquivo,
};

use super::protocolo_carga::TAMANHO_CHUNK_CARGA;
use super::tipos::{ErroRede, ResRede};

/// Máximo de chunks simultâneos em voo por par conectado no `canal_carga`.
pub const MAX_CHUNKS_EM_VOO_POR_PAR: usize = 4;

/// Timeout padrão para recolocar um chunk em voo de volta na fila caso não haja resposta.
pub const TIMEOUT_CHUNK_EM_VOO: Duration = Duration::from_secs(20);

/// Janela deslizante para cálculo de taxa de download/upload (3 segundos).
const JANELA_TAXA: Duration = Duration::from_secs(3);

/// SHA-256 hexadecimal do arquivo vazio (0 bytes).
const SHA256_VAZIO: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

static SEQ_TMP_META: AtomicU64 = AtomicU64::new(1);

fn agora_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn agora_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------- DTOs de UI (barra Kazaa/Torrent) ----------

/// Prioridade de transferência no `canal_carga`. `P0` tem preempção estrita sobre `P2`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PrioridadeCarga {
    P0,
    P2,
}

impl PrioridadeCarga {
    pub fn as_str(&self) -> &'static str {
        match self {
            PrioridadeCarga::P0 => "p0",
            PrioridadeCarga::P2 => "p2",
        }
    }
}

/// Item ativo de download ou upload exibido na barra de status e popover de rede (§7.5).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TransferenciaAtivaUi {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    #[serde(rename = "bancada")]
    pub workspace: String,
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    /// `"p0"` ou `"p2"`.
    pub prioridade: String,
    pub bytes_baixados: u64,
    pub tamanho_bytes: u64,
    pub progresso_pct: u8,
    /// `"down"` ou `"up"`.
    pub direcao: String,
}

/// Snapshot consolidado de métricas do subsistema de carga para `EstadoRedeUi`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct SnapshotCargaUi {
    pub p0_pendentes: u64,
    pub p2_pendentes: u64,
    pub bytes_pendentes_p0: u64,
    pub bytes_pendentes_p2: u64,
    pub taxa_down_bps: u64,
    pub taxa_up_bps: u64,
    pub conflitos_arquivo: u64,
    pub transferencias_ativas: Vec<TransferenciaAtivaUi>,
}

// ---------- Staging persistido fora da bancada ----------

/// Metadados persistidos atomicamente em `<pasta_atelier>/staging/<bancada_id>/<arquivo_uuid>/<sha256_total>/meta.json`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MetaStaging {
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub sha256_total: String,
    pub tamanho_bytes: u64,
    pub total_chunks: u32,
    pub chunks_ok: Vec<bool>,
    pub criado_em: i64,
    pub atualizado_em: i64,
}

fn validar_segmento_staging(valor: &str, nome: &str) -> ResRede<()> {
    if valor.is_empty()
        || valor == "."
        || valor == ".."
        || valor.contains('/')
        || valor.contains('\\')
        || valor.as_bytes().contains(&0)
        || valor.chars().any(|c| {
            (c as u32) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
    {
        return Err(ErroRede::FormatoInvalido(format!(
            "identificador inválido para pasta de staging ({nome}): '{valor}'"
        )));
    }
    Ok(())
}

/// Retorna `<pasta_atelier>/staging/<bancada_id>/<arquivo_uuid>`.
fn pasta_staging_uuid(
    pasta_atelier: &Path,
    workspace_id: &str,
    arquivo_uuid: &str,
) -> ResRede<PathBuf> {
    validar_segmento_staging(workspace_id, "bancada_id")?;
    validar_segmento_staging(arquivo_uuid, "arquivo_uuid")?;
    Ok(pasta_atelier
        .join("staging")
        .join(workspace_id)
        .join(arquivo_uuid))
}

/// Retorna `<pasta_atelier>/staging/<bancada_id>/<arquivo_uuid>/<sha256_total>` (M2: isolado por
/// `arquivo_uuid` para que arquivos com conteúdo idêntico nunca colidam no mesmo `dados.part`).
pub fn pasta_staging_arquivo(
    pasta_atelier: &Path,
    workspace_id: &str,
    arquivo_uuid: &str,
    sha256_total: &str,
) -> ResRede<PathBuf> {
    let base_uuid = pasta_staging_uuid(pasta_atelier, workspace_id, arquivo_uuid)?;
    let sha_norm = sha256_total.trim().to_ascii_lowercase();
    if sha_norm.len() != 64 || !sha_norm.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ErroRede::FormatoInvalido(format!(
            "sha256_total inválido para staging: '{sha256_total}'"
        )));
    }
    Ok(base_uuid.join(sha_norm))
}

fn salvar_meta_staging_atomico(pasta_staging: &Path, meta: &MetaStaging) -> ResRede<()> {
    fs::create_dir_all(caminho_longo_disco(pasta_staging))
        .map_err(|e| ErroRede::Io(format!("falha ao criar pasta de staging: {e}")))?;

    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando meta.json: {e}")))?;
    let seq = SEQ_TMP_META.fetch_add(1, Ordering::Relaxed);
    let tmp = pasta_staging.join(format!("meta.json.tmp.{}.{seq}", std::process::id()));
    let dest = pasta_staging.join("meta.json");
    let tmp_longo = caminho_longo_disco(&tmp);
    let dest_longo = caminho_longo_disco(&dest);

    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&tmp_longo)
        .map_err(|e| ErroRede::Io(format!("falha ao criar tmp de meta.json: {e}")))?;
    if let Err(e) = f.write_all(&bytes).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp_longo);
        return Err(ErroRede::Io(format!("falha ao gravar meta.json: {e}")));
    }
    drop(f);

    if let Err(e) = fs::rename(&tmp_longo, &dest_longo) {
        let _ = fs::remove_file(&tmp_longo);
        return Err(ErroRede::Io(format!(
            "falha ao renomear meta.json atomicamente: {e}"
        )));
    }
    Ok(())
}

/// Carrega `meta.json` existente de `<pasta_atelier>/staging/<bancada_id>/<arquivo_uuid>/<sha256_total>`
/// para retomada real (reaproveitando `chunks_ok` já `true`), ou inicializa um novo estado limpo.
/// Aproveita para remover subpastas `<sha256_antigo>` obsoletas sob o mesmo `arquivo_uuid`.
pub fn carregar_ou_inicializar_staging(
    pasta_atelier: &Path,
    workspace_id: &str,
    arq: &SyncArquivo,
) -> ResRede<MetaStaging> {
    limpar_staging_versoes_obsoletas(pasta_atelier, workspace_id, &arq.arquivo_uuid, &arq.sha256_total);
    let pasta = pasta_staging_arquivo(
        pasta_atelier,
        workspace_id,
        &arq.arquivo_uuid,
        &arq.sha256_total,
    )?;
    let total_chunks = arq.chunks.len() as u32;
    let meta_path = caminho_longo_disco(&pasta.join("meta.json"));
    let part_path = caminho_longo_disco(&pasta.join("dados.part"));

    if let Ok(raw) = fs::read(&meta_path)
        && let Ok(mut meta) = serde_json::from_slice::<MetaStaging>(&raw)
    {
        let part_ok = if arq.tamanho_bytes == 0 {
            true
        } else {
            fs::symlink_metadata(&part_path)
                .ok()
                .is_some_and(|m| m.is_file() && !m.file_type().is_symlink() && m.len() <= arq.tamanho_bytes)
        };
        let compativel = meta.sha256_total.eq_ignore_ascii_case(&arq.sha256_total)
            && meta.total_chunks == total_chunks
            && meta.tamanho_bytes == arq.tamanho_bytes
            && meta.chunks_ok.len() == total_chunks as usize
            && part_ok;
        if compativel {
            let mudou_meta = meta.arquivo_uuid != arq.arquivo_uuid
                || meta.caminho_relativo != arq.caminho_relativo;
            if mudou_meta {
                meta.arquivo_uuid = arq.arquivo_uuid.clone();
                meta.caminho_relativo = arq.caminho_relativo.clone();
                meta.atualizado_em = agora_secs();
                let _ = salvar_meta_staging_atomico(&pasta, &meta);
            }
            return Ok(meta);
        }
        // Staging incompatível ou corrompido: descarta para recomeçar limpo.
        let _ = fs::remove_dir_all(caminho_longo_disco(&pasta));
    }

    let agora = agora_secs();
    Ok(MetaStaging {
        arquivo_uuid: arq.arquivo_uuid.clone(),
        caminho_relativo: arq.caminho_relativo.clone(),
        sha256_total: arq.sha256_total.to_ascii_lowercase(),
        tamanho_bytes: arq.tamanho_bytes,
        total_chunks,
        chunks_ok: vec![false; total_chunks as usize],
        criado_em: agora,
        atualizado_em: agora,
    })
}

/// Grava um chunk já validado no offset `indice_chunk * 512 KiB` de `dados.part` e persiste
/// `meta.json` atomicamente. Retorna `(chunks_ok_count, todos_chunks_concluidos)`.
#[allow(clippy::too_many_arguments)]
pub fn gravar_chunk_staging(
    pasta_atelier: &Path,
    workspace_id: &str,
    arquivo_uuid: &str,
    caminho_relativo: &str,
    sha256_total: &str,
    tamanho_bytes: u64,
    total_chunks: u32,
    indice_chunk: u32,
    dados: &[u8],
) -> ResRede<(u32, bool)> {
    if indice_chunk >= total_chunks {
        return Err(ErroRede::FormatoInvalido(format!(
            "indice_chunk ({indice_chunk}) fora dos limites (total_chunks={total_chunks})"
        )));
    }
    let pasta = pasta_staging_arquivo(pasta_atelier, workspace_id, arquivo_uuid, sha256_total)?;
    fs::create_dir_all(caminho_longo_disco(&pasta))
        .map_err(|e| ErroRede::Io(format!("falha ao criar pasta de staging: {e}")))?;

    let part_path = caminho_longo_disco(&pasta.join("dados.part"));
    let offset = (indice_chunk as u64)
        .checked_mul(TAMANHO_CHUNK_CARGA as u64)
        .ok_or_else(|| ErroRede::FormatoInvalido("overflow de offset no staging".into()))?;

    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .open(&part_path)
        .map_err(|e| ErroRede::Io(format!("falha ao abrir dados.part: {e}")))?;
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| ErroRede::Io(format!("falha no seek em dados.part: {e}")))?;
    f.write_all(dados)
        .map_err(|e| ErroRede::Io(format!("falha ao gravar chunk em dados.part: {e}")))?;
    f.flush()
        .map_err(|e| ErroRede::Io(format!("falha no flush de dados.part: {e}")))?;
    drop(f);

    let meta_path = caminho_longo_disco(&pasta.join("meta.json"));
    let agora = agora_secs();
    let mut meta = fs::read(&meta_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<MetaStaging>(&b).ok())
        .filter(|m| {
            m.sha256_total.eq_ignore_ascii_case(sha256_total)
                && m.total_chunks == total_chunks
                && m.tamanho_bytes == tamanho_bytes
                && m.chunks_ok.len() == total_chunks as usize
        })
        .unwrap_or_else(|| MetaStaging {
            arquivo_uuid: arquivo_uuid.to_string(),
            caminho_relativo: caminho_relativo.to_string(),
            sha256_total: sha256_total.to_ascii_lowercase(),
            tamanho_bytes,
            total_chunks,
            chunks_ok: vec![false; total_chunks as usize],
            criado_em: agora,
            atualizado_em: agora,
        });

    meta.arquivo_uuid = arquivo_uuid.to_string();
    meta.caminho_relativo = caminho_relativo.to_string();
    meta.chunks_ok[indice_chunk as usize] = true;
    meta.atualizado_em = agora;
    salvar_meta_staging_atomico(&pasta, &meta)?;

    let ok_count = meta.chunks_ok.iter().filter(|&&b| b).count() as u32;
    let completo = ok_count == total_chunks;
    Ok((ok_count, completo))
}

/// Remove a pasta de staging de uma versão específica
/// (`<pasta_atelier>/staging/<bancada_id>/<arquivo_uuid>/<sha256_total>`), removendo os
/// diretórios pais apenas se ficarem vazios (M2).
pub fn limpar_staging_versao(
    pasta_atelier: &Path,
    workspace_id: &str,
    arquivo_uuid: &str,
    sha256_total: &str,
) {
    if let Ok(pasta) = pasta_staging_arquivo(pasta_atelier, workspace_id, arquivo_uuid, sha256_total)
    {
        let _ = fs::remove_dir_all(caminho_longo_disco(&pasta));
        if let Some(dir_uuid) = pasta.parent() {
            let _ = fs::remove_dir(caminho_longo_disco(dir_uuid));
            if let Some(dir_banc) = dir_uuid.parent() {
                let _ = fs::remove_dir(caminho_longo_disco(dir_banc));
            }
        }
    }
}

/// Remove subpastas `<sha256_antigo>` obsoletas sob `<pasta_atelier>/staging/<bancada_id>/<arquivo_uuid>/`,
/// preservando apenas `sha256_atual` (coleta de lixo de staging órfão).
pub fn limpar_staging_versoes_obsoletas(
    pasta_atelier: &Path,
    workspace_id: &str,
    arquivo_uuid: &str,
    sha256_atual: &str,
) {
    let Ok(pasta_uuid) = pasta_staging_uuid(pasta_atelier, workspace_id, arquivo_uuid) else {
        return;
    };
    let sha_norm = sha256_atual.trim().to_ascii_lowercase();
    let Ok(entradas) = fs::read_dir(caminho_longo_disco(&pasta_uuid)) else {
        return;
    };
    for ent in entradas.flatten() {
        let nome = ent.file_name().to_string_lossy().to_ascii_lowercase();
        if nome != sha_norm {
            let alvo = caminho_longo_disco(&ent.path());
            if ent.file_type().map(|t| t.is_dir()).unwrap_or(true) {
                let _ = fs::remove_dir_all(&alvo);
            } else {
                let _ = fs::remove_file(&alvo);
            }
        }
    }
}

/// Varre `<pasta_atelier>/staging/<bancada_id>/` na inicialização da rede e remove diretórios
/// órfãos de forma segura:
/// - Para UUIDs pendentes (`pendentes_uuid_sha`): mantém apenas o `<sha256_atual>` e remove
///   subpastas `<sha256_antigo>` obsoletas;
/// - Para UUIDs já finalizados ou apagados (`concluidos_ou_apagados`): remove imediatamente;
/// - Para UUIDs ausentes do banco local (ex.: manifesto P1 ainda chegando pós-reconexão):
///   remove apenas se estiverem obsoletos há mais de `idade_max_desconhecido_secs` (ou sem `meta.json` válido).
pub fn limpar_staging_orfao_workspace(
    pasta_atelier: &Path,
    workspace_id: &str,
    pendentes_uuid_sha: &HashMap<String, String>,
    concluidos_ou_apagados: &HashSet<String>,
    idade_max_desconhecido_secs: i64,
) {
    if validar_segmento_staging(workspace_id, "bancada_id").is_err() {
        return;
    }
    let dir_banc = pasta_atelier.join("staging").join(workspace_id);
    let Ok(entradas) = fs::read_dir(caminho_longo_disco(&dir_banc)) else {
        return;
    };
    let agora = agora_secs();
    for ent in entradas.flatten() {
        let uuid = ent.file_name().to_string_lossy().into_owned();
        if let Some(sha_atual) = pendentes_uuid_sha.get(&uuid) {
            limpar_staging_versoes_obsoletas(pasta_atelier, workspace_id, &uuid, sha_atual);
            continue;
        }
        let deve_remover = if concluidos_ou_apagados.contains(&uuid) {
            true
        } else {
            // UUID ainda desconhecido no banco local: só coleta se todas as versões internas
            // forem antigas (> idade_max_desconhecido_secs) ou sem meta.json válido.
            let sub_dir = ent.path();
            let mut algum_recente = false;
            if let Ok(versoes) = fs::read_dir(caminho_longo_disco(&sub_dir)) {
                for v in versoes.flatten() {
                    let meta_p = caminho_longo_disco(&v.path().join("meta.json"));
                    if let Ok(raw) = fs::read(&meta_p)
                        && let Ok(meta) = serde_json::from_slice::<MetaStaging>(&raw)
                        && agora.saturating_sub(meta.atualizado_em) < idade_max_desconhecido_secs
                    {
                        algum_recente = true;
                        break;
                    }
                }
            }
            !algum_recente
        };
        if deve_remover {
            let alvo = caminho_longo_disco(&ent.path());
            if ent.file_type().map(|t| t.is_dir()).unwrap_or(true) {
                let _ = fs::remove_dir_all(&alvo);
            } else {
                let _ = fs::remove_file(&alvo);
            }
        }
    }
    let _ = fs::remove_dir(caminho_longo_disco(&dir_banc));
}

/// Remove toda a pasta de staging de um `arquivo_uuid`
/// (`<pasta_atelier>/staging/<bancada_id>/<arquivo_uuid>`), sem jamais afetar outros arquivos
/// que compartilhem o mesmo `sha256_total` (M2).
pub fn limpar_staging_arquivo(pasta_atelier: &Path, workspace_id: &str, arquivo_uuid: &str) {
    if let Ok(pasta_uuid) = pasta_staging_uuid(pasta_atelier, workspace_id, arquivo_uuid) {
        let _ = fs::remove_dir_all(caminho_longo_disco(&pasta_uuid));
        if let Some(dir_banc) = pasta_uuid.parent() {
            let _ = fs::remove_dir(caminho_longo_disco(dir_banc));
        }
    }
}

/// Remove toda a pasta de staging de uma bancada (`<pasta_atelier>/staging/<bancada_id>`),
/// validando estritamente `bancada_id` para impedir traversal.
pub fn limpar_staging_workspace(pasta_atelier: &Path, workspace_id: &str) {
    if validar_segmento_staging(workspace_id, "bancada_id").is_ok() {
        let dir_banc = pasta_atelier.join("staging").join(workspace_id);
        if dir_banc.exists() {
            let _ = fs::remove_dir_all(caminho_longo_disco(&dir_banc));
        }
    }
}

/// Resultado da finalização atômica de um arquivo baixado no staging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultadoFinalizacaoStaging {
    pub caminho_final_rel: String,
    pub conflito_salvo: bool,
    pub backup_versao: Option<PathBuf>,
    pub tamanho_bytes: u64,
    pub total_chunks: u32,
    /// `true` quando o arquivo (de terceiro, executável/script) foi retido em quarentena em vez de
    /// ser movido para a bancada (Fatia 4A): `caminho_final_rel` não existe em disco.
    pub em_quarentena: bool,
}

/// Finaliza atomicamente um arquivo concluído no staging para o disco da bancada (§7.3),
/// usando o modo de sensibilidade de caixa padrão da plataforma ([`fs_case_insensitive_padrao`]).
pub fn finalizar_arquivo_staging(
    pasta_atelier: &Path,
    pasta_workspace: &Path,
    conn: &Connection,
    workspace_id: &str,
    arquivo_uuid: &str,
    device_id: &str,
) -> ResRede<ResultadoFinalizacaoStaging> {
    finalizar_arquivo_staging_com_modo(
        pasta_atelier,
        pasta_workspace,
        conn,
        workspace_id,
        arquivo_uuid,
        device_id,
        fs_case_insensitive_padrao(),
    )
}

/// Variante determinística de [`finalizar_arquivo_staging`] com `case_insensitive: bool` explícito:
///
/// 1. Verifica o `SHA-256` total de `dados.part` contra `sha256_total` (se divergir, descarta o staging);
/// 2. Resolve colisão de caixa via `resolver_colisoes_caixa_com_modo(..., case_insensitive)` (M1);
/// 3. Valida todos os componentes do destino contra symlinks via `resolver_caminho_seguro_na_bancada` (A3);
/// 4. Protege edição local (`conflito_local_pendente` ou `sha_disco != ultimo_sha256_sincronizado`)
///    em `.atelier-versoes/` (C1);
/// 5. Move atomicamente `dados.part` para o destino final (com fallback EXDEV via `.tmp` + `rename`);
/// 6. Em Unix aplica o bit `executavel`; no Windows preserva o bit no SQLite;
/// 7. Atualiza `sync_arquivos` (`estado_local = 'local'`, `ultimo_sha256_sincronizado = sha256_total`,
///    `staging_baixados = total_chunks`, `caminho_local_efetivo`, `conflito_local_pendente = 0`) e
///    limpa apenas o staging deste `arquivo_uuid` (M2).
#[allow(clippy::too_many_arguments)]
pub fn finalizar_arquivo_staging_com_modo(
    pasta_atelier: &Path,
    pasta_workspace: &Path,
    conn: &Connection,
    workspace_id: &str,
    arquivo_uuid: &str,
    device_id: &str,
    case_insensitive: bool,
) -> ResRede<ResultadoFinalizacaoStaging> {
    finalizar_arquivo_staging_com_modo_e_supressao(
        pasta_atelier,
        pasta_workspace,
        conn,
        workspace_id,
        arquivo_uuid,
        device_id,
        case_insensitive,
        None,
    )
}

/// Variante completa de [`finalizar_arquivo_staging_com_modo`] que aceita opcionalmente
/// [`super::watcher::MapaSupressaoEco`] para suprimir ecos de renomeação quando um perdedor
/// já existente localmente precisa ser realocado antes da chegada do vencedor em filesystem
/// case-insensitive (M1-raro).
#[allow(clippy::too_many_arguments)]
pub fn finalizar_arquivo_staging_com_modo_e_supressao(
    pasta_atelier: &Path,
    pasta_workspace: &Path,
    conn: &Connection,
    workspace_id: &str,
    arquivo_uuid: &str,
    device_id: &str,
    case_insensitive: bool,
    supressao_eco: Option<&super::watcher::MapaSupressaoEco>,
) -> ResRede<ResultadoFinalizacaoStaging> {
    let arq = arquivos::buscar_por_uuid(conn, arquivo_uuid)?
        .ok_or_else(|| ErroRede::Invalido(format!("arquivo '{arquivo_uuid}' ausente em sync_arquivos")))?;
    if arq.apagado_em.is_some() {
        limpar_staging_arquivo(pasta_atelier, workspace_id, arquivo_uuid);
        return Err(ErroRede::Invalido(format!(
            "arquivo '{arquivo_uuid}' foi apagado antes da finalização"
        )));
    }

    let pasta_stg =
        pasta_staging_arquivo(pasta_atelier, workspace_id, arquivo_uuid, &arq.sha256_total)?;
    let part_logico = pasta_stg.join("dados.part");
    let part_longo = caminho_longo_disco(&part_logico);

    // 1. Verifica SHA-256 total de dados.part (trata arquivo 0 bytes criando part vazio se necessário).
    if arq.tamanho_bytes == 0 {
        if !arq.sha256_total.eq_ignore_ascii_case(SHA256_VAZIO) {
            limpar_staging_versao(pasta_atelier, workspace_id, arquivo_uuid, &arq.sha256_total);
            return Err(ErroRede::Cripto(
                "sha256_total inválido para arquivo vazio".into(),
            ));
        }
        fs::create_dir_all(caminho_longo_disco(&pasta_stg))
            .map_err(|e| ErroRede::Io(format!("falha ao criar pasta de staging para arquivo vazio: {e}")))?;
        fs::write(&part_longo, &[])
            .map_err(|e| ErroRede::Io(format!("falha ao criar dados.part vazio: {e}")))?;
    } else {
        let meta_part = fs::symlink_metadata(&part_longo).map_err(|e| {
            ErroRede::Io(format!(
                "dados.part ausente no staging de '{arquivo_uuid}': {e}"
            ))
        })?;
        if meta_part.file_type().is_symlink() || !meta_part.is_file() {
            limpar_staging_versao(pasta_atelier, workspace_id, arquivo_uuid, &arq.sha256_total);
            return Err(ErroRede::Invalido("dados.part inválido no staging".into()));
        }
        if meta_part.len() != arq.tamanho_bytes {
            limpar_staging_versao(pasta_atelier, workspace_id, arquivo_uuid, &arq.sha256_total);
            return Err(ErroRede::Cripto(format!(
                "tamanho de dados.part ({}) diverge de tamanho_bytes ({}); staging descartado",
                meta_part.len(),
                arq.tamanho_bytes
            )));
        }
        let sha_part = calcular_sha256_arquivo(&part_logico)
            .map_err(|e| ErroRede::Io(format!("erro calculando SHA-256 do staging: {e}")))?;
        if !sha_part.eq_ignore_ascii_case(&arq.sha256_total) {
            limpar_staging_versao(pasta_atelier, workspace_id, arquivo_uuid, &arq.sha256_total);
            return Err(ErroRede::Cripto(format!(
                "SHA-256 de dados.part ({sha_part}) diverge de sha256_total ({}); staging descartado",
                arq.sha256_total
            )));
        }
    }

    // 1b. Quarentena de executáveis/scripts de terceiros (Fatia 4A): decidida com o SHA-256 já validado,
    //     ANTES de tocar na bancada (colisão de caixa, backup, `rename`) e antes de qualquer
    //     `set_permissions`/`+x`. Arquivos do próprio dono (ou sem origem conhecida) seguem o fluxo normal.
    let dono_local = crate::sync::quarentena::ler_dono_local(conn)?;
    if crate::sync::quarentena::eh_de_terceiro(arq.origem_dono_id.as_deref(), dono_local.as_deref()) {
        let cabecalho = if arq.tamanho_bytes == 0 {
            Vec::new()
        } else {
            crate::sync::quarentena::ler_cabecalho(&part_logico, 16)
                .map_err(|e| ErroRede::Io(format!("falha ao ler cabeçalho do staging: {e}")))?
        };
        if let Some(motivo) = crate::sync::quarentena::classificar_arquivo_terceiro(
            &arq.caminho_relativo,
            arq.executavel,
            Some(&cabecalho),
        ) {
            let raiz = crate::sync::quarentena::raiz_quarentena_padrao(pasta_atelier);
            crate::sync::quarentena::reter_em_quarentena(
                &raiz,
                arquivo_uuid,
                &part_logico,
                &arq.sha256_total,
            )
            .map_err(|e| ErroRede::Io(format!("falha ao reter em quarentena ({motivo}): {e}")))?;
            let total_chunks = arq.chunks.len() as u32;
            arquivos::marcar_quarentena(conn, arquivo_uuid, total_chunks)?;
            limpar_staging_versao(pasta_atelier, workspace_id, arquivo_uuid, &arq.sha256_total);
            return Ok(ResultadoFinalizacaoStaging {
                caminho_final_rel: arq.caminho_relativo.clone(),
                conflito_salvo: false,
                backup_versao: None,
                tamanho_bytes: arq.tamanho_bytes,
                total_chunks,
                em_quarentena: true,
            });
        }
    }

    // 2. M1 + M6: Resolve colisão de caixa via consulta SQL direta O(k) sem carregar `chunks_json`.
    let caminho_destino_rel = resolver_caminho_colisao_caixa_no_banco(
        conn,
        arquivo_uuid,
        &arq.caminho_relativo,
        case_insensitive,
    )?;
    validar_caminho_relativo_arquivo(&caminho_destino_rel).map_err(ErroRede::Invalido)?;

    // 2b. M1-raro (Windows/macOS): quando este arquivo é o vencedor da colisão de caixa
    //     (`caminho_destino_rel == arq.caminho_relativo`) e algum perdedor ativo já estava
    //     materializado localmente ocupando o mesmo caminho (ignorando caixa) sem
    //     `caminho_local_efetivo` distinto, realoca o perdedor para `resolver_nome_colisao_caixa`
    //     e atualiza `caminho_local_efetivo` no SQLite ANTES de gravar o vencedor!
    if case_insensitive && caminho_destino_rel == arq.caminho_relativo {
        let colisoes = arquivos::buscar_colisoes_caixa_do_caminho(conn, &arq.caminho_relativo)?;
        for col in colisoes {
            if col.arquivo_uuid == arquivo_uuid {
                continue;
            }
            let Some(perdedor) = arquivos::buscar_por_uuid(conn, &col.arquivo_uuid)? else {
                continue;
            };
            if perdedor.apagado_em.is_some() || perdedor.estado_local != "local" {
                continue;
            }
            let ocupa_destino = perdedor.caminho_local_efetivo.is_none()
                || perdedor
                    .caminho_local_efetivo
                    .as_deref()
                    .is_some_and(|ef| ef.eq_ignore_ascii_case(&caminho_destino_rel));
            if !ocupa_destino {
                continue;
            }

            let novo_rel_perdedor = arquivos::resolver_nome_colisao_caixa(
                &perdedor.caminho_relativo,
                &perdedor.arquivo_uuid,
            );
            validar_caminho_relativo_arquivo(&novo_rel_perdedor).map_err(ErroRede::Invalido)?;
            let disco_atual_rel = perdedor
                .caminho_local_efetivo
                .as_deref()
                .unwrap_or(&perdedor.caminho_relativo);
            if novo_rel_perdedor != disco_atual_rel {
                let origem_logico =
                    resolver_caminho_seguro_no_workspace(pasta_workspace, disco_atual_rel).map_err(
                        |e| {
                            ErroRede::NaoAutorizado(format!(
                                "origem insegura de perdedor em colisão de caixa: {e}"
                            ))
                        },
                    )?;
                let dest_perdedor_logico =
                    resolver_caminho_seguro_no_workspace(pasta_workspace, &novo_rel_perdedor).map_err(
                        |e| {
                            ErroRede::NaoAutorizado(format!(
                                "destino inseguro de perdedor em colisão de caixa: {e}"
                            ))
                        },
                    )?;
                let origem_longo = caminho_longo_disco(&origem_logico);
                let dest_perdedor_longo = caminho_longo_disco(&dest_perdedor_logico);
                if fs::symlink_metadata(&origem_longo)
                    .ok()
                    .is_some_and(|m| m.is_file() && !m.file_type().is_symlink())
                {
                    if let Some(sup) = supressao_eco {
                        sup.registrar_remocao(workspace_id, disco_atual_rel);
                        sup.registrar_escrita(
                            workspace_id,
                            &novo_rel_perdedor,
                            &perdedor.sha256_total,
                        );
                        sup.registrar_escrita(workspace_id, disco_atual_rel, &arq.sha256_total);
                    }
                    if let Some(pai) = dest_perdedor_logico.parent() {
                        fs::create_dir_all(caminho_longo_disco(pai)).map_err(|e| {
                            ErroRede::Io(format!(
                                "falha ao criar pasta destino do perdedor em colisão de caixa: {e}"
                            ))
                        })?;
                    }
                    if fs::rename(&origem_longo, &dest_perdedor_longo).is_err() {
                        let pai = dest_perdedor_logico.parent().unwrap_or(pasta_workspace);
                        let sufixo_tmp = Uuid::new_v4().simple().to_string();
                        let tmp_dest = pai.join(format!(".atelier-m1-{}.tmp", &sufixo_tmp[..12]));
                        let tmp_dest_longo = caminho_longo_disco(&tmp_dest);
                        if let Err(e) = fs::copy(&origem_longo, &tmp_dest_longo) {
                            let _ = fs::remove_file(&tmp_dest_longo);
                            return Err(ErroRede::Io(format!(
                                "falha ao copiar perdedor em colisão de caixa: {e}"
                            )));
                        }
                        if let Ok(f_sync) = OpenOptions::new().read(true).open(&tmp_dest_longo) {
                            let _ = f_sync.sync_all();
                        }
                        if let Err(e) = fs::rename(&tmp_dest_longo, &dest_perdedor_longo) {
                            let _ = fs::remove_file(&tmp_dest_longo);
                            return Err(ErroRede::Io(format!(
                                "falha ao renomear perdedor em colisão de caixa: {e}"
                            )));
                        }
                        let _ = fs::remove_file(&origem_longo);
                    }
                }
            }
            arquivos::atualizar_caminho_local_efetivo(
                conn,
                &perdedor.arquivo_uuid,
                Some(&novo_rel_perdedor),
            )?;
        }
    }

    // 3. A3: Valida todos os segmentos intermediários e final contra symlinks + confinamento à bancada.
    let destino_logico = resolver_caminho_seguro_no_workspace(pasta_workspace, &caminho_destino_rel)
        .map_err(|e| ErroRede::NaoAutorizado(format!("destino inseguro na bancada: {e}")))?;
    let destino_longo = caminho_longo_disco(&destino_logico);

    // Captura permissão POSIX pré-existente (se o arquivo já existir) ANTES de eventual backup
    // em `.atelier-versoes/` para preservar modos restritivos como `0o600`.
    #[cfg(unix)]
    let modo_anterior: Option<u32> = {
        use std::os::unix::fs::PermissionsExt;
        fs::symlink_metadata(&destino_longo)
            .ok()
            .filter(|m| m.is_file() && !m.file_type().is_symlink())
            .map(|m| m.permissions().mode() & 0o777)
    };

    // 4. C1: Proteção OVERWRITE/MOVE/DELETE vs. EDIT em `.atelier-versoes/`
    //    (usa `conflito_local_pendente` causal + `ultimo_sha256_sincronizado` para janela de debounce).
    let backup_versao = preservar_edicao_local_em_versoes_com_forca(
        pasta_workspace,
        &caminho_destino_rel,
        arq.ultimo_sha256_sincronizado.as_deref(),
        arq.conflito_local_pendente,
        Some(&arq.sha256_total),
        device_id,
    )?;
    let conflito_salvo = backup_versao.is_some();

    // 5. Move atomicamente `dados.part` para o destino final (com fallback EXDEV via `.tmp` + `rename`).
    if let Some(pai) = destino_logico.parent() {
        fs::create_dir_all(caminho_longo_disco(pai))
            .map_err(|e| ErroRede::Io(format!("falha ao criar pasta destino: {e}")))?;
    }
    if fs::rename(&part_longo, &destino_longo).is_err() {
        let pai = destino_logico.parent().unwrap_or(pasta_workspace);
        let sufixo_tmp = Uuid::new_v4().simple().to_string();
        let tmp_dest = pai.join(format!(".atelier-dl-{}.tmp", &sufixo_tmp[..12]));
        let tmp_dest_longo = caminho_longo_disco(&tmp_dest);

        if let Err(e) = fs::copy(&part_longo, &tmp_dest_longo) {
            let _ = fs::remove_file(&tmp_dest_longo);
            return Err(ErroRede::Io(format!(
                "falha ao copiar staging para destino temporário: {e}"
            )));
        }
        if let Ok(f_sync) = OpenOptions::new().read(true).open(&tmp_dest_longo) {
            let _ = f_sync.sync_all();
        }
        if let Err(e) = fs::rename(&tmp_dest_longo, &destino_longo) {
            let _ = fs::remove_file(&tmp_dest_longo);
            return Err(ErroRede::Io(format!(
                "falha ao renomear destino temporário para final: {e}"
            )));
        }
        let _ = fs::remove_file(&part_longo);
    }

    // 6. Bit `executavel`: aplicado exclusivamente em Unix preservando permissões restritivas
    //    pré-existentes (ex.: `0o600` permanece `0o600` ou vira `0o700`); preservado no SQLite no Windows.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let modo = match modo_anterior {
            Some(base) => {
                let mut m = base & 0o777;
                if arq.executavel {
                    if m & 0o400 != 0 {
                        m |= 0o100;
                    }
                    if m & 0o040 != 0 {
                        m |= 0o010;
                    }
                    if m & 0o004 != 0 {
                        m |= 0o001;
                    }
                    if m & 0o111 == 0 {
                        m |= 0o100;
                    }
                } else {
                    m &= !0o111;
                }
                m
            }
            None => {
                if arq.executavel {
                    0o755
                } else {
                    0o644
                }
            }
        };
        let perm = fs::Permissions::from_mode(modo);
        fs::set_permissions(&destino_longo, perm).map_err(|e| {
            ErroRede::Io(format!(
                "falha ao aplicar permissão POSIX em {}: {e}",
                destino_logico.display()
            ))
        })?;
    }

    // 7. Atualiza `sync_arquivos` (`estado_local = 'local'`, `ultimo_sha256_sincronizado`,
    //    `caminho_local_efetivo`, `conflito_local_pendente = 0`) e limpa o staging deste UUID.
    let total_chunks = arq.chunks.len() as u32;
    let caminho_local_efetivo = (caminho_destino_rel != arq.caminho_relativo)
        .then_some(caminho_destino_rel.as_str());
    arquivos::atualizar_pos_finalizacao_local(
        conn,
        arquivo_uuid,
        total_chunks,
        &arq.sha256_total,
        caminho_local_efetivo,
    )?;
    limpar_staging_versao(pasta_atelier, workspace_id, arquivo_uuid, &arq.sha256_total);

    Ok(ResultadoFinalizacaoStaging {
        caminho_final_rel: caminho_destino_rel,
        conflito_salvo,
        backup_versao,
        tamanho_bytes: arq.tamanho_bytes,
        total_chunks,
        em_quarentena: false,
    })
}

// ---------- Medidor de taxa deslizante (~3s) ----------

#[derive(Default, Debug)]
struct MedidorTaxa {
    amostras: VecDeque<(Instant, u64)>,
}

impl MedidorTaxa {
    fn podar(&mut self, agora: Instant) {
        while let Some((ts, _)) = self.amostras.front() {
            if agora.saturating_duration_since(*ts) > JANELA_TAXA {
                self.amostras.pop_front();
            } else {
                break;
            }
        }
    }

    fn registrar(&mut self, bytes: u64, agora: Instant) {
        if bytes == 0 {
            return;
        }
        self.podar(agora);
        self.amostras.push_back((agora, bytes));
    }

    fn bps(&mut self, agora: Instant) -> u64 {
        self.podar(agora);
        let Some((mais_antiga, _)) = self.amostras.front().copied() else {
            return 0;
        };
        let soma: u64 = self.amostras.iter().map(|(_, b)| *b).sum();
        if soma == 0 {
            return 0;
        }
        let decorrido = agora
            .saturating_duration_since(mais_antiga)
            .clamp(Duration::from_secs(1), JANELA_TAXA);
        ((soma as f64) / decorrido.as_secs_f64()).round() as u64
    }
}

// ---------- Fila P0/P2 ----------

/// Chave única de um arquivo na [`FilaCarga`].
pub type ChaveTarefaCarga = (String, String);

#[derive(Clone, Debug)]
struct ChunkEmVoo {
    pedido_id: u64,
    enviado_em: Instant,
}

#[derive(Clone, Debug)]
struct TarefaCarga {
    workspace_id: String,
    workspace_nome: String,
    arquivo_uuid: String,
    caminho_relativo: String,
    sha256_total: String,
    tamanho_bytes: u64,
    chunks: Vec<ChunkInfo>,
    prioridade: PrioridadeCarga,
    enfileirado_em_ms: u64,
    chunks_ok: Vec<bool>,
    chunks_em_voo: HashMap<u32, ChunkEmVoo>,
    pares_sem_arquivo: HashSet<[u8; 32]>,
}

impl TarefaCarga {
    fn total_chunks(&self) -> u32 {
        self.chunks.len() as u32
    }

    fn bytes_baixados(&self) -> u64 {
        let mut total = 0u64;
        for (i, &ok) in self.chunks_ok.iter().enumerate() {
            if ok {
                if let Some(c) = self.chunks.get(i) {
                    total = total.saturating_add(c.tamanho as u64);
                }
            }
        }
        total.min(self.tamanho_bytes)
    }

    fn progresso_pct(&self) -> u8 {
        if self.tamanho_bytes == 0 || self.chunks.is_empty() {
            return if self.todos_ok() { 100 } else { 0 };
        }
        let baixados = self.bytes_baixados();
        ((baixados.saturating_mul(100)) / self.tamanho_bytes).min(100) as u8
    }

    fn todos_ok(&self) -> bool {
        self.chunks_ok.iter().all(|&ok| ok)
    }
}

#[derive(Clone, Debug)]
struct UploadAtivoRecente {
    workspace_id: String,
    workspace_nome: String,
    arquivo_uuid: String,
    caminho_relativo: String,
    bytes_enviados: u64,
    tamanho_bytes: u64,
    atualizado_em: Instant,
}

/// Chunk escolhido pelo escalonador P0/P2 pronto para envio em `MensagemCarga::ChunkPedido`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PedidoChunkSelecionado {
    pub pedido_id: u64,
    pub workspace_id: String,
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub sha256_total: String,
    pub indice_chunk: u32,
    pub total_chunks: u32,
    pub blake3_esperado: String,
}

/// Metadados de um pedido em voo validado ao receber `ChunkResposta`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoPedidoEmVoo {
    pub workspace_id: String,
    pub workspace_nome: String,
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub sha256_total: String,
    pub tamanho_bytes: u64,
    pub total_chunks: u32,
    pub indice_chunk: u32,
    pub blake3_esperado: String,
    pub prioridade: PrioridadeCarga,
}

/// Metadados da tarefa reservada exclusivamente para finalização do staging (A1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemFilaCarga {
    pub workspace_id: String,
    pub arquivo_uuid: String,
    pub caminho_relativo: String,
    pub sha256_total: String,
    pub tamanho_bytes: u64,
}

/// Fila em memória com preempção estrita `P0 > P2`, ordenação "menores primeiro"
/// (`tamanho_bytes ASC, enfileirado_em_ms ASC`), janela pequena em voo por par,
/// reserva exclusiva de finalização (A1) e métricas de UI.
#[derive(Default, Debug)]
pub struct FilaCarga {
    tarefas: HashMap<ChaveTarefaCarga, TarefaCarga>,
    pedidos_em_voo: HashMap<u64, (ChaveTarefaCarga, u32, [u8; 32])>,
    em_finalizacao: HashSet<ChaveTarefaCarga>,
    prox_pedido_id: u64,
    seq_enfileiramento: u64,
    taxa_down: MedidorTaxa,
    taxa_up: MedidorTaxa,
    uploads_ativos: HashMap<ChaveTarefaCarga, UploadAtivoRecente>,
    conflitos_arquivo: u64,
}

impl FilaCarga {
    pub fn nova() -> Self {
        Self {
            prox_pedido_id: 1,
            ..Self::default()
        }
    }

    fn proximo_timestamp_enfileirado(&mut self) -> u64 {
        let agora = agora_ms_u64();
        self.seq_enfileiramento = self.seq_enfileiramento.saturating_add(1).max(agora);
        self.seq_enfileiramento
    }

    /// Se `(bancada_id, arq.arquivo_uuid)` já está na fila com o mesmo `sha256_total`,
    /// promove a prioridade (`P2 -> P0`), atualiza metadados e limpa `pares_sem_arquivo`
    /// estritamente em RAM (M5: evita tocar no disco sob `fila_carga.lock()`).
    pub fn promover_se_mesma_versao(
        &mut self,
        workspace_id: &str,
        workspace_nome: &str,
        arq: &SyncArquivo,
        prioridade: PrioridadeCarga,
    ) -> bool {
        if arq.apagado_em.is_some() {
            return false;
        }
        let chave = (workspace_id.to_string(), arq.arquivo_uuid.clone());
        let sha_norm = arq.sha256_total.to_ascii_lowercase();
        let Some(existente) = self.tarefas.get_mut(&chave) else {
            return false;
        };
        if existente.sha256_total != sha_norm {
            return false;
        }
        if prioridade < existente.prioridade {
            existente.prioridade = prioridade;
        }
        existente.caminho_relativo = arq.caminho_relativo.clone();
        if !workspace_nome.is_empty() {
            existente.workspace_nome = workspace_nome.to_string();
        }
        existente.pares_sem_arquivo.clear();
        true
    }

    /// Insere ou substitui uma tarefa na fila usando um `MetaStaging` já carregado/inicializado
    /// fora do lock (M5: operação 100% em RAM, zero I/O segurando `fila_carga.lock()`).
    pub fn enfileirar_com_meta(
        &mut self,
        workspace_id: &str,
        workspace_nome: &str,
        arq: &SyncArquivo,
        prioridade: PrioridadeCarga,
        meta: MetaStaging,
    ) -> bool {
        if arq.apagado_em.is_some() {
            return false;
        }
        if prioridade == PrioridadeCarga::P2 && eh_arquivo_aposentado_zip(&arq.caminho_relativo) {
            return false;
        }
        if self.promover_se_mesma_versao(workspace_id, workspace_nome, arq, prioridade) {
            return true;
        }

        let chave = (workspace_id.to_string(), arq.arquivo_uuid.clone());
        let sha_norm = arq.sha256_total.to_ascii_lowercase();
        if let Some(existente) = self.tarefas.get(&chave) {
            let antigos: Vec<u64> = existente
                .chunks_em_voo
                .values()
                .map(|c| c.pedido_id)
                .collect();
            for pid in antigos {
                self.pedidos_em_voo.remove(&pid);
            }
        }

        let prioridade_final = self
            .tarefas
            .get(&chave)
            .map(|t| t.prioridade.min(prioridade))
            .unwrap_or(prioridade);
        let ts = self.proximo_timestamp_enfileirado();

        self.tarefas.insert(
            chave,
            TarefaCarga {
                workspace_id: workspace_id.to_string(),
                workspace_nome: workspace_nome.to_string(),
                arquivo_uuid: arq.arquivo_uuid.clone(),
                caminho_relativo: arq.caminho_relativo.clone(),
                sha256_total: sha_norm,
                tamanho_bytes: arq.tamanho_bytes,
                chunks: arq.chunks.clone(),
                prioridade: prioridade_final,
                enfileirado_em_ms: ts,
                chunks_ok: meta.chunks_ok,
                chunks_em_voo: HashMap::new(),
                pares_sem_arquivo: HashSet::new(),
            },
        );
        true
    }

    fn enfileirar_interno(
        &mut self,
        pasta_atelier: &Path,
        workspace_id: &str,
        workspace_nome: &str,
        arq: &SyncArquivo,
        prioridade: PrioridadeCarga,
    ) -> ResRede<bool> {
        if arq.apagado_em.is_some() {
            return Ok(false);
        }
        if self.promover_se_mesma_versao(workspace_id, workspace_nome, arq, prioridade) {
            return Ok(true);
        }
        let meta = carregar_ou_inicializar_staging(pasta_atelier, workspace_id, arq)?;
        Ok(self.enfileirar_com_meta(workspace_id, workspace_nome, arq, prioridade, meta))
    }

    /// Enfileira ou promove um arquivo em **P0** (fura-fila "menores primeiro").
    /// Aceita inclusive `aposentados/*.zip` (sob demanda ao clicar em Restaurar).
    pub fn enfileirar_p0(
        &mut self,
        pasta_atelier: &Path,
        workspace_id: &str,
        workspace_nome: &str,
        arq: &SyncArquivo,
    ) -> ResRede<bool> {
        self.enfileirar_interno(
            pasta_atelier,
            workspace_id,
            workspace_nome,
            arq,
            PrioridadeCarga::P0,
        )
    }

    /// Enfileira um arquivo em **P2** (background "menores primeiro").
    /// **Regra estrita (§7.4):** nunca enfileira `aposentados/*.zip` em P2.
    pub fn enfileirar_p2(
        &mut self,
        pasta_atelier: &Path,
        workspace_id: &str,
        workspace_nome: &str,
        arq: &SyncArquivo,
    ) -> ResRede<bool> {
        if eh_arquivo_aposentado_zip(&arq.caminho_relativo) {
            return Ok(false);
        }
        self.enfileirar_interno(
            pasta_atelier,
            workspace_id,
            workspace_nome,
            arq,
            PrioridadeCarga::P2,
        )
    }

    /// Retorna quantos chunks estão atualmente em voo para `par_pub`.
    pub fn em_voo_para_par(&self, par_pub: &[u8; 32]) -> usize {
        self.pedidos_em_voo
            .values()
            .filter(|(_, _, p)| p == par_pub)
            .count()
    }

    /// Seleciona o próximo chunk a pedir para `par_pub` (**fail-closed**, M7) em **O(N)** sem
    /// alocar `Vec` nem ordenar todas as tarefas (M6):
    /// - Requer conjunto explícito e não-vazio de `bancadas_autorizadas` para o par;
    /// - Respeita janela de `MAX_CHUNKS_EM_VOO_POR_PAR` (4) por par;
    /// - Ignora tarefas já reservadas em `em_finalizacao` (A1);
    /// - Preempção estrita `P0` antes de `P2`;
    /// - Dentro de cada prioridade, escolhe o menor por `(tamanho_bytes ASC, enfileirado_em_ms ASC, arquivo_uuid ASC)`.
    pub fn proximo_chunk_a_pedir(
        &mut self,
        par_pub: [u8; 32],
        workspaces_autorizados: &HashSet<String>,
    ) -> Option<PedidoChunkSelecionado> {
        if workspaces_autorizados.is_empty() {
            return None;
        }
        if self.em_voo_para_par(&par_pub) >= MAX_CHUNKS_EM_VOO_POR_PAR {
            return None;
        }

        let melhor = self
            .tarefas
            .iter()
            .filter_map(|(chave, tarefa)| {
                if self.em_finalizacao.contains(chave) {
                    return None;
                }
                if !workspaces_autorizados.contains(&tarefa.workspace_id) {
                    return None;
                }
                if tarefa.pares_sem_arquivo.contains(&par_pub) {
                    return None;
                }
                let indice_chunk = tarefa
                    .chunks_ok
                    .iter()
                    .enumerate()
                    .find(|(idx, ok)| !**ok && !tarefa.chunks_em_voo.contains_key(&(*idx as u32)))
                    .map(|(idx, _)| idx as u32)?;
                Some((
                    (
                        tarefa.prioridade,
                        tarefa.tamanho_bytes,
                        tarefa.enfileirado_em_ms,
                        tarefa.arquivo_uuid.as_str(),
                    ),
                    chave,
                    indice_chunk,
                ))
            })
            .min_by(|(ka, _, _), (kb, _, _)| ka.cmp(kb))
            .map(|(_, chave, idx)| (chave.clone(), idx));

        let (chave, indice_chunk) = melhor?;
        let pedido_id = self.prox_pedido_id.max(1);
        self.prox_pedido_id = pedido_id.saturating_add(1);

        let tarefa_mut = self.tarefas.get_mut(&chave)?;
        let blake3_esperado = tarefa_mut
            .chunks
            .get(indice_chunk as usize)
            .map(|c| c.blake3.clone())
            .unwrap_or_default();
        let sel = PedidoChunkSelecionado {
            pedido_id,
            workspace_id: tarefa_mut.workspace_id.clone(),
            arquivo_uuid: tarefa_mut.arquivo_uuid.clone(),
            caminho_relativo: tarefa_mut.caminho_relativo.clone(),
            sha256_total: tarefa_mut.sha256_total.clone(),
            indice_chunk,
            total_chunks: tarefa_mut.total_chunks(),
            blake3_esperado,
        };
        tarefa_mut.chunks_em_voo.insert(
            indice_chunk,
            ChunkEmVoo {
                pedido_id,
                enviado_em: Instant::now(),
            },
        );
        self.pedidos_em_voo
            .insert(pedido_id, (chave, indice_chunk, par_pub));
        Some(sel)
    }

    /// Reserva exclusivamente `(bancada_id, arquivo_uuid)` para finalização atômica do staging (A1).
    /// Retorna `Some(ItemFilaCarga)` apenas se todos os chunks estiverem `ok` E nenhuma outra
    /// tarefa já estiver finalizando este mesmo arquivo.
    pub fn reservar_finalizacao(
        &mut self,
        workspace_id: &str,
        arquivo_uuid: &str,
    ) -> Option<ItemFilaCarga> {
        let chave = (workspace_id.to_string(), arquivo_uuid.to_string());
        if self.em_finalizacao.contains(&chave) {
            return None;
        }
        let t = self.tarefas.get(&chave)?;
        if !t.todos_ok() {
            return None;
        }
        self.em_finalizacao.insert(chave);
        Some(ItemFilaCarga {
            workspace_id: t.workspace_id.clone(),
            arquivo_uuid: t.arquivo_uuid.clone(),
            caminho_relativo: t.caminho_relativo.clone(),
            sha256_total: t.sha256_total.clone(),
            tamanho_bytes: t.tamanho_bytes,
        })
    }

    /// Reserva exclusivamente e retorna todas as tarefas que já têm todos os chunks `true`
    /// (ex.: arquivo 0 bytes ou staging 100% retomado) e ainda não estão em finalização (A1).
    pub fn listar_prontas_para_finalizar(&mut self) -> Vec<ItemFilaCarga> {
        let chaves: Vec<ChaveTarefaCarga> = self
            .tarefas
            .iter()
            .filter(|(k, t)| t.todos_ok() && !self.em_finalizacao.contains(*k))
            .map(|(k, _)| k.clone())
            .collect();
        let mut prontas = Vec::with_capacity(chaves.len());
        for (bid, auuid) in chaves {
            if let Some(item) = self.reservar_finalizacao(&bid, &auuid) {
                prontas.push(item);
            }
        }
        prontas
    }

    /// Conclui a finalização de `(bancada_id, arquivo_uuid)` removendo a reserva `em_finalizacao`
    /// e retirando a tarefa da fila (somente se o `sha256_total` ainda coincidir com `sha256`,
    /// preservando eventual nova versão enfileirada durante a finalização, A1).
    pub fn concluir_finalizacao(
        &mut self,
        workspace_id: &str,
        arquivo_uuid: &str,
        sha256: &str,
    ) -> Option<String> {
        let chave = (workspace_id.to_string(), arquivo_uuid.to_string());
        self.em_finalizacao.remove(&chave);
        let remover = self
            .tarefas
            .get(&chave)
            .is_some_and(|t| sha256.is_empty() || t.sha256_total.eq_ignore_ascii_case(sha256));
        if remover {
            self.remover_tarefa(workspace_id, arquivo_uuid)
        } else {
            None
        }
    }

    /// Libera a reserva de finalização em caso de erro transitório, permitindo nova tentativa (A1).
    pub fn cancelar_reserva_finalizacao(&mut self, workspace_id: &str, arquivo_uuid: &str) {
        self.em_finalizacao
            .remove(&(workspace_id.to_string(), arquivo_uuid.to_string()));
    }

    /// Consulta os metadados de um `pedido_id` em voo validando que pertence a `par_pub`.
    pub fn consultar_pedido_em_voo(
        &self,
        par_pub: &[u8; 32],
        pedido_id: u64,
    ) -> Option<InfoPedidoEmVoo> {
        let (chave, indice_chunk, par_esperado) = self.pedidos_em_voo.get(&pedido_id)?;
        if par_esperado != par_pub {
            return None;
        }
        let t = self.tarefas.get(chave)?;
        let blake3_esperado = t.chunks.get(*indice_chunk as usize)?.blake3.clone();
        Some(InfoPedidoEmVoo {
            workspace_id: t.workspace_id.clone(),
            workspace_nome: t.workspace_nome.clone(),
            arquivo_uuid: t.arquivo_uuid.clone(),
            caminho_relativo: t.caminho_relativo.clone(),
            sha256_total: t.sha256_total.clone(),
            tamanho_bytes: t.tamanho_bytes,
            total_chunks: t.total_chunks(),
            indice_chunk: *indice_chunk,
            blake3_esperado,
            prioridade: t.prioridade,
        })
    }

    /// Marca um chunk como concluído na fila, contabiliza `taxa_down_bps` e devolve
    /// `(chunks_ok_count, bytes_baixados, tamanho_bytes, progresso_pct, completo)`.
    pub fn marcar_chunk_concluido(
        &mut self,
        pedido_id: u64,
        bytes_chunk: u64,
    ) -> Option<(u32, u64, u64, u8, bool)> {
        let (chave, indice_chunk, _) = self.pedidos_em_voo.remove(&pedido_id)?;
        self.taxa_down.registrar(bytes_chunk, Instant::now());

        let t = self.tarefas.get_mut(&chave)?;
        t.chunks_em_voo.remove(&indice_chunk);
        if let Some(slot) = t.chunks_ok.get_mut(indice_chunk as usize) {
            *slot = true;
        }
        let ok_count = t.chunks_ok.iter().filter(|&&b| b).count() as u32;
        let bytes_baixados = t.bytes_baixados();
        let pct = t.progresso_pct();
        let completo = t.todos_ok();
        Some((ok_count, bytes_baixados, t.tamanho_bytes, pct, completo))
    }

    /// Recoloca um pedido em voo de volta na fila (por erro ou rejeição do par).
    pub fn liberar_pedido_em_voo(
        &mut self,
        pedido_id: u64,
        marcar_par_sem_arquivo: Option<[u8; 32]>,
    ) {
        if let Some((chave, indice_chunk, _)) = self.pedidos_em_voo.remove(&pedido_id)
            && let Some(t) = self.tarefas.get_mut(&chave)
        {
            t.chunks_em_voo.remove(&indice_chunk);
            if let Some(par) = marcar_par_sem_arquivo {
                t.pares_sem_arquivo.insert(par);
            }
        }
    }

    /// Recoloca na fila todos os chunks em voo atribuídos a `par_pub` (ex.: na desconexão do par).
    pub fn liberar_em_voo_do_par(&mut self, par_pub: &[u8; 32]) -> usize {
        let pedidos: Vec<u64> = self
            .pedidos_em_voo
            .iter()
            .filter(|(_, (_, _, p))| p == par_pub)
            .map(|(pid, _)| *pid)
            .collect();
        let qtd = pedidos.len();
        for pid in pedidos {
            self.liberar_pedido_em_voo(pid, None);
        }
        for t in self.tarefas.values_mut() {
            t.pares_sem_arquivo.remove(par_pub);
        }
        qtd
    }

    /// Recoloca na fila qualquer chunk em voo que excedeu `timeout`.
    pub fn expirar_chunks_em_voo(&mut self, timeout: Duration) -> usize {
        let agora = Instant::now();
        let expirados: Vec<u64> = self
            .tarefas
            .values()
            .flat_map(|t| t.chunks_em_voo.values())
            .filter(|c| agora.saturating_duration_since(c.enviado_em) >= timeout)
            .map(|c| c.pedido_id)
            .collect();
        let qtd = expirados.len();
        for pid in expirados {
            self.liberar_pedido_em_voo(pid, None);
        }
        qtd
    }

    /// Limpa marcações `pares_sem_arquivo` para permitir nova tentativa (ex.: após chegada de novo P1).
    pub fn limpar_pares_sem_arquivo_workspace(&mut self, workspace_id: &str) {
        for t in self.tarefas.values_mut() {
            if t.workspace_id == workspace_id {
                t.pares_sem_arquivo.clear();
            }
        }
    }

    /// Remove uma tarefa concluída ou cancelada da fila, retornando seu `sha256_total`.
    pub fn remover_tarefa(&mut self, workspace_id: &str, arquivo_uuid: &str) -> Option<String> {
        let chave = (workspace_id.to_string(), arquivo_uuid.to_string());
        self.em_finalizacao.remove(&chave);
        let t = self.tarefas.remove(&chave)?;
        for c in t.chunks_em_voo.values() {
            self.pedidos_em_voo.remove(&c.pedido_id);
        }
        Some(t.sha256_total)
    }

    /// Cancela todas as tarefas P0/P2, pedidos em voo, finalizações e uploads ativos de uma `bancada_id`
    /// (usado pelo Selective Sync ao desativar ou ocultar uma bancada nesta máquina).
    pub fn cancelar_workspace(&mut self, workspace_id: &str) -> usize {
        let chaves: Vec<ChaveTarefaCarga> = self
            .tarefas
            .keys()
            .filter(|(bid, _)| bid == workspace_id)
            .cloned()
            .collect();
        let removidas = chaves.len();
        for chave in chaves {
            self.em_finalizacao.remove(&chave);
            if let Some(t) = self.tarefas.remove(&chave) {
                for c in t.chunks_em_voo.values() {
                    self.pedidos_em_voo.remove(&c.pedido_id);
                }
            }
        }
        self.pedidos_em_voo
            .retain(|_, ((bid, _), _, _)| bid != workspace_id);
        self.em_finalizacao.retain(|(bid, _)| bid != workspace_id);
        self.uploads_ativos.retain(|(bid, _), _| bid != workspace_id);
        removidas
    }

    /// Contabiliza bytes enviados de um chunk em `taxa_up_bps` e registra upload ativo recente.
    #[allow(clippy::too_many_arguments)]
    pub fn registrar_upload(
        &mut self,
        workspace_id: &str,
        workspace_nome: &str,
        arquivo_uuid: &str,
        caminho_relativo: &str,
        bytes_chunk: u64,
        tamanho_bytes: u64,
    ) {
        let agora = Instant::now();
        self.taxa_up.registrar(bytes_chunk, agora);
        let chave = (workspace_id.to_string(), arquivo_uuid.to_string());
        let entry = self
            .uploads_ativos
            .entry(chave)
            .or_insert_with(|| UploadAtivoRecente {
                workspace_id: workspace_id.to_string(),
                workspace_nome: workspace_nome.to_string(),
                arquivo_uuid: arquivo_uuid.to_string(),
                caminho_relativo: caminho_relativo.to_string(),
                bytes_enviados: 0,
                tamanho_bytes,
                atualizado_em: agora,
            });
        entry.bytes_enviados = entry
            .bytes_enviados
            .saturating_add(bytes_chunk)
            .min(tamanho_bytes);
        entry.tamanho_bytes = tamanho_bytes;
        entry.atualizado_em = agora;
    }

    /// Incrementa o contador acumulado de conflitos salvos em `.atelier-versoes/`.
    pub fn incrementar_conflitos_arquivo(&mut self, delta: u64) {
        self.conflitos_arquivo = self.conflitos_arquivo.saturating_add(delta);
    }

    /// Consulta `(bytes_baixados, tamanho_bytes, progresso_pct)` de uma tarefa na fila.
    pub fn progresso_tarefa(&self, workspace_id: &str, arquivo_uuid: &str) -> Option<(u64, u64, u8)> {
        let t = self
            .tarefas
            .get(&(workspace_id.to_string(), arquivo_uuid.to_string()))?;
        Some((t.bytes_baixados(), t.tamanho_bytes, t.progresso_pct()))
    }

    /// Indica se há ao menos uma tarefa na fila.
    pub fn tem_pendentes(&self) -> bool {
        !self.tarefas.is_empty()
    }

    /// Indica se `(bancada_id, arquivo_uuid)` está na fila.
    pub fn contem(&self, workspace_id: &str, arquivo_uuid: &str) -> bool {
        self.tarefas
            .contains_key(&(workspace_id.to_string(), arquivo_uuid.to_string()))
    }

    /// Gera o snapshot de métricas e transferências ativas para `EstadoRedeUi`.
    pub fn snapshot_ui(&mut self) -> SnapshotCargaUi {
        let agora = Instant::now();
        let taxa_down_bps = self.taxa_down.bps(agora);
        let taxa_up_bps = self.taxa_up.bps(agora);
        self.uploads_ativos
            .retain(|_, u| agora.saturating_duration_since(u.atualizado_em) <= JANELA_TAXA);

        let mut p0_pendentes = 0u64;
        let mut p2_pendentes = 0u64;
        let mut bytes_pendentes_p0 = 0u64;
        let mut bytes_pendentes_p2 = 0u64;

        let mut tarefas_ord: Vec<&TarefaCarga> = self.tarefas.values().collect();
        tarefas_ord.sort_by(|a, b| {
            a.prioridade
                .cmp(&b.prioridade)
                .then_with(|| a.tamanho_bytes.cmp(&b.tamanho_bytes))
                .then_with(|| a.enfileirado_em_ms.cmp(&b.enfileirado_em_ms))
        });

        let mut transferencias_ativas = Vec::new();
        for t in tarefas_ord {
            let baixados = t.bytes_baixados();
            let restantes = t.tamanho_bytes.saturating_sub(baixados);
            match t.prioridade {
                PrioridadeCarga::P0 => {
                    p0_pendentes = p0_pendentes.saturating_add(1);
                    bytes_pendentes_p0 = bytes_pendentes_p0.saturating_add(restantes);
                }
                PrioridadeCarga::P2 => {
                    p2_pendentes = p2_pendentes.saturating_add(1);
                    bytes_pendentes_p2 = bytes_pendentes_p2.saturating_add(restantes);
                }
            }
            if t.prioridade == PrioridadeCarga::P0 || !t.chunks_em_voo.is_empty() || baixados > 0 {
                transferencias_ativas.push(TransferenciaAtivaUi {
                    workspace_id: t.workspace_id.clone(),
                    workspace: t.workspace_nome.clone(),
                    arquivo_uuid: t.arquivo_uuid.clone(),
                    caminho_relativo: t.caminho_relativo.clone(),
                    prioridade: t.prioridade.as_str().to_string(),
                    bytes_baixados: baixados,
                    tamanho_bytes: t.tamanho_bytes,
                    progresso_pct: t.progresso_pct(),
                    direcao: "down".to_string(),
                });
            }
        }

        for u in self.uploads_ativos.values() {
            let pct = if u.tamanho_bytes == 0 {
                100
            } else {
                ((u.bytes_enviados.saturating_mul(100)) / u.tamanho_bytes).min(100) as u8
            };
            transferencias_ativas.push(TransferenciaAtivaUi {
                workspace_id: u.workspace_id.clone(),
                workspace: u.workspace_nome.clone(),
                arquivo_uuid: u.arquivo_uuid.clone(),
                caminho_relativo: u.caminho_relativo.clone(),
                prioridade: "p2".to_string(),
                bytes_baixados: u.bytes_enviados,
                tamanho_bytes: u.tamanho_bytes,
                progresso_pct: pct,
                direcao: "up".to_string(),
            });
        }

        SnapshotCargaUi {
            p0_pendentes,
            p2_pendentes,
            bytes_pendentes_p0,
            bytes_pendentes_p2,
            taxa_down_bps,
            taxa_up_bps,
            conflitos_arquivo: self.conflitos_arquivo,
            transferencias_ativas,
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::db::abrir_em_memoria_com_device;
    use crate::sync::DeviceLocal;
    use sha2::{Digest, Sha256};

    struct PastaTemp(PathBuf);
    impl PastaTemp {
        fn nova(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "atelier-carga-{prefixo}-{}-{}",
                std::process::id(),
                Uuid::new_v4()
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for PastaTemp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sync_arq_de_bytes(uuid: &str, rel: &str, dados: &[u8], executavel: bool) -> SyncArquivo {
        let mut sha = Sha256::new();
        sha.update(dados);
        let sha_hex = format!("{:x}", sha.finalize());
        let mut chunks = Vec::new();
        for (i, fatia) in dados.chunks(TAMANHO_CHUNK_CARGA).enumerate() {
            chunks.push(ChunkInfo {
                indice: i as u32,
                blake3: blake3::hash(fatia).to_hex().to_string(),
                tamanho: fatia.len() as u32,
            });
        }
        SyncArquivo {
            arquivo_uuid: uuid.to_string(),
            caminho_relativo: rel.to_string(),
            tamanho_bytes: dados.len() as u64,
            sha256_total: sha_hex,
            chunks,
            executavel,
            hlc: "0000000000001-0000-dev-a".into(),
            device_id: "dev-a".into(),
            modificado_em: None,
            apagado_em: None,
            ultimo_sha256_sincronizado: None,
            estado_local: "remoto".into(),
            staging_baixados: 0,
            caminho_local_efetivo: None,
        conflito_local_pendente: false,
        origem_dono_id: None,
        em_quarentena: false,
        }
    }

    fn set_workspaces(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn fila_preempcao_p0_sobre_p2_e_menores_primeiro() {
        let dir = PastaTemp::nova("ordem");
        let mut fila = FilaCarga::nova();
        let par = [1u8; 32];
        let aut_b1 = set_workspaces(&["b1"]);

        let p2_grande = sync_arq_de_bytes("u-p2-g", "itens/p/grande.bin", &vec![1u8; 600_000], false);
        let p2_pequeno = sync_arq_de_bytes("u-p2-p", "itens/p/peq.md", b"pequeno p2", false);
        let p0_medio = sync_arq_de_bytes("u-p0-m", "itens/p/medio.md", &vec![2u8; 50_000], false);
        let p0_pequeno = sync_arq_de_bytes("u-p0-p", "itens/p/mini.md", b"mini", false);

        fila.enfileirar_p2(&dir.0, "b1", "Trab", &p2_grande).unwrap();
        fila.enfileirar_p2(&dir.0, "b1", "Trab", &p2_pequeno).unwrap();
        fila.enfileirar_p0(&dir.0, "b1", "Trab", &p0_medio).unwrap();
        fila.enfileirar_p0(&dir.0, "b1", "Trab", &p0_pequeno).unwrap();

        // M7: fail-closed com conjunto vazio ou outra bancada retorna None
        assert!(fila.proximo_chunk_a_pedir(par, &HashSet::new()).is_none());
        assert!(fila.proximo_chunk_a_pedir(par, &set_workspaces(&["outra"])).is_none());

        // 1º: P0 menor (`u-p0-p`)
        let c1 = fila.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(c1.arquivo_uuid, "u-p0-p");
        // 2º: P0 maior (`u-p0-m`)
        let c2 = fila.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(c2.arquivo_uuid, "u-p0-m");
        // 3º: P2 menor (`u-p2-p`)
        let c3 = fila.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(c3.arquivo_uuid, "u-p2-p");
        // 4º: P2 maior chunk 0 (`u-p2-g`)
        let c4 = fila.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(c4.arquivo_uuid, "u-p2-g");
        assert_eq!(c4.indice_chunk, 0);
        // 5º: janela de 4 em voo cheia → None
        assert!(fila.proximo_chunk_a_pedir(par, &aut_b1).is_none());

        // Desconexão do par recoloca todos os 4 chunks na fila
        assert_eq!(fila.liberar_em_voo_do_par(&par), 4);
        let c1_novo = fila.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(c1_novo.arquivo_uuid, "u-p0-p");
    }

    #[test]
    fn aposentados_zip_bloqueado_em_p2_e_aceito_em_p0() {
        let dir = PastaTemp::nova("aposentados");
        let mut fila = FilaCarga::nova();
        let aut_b1 = set_workspaces(&["b1"]);
        let zip = sync_arq_de_bytes("u-zip", "aposentados/proj-antigo.zip", b"PK\x03\x04zip", false);

        assert!(!fila.enfileirar_p2(&dir.0, "b1", "Trab", &zip).unwrap());
        assert!(!fila.contem("b1", "u-zip"));

        assert!(fila.enfileirar_p0(&dir.0, "b1", "Trab", &zip).unwrap());
        assert!(fila.contem("b1", "u-zip"));
        let sel = fila.proximo_chunk_a_pedir([2u8; 32], &aut_b1).unwrap();
        assert_eq!(sel.arquivo_uuid, "u-zip");
    }

    #[test]
    fn retomada_real_staging_e_promocao_p2_para_p0_sem_rebaixa() {
        let dir = PastaTemp::nova("retomada");
        let aut_b1 = set_workspaces(&["b1"]);
        let mut dados = vec![b'X'; TAMANHO_CHUNK_CARGA];
        dados.extend_from_slice(&vec![b'Y'; 2000]);
        let arq = sync_arq_de_bytes("u-mult", "itens/p/big.txt", &dados, false);

        // Sessão 1: enfileira em P2, baixa chunk 0 e grava no staging persistido
        let mut fila1 = FilaCarga::nova();
        fila1.enfileirar_p2(&dir.0, "b1", "Trab", &arq).unwrap();
        let par = [3u8; 32];
        let p0 = fila1.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(p0.indice_chunk, 0);

        let (ok_count, completo) = gravar_chunk_staging(
            &dir.0,
            "b1",
            &arq.arquivo_uuid,
            &arq.caminho_relativo,
            &arq.sha256_total,
            arq.tamanho_bytes,
            2,
            0,
            &dados[..TAMANHO_CHUNK_CARGA],
        )
        .unwrap();
        assert_eq!(ok_count, 1);
        assert!(!completo);
        fila1.marcar_chunk_concluido(p0.pedido_id, TAMANHO_CHUNK_CARGA as u64);

        // Promove P2 → P0 na mesma fila sem duplicar nem perder chunk 0
        fila1.enfileirar_p0(&dir.0, "b1", "Trab", &arq).unwrap();
        let snap1 = fila1.snapshot_ui();
        assert_eq!(snap1.p0_pendentes, 1);
        assert_eq!(snap1.p2_pendentes, 0);
        let p1_mesma = fila1.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(p1_mesma.indice_chunk, 1);

        // Sessão 2 (simula reinício do app): nova FilaCarga lê staging persistido e só pede chunk 1!
        let mut fila2 = FilaCarga::nova();
        fila2.enfileirar_p2(&dir.0, "b1", "Trab", &arq).unwrap();
        let p_retomado = fila2.proximo_chunk_a_pedir(par, &aut_b1).unwrap();
        assert_eq!(
            p_retomado.indice_chunk, 1,
            "retomada deve pular chunk 0 já persistido no staging"
        );
    }

    #[test]
    fn finalizacao_staging_preserva_edicao_local_crlf_executavel_e_valida_sha256() {
        let dir = PastaTemp::nova("finalizar");
        let pasta_atelier = dir.0.join("atelier_home");
        let pasta_workspace = dir.0.join("bancada");
        fs::create_dir_all(&pasta_atelier).unwrap();
        fs::create_dir_all(pasta_workspace.join("itens/p")).unwrap();

        let dev = DeviceLocal::para_teste("dev-local-1", "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();

        // Conteúdo remoto com CRLF explícito (deve ser preservado byte a byte!) e executavel = true
        let conteudo_remoto = b"#!/bin/sh\r\necho ola\r\n";
        let arq = sync_arq_de_bytes("u-script", "itens/p/run.sh", conteudo_remoto, true);

        // Versão sincronizada anteriormente em disco + edição local não enviada
        let destino_disco = pasta_workspace.join("itens/p/run.sh");
        fs::write(&destino_disco, b"edicao local preciosa").unwrap();
        let sha_base_antigo = "1".repeat(64);
        conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
              hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, 'h1', 'dev-rem', NULL, NULL, ?6, 'baixando', 1)",
            rusqlite::params![
                arq.arquivo_uuid,
                arq.caminho_relativo,
                arq.tamanho_bytes as i64,
                arq.sha256_total,
                serde_json::to_string(&arq.chunks).unwrap(),
                sha_base_antigo,
            ],
        )
        .unwrap();

        // 1. Primeiro testa corrupção no staging → rejeita e limpa pasta de staging
        gravar_chunk_staging(
            &pasta_atelier,
            "b-1",
            &arq.arquivo_uuid,
            &arq.caminho_relativo,
            &arq.sha256_total,
            arq.tamanho_bytes,
            1,
            0,
            b"CORROMPIDO_MESMO_TAM",
        )
        .unwrap();
        let err_sha = finalizar_arquivo_staging(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b-1",
            &arq.arquivo_uuid,
            &dev.device_id,
        )
        .unwrap_err();
        assert!(matches!(err_sha, ErroRede::Cripto(_)));
        assert!(
            !pasta_staging_arquivo(&pasta_atelier, "b-1", &arq.arquivo_uuid, &arq.sha256_total)
                .unwrap()
                .exists(),
            "staging corrompido deve ser descartado"
        );
        // Edição local não foi tocada no erro
        assert_eq!(fs::read(&destino_disco).unwrap(), b"edicao local preciosa");

        // 2. Agora grava o chunk correto e finaliza
        gravar_chunk_staging(
            &pasta_atelier,
            "b-1",
            &arq.arquivo_uuid,
            &arq.caminho_relativo,
            &arq.sha256_total,
            arq.tamanho_bytes,
            1,
            0,
            conteudo_remoto,
        )
        .unwrap();
        let res = finalizar_arquivo_staging(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b-1",
            &arq.arquivo_uuid,
            &dev.device_id,
        )
        .unwrap();
        assert!(res.conflito_salvo, "edição local deveria ser salva em .atelier-versoes/");
        let bk = res.backup_versao.expect("backup em .atelier-versoes/");
        assert!(bk.starts_with(pasta_workspace.join(arquivos::PASTA_VERSOES_CONFLITO)));
        assert_eq!(fs::read(&bk).unwrap(), b"edicao local preciosa");

        // Conteúdo final preservado byte a byte (CRLF intacto)
        assert_eq!(fs::read(&destino_disco).unwrap(), conteudo_remoto);

        // Em Unix, bit +x aplicado
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&destino_disco).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "bit executavel deveria estar ativo em Unix");
        }

        // Banco atualizado para estado_local = 'local' e staging removido
        let atualizado = arquivos::buscar_por_uuid(&conn, &arq.arquivo_uuid)
            .unwrap()
            .unwrap();
        assert_eq!(atualizado.estado_local, "local");
        assert_eq!(
            atualizado.ultimo_sha256_sincronizado.as_deref(),
            Some(arq.sha256_total.as_str())
        );
        assert_eq!(atualizado.staging_baixados, 1);
        assert!(
            !pasta_staging_arquivo(&pasta_atelier, "b-1", &arq.arquivo_uuid, &arq.sha256_total)
                .unwrap()
                .exists()
        );
    }

    #[test]
    fn finalizacao_resolve_colisao_caixa_e_metricas_snapshot_ui() {
        let dir = PastaTemp::nova("caixa-ui");
        let pasta_atelier = dir.0.join("atelier_home");
        let pasta_workspace = dir.0.join("bancada");
        fs::create_dir_all(&pasta_atelier).unwrap();
        fs::create_dir_all(pasta_workspace.join("itens/p")).unwrap();

        let dev = DeviceLocal::para_teste("dev-local-2", "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();

        // Vencedor (HLC maior) em `itens/p/Guia.md` e perdedor em `itens/p/guia.md`
        let v_dados = b"conteudo vencedor";
        let p_dados = b"conteudo perdedor";
        let v_arq = sync_arq_de_bytes(
            "aaaaaaaa-1111-4111-8111-111111111111",
            "itens/p/Guia.md",
            v_dados,
            false,
        );
        let p_arq = sync_arq_de_bytes(
            "bbbbbbbb-2222-4222-8222-222222222222",
            "itens/p/guia.md",
            p_dados,
            false,
        );

        conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
              hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
             VALUES \
               (?1, ?2, ?3, ?4, ?5, 0, '0000000000002-0000-dev-a', 'dev-a', NULL, NULL, ?4, 'local', 1), \
               (?6, ?7, ?8, ?9, ?10, 0, '0000000000001-0000-dev-b', 'dev-b', NULL, NULL, NULL, 'baixando', 1)",
            rusqlite::params![
                v_arq.arquivo_uuid,
                v_arq.caminho_relativo,
                v_arq.tamanho_bytes as i64,
                v_arq.sha256_total,
                serde_json::to_string(&v_arq.chunks).unwrap(),
                p_arq.arquivo_uuid,
                p_arq.caminho_relativo,
                p_arq.tamanho_bytes as i64,
                p_arq.sha256_total,
                serde_json::to_string(&p_arq.chunks).unwrap(),
            ],
        )
        .unwrap();

        gravar_chunk_staging(
            &pasta_atelier,
            "b-caixa",
            &p_arq.arquivo_uuid,
            &p_arq.caminho_relativo,
            &p_arq.sha256_total,
            p_arq.tamanho_bytes,
            1,
            0,
            p_dados,
        )
        .unwrap();

        // Modo case-insensitive (Windows/macOS): renomeia perdedor e persiste `caminho_local_efetivo` (M1)
        let fin = finalizar_arquivo_staging_com_modo(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b-caixa",
            &p_arq.arquivo_uuid,
            &dev.device_id,
            true,
        )
        .unwrap();
        assert_eq!(fin.caminho_final_rel, "itens/p/guia.bbbbbbbb.md");
        assert_eq!(
            fs::read(pasta_workspace.join("itens/p/guia.bbbbbbbb.md")).unwrap(),
            p_dados
        );
        let reg_p = arquivos::buscar_por_uuid(&conn, &p_arq.arquivo_uuid)
            .unwrap()
            .unwrap();
        assert_eq!(
            reg_p.caminho_local_efetivo.as_deref(),
            Some("itens/p/guia.bbbbbbbb.md")
        );

        // Valida SnapshotCargaUi (down/up bps, p0/p2 pendentes, conflitos_arquivo, transferencias_ativas)
        let mut fila = FilaCarga::nova();
        let aut = set_workspaces(&["b-1"]);
        let a_p0 = sync_arq_de_bytes("u-snap-p0", "itens/p/a.md", &vec![1u8; 4096], false);
        let a_p2 = sync_arq_de_bytes("u-snap-p2", "itens/p/b.md", &vec![2u8; 8192], false);
        fila.enfileirar_p0(&pasta_atelier, "b-1", "Trabalho", &a_p0).unwrap();
        fila.enfileirar_p2(&pasta_atelier, "b-1", "Trabalho", &a_p2).unwrap();
        let ped = fila.proximo_chunk_a_pedir([9u8; 32], &aut).unwrap();
        fila.marcar_chunk_concluido(ped.pedido_id, 4096);
        fila.registrar_upload("b-1", "Trabalho", "u-up-1", "itens/p/up.bin", 2048, 4096);
        fila.incrementar_conflitos_arquivo(2);

        let snap = fila.snapshot_ui();
        assert_eq!(snap.p0_pendentes, 1);
        assert_eq!(snap.p2_pendentes, 1);
        assert_eq!(snap.bytes_pendentes_p0, 0);
        assert_eq!(snap.bytes_pendentes_p2, 8192);
        assert!(snap.taxa_down_bps > 0);
        assert!(snap.taxa_up_bps > 0);
        assert_eq!(snap.conflitos_arquivo, 2);
        assert!(snap.transferencias_ativas.iter().any(|t| t.direcao == "down" && t.prioridade == "p0"));
        assert!(snap.transferencias_ativas.iter().any(|t| t.direcao == "up" && t.arquivo_uuid == "u-up-1"));
    }

    #[test]
    fn a1_reserva_exclusiva_finalizacao_impede_dupla_execucao() {
        let dir = PastaTemp::nova("a1-res");
        let mut fila = FilaCarga::nova();
        let aut = set_workspaces(&["b1"]);
        let arq = sync_arq_de_bytes("u-a1", "itens/p/ok.txt", b"conteudo", false);
        fila.enfileirar_p0(&dir.0, "b1", "Trab", &arq).unwrap();

        // Antes de completar chunks, reserva retorna None
        assert!(fila.reservar_finalizacao("b1", "u-a1").is_none());
        let ped = fila.proximo_chunk_a_pedir([1u8; 32], &aut).unwrap();
        let (_, _, _, _, completo) = fila.marcar_chunk_concluido(ped.pedido_id, 8).unwrap();
        assert!(completo);

        // 1ª reserva vence; 2ª reserva e listar_prontas_para_finalizar retornam vazio!
        let r1 = fila.reservar_finalizacao("b1", "u-a1").expect("1ª reserva");
        assert_eq!(r1.arquivo_uuid, "u-a1");
        assert!(fila.reservar_finalizacao("b1", "u-a1").is_none());
        assert!(fila.listar_prontas_para_finalizar().is_empty());

        // Cancelar reserva libera para nova tentativa
        fila.cancelar_reserva_finalizacao("b1", "u-a1");
        let prontas = fila.listar_prontas_para_finalizar();
        assert_eq!(prontas.len(), 1);
        assert!(fila.reservar_finalizacao("b1", "u-a1").is_none());

        // Concluir remove da fila e limpa reserva
        assert!(fila.concluir_finalizacao("b1", "u-a1", &arq.sha256_total).is_some());
        assert!(!fila.contem("b1", "u-a1"));
    }

    #[test]
    fn m2_staging_isolado_por_arquivo_uuid_mesmo_sha256() {
        let dir = PastaTemp::nova("m2-iso");
        let dados = b"mesmo conteudo identico em dois arquivos";
        let a1 = sync_arq_de_bytes("uuid-m2-1", "itens/p/a.txt", dados, false);
        let a2 = sync_arq_de_bytes("uuid-m2-2", "itens/p/b.txt", dados, false);
        assert_eq!(a1.sha256_total, a2.sha256_total);

        gravar_chunk_staging(
            &dir.0,
            "b1",
            &a1.arquivo_uuid,
            &a1.caminho_relativo,
            &a1.sha256_total,
            a1.tamanho_bytes,
            1,
            0,
            dados,
        )
        .unwrap();
        gravar_chunk_staging(
            &dir.0,
            "b1",
            &a2.arquivo_uuid,
            &a2.caminho_relativo,
            &a2.sha256_total,
            a2.tamanho_bytes,
            1,
            0,
            dados,
        )
        .unwrap();

        let p1 = pasta_staging_arquivo(&dir.0, "b1", &a1.arquivo_uuid, &a1.sha256_total).unwrap();
        let p2 = pasta_staging_arquivo(&dir.0, "b1", &a2.arquivo_uuid, &a2.sha256_total).unwrap();
        assert_ne!(p1, p2);
        assert!(p1.join("dados.part").is_file());
        assert!(p2.join("dados.part").is_file());

        // Limpar staging de a1 (ex.: tombstone) NÃO afeta o staging de a2!
        limpar_staging_arquivo(&dir.0, "b1", &a1.arquivo_uuid);
        assert!(!p1.exists());
        assert!(p2.join("dados.part").is_file());
        assert!(p2.join("meta.json").is_file());
    }

    #[test]
    fn gc_staging_remove_versoes_obsoletas_e_orfaos_do_workspace() {
        let dir = PastaTemp::nova("gc-staging");
        let a_v1 = sync_arq_de_bytes("uuid-gc-1", "itens/p/a.txt", b"versao 1", false);
        let a_v2 = sync_arq_de_bytes("uuid-gc-1", "itens/p/a.txt", b"versao 2 nova", false);
        let b_orfao = sync_arq_de_bytes("uuid-gc-orfao", "itens/p/b.txt", b"orfao", false);

        gravar_chunk_staging(
            &dir.0,
            "b1",
            &a_v1.arquivo_uuid,
            &a_v1.caminho_relativo,
            &a_v1.sha256_total,
            a_v1.tamanho_bytes,
            1,
            0,
            b"versao 1",
        )
        .unwrap();
        gravar_chunk_staging(
            &dir.0,
            "b1",
            &b_orfao.arquivo_uuid,
            &b_orfao.caminho_relativo,
            &b_orfao.sha256_total,
            b_orfao.tamanho_bytes,
            1,
            0,
            b"orfao",
        )
        .unwrap();

        let p_v1 = pasta_staging_arquivo(&dir.0, "b1", &a_v1.arquivo_uuid, &a_v1.sha256_total).unwrap();
        let p_orfao = pasta_staging_arquivo(&dir.0, "b1", &b_orfao.arquivo_uuid, &b_orfao.sha256_total).unwrap();
        assert!(p_v1.exists());
        assert!(p_orfao.exists());

        // Enfileirar nova versão (a_v2) remove automaticamente <sha256_v1> obsoleto
        let mut fila = FilaCarga::nova();
        fila.enfileirar_p2(&dir.0, "b1", "Trab", &a_v2).unwrap();
        assert!(!p_v1.exists(), "versão obsoleta de staging deveria ter sido removida");

        // Grava chunk da v2 e roda GC da bancada mantendo apenas uuid-gc-1 com sha v2
        gravar_chunk_staging(
            &dir.0,
            "b1",
            &a_v2.arquivo_uuid,
            &a_v2.caminho_relativo,
            &a_v2.sha256_total,
            a_v2.tamanho_bytes,
            1,
            0,
            b"versao 2 nova",
        )
        .unwrap();
        let p_v2 = pasta_staging_arquivo(&dir.0, "b1", &a_v2.arquivo_uuid, &a_v2.sha256_total).unwrap();
        let mut ativos = HashMap::new();
        ativos.insert(a_v2.arquivo_uuid.clone(), a_v2.sha256_total.clone());
        let mut concluidos = HashSet::new();
        concluidos.insert(b_orfao.arquivo_uuid.clone());
        limpar_staging_orfao_workspace(&dir.0, "b1", &ativos, &concluidos, 24 * 3600);

        assert!(p_v2.exists(), "staging ativo v2 deve ser preservado");
        assert!(!p_orfao.exists(), "staging órfão deveria ser coletado");
    }

    #[cfg(unix)]
    #[test]
    fn finalizacao_preserva_permissao_restritiva_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = PastaTemp::nova("perm-unix");
        let pasta_atelier = dir.0.join("atelier_home");
        let pasta_workspace = dir.0.join("bancada");
        fs::create_dir_all(&pasta_atelier).unwrap();
        fs::create_dir_all(pasta_workspace.join("itens/p")).unwrap();

        let dev = DeviceLocal::para_teste("dev-perm", "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();

        // 1. Arquivo existente com modo restritivo 0o600 e executavel = false → permanece 0o600
        let destino = pasta_workspace.join("itens/p/chave.pem");
        let base_bytes = b"versao base";
        fs::write(&destino, base_bytes).unwrap();
        fs::set_permissions(&destino, fs::Permissions::from_mode(0o600)).unwrap();

        let novo_bytes = b"versao atualizada";
        let arq = sync_arq_de_bytes("u-perm-1", "itens/p/chave.pem", novo_bytes, false);
        let mut sha_b = Sha256::new();
        sha_b.update(base_bytes);
        let sha_base_hex = format!("{:x}", sha_b.finalize());
        conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
              hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
             VALUES (?1, ?2, ?3, ?4, ?5, 0, 'h1', 'dev-rem', NULL, NULL, ?6, 'baixando', 1)",
            rusqlite::params![
                arq.arquivo_uuid,
                arq.caminho_relativo,
                arq.tamanho_bytes as i64,
                arq.sha256_total,
                serde_json::to_string(&arq.chunks).unwrap(),
                sha_base_hex,
            ],
        )
        .unwrap();

        gravar_chunk_staging(
            &pasta_atelier,
            "b1",
            &arq.arquivo_uuid,
            &arq.caminho_relativo,
            &arq.sha256_total,
            arq.tamanho_bytes,
            1,
            0,
            novo_bytes,
        )
        .unwrap();
        finalizar_arquivo_staging(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b1",
            &arq.arquivo_uuid,
            &dev.device_id,
        )
        .unwrap();
        let mode_apos = fs::metadata(&destino).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_apos, 0o600, "arquivo 0o600 sem +x deve permanecer 0o600");

        // 2. Mesmo arquivo 0o600 atualizado com executavel = true → vira 0o700 (sem abrir grupo/outros!)
        let novo_exec = b"#!/bin/sh\necho ok\n";
        let arq2 = sync_arq_de_bytes("u-perm-1", "itens/p/chave.pem", novo_exec, true);
        conn.execute(
            "UPDATE sync_arquivos \
             SET tamanho_bytes = ?1, sha256_total = ?2, chunks_json = ?3, executavel = 1, estado_local = 'baixando' \
             WHERE arquivo_uuid = ?4",
            rusqlite::params![
                arq2.tamanho_bytes as i64,
                arq2.sha256_total,
                serde_json::to_string(&arq2.chunks).unwrap(),
                arq2.arquivo_uuid,
            ],
        )
        .unwrap();
        gravar_chunk_staging(
            &pasta_atelier,
            "b1",
            &arq2.arquivo_uuid,
            &arq2.caminho_relativo,
            &arq2.sha256_total,
            arq2.tamanho_bytes,
            1,
            0,
            novo_exec,
        )
        .unwrap();
        finalizar_arquivo_staging(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b1",
            &arq2.arquivo_uuid,
            &dev.device_id,
        )
        .unwrap();
        let mode_exec = fs::metadata(&destino).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_exec, 0o700, "arquivo 0o600 com +x deve virar 0o700, não 0o755");
    }

    #[test]
    fn m1_raro_vencedor_chega_depois_realoca_perdedor_local_em_case_insensitive() {
        use super::super::watcher::MapaSupressaoEco;

        let dir = PastaTemp::nova("m1-raro-vencedor-depois");
        let pasta_atelier = dir.0.join("atelier_home");
        let pasta_workspace = dir.0.join("bancada");
        fs::create_dir_all(&pasta_atelier).unwrap();
        fs::create_dir_all(pasta_workspace.join("itens/p")).unwrap();

        let dev = DeviceLocal::para_teste("dev-win", "windows");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();

        // 1. Perdedor `itens/p/nota.md` (HLC menor) já está local no disco com caminho_local_efetivo = None
        let p_dados = b"conteudo do perdedor que ja estava local";
        let v_dados = b"conteudo do vencedor que chegou depois";
        let p_arq = sync_arq_de_bytes(
            "bbbbbbbb-2222-4222-8222-222222222222",
            "itens/p/nota.md",
            p_dados,
            false,
        );
        let v_arq = sync_arq_de_bytes(
            "aaaaaaaa-1111-4111-8111-111111111111",
            "itens/p/Nota.md",
            v_dados,
            false,
        );
        fs::write(pasta_workspace.join("itens/p/nota.md"), p_dados).unwrap();

        conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
              hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, \
              staging_baixados, caminho_local_efetivo) \
             VALUES \
               (?1, ?2, ?3, ?4, ?5, 0, '0000000000001-0000-dev-b', 'dev-b', NULL, NULL, ?4, 'local', 1, NULL), \
               (?6, ?7, ?8, ?9, ?10, 0, '0000000000002-0000-dev-a', 'dev-a', NULL, NULL, NULL, 'baixando', 1, NULL)",
            rusqlite::params![
                p_arq.arquivo_uuid,
                p_arq.caminho_relativo,
                p_arq.tamanho_bytes as i64,
                p_arq.sha256_total,
                serde_json::to_string(&p_arq.chunks).unwrap(),
                v_arq.arquivo_uuid,
                v_arq.caminho_relativo,
                v_arq.tamanho_bytes as i64,
                v_arq.sha256_total,
                serde_json::to_string(&v_arq.chunks).unwrap(),
            ],
        )
        .unwrap();

        // 2. Staging do vencedor `itens/p/Nota.md` fica pronto e finaliza com `case_insensitive = true`
        gravar_chunk_staging(
            &pasta_atelier,
            "b-m1",
            &v_arq.arquivo_uuid,
            &v_arq.caminho_relativo,
            &v_arq.sha256_total,
            v_arq.tamanho_bytes,
            1,
            0,
            v_dados,
        )
        .unwrap();

        let sup = MapaSupressaoEco::novo(Duration::from_secs(10));
        let fin = finalizar_arquivo_staging_com_modo_e_supressao(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b-m1",
            &v_arq.arquivo_uuid,
            &dev.device_id,
            true,
            Some(&sup),
        )
        .unwrap();

        assert_eq!(fin.caminho_final_rel, "itens/p/Nota.md");
        assert!(
            !fin.conflito_salvo,
            "realocar perdedor em colisão de caixa não deve gerar falso conflito em .atelier-versoes/"
        );

        // 3. Ambos os arquivos existem intactos no disco sem sobrescrever o perdedor!
        assert_eq!(
            fs::read(pasta_workspace.join("itens/p/Nota.md")).unwrap(),
            v_dados
        );
        assert_eq!(
            fs::read(pasta_workspace.join("itens/p/nota.bbbbbbbb.md")).unwrap(),
            p_dados
        );
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        assert!(
            !pasta_workspace.join("itens/p/nota.md").exists(),
            "caminho antigo do perdedor deve ter sido movido para nota.bbbbbbbb.md"
        );

        // 4. SQLite atualizado corretamente: perdedor aponta para `nota.bbbbbbbb.md`, vencedor fica limpo
        let reg_p = arquivos::buscar_por_uuid(&conn, &p_arq.arquivo_uuid)
            .unwrap()
            .unwrap();
        assert_eq!(
            reg_p.caminho_local_efetivo.as_deref(),
            Some("itens/p/nota.bbbbbbbb.md")
        );
        let reg_v = arquivos::buscar_por_uuid(&conn, &v_arq.arquivo_uuid)
            .unwrap()
            .unwrap();
        assert_eq!(reg_v.estado_local, "local");
        assert!(reg_v.caminho_local_efetivo.is_none());

        // 5. MapaSupressaoEco registrou remoção do antigo caminho e escrita do novo do perdedor
        assert!(sup.deve_suprimir("b-m1", "itens/p/nota.md", None));
        assert!(sup.deve_suprimir("b-m1", "itens/p/nota.bbbbbbbb.md", Some(&p_arq.sha256_total)));
    }

    #[test]
    fn fila_carga_cancelar_workspace_remove_apenas_alvo() {
        let tmp = PastaTemp::nova("fila-cancelar-bancada");
        let mut fila = FilaCarga::nova();
        let a1 = sync_arq_de_bytes("uuid-a1", "itens/p/a1.md", b"conteudo a1", false);
        let b1 = sync_arq_de_bytes("uuid-b1", "itens/p/b1.md", b"conteudo b1", false);

        assert!(fila.enfileirar_p2(&tmp.0, "banc-A", "A", &a1).unwrap());
        assert!(fila.enfileirar_p2(&tmp.0, "banc-B", "B", &b1).unwrap());
        let par = [7u8; 32];
        let mut aut = HashSet::new();
        aut.insert("banc-A".to_string());
        aut.insert("banc-B".to_string());
        let _ = fila.proximo_chunk_a_pedir(par, &aut).unwrap();
        fila.registrar_upload("banc-A", "A", "uuid-a1", "itens/p/a1.md", 11, 11);
        fila.registrar_upload("banc-B", "B", "uuid-b1", "itens/p/b1.md", 11, 11);

        let removidas = fila.cancelar_workspace("banc-A");
        assert_eq!(removidas, 1);
        assert!(!fila.contem("banc-A", "uuid-a1"));
        assert!(fila.contem("banc-B", "uuid-b1"));
        let snap = fila.snapshot_ui();
        assert!(snap.transferencias_ativas.iter().all(|t| t.workspace_id != "banc-A"));
    }
}
