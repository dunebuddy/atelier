//! Protocolo cifrado de transferência de chunks sobre `canal_carga` mTLS (v0.5.0, §§3.4 e 7.1–7.3).
//!
//! - Chunks de 512 KiB (`TAMANHO_CHUNK_CARGA`) cifrados em `XChaCha20-Poly1305` com `key_id`,
//!   `objeto_tag` deduplicável sob `K_dedup = HKDF-SHA256(K_bancada, "atelier-dedup-v1")` e
//!   `AadObjeto` sem `dono_id` (`bancada:<id>`, `chunk_arquivo`, `<arquivo_uuid>:<indice>`).
//! - Compressão inteligente por extensão (`Deflate` para texto/código/JSON; `Nenhuma` para
//!   formatos já compactados) com proteção anti-zip-bomb estrita (`<= 512 KiB`).
//! - Leitura segura em disco no servidor validando caminho cross-OS, manifesto ativo,
//!   ausência de symlinks e confinamento à bancada (`explorador::dentro` + `caminho_longo_disco`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::sync::arquivos::{
    self, RegrasIgnore, TAMANHO_CHUNK_PADRAO, caminho_longo_disco, caminho_no_escopo_manifesto,
    eh_excluido_embutido, resolver_caminho_seguro_no_workspace, validar_caminho_relativo_arquivo,
};

use super::{VERSAO_FORMATO, VERSAO_FORMATO_PADDED};
use super::cripto::{
    self, ChaveSimetrica, calcular_objeto_tag, cifrar_objeto, comparar_tempo_constante,
    decifrar_objeto, derivar_chave_dedup, desserializar_cabecalho,
};
use super::tipos::{
    AadObjeto, CabecalhoObjeto, Compressao, ErroRede, ResRede, serde_bytes_b64,
};
use super::transporte::{decodificar_hex, hex_minusculo};

/// Tamanho padrão de chunk no canal de carga (512 KiB).
pub const TAMANHO_CHUNK_CARGA: usize = TAMANHO_CHUNK_PADRAO;

/// Limite rígido anti-zip-bomb de bytes descomprimidos por chunk (512 KiB).
pub const LIMITE_DESCOMPRESSAO_CHUNK: usize = 512 * 1024;

/// Quadros JSON trafegados sobre `canal_carga` mTLS (P0 e P2).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum MensagemCarga {
    ChunkPedido {
        pedido_id: u64,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        arquivo_uuid: String,
        caminho_relativo: String,
        sha256_total: String,
        indice_chunk: u32,
        chave_versao: u32,
    },
    ChunkResposta {
        pedido_id: u64,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        arquivo_uuid: String,
        sha256_total: String,
        indice_chunk: u32,
        total_chunks: u32,
        tamanho_original: u32,
        hash_chunk_blake3: [u8; 32],
        #[serde(with = "serde_bytes_b64")]
        dados_cifrados: Vec<u8>,
        #[serde(default)]
        erro: Option<String>,
    },
}

/// Escolhe a compressão do chunk pela extensão do caminho:
/// retorna `Compressao::Nenhuma` para formatos já compactados (arquivos, mídia, Office, PDF)
/// e `Compressao::Deflate` para o restante (§3.4).
pub fn compressao_para_caminho(caminho: &str) -> Compressao {
    let nome = caminho.rsplit(['/', '\\']).next().unwrap_or(caminho);
    let ext = match nome.rsplit_once('.') {
        Some((_, e)) if !e.is_empty() => e.to_ascii_lowercase(),
        _ => return Compressao::Deflate,
    };
    match ext.as_str() {
        "zip" | "gz" | "7z" | "rar" | "xz" | "zst" | "bz2" | "jpg" | "jpeg" | "png" | "webp"
        | "avif" | "gif" | "mp4" | "mov" | "webm" | "mkv" | "mp3" | "m4a" | "ogg" | "flac"
        | "aac" | "opus" | "pdf" | "docx" | "xlsx" | "pptx" => Compressao::Nenhuma,
        _ => Compressao::Deflate,
    }
}

fn validar_campo_nao_vazio(valor: &str, nome: &str) -> ResRede<()> {
    if valor.trim().is_empty() {
        return Err(ErroRede::FormatoInvalido(format!(
            "campo '{nome}' não pode ser vazio"
        )));
    }
    if valor.as_bytes().contains(&0) {
        return Err(ErroRede::FormatoInvalido(format!(
            "campo '{nome}' não pode conter byte nulo"
        )));
    }
    Ok(())
}

