//! Mensagens do protocolo de Ingestão & Servir do Librarian (JSON em frames `u32` BE).
//!
//! Tudo que trafega aqui é **ciphertext, cabeçalhos autenticados e envelopes opacos**:
//! o Librarian nunca recebe chave de leitura nem plaintext.

use atelier_core::rede::{
    AtestadoVigencia, CabecaLog, Compressao, EnvelopeChave,
    log_dispositivos::EventoLogDispositivos,
};
use serde::{Deserialize, Serialize};

/// ALPN do restore do zero (autenticado pela raiz da Chave de Recuperação, sem `K_rede`).
pub const ALPN_RESTORE: &[u8] = b"atelier-restore/1";

/// Teto de um frame do protocolo (6 MiB: comporta envelopes padded de até 4 MiB em Base64).
pub const LIMITE_FRAME: usize = 6 * 1024 * 1024;

/// Maior envelope (ciphertext padded de uma op) aceito na ingestão (4 MiB).
pub const MAX_ENVELOPE_OBJETO: usize = 4 * 1024 * 1024;
/// Maior chunk cifrado aceito.
pub const MAX_CHUNK_CIFRADO: usize = 1_048_576;
/// Maior fatia de `aposentado.zip` por mensagem.
pub const MAX_PARTE_APOSENTADO: usize = 1_048_576;
/// Tamanho máximo de um `aposentado.zip` cifrado (8 GiB).
pub const MAX_APOSENTADO: u64 = 8 * 1024 * 1024 * 1024;
/// Itens por página (teto).
pub const MAX_ITENS_PAGINA: u32 = 500;

/// Serialização de `Vec<u8>` como string Base64 (evita arrays JSON gigantes).
pub mod b64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let texto = String::deserialize(d)?;
        STANDARD
            .decode(texto.as_bytes())
            .map_err(|e| serde::de::Error::custom(format!("base64 inválido: {e}")))
    }
}

/// Cabeçalho externo de um objeto ingerido: tudo que o Librarian pode ver sem decifrar.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CabecalhoIngestao {
    /// `catalogo_dono`, `preferencias`, `bancada:<id>` (prefixo de fio v1 congelado: identifica um Workspace), `cofre:<id>` ou `canal:<id>`.
    pub escopo_id: String,
    /// `BLAKE3_keyed(K_escopo, tabela || uuid)` — a chave de compactação opaca.
    pub objeto_tag: [u8; 32],
    pub op_id: String,
    pub seq: i64,
    pub hlc: String,
    pub eh_tombstone: bool,
    pub chave_versao: u32,
    pub key_id: [u8; 8],
    pub compressao: Compressao,
    /// `BLAKE3(envelope_cifrado)` — amarra o cabeçalho ao ciphertext.
    pub hash_envelope: [u8; 32],
    /// Assinatura Ed25519 original da op (`OpCifradaP1.assinatura_ed25519`); os pares a
    /// verificam depois de decifrar — o Librarian só a guarda e devolve.
    #[serde(with = "b64")]
    pub assinatura_ed25519: Vec<u8>,
}

/// Objeto cifrado pronto para ingestão.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ObjetoIngestao {
    pub cabecalho: CabecalhoIngestao,
    /// Autor original da op (pode diferir do remetente em retransmissões A → B → Librarian).
    pub device_pub: [u8; 32],
    /// Dispositivo que está entregando o objeto (precisa ser um `par` ativo no log).
    pub remetente_pub: [u8; 32],
    /// Assinatura do remetente sobre [`ObjetoIngestao::bytes_para_assinar`].
    #[serde(with = "b64")]
    pub assinatura_cabecalho: Vec<u8>,
    #[serde(with = "b64")]
    pub envelope_cifrado: Vec<u8>,
}

