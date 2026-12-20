use atelier_rede_protocolo::rede::transporte::LIMITE_FRAME_PADRAO;
use atelier_rede_protocolo::rede::{MAX_BYTES_ARQUIVO_COMPANION, TAMANHO_CHUNK_COMPANION};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::canal_urgente::CanalUrgente;
use crate::{ErroCompanionFfi, parear};

#[derive(Deserialize)]
pub(crate) struct TransferenciaP0 {
    transferencia_id: String,
    tamanho_bytes: u64,
    tamanho_chunk: u64,
    total_chunks: u64,
    sha256: String,
    expira_em: i64,
}

impl TransferenciaP0 {
    pub(crate) fn interpretar(json: &str) -> Result<Self, ErroCompanionFfi> {
        if json.len() >= LIMITE_FRAME_PADRAO {
            return Err(ErroCompanionFfi::TransferenciaInvalida);
        }
        let t: Self =
            serde_json::from_str(json).map_err(|_| ErroCompanionFfi::TransferenciaInvalida)?;
        if t.tamanho_bytes == 0
            || t.tamanho_bytes > MAX_BYTES_ARQUIVO_COMPANION
            || t.tamanho_chunk != TAMANHO_CHUNK_COMPANION
            || t.total_chunks != t.tamanho_bytes.div_ceil(TAMANHO_CHUNK_COMPANION)
            || t.sha256.len() != 64
            || !t.sha256.bytes().all(|c| c.is_ascii_hexdigit())
            || t.transferencia_id.is_empty()
            || t.transferencia_id.len() > 128
            || t.expira_em <= parear::agora()
        {
            return Err(ErroCompanionFfi::TransferenciaInvalida);
        }
        Ok(t)
    }

    pub(crate) async fn baixar(self, canal: &CanalUrgente) -> Result<Vec<u8>, ErroCompanionFfi> {
        let _vaga = canal
            .transferencia
            .try_lock()
            .map_err(|_| ErroCompanionFfi::TransferenciaEmAndamento)?;
        let mut arquivo = Vec::new();
        for indice in 0..self.total_chunks {
            if self.expira_em <= parear::agora() {
                return Err(ErroCompanionFfi::TransferenciaInvalida);
            }
            let request_uuid = Uuid::new_v4().to_string();
            let pedido = json!({
                "tipo": "conversa_arquivo_chunk_pedido",
                "request_uuid": request_uuid,
                "transferencia_id": self.transferencia_id,
                "indice": indice,
            });
            let json = canal.pedir_chunk(request_uuid, pedido.to_string()).await?;
            let resp: Chunk =
                serde_json::from_str(&json).map_err(|_| ErroCompanionFfi::QuadroInvalido)?;
            if !resp.ok {
                return Err(ErroCompanionFfi::TransferenciaRecusada);
            }
            let tamanho =
                (self.tamanho_bytes - indice * self.tamanho_chunk).min(self.tamanho_chunk) as usize;
            let dados_b64 = resp.dados_b64.ok_or(ErroCompanionFfi::QuadroInvalido)?;
            if resp.transferencia_id != self.transferencia_id
                || resp.indice != indice
                || resp.total_chunks != self.total_chunks
                || dados_b64.len() != tamanho.div_ceil(3) * 4
            {
                return Err(ErroCompanionFfi::QuadroInvalido);
            }
            let dados = STANDARD
                .decode(dados_b64)
                .map_err(|_| ErroCompanionFfi::QuadroInvalido)?;
            if dados.len() != tamanho
                || !resp
                    .sha256_chunk
                    .is_some_and(|hash| conferir_sha(&dados, &hash))
            {
                return Err(ErroCompanionFfi::QuadroInvalido);
            }
            arquivo.extend_from_slice(&dados);
        }
        if !conferir_sha(&arquivo, &self.sha256) {
            return Err(ErroCompanionFfi::QuadroInvalido);
        }
        Ok(arquivo)
    }
}

#[derive(Deserialize)]
struct Chunk {
    ok: bool,
    transferencia_id: String,
    indice: u64,
    total_chunks: u64,
    dados_b64: Option<String>,
    sha256_chunk: Option<String>,
}

fn conferir_sha(dados: &[u8], esperado: &str) -> bool {
    format!("{:x}", Sha256::digest(dados)).eq_ignore_ascii_case(esperado)
}