/// Sela um chunk de arquivo com `XChaCha20-Poly1305`, derivação `K_dedup`, `objeto_tag` opaco
/// e `AadObjeto` sem `dono_id`, retornando `(dados_cifrados, hash_chunk_blake3)`.
#[allow(clippy::too_many_arguments)]
pub fn selar_chunk_carga(
    workspace_id: &str,
    arquivo_uuid: &str,
    caminho_relativo: &str,
    indice_chunk: u32,
    chunk_plaintext: &[u8],
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
) -> ResRede<(Vec<u8>, [u8; 32])> {
    validar_campo_nao_vazio(workspace_id, "bancada_id")?;
    validar_campo_nao_vazio(arquivo_uuid, "arquivo_uuid")?;
    if chunk_plaintext.len() > TAMANHO_CHUNK_CARGA {
        return Err(ErroRede::FormatoInvalido(format!(
            "chunk excede o tamanho máximo permitido ({} > {TAMANHO_CHUNK_CARGA} bytes)",
            chunk_plaintext.len()
        )));
    }

    let hash_chunk_blake3 = *blake3::hash(chunk_plaintext).as_bytes();
    let hash_hex = hex_minusculo(&hash_chunk_blake3);
    let k_dedup = derivar_chave_dedup(k_workspace.as_bytes());
    let objeto_tag = calcular_objeto_tag(&k_dedup, "chunk_arquivo", &hash_hex);

    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO,
        chave_versao,
        key_id: k_workspace.key_id(),
        compressao: compressao_para_caminho(caminho_relativo),
        sinal_atencao: false,
        objeto_tag,
    };
    let aad = AadObjeto {
        escopo_id: crate::contratos_v1::escopo_workspace(&workspace_id),
        chave_versao,
        tipo_objeto: "chunk_arquivo".to_string(),
        id_objeto: format!("{arquivo_uuid}:{indice_chunk}"),
    };

    let dados_cifrados = cifrar_objeto(k_workspace.as_bytes(), &cabecalho, &aad, chunk_plaintext)?;
    Ok((dados_cifrados, hash_chunk_blake3))
}

/// Deriva o `chunk_hash` deduplicável por bancada para armazenamento/consulta no Librarian:
/// `BLAKE3_keyed(K_dedup_vN, "chunk_arquivo\0" || blake3_hex_minusculo)`.
///
/// Derivável tanto na origem quanto no destino apenas com `(K_bancada_vN, chunk_info.blake3)`,
/// sem expor o hash do plaintext nem permitir deduplicação cruzada entre donos.
pub fn derivar_chunk_hash_librarian(k_workspace: &[u8; 32], blake3_plaintext_hex: &str) -> [u8; 32] {
    let k_dedup = derivar_chave_dedup(k_workspace);
    calcular_objeto_tag(
        &k_dedup,
        "chunk_arquivo",
        &blake3_plaintext_hex.trim().to_ascii_lowercase(),
    )
}

/// Sela um chunk de arquivo com padding AEAD determinístico em faixas (`VERSAO_FORMATO_PADDED`, M1)
/// para armazenamento Zero-Knowledge deduplicado no Librarian.
///
/// Retorna `(chunk_hash, blob_padded_cifrado)`.
pub fn selar_chunk_librarian(
    workspace_id: &str,
    caminho_relativo: &str,
    chunk_plaintext: &[u8],
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
) -> ResRede<([u8; 32], Vec<u8>)> {
    validar_campo_nao_vazio(workspace_id, "bancada_id")?;
    if chunk_plaintext.len() > TAMANHO_CHUNK_CARGA {
        return Err(ErroRede::FormatoInvalido(format!(
            "chunk excede o tamanho máximo permitido ({} > {TAMANHO_CHUNK_CARGA} bytes)",
            chunk_plaintext.len()
        )));
    }
    let hash_plain = *blake3::hash(chunk_plaintext).as_bytes();
    let hash_hex = hex_minusculo(&hash_plain);
    let chunk_hash = derivar_chunk_hash_librarian(k_workspace.as_bytes(), &hash_hex);

    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO_PADDED,
        chave_versao,
        key_id: k_workspace.key_id(),
        compressao: compressao_para_caminho(caminho_relativo),
        sinal_atencao: false,
        objeto_tag: chunk_hash,
    };
    let aad = AadObjeto {
        escopo_id: crate::contratos_v1::escopo_workspace(&workspace_id),
        chave_versao,
        tipo_objeto: "chunk_librarian".to_string(),
        id_objeto: hex_minusculo(&chunk_hash),
    };
    let blob = cifrar_objeto(k_workspace.as_bytes(), &cabecalho, &aad, chunk_plaintext)?;
    Ok((chunk_hash, blob))
}