impl ObjetoIngestao {
    /// Bytes canônicos assinados pelo remetente (domínio próprio, campos com prefixo de tamanho).
    pub fn bytes_para_assinar(&self) -> Vec<u8> {
        let c = &self.cabecalho;
        let mut buf = Vec::with_capacity(256 + c.escopo_id.len() + c.op_id.len() + c.hlc.len());
        buf.extend_from_slice(b"atelier-librarian-ingestao-v1\0");
        for texto in [&c.escopo_id, &c.op_id, &c.hlc] {
            buf.extend_from_slice(&(texto.len() as u32).to_be_bytes());
            buf.extend_from_slice(texto.as_bytes());
        }
        buf.extend_from_slice(&c.objeto_tag);
        buf.extend_from_slice(&c.seq.to_be_bytes());
        buf.push(u8::from(c.eh_tombstone));
        buf.extend_from_slice(&c.chave_versao.to_be_bytes());
        buf.extend_from_slice(&c.key_id);
        buf.push(match c.compressao {
            Compressao::Nenhuma => 0,
            Compressao::Deflate => 1,
            Compressao::Lz4 => 2,
            Compressao::Zstd => 3,
        });
        buf.extend_from_slice(&c.hash_envelope);
        buf.extend_from_slice(&(c.assinatura_ed25519.len() as u32).to_be_bytes());
        buf.extend_from_slice(&c.assinatura_ed25519);
        buf.extend_from_slice(&self.device_pub);
        buf.extend_from_slice(&self.remetente_pub);
        buf
    }
}

/// Objeto devolvido no Servir / restore (envelope já sem o padding de repouso).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ObjetoServido {
    pub cabecalho: CabecalhoIngestao,
    pub device_pub: [u8; 32],
    #[serde(with = "b64")]
    pub envelope_cifrado: Vec<u8>,
    pub recebido_em: String,
}

/// Resumo de um escopo guardado.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EscopoInfo {
    pub escopo_id: String,
    pub objetos: u64,
    pub max_seq: i64,
}

/// Resumo de um `aposentado.zip` cifrado.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AposentadoInfo {
    pub id: String,
    pub tamanho: u64,
    pub hash_blake3: [u8; 32],
}