/// Decifra e valida um chunk baixado do Librarian (`VERSAO_FORMATO_PADDED` ou retrocompatível v1),
/// conferindo `tamanho_esperado`, `blake3_esperado_hex` do manifesto e `objeto_tag`.
pub fn abrir_chunk_librarian<'a, F>(
    workspace_id: &str,
    chunk_hash: &[u8; 32],
    tamanho_esperado: u32,
    blake3_esperado_hex: &str,
    blob: &[u8],
    obter_chave_versao: F,
) -> ResRede<Vec<u8>>
where
    F: Fn(u32) -> Option<&'a ChaveSimetrica>,
{
    validar_campo_nao_vazio(workspace_id, "bancada_id")?;
    if (tamanho_esperado as usize) > LIMITE_DESCOMPRESSAO_CHUNK {
        return Err(ErroRede::FormatoInvalido(format!(
            "tamanho_esperado do chunk ({tamanho_esperado}) excede o limite ({LIMITE_DESCOMPRESSAO_CHUNK} bytes)"
        )));
    }
    let esperado_bytes = decodificar_hex(blake3_esperado_hex.trim()).map_err(|e| {
        ErroRede::FormatoInvalido(format!("hash BLAKE3 do manifesto inválido: {e}"))
    })?;
    if esperado_bytes.len() != 32 {
        return Err(ErroRede::FormatoInvalido(
            "hash BLAKE3 do manifesto deve ter 32 bytes".into(),
        ));
    }
    let cab = desserializar_cabecalho(blob)?;
    let k_workspace = obter_chave_versao(cab.chave_versao).ok_or_else(|| {
        ErroRede::Cripto(format!(
            "chave de bancada '{workspace_id}' versão {} indisponível para abrir chunk do Librarian",
            cab.chave_versao
        ))
    })?;
    let aad = AadObjeto {
        escopo_id: crate::contratos_v1::escopo_workspace(&workspace_id),
        chave_versao: cab.chave_versao,
        tipo_objeto: "chunk_librarian".to_string(),
        id_objeto: hex_minusculo(chunk_hash),
    };
    let (cab_dec, dados) = decifrar_objeto(
        k_workspace.as_bytes(),
        &aad,
        blob,
        LIMITE_DESCOMPRESSAO_CHUNK,
    )?;
    if dados.len() != tamanho_esperado as usize {
        return Err(ErroRede::FormatoInvalido(format!(
            "tamanho decifrado do chunk ({}) diverge de tamanho_esperado ({tamanho_esperado})",
            dados.len()
        )));
    }
    let hash_calculado = *blake3::hash(&dados).as_bytes();
    if !comparar_tempo_constante(&hash_calculado, &esperado_bytes) {
        return Err(ErroRede::Cripto(
            "hash BLAKE3 do chunk do Librarian diverge do esperado no manifesto".into(),
        ));
    }
    let tag_esperada =
        derivar_chunk_hash_librarian(k_workspace.as_bytes(), &hex_minusculo(&hash_calculado));
    if !comparar_tempo_constante(&cab_dec.objeto_tag, &tag_esperada)
        || !comparar_tempo_constante(chunk_hash, &tag_esperada)
    {
        return Err(ErroRede::Cripto(
            "objeto_tag/chunk_hash do chunk do Librarian não confere com K_dedup".into(),
        ));
    }
    Ok(dados)
}

/// Decifra e valida um chunk recebido em `MensagemCarga::ChunkResposta`:
///
/// 1. Rejeita imediatamente se `tamanho_original > LIMITE_DESCOMPRESSAO_CHUNK`;
/// 2. Valida que `hash_chunk_blake3` coincide com `blake3_esperado_manifesto_hex`;
/// 3. Decifra com `cripto::decifrar_objeto(..., LIMITE_DESCOMPRESSAO_CHUNK)` (anti-zip-bomb `<= 512 KiB`);
/// 4. Valida `dados.len() == tamanho_original as usize`;
/// 5. Recalcula `BLAKE3(dados)` e valida contra `hash_chunk_blake3`, o manifesto e `objeto_tag`.
#[allow(clippy::too_many_arguments)]
pub fn abrir_e_validar_chunk_carga<'a, F>(
    workspace_id: &str,
    arquivo_uuid: &str,
    indice_chunk: u32,
    tamanho_original: u32,
    hash_chunk_blake3: &[u8; 32],
    dados_cifrados: &[u8],
    obter_chave_versao: F,
    blake3_esperado_manifesto_hex: &str,
) -> ResRede<Vec<u8>>
where
    F: Fn(u32) -> Option<&'a ChaveSimetrica>,
{
    validar_campo_nao_vazio(workspace_id, "bancada_id")?;
    validar_campo_nao_vazio(arquivo_uuid, "arquivo_uuid")?;
    if (tamanho_original as usize) > LIMITE_DESCOMPRESSAO_CHUNK {
        return Err(ErroRede::FormatoInvalido(format!(
            "tamanho_original do chunk ({tamanho_original}) excede o limite ({LIMITE_DESCOMPRESSAO_CHUNK} bytes)"
        )));
    }

    let esperado_bytes = decodificar_hex(blake3_esperado_manifesto_hex.trim()).map_err(|e| {
        ErroRede::FormatoInvalido(format!("hash BLAKE3 do manifesto inválido: {e}"))
    })?;
    if esperado_bytes.len() != 32 {
        return Err(ErroRede::FormatoInvalido(format!(
            "hash BLAKE3 do manifesto deve ter 32 bytes, veio com {}",
            esperado_bytes.len()
        )));
    }
    if !comparar_tempo_constante(hash_chunk_blake3, &esperado_bytes) {
        return Err(ErroRede::Cripto(
            "hash_chunk_blake3 anunciado diverge do manifesto sync_arquivos".into(),
        ));
    }

    let cabecalho = desserializar_cabecalho(dados_cifrados)?;
    let k_workspace = obter_chave_versao(cabecalho.chave_versao).ok_or_else(|| {
        ErroRede::Cripto(format!(
            "chave de bancada '{workspace_id}' versão {} indisponível para decifrar chunk",
            cabecalho.chave_versao
        ))
    })?;

    let aad = AadObjeto {
        escopo_id: crate::contratos_v1::escopo_workspace(&workspace_id),
        chave_versao: cabecalho.chave_versao,
        tipo_objeto: "chunk_arquivo".to_string(),
        id_objeto: format!("{arquivo_uuid}:{indice_chunk}"),
    };

    let (cab_dec, dados) = decifrar_objeto(
        k_workspace.as_bytes(),
        &aad,
        dados_cifrados,
        LIMITE_DESCOMPRESSAO_CHUNK,
    )?;

    if dados.len() != tamanho_original as usize {
        return Err(ErroRede::FormatoInvalido(format!(
            "tamanho decifrado do chunk ({}) diverge de tamanho_original ({tamanho_original})",
            dados.len()
        )));
    }

    let hash_calculado = *blake3::hash(&dados).as_bytes();
    if !comparar_tempo_constante(&hash_calculado, hash_chunk_blake3)
        || !comparar_tempo_constante(&hash_calculado, &esperado_bytes)
    {
        return Err(ErroRede::Cripto(
            "hash BLAKE3 do chunk decifrado diverge do esperado no manifesto".into(),
        ));
    }

    let k_dedup = derivar_chave_dedup(k_workspace.as_bytes());
    let tag_esperada =
        calcular_objeto_tag(&k_dedup, "chunk_arquivo", &hex_minusculo(&hash_calculado));
    if !comparar_tempo_constante(&cab_dec.objeto_tag, &tag_esperada) {
        return Err(ErroRede::Cripto(
            "objeto_tag do chunk diverge de K_dedup/hash BLAKE3".into(),
        ));
    }

    Ok(dados)
}

fn resposta_erro_chunk(
    pedido_id: u64,
    workspace_id: &str,
    arquivo_uuid: &str,
    sha256_total: &str,
    indice_chunk: u32,
    total_chunks: u32,
    erro: impl Into<String>,
) -> MensagemCarga {
    MensagemCarga::ChunkResposta {
        pedido_id,
        workspace_id: workspace_id.to_string(),
        arquivo_uuid: arquivo_uuid.to_string(),
        sha256_total: sha256_total.to_string(),
        indice_chunk,
        total_chunks,
        tamanho_original: 0,
        hash_chunk_blake3: [0u8; 32],
        dados_cifrados: Vec::new(),
        erro: Some(erro.into()),
    }
}