/// Todas as mensagens (pedidos e respostas) numa só enumeração com tag `tipo`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum Mensagem {
    // ---------- Pedidos ----------
    Ping,
    LogAnexar { eventos: Vec<EventoLogDispositivos> },
    LogPagina { apos_seq: i64, limite: u32 },
    EnvelopePut { envelopes: Vec<EnvelopeChave> },
    EnvelopesPagina { destinatario_pub: Option<[u8; 32]>, apos_id: i64, limite: u32 },
    ObjetoPut { objetos: Vec<ObjetoIngestao> },
    ObjetosPagina { escopo_id: String, apos_id: i64, limite: u32 },
    EscoposLista,
    ChunkPut { chunk_hash: [u8; 32], #[serde(with = "b64")] blob: Vec<u8> },
    ChunkLer { chunk_hash: [u8; 32] },
    ChunksPagina { apos_id: i64, limite: u32 },
    AposentadoParte {
        id: String,
        offset: u64,
        #[serde(with = "b64")]
        dados: Vec<u8>,
        /// Presente na última parte: `BLAKE3` do arquivo cifrado inteiro.
        final_hash: Option<[u8; 32]>,
    },
    AposentadosLista,
    AposentadoLer { id: String, offset: u64, max: u32 },
    TestemunhaPedido { atestado: AtestadoVigencia },
    RestorePedido { r_pub: [u8; 32] },

    // ---------- Respostas ----------
    Pong,
    LogAnexado { novos: u32, duplicados: u32, cabeca: CabecaLog },
    LogPaginaResposta { eventos: Vec<EventoLogDispositivos>, mais: bool },
    EnvelopesGravados { novos: u32, duplicados: u32 },
    EnvelopesPaginaResposta { envelopes: Vec<EnvelopeChave>, proximo_id: i64, mais: bool },
    ObjetosGravados { gravados: u32, duplicados: u32, obsoletos: u32, compactados: u32 },
    ObjetosPaginaResposta { objetos: Vec<ObjetoServido>, proximo_id: i64, mais: bool },
    EscoposListaResposta { escopos: Vec<EscopoInfo> },
    ChunkGravado { novo: bool },
    ChunkResposta { #[serde(default, with = "b64_opcional")] blob: Option<Vec<u8>> },
    ChunksPaginaResposta { hashes: Vec<[u8; 32]>, proximo_id: i64, mais: bool },
    AposentadoProgresso { id: String, recebido: u64, concluido: bool },
    AposentadosListaResposta { itens: Vec<AposentadoInfo> },
    AposentadoLeitura { #[serde(with = "b64")] dados: Vec<u8>, total: u64, fim: bool },
    TestemunhaResposta { atestado: AtestadoVigencia },
    RestoreResposta {
        dono_id: String,
        cabeca_log: CabecaLog,
        envelopes_r_pub: u64,
        escopos: Vec<EscopoInfo>,
        chunks_total: u64,
        aposentados: Vec<AposentadoInfo>,
    },
    Erro { codigo: String, mensagem: String },
}

/// `Option<Vec<u8>>` em Base64.
pub mod b64_opcional {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(valor: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match valor {
            Some(b) => s.serialize_some(&STANDARD.encode(b)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        match Option::<String>::deserialize(d)? {
            Some(t) => STANDARD
                .decode(t.as_bytes())
                .map(Some)
                .map_err(|e| serde::de::Error::custom(format!("base64 inválido: {e}"))),
            None => Ok(None),
        }
    }
}

impl Mensagem {
    pub fn erro(codigo: &str, mensagem: impl Into<String>) -> Self {
        Mensagem::Erro {
            codigo: codigo.to_string(),
            mensagem: mensagem.into(),
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn mensagens_vao_e_voltam_em_json() {
        let m = Mensagem::ChunkPut { chunk_hash: [3; 32], blob: vec![1, 2, 3, 250] };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("\"tipo\":\"chunk_put\""));
        assert!(json.contains("\"AQID+g==\""), "blob em base64, não array: {json}");
        assert_eq!(serde_json::from_str::<Mensagem>(&json).unwrap(), m);

        let r = Mensagem::ChunkResposta { blob: None };
        assert_eq!(serde_json::from_str::<Mensagem>(&serde_json::to_string(&r).unwrap()).unwrap(), r);
        let r = Mensagem::ChunkResposta { blob: Some(vec![9; 4]) };
        assert_eq!(serde_json::from_str::<Mensagem>(&serde_json::to_string(&r).unwrap()).unwrap(), r);
    }
}

/// Primeiro frame do restore do zero: prova de posse da raiz (derivada da Chave de Recuperação).
///
/// Sem `K_rede` (o PC virgem não a tem): a prova é a assinatura Ed25519 da raiz sobre
/// `b"atelier-restore-cli-v1\0" || tls_exporter || dono_id`, ligada ao canal TLS.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RestoreAuth {
    pub dono_id: String,
    #[serde(with = "b64")]
    pub assinatura_raiz: Vec<u8>,
}

/// Resposta do Librarian, enviada só depois de validar a raiz: identidade do servidor para o
/// cliente conferir contra o log assinado (prova mútua, §3.5).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RestoreAuthServidor {
    pub device_pub: [u8; 32],
    #[serde(with = "b64")]
    pub assinatura_exporter: Vec<u8>,
    pub atestado: AtestadoVigencia,
}

/// Mensagem assinada pela raiz no restore.
pub fn mensagem_restore_cliente(tls_exporter: &[u8; 32], dono_id: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(64 + dono_id.len());
    m.extend_from_slice(b"atelier-restore-cli-v1\0");
    m.extend_from_slice(tls_exporter);
    m.extend_from_slice(dono_id.as_bytes());
    m
}

/// Mensagem assinada pelo Librarian no restore.
pub fn mensagem_restore_servidor(tls_exporter: &[u8; 32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(64);
    m.extend_from_slice(b"atelier-restore-srv-v1\0");
    m.extend_from_slice(tls_exporter);
    m
}

/// Orçamento (bytes de envelope) por página de objetos, para caber no frame após o Base64.
pub const ORCAMENTO_PAGINA_BYTES: usize = 2 * 1024 * 1024;