/// Lê e sela um chunk local em disco para atender um `MensagemCarga::ChunkPedido`.
///
/// Validações executadas:
/// - `caminho_relativo` cross-OS, dentro do escopo do manifesto e fora das exclusões embutidas;
/// - `arquivo_uuid` ativo em `sync_arquivos` com o mesmo `sha256_total` (senão responde
///   `erro: Some("manifesto_desatualizado")`);
/// - arquivo regular, sem symlink em nenhum segmento dentro da bancada e estritamente confinado
///   a `pasta_bancada` (`explorador::dentro` + `caminho_longo_disco`);
/// - leitura do slice `[indice * 512 KiB ..]` via `seek` + `take(512 KiB)` e conferência de
///   tamanho e hash `BLAKE3` contra `chunks_json`.
pub fn ler_chunk_local_para_envio(
    pasta_workspace: &Path,
    conn: &Connection,
    pedido: &MensagemCarga,
    chave_workspace: &ChaveSimetrica,
) -> ResRede<MensagemCarga> {
    let MensagemCarga::ChunkPedido {
        pedido_id,
        workspace_id,
        arquivo_uuid,
        caminho_relativo,
        sha256_total,
        indice_chunk,
        chave_versao,
    } = pedido
    else {
        return Err(ErroRede::FormatoInvalido(
            "esperado MensagemCarga::ChunkPedido em ler_chunk_local_para_envio".into(),
        ));
    };

    if validar_caminho_relativo_arquivo(caminho_relativo).is_err()
        || !caminho_no_escopo_manifesto(caminho_relativo)
        || eh_excluido_embutido(caminho_relativo)
    {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            0,
            "caminho_invalido",
        ));
    }

    // M8: `.atelierignore` vale retroativamente — recusa servir chunks de arquivos agora ignorados.
    let regras_ignore = RegrasIgnore::carregar(pasta_workspace);
    if regras_ignore.ignora(caminho_relativo, false) {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            0,
            "arquivo_ignorado",
        ));
    }

    let Some(arq) = arquivos::buscar_por_uuid(conn, arquivo_uuid)? else {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            0,
            "manifesto_desatualizado",
        ));
    };

    if arq.apagado_em.is_some()
        || !arq.sha256_total.eq_ignore_ascii_case(sha256_total)
        || arq.caminho_relativo != *caminho_relativo
    {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            arq.chunks.len() as u32,
            "manifesto_desatualizado",
        ));
    }

    let total_chunks = arq.chunks.len() as u32;
    let Some(chunk_info) = arq.chunks.get(*indice_chunk as usize) else {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            total_chunks,
            "indice_chunk_invalido",
        ));
    };

    if arq.estado_local != "local" {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            total_chunks,
            "arquivo_nao_local",
        ));
    }

    // M1 + A3 + M8: lê pelo caminho efetivo em disco (`caminho_local_efetivo` quando houve colisão de
    // caixa), validando `.atelierignore` retroativamente e todos os segmentos contra symlinks!
    let caminho_disco_rel = arq.caminho_disco_rel();
    if regras_ignore.ignora(caminho_disco_rel, false) {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            total_chunks,
            "arquivo_ignorado",
        ));
    }
    let Ok(caminho_seguro) = resolver_caminho_seguro_no_workspace(pasta_workspace, caminho_disco_rel)
    else {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            total_chunks,
            "caminho_invalido",
        ));
    };
    let caminho_longo = caminho_longo_disco(&caminho_seguro);

    let meta = match std::fs::symlink_metadata(&caminho_longo) {
        Ok(m) => m,
        Err(_) => {
            return Ok(resposta_erro_chunk(
                *pedido_id,
                workspace_id,
                arquivo_uuid,
                sha256_total,
                *indice_chunk,
                total_chunks,
                "arquivo_nao_local",
            ));
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            total_chunks,
            "caminho_invalido",
        ));
    }

    let offset = (*indice_chunk as u64)
        .checked_mul(TAMANHO_CHUNK_CARGA as u64)
        .ok_or_else(|| ErroRede::FormatoInvalido("overflow de offset do chunk".into()))?;
    let mut arq_file = File::open(&caminho_longo)
        .map_err(|e| ErroRede::Io(format!("falha ao abrir arquivo local para chunk: {e}")))?;
    arq_file
        .seek(SeekFrom::Start(offset))
        .map_err(|e| ErroRede::Io(format!("falha ao posicionar leitura do chunk: {e}")))?;

    let mut buf = Vec::with_capacity((chunk_info.tamanho as usize).min(TAMANHO_CHUNK_CARGA));
    arq_file
        .take(TAMANHO_CHUNK_CARGA as u64)
        .read_to_end(&mut buf)
        .map_err(|e| ErroRede::Io(format!("falha ao ler bytes do chunk: {e}")))?;

    if buf.len() != chunk_info.tamanho as usize {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            total_chunks,
            "manifesto_desatualizado",
        ));
    }

    let hash_lido = blake3::hash(&buf).to_hex().to_string();
    if !hash_lido.eq_ignore_ascii_case(&chunk_info.blake3) {
        return Ok(resposta_erro_chunk(
            *pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            *indice_chunk,
            total_chunks,
            "manifesto_desatualizado",
        ));
    }

    let (dados_cifrados, hash_chunk_blake3) = selar_chunk_carga(
        workspace_id,
        arquivo_uuid,
        &arq.caminho_relativo,
        *indice_chunk,
        &buf,
        chave_workspace,
        *chave_versao,
    )?;

    Ok(MensagemCarga::ChunkResposta {
        pedido_id: *pedido_id,
        workspace_id: workspace_id.clone(),
        arquivo_uuid: arquivo_uuid.clone(),
        sha256_total: arq.sha256_total,
        indice_chunk: *indice_chunk,
        total_chunks,
        tamanho_original: buf.len() as u32,
        hash_chunk_blake3,
        dados_cifrados,
        erro: None,
    })
}

/// Garante o acesso à constante de limite (evita import não usado se `cripto` mudar).
#[allow(dead_code)]
fn _verificar_cripto_ref() {
    let _ = cripto::TAMANHO_CABECALHO;
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::db::abrir_em_memoria_com_device;
    use crate::sync::DeviceLocal;
    use std::path::PathBuf;
    use uuid::Uuid;

    struct PastaTemp(PathBuf);
    impl PastaTemp {
        fn nova(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "atelier-pcarga-{prefixo}-{}-{}",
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
    fn compressao_inteligente_por_extensao() {
        for ja_compactado in [
            "itens/p/a.zip",
            "itens/p/a.GZ",
            "itens/p/a.7z",
            "itens/p/a.rar",
            "itens/p/a.xz",
            "itens/p/a.zst",
            "itens/p/a.bz2",
            "itens/p/foto.JPG",
            "itens/p/foto.jpeg",
            "itens/p/foto.png",
            "itens/p/foto.webp",
            "itens/p/foto.avif",
            "itens/p/foto.gif",
            "itens/p/vid.mp4",
            "itens/p/vid.mov",
            "itens/p/vid.webm",
            "itens/p/vid.mkv",
            "itens/p/som.mp3",
            "itens/p/som.m4a",
            "itens/p/som.ogg",
            "itens/p/som.flac",
            "itens/p/som.aac",
            "itens/p/som.opus",
            "itens/p/doc.pdf",
            "itens/p/doc.docx",
            "itens/p/plan.xlsx",
            "itens/p/ap.pptx",
        ] {
            assert_eq!(
                compressao_para_caminho(ja_compactado),
                Compressao::Nenhuma,
                "deveria pular compressão para {ja_compactado}"
            );
        }

        for compressivel in [
            "itens/p/notas.md",
            "itens/p/codigo.rs",
            "itens/p/dados.json",
            "itens/p/sem_extensao",
            "itens/p/tabela.csv",
            "itens/p/vetor.svg",
            "itens/p/script.sh",
        ] {
            assert_eq!(
                compressao_para_caminho(compressivel),
                Compressao::Deflate,
                "deveria usar Deflate para {compressivel}"
            );
        }
    }

    #[test]
    fn round_trip_selar_e_abrir_chunk_e_rejeicoes() {
        let k = ChaveSimetrica::de_bytes([0x33; 32]);
        let dados_texto = b"linha de texto repetida para testar deflate\n".repeat(400);
        let b3_hex = blake3::hash(&dados_texto).to_hex().to_string();

        let (cifrado, b3) = selar_chunk_carga(
            "banc-1",
            "arq-1",
            "itens/p/notas.md",
            0,
            &dados_texto,
            &k,
            2,
        )
        .unwrap();

        let cab = desserializar_cabecalho(&cifrado).unwrap();
        assert_eq!(cab.compressao, Compressao::Deflate);
        assert_eq!(cab.chave_versao, 2);
        assert!(cifrado.len() < dados_texto.len());

        let aberto = abrir_e_validar_chunk_carga(
            "banc-1",
            "arq-1",
            0,
            dados_texto.len() as u32,
            &b3,
            &cifrado,
            |v| (v == 2).then_some(&k),
            &b3_hex,
        )
        .unwrap();
        assert_eq!(aberto, dados_texto);

        // Índice trocado falha no AAD
        assert!(
            abrir_e_validar_chunk_carga(
                "banc-1",
                "arq-1",
                1,
                dados_texto.len() as u32,
                &b3,
                &cifrado,
                |v| (v == 2).then_some(&k),
                &b3_hex,
            )
            .is_err()
        );

        // Hash esperado no manifesto diferente é rejeitado
        let hash_outro = blake3::hash(b"outro").to_hex().to_string();
        assert!(
            abrir_e_validar_chunk_carga(
                "banc-1",
                "arq-1",
                0,
                dados_texto.len() as u32,
                &b3,
                &cifrado,
                |v| (v == 2).then_some(&k),
                &hash_outro,
            )
            .is_err()
        );

        // Arquivo PNG não comprime (Compressao::Nenhuma)
        let (cif_png, b3_png) = selar_chunk_carga(
            "banc-1",
            "arq-2",
            "itens/p/img.png",
            0,
            b"\x89PNG\r\n\x1a\n1234",
            &k,
            2,
        )
        .unwrap();
        assert_eq!(
            desserializar_cabecalho(&cif_png).unwrap().compressao,
            Compressao::Nenhuma
        );
        let dec_png = abrir_e_validar_chunk_carga(
            "banc-1",
            "arq-2",
            0,
            12,
            &b3_png,
            &cif_png,
            |v| (v == 2).then_some(&k),
            &blake3::hash(b"\x89PNG\r\n\x1a\n1234").to_hex(),
        )
        .unwrap();
        assert_eq!(dec_png, b"\x89PNG\r\n\x1a\n1234");
    }

    #[test]
    fn anti_zip_bomb_rejeita_chunk_que_expande_acima_de_512_kib() {
        let k = ChaveSimetrica::de_bytes([0x55; 32]);
        // Simula atacante forjando um chunk Deflate que descomprime para 600 KiB (> 512 KiB)
        let bomba = vec![b'Z'; LIMITE_DESCOMPRESSAO_CHUNK + 88 * 1024];
        let hash_bomba = *blake3::hash(&bomba).as_bytes();
        let hash_bomba_hex = hex_minusculo(&hash_bomba);
        let k_dedup = derivar_chave_dedup(k.as_bytes());
        let cab = CabecalhoObjeto {
            versao_formato: VERSAO_FORMATO,
            chave_versao: 1,
            key_id: k.key_id(),
            compressao: Compressao::Deflate,
            sinal_atencao: false,
            objeto_tag: calcular_objeto_tag(&k_dedup, "chunk_arquivo", &hash_bomba_hex),
        };
        let aad = AadObjeto {
            escopo_id: "bancada:banc-bomb".into(),
            chave_versao: 1,
            tipo_objeto: "chunk_arquivo".into(),
            id_objeto: "arq-bomb:0".into(),
        };
        let blob_bomba = cifrar_objeto(k.as_bytes(), &cab, &aad, &bomba).unwrap();
        assert!(blob_bomba.len() < 4096, "bomba deflate deve ser minúscula cifrada");

        // Mesmo mentindo `tamanho_original = 512 KiB`, `decifrar_objeto` bloqueia a descompressão!
        let err = abrir_e_validar_chunk_carga(
            "banc-bomb",
            "arq-bomb",
            0,
            LIMITE_DESCOMPRESSAO_CHUNK as u32,
            &hash_bomba,
            &blob_bomba,
            |v| (v == 1).then_some(&k),
            &hash_bomba_hex,
        )
        .unwrap_err();
        assert!(
            matches!(err, ErroRede::FormatoInvalido(_)),
            "esperado FormatoInvalido (anti-zip-bomb), veio: {err:?}"
        );
    }

    #[test]
    fn ler_chunk_local_para_envio_multichunk_desatualizado_e_symlink() {
        let dir = PastaTemp::nova("leitura");
        let dev = DeviceLocal::para_teste("dev-srv-1", "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();
        let k = ChaveSimetrica::de_bytes([0x77; 32]);

        let rel = "itens/proj/grande.txt";
        let full = dir.0.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        let mut dados = vec![b'A'; TAMANHO_CHUNK_CARGA];
        dados.extend_from_slice(&vec![b'B'; 4321]);
        std::fs::write(&full, &dados).unwrap();

        let arq = arquivos::registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        assert_eq!(arq.chunks.len(), 2);

        // Chunk 1 (segundo bloco)
        let pedido = MensagemCarga::ChunkPedido {
            pedido_id: 42,
            workspace_id: "banc-1".into(),
            arquivo_uuid: arq.arquivo_uuid.clone(),
            caminho_relativo: rel.into(),
            sha256_total: arq.sha256_total.clone(),
            indice_chunk: 1,
            chave_versao: 1,
        };
        let resp = ler_chunk_local_para_envio(&dir.0, &conn, &pedido, &k).unwrap();
        let MensagemCarga::ChunkResposta {
            pedido_id,
            total_chunks,
            tamanho_original,
            hash_chunk_blake3,
            dados_cifrados,
            erro,
            ..
        } = resp
        else {
            panic!("esperado ChunkResposta");
        };
        assert_eq!(pedido_id, 42);
        assert_eq!(total_chunks, 2);
        assert_eq!(tamanho_original, 4321);
        assert!(erro.is_none());

        let dec = abrir_e_validar_chunk_carga(
            "banc-1",
            &arq.arquivo_uuid,
            1,
            tamanho_original,
            &hash_chunk_blake3,
            &dados_cifrados,
            |v| (v == 1).then_some(&k),
            &arq.chunks[1].blake3,
        )
        .unwrap();
        assert_eq!(dec, vec![b'B'; 4321]);

        // SHA-256 diferente → manifesto_desatualizado
        let pedido_velho = MensagemCarga::ChunkPedido {
            pedido_id: 43,
            workspace_id: "banc-1".into(),
            arquivo_uuid: arq.arquivo_uuid.clone(),
            caminho_relativo: rel.into(),
            sha256_total: "0".repeat(64),
            indice_chunk: 0,
            chave_versao: 1,
        };
        let resp_velho = ler_chunk_local_para_envio(&dir.0, &conn, &pedido_velho, &k).unwrap();
        match resp_velho {
            MensagemCarga::ChunkResposta { erro, .. } => {
                assert_eq!(erro.as_deref(), Some("manifesto_desatualizado"));
            }
            _ => panic!("esperado ChunkResposta"),
        }

        // Caminho com traversal → caminho_invalido
        let pedido_trav = MensagemCarga::ChunkPedido {
            pedido_id: 44,
            workspace_id: "banc-1".into(),
            arquivo_uuid: arq.arquivo_uuid.clone(),
            caminho_relativo: "itens/../etc/passwd".into(),
            sha256_total: arq.sha256_total.clone(),
            indice_chunk: 0,
            chave_versao: 1,
        };
        let resp_trav = ler_chunk_local_para_envio(&dir.0, &conn, &pedido_trav, &k).unwrap();
        match resp_trav {
            MensagemCarga::ChunkResposta { erro, .. } => {
                assert_eq!(erro.as_deref(), Some("caminho_invalido"));
            }
            _ => panic!("esperado ChunkResposta"),
        }

        // Symlink substituindo o arquivo em disco → caminho_invalido
        #[cfg(unix)]
        {
            let fora = dir.0.join("fora.txt");
            std::fs::write(&fora, &dados).unwrap();
            std::fs::remove_file(&full).unwrap();
            std::os::unix::fs::symlink(&fora, &full).unwrap();
            let resp_sym = ler_chunk_local_para_envio(&dir.0, &conn, &pedido, &k).unwrap();
            match resp_sym {
                MensagemCarga::ChunkResposta { erro, .. } => {
                    assert_eq!(erro.as_deref(), Some("caminho_invalido"));
                }
                _ => panic!("esperado ChunkResposta"),
            }
        }
    }

    #[test]
    fn ler_chunk_local_recusa_arquivo_ignorado_retroativamente_m8() {
        let dir = PastaTemp::nova("ignore-m8");
        let dev = DeviceLocal::para_teste("dev-srv-m8", "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();
        let k = ChaveSimetrica::de_bytes([0x88; 32]);

        let rel = "itens/proj/segredo.env";
        let full = dir.0.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, b"SEGREDO=123").unwrap();

        let arq = arquivos::registrar_arquivo_local(&conn, &dir.0, rel).unwrap();
        let pedido = MensagemCarga::ChunkPedido {
            pedido_id: 99,
            workspace_id: "banc-m8".into(),
            arquivo_uuid: arq.arquivo_uuid.clone(),
            caminho_relativo: rel.into(),
            sha256_total: arq.sha256_total.clone(),
            indice_chunk: 0,
            chave_versao: 1,
        };

        // Antes do .atelierignore, serve normalmente
        let resp_ok = ler_chunk_local_para_envio(&dir.0, &conn, &pedido, &k).unwrap();
        match resp_ok {
            MensagemCarga::ChunkResposta { erro, .. } => assert!(erro.is_none()),
            _ => panic!("esperado ChunkResposta"),
        }

        // Depois de adicionar `*.env` em `.atelierignore`, recusa retroativamente com `arquivo_ignorado`
        std::fs::write(dir.0.join(".atelierignore"), "*.env\n").unwrap();
        let resp_ign = ler_chunk_local_para_envio(&dir.0, &conn, &pedido, &k).unwrap();
        match resp_ign {
            MensagemCarga::ChunkResposta {
                erro,
                dados_cifrados,
                ..
            } => {
                assert_eq!(erro.as_deref(), Some("arquivo_ignorado"));
                assert!(dados_cifrados.is_empty());
            }
            _ => panic!("esperado ChunkResposta"),
        }
    }
}
