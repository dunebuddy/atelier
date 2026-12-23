//! Cliente desktop do Librarian (v0.6.0):
//!
//! - Protocolo wire compatível 100% com `atelier-librarian` (`ALPN atelier-sync/1` para
//!   ingestão/servir/testemunha e `ALPN atelier-restore/1` para restore do zero);
//! - Pareamento/registro de peer `PapelDispositivo::Librarian` (guarda endereço e atestado
//!   nos pares conhecidos, sem nunca entregar chaves de leitura);
//! - Push Zero-Knowledge compactável por `(escopo_id, objeto_tag)` com padding AEAD M1
//!   (`VERSAO_FORMATO_PADDED = 2`) para `catalogo_dono`, `bancada:<id>`, `cofre:<id>`,
//!   `canal:<id>`, chunks deduplicados por `K_dedup` e `aposentados/*.zip`;
//! - Fallback `par > librarian` para P1 (estado/ops) e carga (chunks P0/P2);
//! - Testemunha de vigência via Librarian quando pares estiverem offline;
//! - Restore do zero (`restaurar_do_librarian`) autenticado pela chave raiz da Chave de
//!   Recuperação, recuperando log, envelopes de `R_pub`, catálogo, bancadas, cofres e arquivos.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signer, SigningKey};
use rusqlite::{Connection, OpenFlags};
use tokio_rustls::rustls::pki_types::ServerName;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream as ClientTlsStream;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::workspace;
use crate::cofre;
use crate::sync::arquivos as sync_arquivos;
use crate::sync::identidade::{DeviceLocal, agora_ms, os_normalizado};
use crate::sync::log as sync_log;

use super::carga::{
    ItemFilaCarga, carregar_ou_inicializar_staging, finalizar_arquivo_staging_com_modo_e_supressao,
    gravar_chunk_staging,
};
use super::catalogo::{WorkspaceCatalogo, CatalogoDono, IdentidadeRede};
use super::chaveiro::AnelChavesRede;
use super::cripto::{
    ChaveSimetrica, cifrar_objeto, criar_envelope_chave, decifrar_objeto, desserializar_cabecalho,
};
use super::gerente::{RedeGerente, ValidadorCatalogo};
use super::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, PREFIXO_ESCOPO_CANAL, PayloadDelegar,
    ResultadoMescla, mesclar_cadeias, reconstruir_estado,
};
use super::protocolo_carga::{
    TAMANHO_CHUNK_CARGA, abrir_chunk_librarian, derivar_chunk_hash_librarian, selar_chunk_librarian,
};
use super::protocolo_p1::{
    CatalogoSyncSelado, MAX_BYTES_LOTE_CIFRADO, MAX_BYTES_OP_UNICA_CIFRADA, MAX_OPS_POR_LOTE,
    OpCifradaP1, SyncOpsLote, abrir_e_validar_catalogo_sync, abrir_e_validar_op_p1_detalhada,
    OpP1Validada, resolver_autor_para_relay, selar_catalogo_sync_padded, selar_op_p1_padded,
    selar_op_p1_retransmitida_padded,
};
use super::semente::{MaterialRaiz, SementeOffline, tag_de_id, verificar_assinatura_ed25519};
use super::sync_catalogo::{
    aplicar_payload_catalogo_sync, conciliar_workspaces_com_config, escolher_chave_catalogo_envio,
    montar_payload_catalogo_sync,
};
use super::sync_chat::{
    self, DecisaoOpChat, abrir_e_validar_op_chat_classificado, selar_op_chat_padded,
};
use super::sync_cofre::{
    LoteCofre, aplicar_lote_cofre_remoto, normalizar_autor_local_para_dono, selar_op_cofre_padded,
    selar_op_cofre_retransmitida_padded,
};
use super::sync_p1::{aplicar_lote_remoto_com_supressao, semear_sync_ops_iniciais};
use super::tipos::{
    AadObjeto, AtestadoVigencia, CabecaLog, CabecalhoObjeto, CanalTransporte, Compressao,
    EnvelopeChave, ErroRede, EstadoDispositivo, EstadoWorker, PapelDispositivo, ResRede, TipoChave,
};
use super::transporte::{
    IdentidadeTransporte, LIMITE_FRAME_CONTROLE, OpcoesTransporte, ValidadorConexao,
    configurar_cliente_tls, conectar_canal_rede, escrever_json, extrair_exporter_cliente,
    hex_minusculo, ler_frame, ler_json,
};
use super::vigencia::{
    criar_atestado_inicial, criar_atestado_renovacao, precisa_renovar, verificar_atestado,
};
use super::{ALPN_RESTORE, VERSAO_FORMATO_PADDED};

/// Teto de frame do protocolo do Librarian (6 MiB: comporta envelopes padded de até 4 MiB em Base64).
pub const LIMITE_FRAME_LIBRARIAN: usize = 6 * 1024 * 1024;
/// Maior fatia de `aposentado.zip` por mensagem (1 MiB).
pub const MAX_PARTE_APOSENTADO_LIBRARIAN: usize = 1_048_576;
const PAGINA_LIBRARIAN: u32 = 200;
const MAX_PAGINAS_LIBRARIAN: usize = 10_000;
const MAX_FATIAS_APOSENTADO_LIBRARIAN: usize = 16_384;
const TIMEOUT_CONEXAO_LIBRARIAN: Duration = Duration::from_secs(5);

// ------------------------------------------------------------------ Helpers de Base64 compatíveis com `librarian::protocolo`

mod b64_wire {
    use super::*;

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&B64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let texto = String::deserialize(d)?;
        B64.decode(texto.as_bytes())
            .map_err(|e| serde::de::Error::custom(format!("base64 inválido: {e}")))
    }
}

mod b64_opcional_wire {
    use super::*;

    pub fn serialize<S: Serializer>(valor: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match valor {
            Some(b) => s.serialize_some(&B64.encode(b)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        match Option::<String>::deserialize(d)? {
            Some(t) => B64
                .decode(t.as_bytes())
                .map(Some)
                .map_err(|e| serde::de::Error::custom(format!("base64 inválido: {e}"))),
            None => Ok(None),
        }
    }
}

// ------------------------------------------------------------------ Protocolo wire do Librarian

/// Cabeçalho externo de um objeto ingerido no Librarian (espelho exato de `librarian::protocolo::CabecalhoIngestao`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CabecalhoIngestaoLibrarian {
    pub escopo_id: String,
    pub objeto_tag: [u8; 32],
    pub op_id: String,
    pub seq: i64,
    pub hlc: String,
    pub eh_tombstone: bool,
    pub chave_versao: u32,
    pub key_id: [u8; 8],
    pub compressao: Compressao,
    pub hash_envelope: [u8; 32],
    #[serde(with = "b64_wire")]
    pub assinatura_ed25519: Vec<u8>,
}

/// Objeto cifrado (com padding AEAD M1) pronto para ingestão no Librarian.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ObjetoIngestaoLibrarian {
    pub cabecalho: CabecalhoIngestaoLibrarian,
    pub device_pub: [u8; 32],
    pub remetente_pub: [u8; 32],
    #[serde(with = "b64_wire")]
    pub assinatura_cabecalho: Vec<u8>,
    #[serde(with = "b64_wire")]
    pub envelope_cifrado: Vec<u8>,
}

impl ObjetoIngestaoLibrarian {
    /// Bytes canônicos assinados pelo remetente (idênticos a `librarian::protocolo::ObjetoIngestao::bytes_para_assinar`).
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

    fn montar_assinado(
        cabecalho: CabecalhoIngestaoLibrarian,
        device_pub: [u8; 32],
        remetente: &SigningKey,
        envelope_cifrado: Vec<u8>,
    ) -> Self {
        let remetente_pub = remetente.verifying_key().to_bytes();
        let mut obj = Self {
            cabecalho,
            device_pub,
            remetente_pub,
            assinatura_cabecalho: Vec::new(),
            envelope_cifrado,
        };
        obj.assinatura_cabecalho = remetente.sign(&obj.bytes_para_assinar()).to_bytes().to_vec();
        obj
    }
}

/// Objeto devolvido pelo Librarian no Servir / restore.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ObjetoServidoLibrarian {
    pub cabecalho: CabecalhoIngestaoLibrarian,
    pub device_pub: [u8; 32],
    #[serde(with = "b64_wire")]
    pub envelope_cifrado: Vec<u8>,
    pub recebido_em: String,
}

/// Resumo de um escopo guardado no Librarian.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EscopoInfoLibrarian {
    pub escopo_id: String,
    pub objetos: u64,
    pub max_seq: i64,
}

/// Resumo de um `aposentado.zip` cifrado guardado no Librarian.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AposentadoInfoLibrarian {
    pub id: String,
    pub tamanho: u64,
    pub hash_blake3: [u8; 32],
}

/// Mensagens do protocolo do Librarian (espelho 100% compatível com `librarian::protocolo::Mensagem`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum MensagemLibrarian {
    // ---------- Pedidos ----------
    Ping,
    LogAnexar { eventos: Vec<EventoLogDispositivos> },
    LogPagina { apos_seq: i64, limite: u32 },
    EnvelopePut { envelopes: Vec<EnvelopeChave> },
    EnvelopesPagina { destinatario_pub: Option<[u8; 32]>, apos_id: i64, limite: u32 },
    ObjetoPut { objetos: Vec<ObjetoIngestaoLibrarian> },
    ObjetosPagina { escopo_id: String, apos_id: i64, limite: u32 },
    EscoposLista,
    ChunkPut { chunk_hash: [u8; 32], #[serde(with = "b64_wire")] blob: Vec<u8> },
    ChunkLer { chunk_hash: [u8; 32] },
    ChunksPagina { apos_id: i64, limite: u32 },
    AposentadoParte {
        id: String,
        offset: u64,
        #[serde(with = "b64_wire")]
        dados: Vec<u8>,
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
    ObjetosPaginaResposta { objetos: Vec<ObjetoServidoLibrarian>, proximo_id: i64, mais: bool },
    EscoposListaResposta { escopos: Vec<EscopoInfoLibrarian> },
    ChunkGravado { novo: bool },
    ChunkResposta { #[serde(default, with = "b64_opcional_wire")] blob: Option<Vec<u8>> },
    ChunksPaginaResposta { hashes: Vec<[u8; 32]>, proximo_id: i64, mais: bool },
    AposentadoProgresso { id: String, recebido: u64, concluido: bool },
    AposentadosListaResposta { itens: Vec<AposentadoInfoLibrarian> },
    AposentadoLeitura { #[serde(with = "b64_wire")] dados: Vec<u8>, total: u64, fim: bool },
    TestemunhaResposta { atestado: AtestadoVigencia },
    RestoreResposta {
        dono_id: String,
        cabeca_log: CabecaLog,
        envelopes_r_pub: u64,
        escopos: Vec<EscopoInfoLibrarian>,
        chunks_total: u64,
        aposentados: Vec<AposentadoInfoLibrarian>,
    },
    Erro { codigo: String, mensagem: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct RestoreAuthLibrarian {
    dono_id: String,
    #[serde(with = "b64_wire")]
    assinatura_raiz: Vec<u8>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RestoreAuthServidorLibrarian {
    pub device_pub: [u8; 32],
    #[serde(with = "b64_wire")]
    pub assinatura_exporter: Vec<u8>,
    pub atestado: AtestadoVigencia,
}

fn mensagem_restore_cliente(tls_exporter: &[u8; 32], dono_id: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(64 + dono_id.len());
    m.extend_from_slice(b"atelier-restore-cli-v1\0");
    m.extend_from_slice(tls_exporter);
    m.extend_from_slice(dono_id.as_bytes());
    m
}

fn mensagem_restore_servidor(tls_exporter: &[u8; 32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(64);
    m.extend_from_slice(b"atelier-restore-srv-v1\0");
    m.extend_from_slice(tls_exporter);
    m
}

// ------------------------------------------------------------------ Sessão cliente do Librarian

/// Sessão autenticada com um servidor Librarian (mTLS `ALPN atelier-sync/1` ou restore `ALPN atelier-restore/1`).
pub struct SessaoLibrarianCliente<S> {
    stream: S,
}

/// Pacote completo baixado durante o restore do zero (ainda cifrado).
#[derive(Debug)]
pub struct PacoteRestoreLibrarian {
    pub dono_id: String,
    pub cabeca_log: CabecaLog,
    pub eventos_log: Vec<EventoLogDispositivos>,
    pub envelopes: Vec<EnvelopeChave>,
    pub escopos: Vec<EscopoInfoLibrarian>,
    pub objetos: BTreeMap<String, Vec<ObjetoServidoLibrarian>>,
    pub chunks: HashMap<[u8; 32], Vec<u8>>,
    pub aposentados: Vec<(AposentadoInfoLibrarian, Vec<u8>)>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> SessaoLibrarianCliente<S> {
    pub fn nova(stream: S) -> Self {
        Self { stream }
    }

    pub async fn requisitar(&mut self, pedido: &MensagemLibrarian) -> ResRede<MensagemLibrarian> {
        escrever_json(&mut self.stream, pedido, LIMITE_FRAME_LIBRARIAN).await?;
        let bytes = ler_frame(&mut self.stream, LIMITE_FRAME_LIBRARIAN).await?;
        let resp: MensagemLibrarian = serde_json::from_slice(&bytes)
            .map_err(|e| ErroRede::FormatoInvalido(format!("resposta inválida do Librarian: {e}")))?;
        match resp {
            MensagemLibrarian::Erro { codigo, mensagem } => Err(match codigo.as_str() {
                "nao_autorizado" => ErroRede::NaoAutorizado(mensagem),
                "assinatura_invalida" => ErroRede::AssinaturaInvalida(mensagem),
                "vigencia_invalida" => ErroRede::VigenciaInvalida(mensagem),
                "conflito_log" => ErroRede::ConflitoLog(mensagem),
                "formato_invalido" => ErroRede::FormatoInvalido(mensagem),
                "cripto" => ErroRede::Cripto(mensagem),
                _ => ErroRede::Invalido(format!("{codigo}: {mensagem}")),
            }),
            outra => Ok(outra),
        }
    }

    pub async fn ping(&mut self) -> ResRede<()> {
        match self.requisitar(&MensagemLibrarian::Ping).await? {
            MensagemLibrarian::Pong => Ok(()),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada ao Ping do Librarian".into())),
        }
    }

    pub async fn anexar_log(
        &mut self,
        eventos: Vec<EventoLogDispositivos>,
    ) -> ResRede<(u32, u32, CabecaLog)> {
        match self.requisitar(&MensagemLibrarian::LogAnexar { eventos }).await? {
            MensagemLibrarian::LogAnexado { novos, duplicados, cabeca } => Ok((novos, duplicados, cabeca)),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a LogAnexar".into())),
        }
    }

    pub async fn baixar_log(&mut self) -> ResRede<Vec<EventoLogDispositivos>> {
        let mut todos = Vec::new();
        let mut paginas = 0usize;
        let mut apos = 0i64;
        loop {
            paginas += 1;
            if paginas > MAX_PAGINAS_LIBRARIAN {
                return Err(ErroRede::FormatoInvalido("teto de páginas excedido em LogPagina".into()));
            }
            match self
                .requisitar(&MensagemLibrarian::LogPagina { apos_seq: apos, limite: PAGINA_LIBRARIAN })
                .await?
            {
                MensagemLibrarian::LogPaginaResposta { eventos, mais } => {
                    if let Some(seq) = eventos.last().map(|e| e.seq) {
                        if seq <= apos {
                            return Err(ErroRede::FormatoInvalido("paginação do log não avançou".into()));
                        }
                        apos = seq;
                    } else if mais {
                        return Err(ErroRede::FormatoInvalido("página vazia do log com mais=true".into()));
                    }
                    todos.extend(eventos);
                    if !mais {
                        return Ok(todos);
                    }
                }
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a LogPagina".into())),
            }
        }
    }

    pub async fn enviar_envelopes(&mut self, envelopes: Vec<EnvelopeChave>) -> ResRede<(u32, u32)> {
        if envelopes.is_empty() {
            return Ok((0, 0));
        }
        let mut novos_total = 0u32;
        let mut dup_total = 0u32;
        for fatia in envelopes.chunks(100) {
            match self
                .requisitar(&MensagemLibrarian::EnvelopePut { envelopes: fatia.to_vec() })
                .await?
            {
                MensagemLibrarian::EnvelopesGravados { novos, duplicados } => {
                    novos_total = novos_total.saturating_add(novos);
                    dup_total = dup_total.saturating_add(duplicados);
                }
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a EnvelopePut".into())),
            }
        }
        Ok((novos_total, dup_total))
    }

    pub async fn baixar_envelopes(
        &mut self,
        destinatario_pub: Option<[u8; 32]>,
    ) -> ResRede<Vec<EnvelopeChave>> {
        let mut out = Vec::new();
        let mut apos_id = 0i64;
        let mut paginas = 0usize;
        loop {
            paginas += 1;
            if paginas > MAX_PAGINAS_LIBRARIAN {
                return Err(ErroRede::FormatoInvalido("teto de páginas excedido em EnvelopesPagina".into()));
            }
            match self
                .requisitar(&MensagemLibrarian::EnvelopesPagina {
                    destinatario_pub,
                    apos_id,
                    limite: PAGINA_LIBRARIAN,
                })
                .await?
            {
                MensagemLibrarian::EnvelopesPaginaResposta { envelopes, proximo_id, mais } => {
                    out.extend(envelopes);
                    if !mais {
                        return Ok(out);
                    }
                    if proximo_id <= apos_id {
                        return Err(ErroRede::FormatoInvalido("paginação de envelopes não avançou".into()));
                    }
                    apos_id = proximo_id;
                }
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a EnvelopesPagina".into())),
            }
        }
    }

    pub async fn enviar_objetos(
        &mut self,
        objetos: Vec<ObjetoIngestaoLibrarian>,
    ) -> ResRede<(u32, u32, u32, u32)> {
        if objetos.is_empty() {
            return Ok((0, 0, 0, 0));
        }
        let (mut grav, mut dup, mut obs, mut comp) = (0u32, 0u32, 0u32, 0u32);
        // Agrupa em lotes abaixo de 2 MiB brutos para ficar bem dentro do frame de 6 MiB após Base64.
        let mut lote = Vec::new();
        let mut bytes_lote = 0usize;
        for obj in objetos {
            let tam = obj.envelope_cifrado.len();
            if !lote.is_empty() && (lote.len() >= 32 || bytes_lote.saturating_add(tam) > 2 * 1024 * 1024) {
                let (g, d, o, c) = self.enviar_lote_objetos(std::mem::take(&mut lote)).await?;
                grav += g;
                dup += d;
                obs += o;
                comp += c;
                bytes_lote = 0;
            }
            bytes_lote = bytes_lote.saturating_add(tam);
            lote.push(obj);
        }
        if !lote.is_empty() {
            let (g, d, o, c) = self.enviar_lote_objetos(lote).await?;
            grav += g;
            dup += d;
            obs += o;
            comp += c;
        }
        Ok((grav, dup, obs, comp))
    }

    async fn enviar_lote_objetos(
        &mut self,
        objetos: Vec<ObjetoIngestaoLibrarian>,
    ) -> ResRede<(u32, u32, u32, u32)> {
        match self.requisitar(&MensagemLibrarian::ObjetoPut { objetos }).await? {
            MensagemLibrarian::ObjetosGravados { gravados, duplicados, obsoletos, compactados } => {
                Ok((gravados, duplicados, obsoletos, compactados))
            }
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a ObjetoPut".into())),
        }
    }

    pub async fn listar_escopos(&mut self) -> ResRede<Vec<EscopoInfoLibrarian>> {
        match self.requisitar(&MensagemLibrarian::EscoposLista).await? {
            MensagemLibrarian::EscoposListaResposta { escopos } => Ok(escopos),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a EscoposLista".into())),
        }
    }

    pub async fn baixar_objetos_escopo(
        &mut self,
        escopo_id: &str,
    ) -> ResRede<Vec<ObjetoServidoLibrarian>> {
        let mut out = Vec::new();
        let mut apos_id = 0i64;
        let mut paginas = 0usize;
        loop {
            paginas += 1;
            if paginas > MAX_PAGINAS_LIBRARIAN {
                return Err(ErroRede::FormatoInvalido("teto de páginas excedido em ObjetosPagina".into()));
            }
            match self
                .requisitar(&MensagemLibrarian::ObjetosPagina {
                    escopo_id: escopo_id.to_string(),
                    apos_id,
                    limite: PAGINA_LIBRARIAN,
                })
                .await?
            {
                MensagemLibrarian::ObjetosPaginaResposta { objetos, proximo_id, mais } => {
                    out.extend(objetos);
                    if !mais {
                        return Ok(out);
                    }
                    if proximo_id <= apos_id {
                        return Err(ErroRede::FormatoInvalido("paginação de objetos não avançou".into()));
                    }
                    apos_id = proximo_id;
                }
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a ObjetosPagina".into())),
            }
        }
    }

    pub async fn enviar_chunk(&mut self, chunk_hash: [u8; 32], blob: Vec<u8>) -> ResRede<bool> {
        match self.requisitar(&MensagemLibrarian::ChunkPut { chunk_hash, blob }).await? {
            MensagemLibrarian::ChunkGravado { novo } => Ok(novo),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a ChunkPut".into())),
        }
    }

    pub async fn ler_chunk(&mut self, chunk_hash: [u8; 32]) -> ResRede<Option<Vec<u8>>> {
        match self.requisitar(&MensagemLibrarian::ChunkLer { chunk_hash }).await? {
            MensagemLibrarian::ChunkResposta { blob } => Ok(blob),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a ChunkLer".into())),
        }
    }

    pub async fn enviar_aposentado(&mut self, id: &str, cifrado: &[u8]) -> ResRede<()> {
        let hash = *blake3::hash(cifrado).as_bytes();
        if let MensagemLibrarian::AposentadosListaResposta { itens } =
            self.requisitar(&MensagemLibrarian::AposentadosLista).await?
            && let Some(existente) = itens.iter().find(|i| i.id == id)
        {
            return if existente.hash_blake3 == hash {
                Ok(())
            } else {
                Err(ErroRede::Invalido(format!(
                    "aposentado '{id}' já existe no Librarian com outro hash"
                )))
            };
        }
        let mut offset = 0usize;
        loop {
            let fim = (offset + MAX_PARTE_APOSENTADO_LIBRARIAN).min(cifrado.len());
            let ultima = fim == cifrado.len();
            match self
                .requisitar(&MensagemLibrarian::AposentadoParte {
                    id: id.to_string(),
                    offset: offset as u64,
                    dados: cifrado[offset..fim].to_vec(),
                    final_hash: ultima.then_some(hash),
                })
                .await?
            {
                MensagemLibrarian::AposentadoProgresso { concluido, .. } if concluido == ultima => {}
                _ => return Err(ErroRede::FormatoInvalido("progresso inesperado do aposentado".into())),
            }
            if ultima {
                return Ok(());
            }
            offset = fim;
        }
    }

    pub async fn pedir_testemunha(
        &mut self,
        atestado: AtestadoVigencia,
    ) -> ResRede<AtestadoVigencia> {
        match self.requisitar(&MensagemLibrarian::TestemunhaPedido { atestado }).await? {
            MensagemLibrarian::TestemunhaResposta { atestado } => Ok(atestado),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a TestemunhaPedido".into())),
        }
    }
}

/// Sessão de restore do zero (`ALPN atelier-restore/1`) com verificação mútua do Librarian.
pub struct SessaoRestoreLibrarian {
    pub sessao: SessaoLibrarianCliente<ClientTlsStream<TcpStream>>,
    pub servidor: RestoreAuthServidorLibrarian,
    exporter: [u8; 32],
}

impl SessaoRestoreLibrarian {
    /// Confere assinatura sobre `tls_exporter` e o atestado de `Librarian` contra o log validado pela raiz.
    pub fn verificar_servidor(
        &self,
        estado: &EstadoConfianca,
        dono_id: &str,
        agora_secs: i64,
    ) -> ResRede<()> {
        let sig: [u8; 64] = self
            .servidor
            .assinatura_exporter
            .as_slice()
            .try_into()
            .map_err(|_| ErroRede::AssinaturaInvalida("assinatura do servidor com tamanho inválido".into()))?;
        verificar_assinatura_ed25519(
            &self.servidor.device_pub,
            &mensagem_restore_servidor(&self.exporter),
            &sig,
        )?;
        let atestado = &self.servidor.atestado;
        if atestado.device_pub != self.servidor.device_pub
            || atestado.papel != PapelDispositivo::Librarian
        {
            return Err(ErroRede::NaoAutorizado(
                "o servidor não apresentou um atestado de Librarian válido".into(),
            ));
        }
        verificar_atestado(atestado, estado, dono_id, &estado.raiz_pub, agora_secs)
    }

    /// Baixa o pacote de restore completo, validando a identidade do servidor contra o log
    /// assinado **antes** de confiar nos envelopes, objetos e chunks.
    pub async fn baixar_e_verificar_pacote(
        &mut self,
        raiz: &MaterialRaiz,
        agora_secs: i64,
    ) -> ResRede<(PacoteRestoreLibrarian, EstadoConfianca)> {
        let r_pub = raiz.r_pub();
        let MensagemLibrarian::RestoreResposta {
            dono_id,
            cabeca_log,
            escopos,
            aposentados,
            ..
        } = self.sessao.requisitar(&MensagemLibrarian::RestorePedido { r_pub }).await?
        else {
            return Err(ErroRede::FormatoInvalido("resposta inesperada a RestorePedido".into()));
        };
        if dono_id != raiz.dono_id() {
            return Err(ErroRede::NaoAutorizado(
                "dono_id retornado pelo Librarian diverge da Chave de Recuperação".into(),
            ));
        }
        let eventos_log = self.sessao.baixar_log().await?;
        let estado = reconstruir_estado(&raiz.dono_pub(), &eventos_log)?;
        self.verificar_servidor(&estado, &dono_id, agora_secs)?;

        let envelopes = self.sessao.baixar_envelopes(Some(r_pub)).await?;

        let mut objetos: BTreeMap<String, Vec<ObjetoServidoLibrarian>> = BTreeMap::new();
        for escopo in &escopos {
            let lista = self.sessao.baixar_objetos_escopo(&escopo.escopo_id).await?;
            objetos.insert(escopo.escopo_id.clone(), lista);
        }

        let mut chunks = HashMap::new();
        let mut apos_id = 0i64;
        let mut paginas = 0usize;
        loop {
            paginas += 1;
            if paginas > MAX_PAGINAS_LIBRARIAN {
                return Err(ErroRede::FormatoInvalido("teto de páginas excedido em ChunksPagina".into()));
            }
            let (hashes, proximo_id, mais) = match self
                .sessao
                .requisitar(&MensagemLibrarian::ChunksPagina { apos_id, limite: PAGINA_LIBRARIAN })
                .await?
            {
                MensagemLibrarian::ChunksPaginaResposta { hashes, proximo_id, mais } => {
                    (hashes, proximo_id, mais)
                }
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a ChunksPagina".into())),
            };
            for h in hashes {
                let blob = self.sessao.ler_chunk(h).await?.ok_or_else(|| {
                    ErroRede::FormatoInvalido("chunk listado no restore mas ausente no Librarian".into())
                })?;
                chunks.insert(h, blob);
            }
            if !mais {
                break;
            }
            if proximo_id <= apos_id {
                return Err(ErroRede::FormatoInvalido("paginação de chunks não avançou".into()));
            }
            apos_id = proximo_id;
        }

        let mut baixados = Vec::new();
        for info in aposentados {
            let mut dados = Vec::new();
            let mut fatias = 0usize;
            loop {
                fatias += 1;
                if fatias > MAX_FATIAS_APOSENTADO_LIBRARIAN {
                    return Err(ErroRede::FormatoInvalido(format!(
                        "teto de fatias excedido ao baixar aposentado '{}'",
                        info.id
                    )));
                }
                match self
                    .sessao
                    .requisitar(&MensagemLibrarian::AposentadoLer {
                        id: info.id.clone(),
                        offset: dados.len() as u64,
                        max: MAX_PARTE_APOSENTADO_LIBRARIAN as u32,
                    })
                    .await?
                {
                    MensagemLibrarian::AposentadoLeitura { dados: parte, fim, .. } => {
                        if !fim && parte.is_empty() {
                            return Err(ErroRede::FormatoInvalido(format!(
                                "leitura do aposentado '{}' não avançou",
                                info.id
                            )));
                        }
                        if (dados.len() as u64).saturating_add(parte.len() as u64) > info.tamanho {
                            return Err(ErroRede::FormatoInvalido(format!(
                                "aposentado '{}' excedeu o tamanho anunciado",
                                info.id
                            )));
                        }
                        dados.extend(parte);
                        if fim {
                            break;
                        }
                    }
                    _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a AposentadoLer".into())),
                }
            }
            if *blake3::hash(&dados).as_bytes() != info.hash_blake3 {
                return Err(ErroRede::Cripto(format!(
                    "aposentado '{}' veio com hash BLAKE3 corrompido",
                    info.id
                )));
            }
            baixados.push((info, dados));
        }

        Ok((
            PacoteRestoreLibrarian {
                dono_id,
                cabeca_log,
                eventos_log,
                envelopes,
                escopos,
                objetos,
                chunks,
                aposentados: baixados,
            },
            estado,
        ))
    }
}

/// Conecta por mTLS (`ALPN atelier-sync/1`) a um Librarian, devolvendo `(sessao, par_pub, par_atestado)`.
pub async fn conectar_librarian_rede(
    endereco: SocketAddr,
    identidade: &IdentidadeTransporte,
    validador: &dyn ValidadorConexao,
) -> ResRede<(SessaoLibrarianCliente<ClientTlsStream<TcpStream>>, [u8; 32], AtestadoVigencia)> {
    let conn = conectar_canal_rede(
        endereco,
        CanalTransporte::Urgente,
        identidade,
        validador,
        OpcoesTransporte::default(),
    )
    .await?;
    Ok((
        SessaoLibrarianCliente::nova(conn.stream),
        conn.par_pub,
        conn.par_atestado,
    ))
}

/// Conecta no protocolo `ALPN atelier-restore/1` provando posse da chave raiz derivada da Chave de Recuperação.
pub async fn conectar_librarian_restore(
    endereco: SocketAddr,
    raiz: &MaterialRaiz,
) -> ResRede<SessaoRestoreLibrarian> {
    let tcp = tokio::time::timeout(TIMEOUT_CONEXAO_LIBRARIAN, TcpStream::connect(endereco))
        .await
        .map_err(|_| ErroRede::Timeout(format!("conectar ao Librarian em {endereco}")))?
        .map_err(|e| ErroRede::Transporte(format!("conectar ao Librarian em {endereco}: {e}")))?;
    let _ = tcp.set_nodelay(true);
    let cfg = configurar_cliente_tls(ALPN_RESTORE, None)?;
    let mut stream = tokio::time::timeout(
        TIMEOUT_CONEXAO_LIBRARIAN,
        TlsConnector::from(cfg).connect(ServerName::IpAddress(endereco.ip().into()), tcp),
    )
    .await
    .map_err(|_| ErroRede::Timeout("handshake TLS restore".into()))?
    .map_err(|e| ErroRede::Transporte(format!("handshake TLS restore: {e}")))?;

    let exporter = extrair_exporter_cliente(stream.get_ref().1)?;
    let dono_id = raiz.dono_id();
    let auth = RestoreAuthLibrarian {
        assinatura_raiz: raiz
            .assinar_com_raiz(&mensagem_restore_cliente(&exporter, &dono_id))
            .to_vec(),
        dono_id,
    };
    escrever_json(&mut stream, &auth, LIMITE_FRAME_CONTROLE).await?;
    let servidor: RestoreAuthServidorLibrarian = tokio::time::timeout(
        TIMEOUT_CONEXAO_LIBRARIAN,
        ler_json(&mut stream, LIMITE_FRAME_CONTROLE),
    )
    .await
    .map_err(|_| ErroRede::Timeout("resposta RestoreAuthServidor".into()))??;

    Ok(SessaoRestoreLibrarian {
        sessao: SessaoLibrarianCliente::nova(stream),
        servidor,
        exporter,
    })
}

// ------------------------------------------------------------------ DTOs de resultado no RedeGerente

/// Informações de um Librarian conectado e validado no catálogo local.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoLibrarianConectado {
    pub device_pub: [u8; 32],
    pub device_id: String,
    pub endereco: SocketAddr,
    pub cabeca_log: CabecaLog,
}

/// Resumo de uma rodada de push Zero-Knowledge ao Librarian.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultadoPushLibrarian {
    pub eventos_log_novos: u32,
    pub envelopes_novos: u32,
    pub objetos_gravados: u32,
    pub objetos_compactados: u32,
    pub chunks_novos: u64,
    pub aposentados_enviados: u64,
}

/// Resumo de uma rodada de pull (fallback `par > librarian`) do Librarian.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultadoPullLibrarian {
    pub eventos_log_novos: usize,
    pub envelopes_aplicados: usize,
    pub objetos_aplicados: u64,
    pub cofres_aplicados: u64,
    pub chunks_baixados: u64,
}

/// Resumo de um restore do zero (`atelier-restore/1`) a partir do Librarian.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultadoRestoreLibrarian {
    pub dono_id: String,
    pub device_id: String,
    pub workspaces_restaurados: Vec<String>,
    pub objetos_restaurados: u64,
    pub cofres_restaurados: u64,
    pub chunks_restaurados: u64,
    pub aposentados_restaurados: u64,
}

fn agora_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn gerar_hlc_sintetico(device_id: &str) -> String {
    let ms = u64::try_from(agora_ms().max(0)).unwrap_or(0);
    format!("{ms:016x}-0000-{device_id}")
}

fn eh_hlc_valido_librarian(hlc: &str) -> bool {
    let mut partes = hlc.splitn(3, '-');
    let (Some(wall), Some(logico), Some(dev)) = (partes.next(), partes.next(), partes.next()) else {
        return false;
    };
    let eh_hex = |t: &str, n: usize| {
        t.len() == n && t.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    eh_hex(wall, 16) && eh_hex(logico, 4) && !dev.is_empty() && dev.len() <= 128
}

/// Validador leve usado ao conectar a um Librarian cujo atestado será salvo/validado contra o log local.
struct ValidadorLibrarianCliente {
    caminho_catalogo: std::path::PathBuf,
    esperado_pub: Option<[u8; 32]>,
}

impl ValidadorConexao for ValidadorLibrarianCliente {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()> {
        if let Some(esp) = self.esperado_pub
            && esp != *device_pub
        {
            return Err(ErroRede::NaoAutorizado(
                "chave pública apresentada pelo Librarian difere da esperada".into(),
            ));
        }
        if atestado.papel != PapelDispositivo::Librarian {
            return Err(ErroRede::NaoAutorizado(
                "dispositivo remoto não possui papel 'librarian'".into(),
            ));
        }
        let val = ValidadorCatalogo::novo(self.caminho_catalogo.clone(), None, None);
        val.validar_par(device_pub, atestado)
    }
}

fn construir_objeto_ingestao_de_op_cifrada(
    escopo_id: &str,
    op_cifrada: &OpCifradaP1,
    hlc: &str,
    eh_tombstone: bool,
    remetente: &SigningKey,
) -> ResRede<ObjetoIngestaoLibrarian> {
    let cab_interno = desserializar_cabecalho(&op_cifrada.envelope_cifrado)?;
    let hash_envelope = *blake3::hash(&op_cifrada.envelope_cifrado).as_bytes();
    let hlc_efetivo = if eh_hlc_valido_librarian(hlc) {
        hlc.to_string()
    } else {
        gerar_hlc_sintetico("par")
    };
    let cabecalho = CabecalhoIngestaoLibrarian {
        escopo_id: escopo_id.to_string(),
        objeto_tag: cab_interno.objeto_tag,
        op_id: op_cifrada.op_id.clone(),
        seq: op_cifrada.seq,
        hlc: hlc_efetivo,
        eh_tombstone,
        chave_versao: cab_interno.chave_versao,
        key_id: cab_interno.key_id,
        compressao: cab_interno.compressao,
        hash_envelope,
        assinatura_ed25519: op_cifrada.assinatura_ed25519.clone(),
    };
    Ok(ObjetoIngestaoLibrarian::montar_assinado(
        cabecalho,
        op_cifrada.device_pub,
        remetente,
        op_cifrada.envelope_cifrado.clone(),
    ))
}

fn extrair_hashes_envelopes_autorizados_historico(
    eventos: &[EventoLogDispositivos],
) -> BTreeSet<[u8; 32]> {
    let mut set = BTreeSet::new();
    for ev in eventos {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&ev.payload_json)
            && let Some(arr) = val.get("envelopes_hashes").and_then(|v| v.as_array())
        {
            for item in arr {
                if let Ok(h) = serde_json::from_value::<[u8; 32]>(item.clone()) {
                    set.insert(h);
                }
            }
        }
    }
    set
}

fn construir_id_aposentado_librarian(workspace_id: &str, nome_arquivo: &str) -> Option<String> {
    let id = format!("{workspace_id}--{nome_arquivo}");
    let ok = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    ok.then_some(id)
}

fn dividir_ops_em_lotes_p1(
    workspace_id: &str,
    objetos: &[ObjetoServidoLibrarian],
) -> Vec<SyncOpsLote> {
    let mut ordenados: Vec<&ObjetoServidoLibrarian> = objetos.iter().collect();
    ordenados.sort_by(|a, b| {
        a.cabecalho
            .seq
            .cmp(&b.cabecalho.seq)
            .then_with(|| a.cabecalho.hlc.cmp(&b.cabecalho.hlc))
            .then_with(|| a.cabecalho.op_id.cmp(&b.cabecalho.op_id))
    });

    let mut lotes = Vec::new();
    let mut atual: Vec<OpCifradaP1> = Vec::new();
    let mut bytes_atual = 0usize;
    let mut chave_versao_atual = 1u32;

    let fechar = |lotes: &mut Vec<SyncOpsLote>, atual: &mut Vec<OpCifradaP1>, cv: u32| {
        if atual.is_empty() {
            return;
        }
        let seq_inicio = atual.first().map(|o| o.seq).unwrap_or(1);
        let seq_fim = atual.last().map(|o| o.seq).unwrap_or(seq_inicio).max(seq_inicio);
        lotes.push(SyncOpsLote {
            workspace_id: workspace_id.to_string(),
            chave_versao: cv,
            seq_inicio,
            seq_fim,
            mais_disponiveis: false,
            ops: std::mem::take(atual),
        });
    };

    for obj in ordenados {
        let tam = obj.envelope_cifrado.len();
        let op = OpCifradaP1 {
            op_id: obj.cabecalho.op_id.clone(),
            seq: obj.cabecalho.seq.max(1),
            device_pub: obj.device_pub,
            assinatura_ed25519: obj.cabecalho.assinatura_ed25519.clone(),
            envelope_cifrado: obj.envelope_cifrado.clone(),
        };
        let precisa_fechar = !atual.is_empty()
            && (atual.len() >= MAX_OPS_POR_LOTE
                || bytes_atual.saturating_add(tam) > MAX_BYTES_LOTE_CIFRADO
                || op.seq < atual.last().map(|o| o.seq).unwrap_or(0));
        if precisa_fechar {
            fechar(&mut lotes, &mut atual, chave_versao_atual);
            bytes_atual = 0;
        }
        if atual.is_empty() {
            chave_versao_atual = obj.cabecalho.chave_versao;
        }
        bytes_atual = bytes_atual.saturating_add(tam);
        atual.push(op);
    }
    fechar(&mut lotes, &mut atual, chave_versao_atual);
    lotes
}

// ------------------------------------------------------------------ Integração limpa no RedeGerente

impl RedeGerente {
    /// Lista todos os dispositivos `Librarian` ativos no catálogo local com seus endereços conhecidos.
    pub fn listar_librarians_conhecidos(&self) -> Vec<([u8; 32], String, Vec<SocketAddr>)> {
        let caminho = self.caminho_catalogo();
        if !caminho.exists() {
            return Vec::new();
        }
        let Ok(cat) = CatalogoDono::abrir(&caminho) else {
            return Vec::new();
        };
        let Ok(estado) = cat.reconstruir_estado_atual() else {
            return Vec::new();
        };
        let registros_cat = cat.listar_dispositivos().unwrap_or_default();
        let mapa_cat: HashMap<[u8; 32], Vec<String>> = registros_cat
            .into_iter()
            .map(|r| (r.device_pub, r.enderecos))
            .collect();

        let enderecos_cfg: BTreeMap<String, Vec<String>> = {
            let (cfg_arc, _) = self.estado_cfg_atual();
            let mut m = cfg_arc
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .preferencias
                .rede
                .enderecos_pares
                .clone();
            if !Arc::ptr_eq(&self.cfg, &cfg_arc) {
                let cfg_self = self.cfg.read().unwrap_or_else(|e| e.into_inner());
                for (id, lista) in &cfg_self.preferencias.rede.enderecos_pares {
                    let ent = m.entry(id.clone()).or_default();
                    for e in lista {
                        if !ent.contains(e) {
                            ent.push(e.clone());
                        }
                    }
                }
            }
            m
        };

        let mut out = Vec::new();
        for (pk, reg) in &estado.dispositivos {
            if reg.papel != PapelDispositivo::Librarian
                || reg.status != EstadoDispositivo::Ativo
                || estado.revogados.contains(pk)
            {
                continue;
            }
            let mut addrs = Vec::new();
            for s in mapa_cat.get(pk).into_iter().flatten() {
                if let Ok(a) = s.trim().parse::<SocketAddr>()
                    && !addrs.contains(&a)
                {
                    addrs.push(a);
                }
            }
            for s in enderecos_cfg.get(&reg.device_id).into_iter().flatten() {
                if let Ok(a) = s.trim().parse::<SocketAddr>()
                    && !addrs.contains(&a)
                {
                    addrs.push(a);
                }
            }
            if !addrs.is_empty() {
                out.push((*pk, reg.device_id.clone(), addrs));
            }
        }
        out
    }

    /// Registra o endereço de um `Librarian` já delegado no log, valida a conexão mTLS (`ALPN_REDE`),
    /// persiste seu atestado de vigência no `catalogo_dono.db` e guarda o endereço nos pares conhecidos.
    pub async fn registrar_e_conectar_librarian(
        self: &Arc<Self>,
        device_pub: [u8; 32],
        endereco: SocketAddr,
    ) -> ResRede<InfoLibrarianConectado> {
        let (device_id, cabeca_log) = {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let estado = cat.reconstruir_estado_atual()?;
            let reg = estado.dispositivos.get(&device_pub).ok_or_else(|| {
                ErroRede::NaoAutorizado("Librarian não consta no log assinado de dispositivos".into())
            })?;
            if reg.papel != PapelDispositivo::Librarian
                || reg.status != EstadoDispositivo::Ativo
                || estado.revogados.contains(&device_pub)
            {
                return Err(ErroRede::NaoAutorizado(
                    "dispositivo informado não é um Librarian ativo".into(),
                ));
            }
            (reg.device_id.clone(), estado.cabeca_log)
        };

        let identidade = self.identidade_transporte_async().await?;
        let validador = ValidadorLibrarianCliente {
            caminho_catalogo: self.caminho_catalogo(),
            esperado_pub: Some(device_pub),
        };
        let (mut sessao, par_pub, par_atestado) =
            conectar_librarian_rede(endereco, &identidade, &validador).await?;
        sessao.ping().await?;

        // Persiste o atestado do Librarian e seu endereço nos pares conhecidos.
        let addr_str = endereco.to_string();
        {
            let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            cat.salvar_atestado(&par_atestado)?;
            let mut enderecos = cat
                .obter_dispositivo(&par_pub)?
                .map(|r| r.enderecos)
                .unwrap_or_default();
            if !enderecos.contains(&addr_str) {
                enderecos.insert(0, addr_str.clone());
            }
            cat.atualizar_contato_dispositivo(&par_pub, &enderecos, &crate::db::agora())?;
        }
        self.salvar_endereco_par_em_config(&device_id, &addr_str);

        Ok(InfoLibrarianConectado {
            device_pub: par_pub,
            device_id,
            endereco,
            cabeca_log,
        })
    }

    fn salvar_endereco_par_em_config(&self, device_id: &str, endereco: &str) {
        let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
        let mut salvar = false;
        {
            let mut cfg = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
            let lista = cfg
                .preferencias
                .rede
                .enderecos_pares
                .entry(device_id.to_string())
                .or_default();
            if !lista.iter().any(|e| e == endereco) {
                lista.insert(0, endereco.to_string());
                salvar = true;
            }
            if salvar {
                let _ = workspace::salvar_em(&caminho_cfg, &cfg);
            }
        }
        if !Arc::ptr_eq(&self.cfg, &cfg_arc) {
            let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            let lista = cfg
                .preferencias
                .rede
                .enderecos_pares
                .entry(device_id.to_string())
                .or_default();
            if !lista.iter().any(|e| e == endereco) {
                lista.insert(0, endereco.to_string());
            }
        }
    }

    async fn abrir_sessao_librarian_disponivel(
        self: &Arc<Self>,
    ) -> ResRede<(
        SessaoLibrarianCliente<ClientTlsStream<TcpStream>>,
        [u8; 32],
        String,
        SocketAddr,
        AtestadoVigencia,
    )> {
        let conhecidos = self.listar_librarians_conhecidos();
        if conhecidos.is_empty() {
            return Err(ErroRede::Transporte(
                "nenhum Librarian conhecido/configurado neste dispositivo".into(),
            ));
        }
        let identidade = self.identidade_transporte_async().await?;
        let mut ultimo_erro = None;
        for (lib_pub, lib_id, enderecos) in conhecidos {
            let validador = ValidadorLibrarianCliente {
                caminho_catalogo: self.caminho_catalogo(),
                esperado_pub: Some(lib_pub),
            };
            for addr in enderecos {
                match conectar_librarian_rede(addr, &identidade, &validador).await {
                    Ok((sessao, par_pub, par_atestado)) => {
                        // Mantém o atestado do Librarian sempre atualizado no catálogo local.
                        if let Ok(mut cat) = CatalogoDono::abrir(&self.caminho_catalogo()) {
                            let _ = cat.salvar_atestado(&par_atestado);
                        }
                        return Ok((sessao, par_pub, lib_id, addr, par_atestado));
                    }
                    Err(e) => ultimo_erro = Some(e),
                }
            }
        }
        Err(ultimo_erro.unwrap_or_else(|| {
            ErroRede::Transporte("nenhum Librarian alcançável no momento".into())
        }))
    }

    /// Push Zero-Knowledge completo para o Librarian conectado:
    /// - Envia `log_dispositivos` e envelopes opacos (incluindo `R_pub`, nunca chaves em claro);
    /// - Replica objetos compactáveis de `catalogo_dono`, `bancada:<id>`, `cofre:<id>` (sem compressão)
    ///   e `canal:<id>`, todos cifrados com padding AEAD M1 (`VERSAO_FORMATO_PADDED`);
    /// - Envia chunks deduplicados (por `K_dedup`) e `aposentados/*.zip` cifrados com padding AEAD M1.
    pub async fn sincronizar_push_librarian(self: &Arc<Self>) -> ResRede<ResultadoPushLibrarian> {
        let (mut sessao, _lib_pub, _lib_id, _addr, _lib_atestado) =
            self.abrir_sessao_librarian_disponivel().await?;

        let g_prep = Arc::clone(self);
        let dados_push = tokio::task::spawn_blocking(move || g_prep.preparar_payload_push_librarian())
            .await
            .map_err(|e| ErroRede::Io(format!("falha preparando push ao Librarian: {e}")))??;

        let mut res = ResultadoPushLibrarian::default();

        if !dados_push.eventos_log.is_empty() {
            let (novos, _, _) = sessao.anexar_log(dados_push.eventos_log).await?;
            res.eventos_log_novos = novos;
        }
        if !dados_push.envelopes.is_empty() {
            let (novos, _) = sessao.enviar_envelopes(dados_push.envelopes).await?;
            res.envelopes_novos = novos;
        }
        if !dados_push.objetos.is_empty() {
            let (grav, _dup, _obs, comp) = sessao.enviar_objetos(dados_push.objetos).await?;
            res.objetos_gravados = grav;
            res.objetos_compactados = comp;
        }
        for (chunk_hash, blob) in dados_push.chunks {
            if sessao.enviar_chunk(chunk_hash, blob).await? {
                res.chunks_novos += 1;
            }
        }
        for (id_ap, blob) in dados_push.aposentados {
            sessao.enviar_aposentado(&id_ap, &blob).await?;
            res.aposentados_enviados += 1;
        }

        Ok(res)
    }

    fn preparar_payload_push_librarian(&self) -> ResRede<PayloadPushLibrarian> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
        })?;
        let estado = cat.reconstruir_estado_atual()?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente".into()))?;
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(format!("erro carregando device.toml: {e}")))?;

        let signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let proprio_pub = signing.verifying_key().to_bytes();

        let eventos_log = cat.listar_log_dispositivos()?;
        let envelopes = cat.listar_envelopes(None, None, None)?;

        let mut objetos: Vec<ObjetoIngestaoLibrarian> = Vec::new();
        let mut chunks: Vec<([u8; 32], Vec<u8>)> = Vec::new();
        let mut chunks_vistos: HashSet<[u8; 32]> = HashSet::new();
        let mut aposentados: Vec<(String, Vec<u8>)> = Vec::new();

        // 1. Escopo `catalogo_dono` (cifrado sob K_catalogo com padding AEAD M1).
        if let Ok((v_cat, k_cat_sim)) = escolher_chave_catalogo_envio(&anel, 0) {
            let minhas_workspaces = self.coletar_meus_workspaces_ativos(&cat);
            let meus_enderecos: Vec<String> = self
                .enderecos_ouvintes()
                .into_iter()
                .map(|a| a.to_string())
                .collect();
            let (mut payload_cat, seq_max_log) = montar_payload_catalogo_sync(
                &cat,
                0,
                None,
                PapelDispositivo::Par,
                &identidade.r_pub,
                &minhas_workspaces,
            )?;
            payload_cat.meus_enderecos = meus_enderecos;
            payload_cat.meus_workspaces_ativos = minhas_workspaces;
            let selado = selar_catalogo_sync_padded(
                &payload_cat,
                &k_cat_sim,
                v_cat,
                seq_max_log,
                &signing,
            )?;
            let cab_int = desserializar_cabecalho(&selado.payload_cifrado)?;
            let hash_env = *blake3::hash(&selado.payload_cifrado).as_bytes();
            let op_id = format!(
                "catalogo-sync-{}-{}",
                selado.seq_max_log,
                hex_minusculo(&hash_env[..6])
            );
            let cab = CabecalhoIngestaoLibrarian {
                escopo_id: "catalogo_dono".into(),
                objeto_tag: cab_int.objeto_tag,
                op_id,
                seq: selado.seq_max_log,
                hlc: gerar_hlc_sintetico(&dev.device_id),
                eh_tombstone: false,
                chave_versao: selado.chave_versao,
                key_id: cab_int.key_id,
                compressao: cab_int.compressao,
                hash_envelope: hash_env,
                assinatura_ed25519: selado.assinatura_ed25519,
            };
            objetos.push(ObjetoIngestaoLibrarian::montar_assinado(
                cab,
                selado.emissor_pub,
                &signing,
                selado.payload_cifrado,
            ));
        }

        // 2. Escopos `bancada:<id>`, chunks e `cofre:<id>` das bancadas habilitadas localmente.
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        for b in &workspaces_cfg {
            let Some(bid) = super::gerente::ler_workspace_id_existente(&b.caminho) else {
                continue;
            };
            if !self.workspace_habilitado_localmente(&bid) {
                continue;
            }
            let Some((v_banc, k_banc_bytes)) = anel.k_workspace_vigente(&bid) else {
                continue;
            };
            let k_banc = ChaveSimetrica::de_bytes(*k_banc_bytes);
            let escopo_banc = crate::contratos_v1::escopo_workspace(&bid);

            let arq_db = workspace::banco_da(&b.caminho);
            if arq_db.exists() {
                let conn = crate::db::abrir_conexao_sync(&arq_db, &dev)?;
                let _ = semear_sync_ops_iniciais(&conn, &dev, Some(Path::new(&b.caminho)));

                // Lê todas as sync_ops da bancada (paginando se necessário) e sela com padding AEAD M1.
                let mut apos_seq = 0i64;
                loop {
                    let ops = sync_log::ler_ops_desde(&conn, apos_seq, 500)?;
                    if ops.is_empty() {
                        break;
                    }
                    apos_seq = ops.last().map(|o| o.seq).unwrap_or(apos_seq);
                    for mut op in ops {
                        if op.autor.tipo == "humano" && op.autor.id == dev.device_id {
                            op.autor.id = identidade.dono_id.clone();
                        }
                        let op_cifrada = if op.device_id == dev.device_id {
                            selar_op_p1_padded(&bid, &op, &k_banc, v_banc, &signing)?
                        } else if let Some(sig) = op.assinatura.clone()
                            && let Some((autor_pub, versao_relay)) = resolver_autor_para_relay(
                                &estado,
                                &op.device_id,
                                &escopo_banc,
                                v_banc,
                            )
                        {
                            let k_relay = anel
                                .k_workspace_versao(&bid, versao_relay)
                                .map(|kb| ChaveSimetrica::de_bytes(*kb))
                                .unwrap_or_else(|| k_banc.clone());
                            if autor_pub == proprio_pub {
                                selar_op_p1_padded(&bid, &op, &k_relay, versao_relay, &signing)?
                            } else {
                                selar_op_p1_retransmitida_padded(
                                    &bid,
                                    &op,
                                    op.seq,
                                    autor_pub,
                                    sig,
                                    &k_relay,
                                    versao_relay,
                                )?
                            }
                        } else {
                            continue;
                        };
                        let eh_tombstone = op.tipo_op == "tombstone";
                        objetos.push(construir_objeto_ingestao_de_op_cifrada(
                            &escopo_banc,
                            &op_cifrada,
                            &op.hlc,
                            eh_tombstone,
                            &signing,
                        )?);
                    }
                }

                // Chunks de arquivos locais ativos + aposentados/*.zip cifrados com padding AEAD M1.
                let arquivos_ativos = sync_arquivos::listar_ativos_sob_prefixo(&conn, "")?;
                let pasta_banc = Path::new(&b.caminho);
                for arq in arquivos_ativos {
                    if arq.apagado_em.is_some() || arq.estado_local != "local" {
                        continue;
                    }
                    let rel_disco = arq.caminho_disco_rel();
                    let Ok(caminho_seguro) =
                        sync_arquivos::resolver_caminho_seguro_no_workspace(pasta_banc, rel_disco)
                    else {
                        continue;
                    };
                    let caminho_longo = sync_arquivos::caminho_longo_disco(&caminho_seguro);
                    if !caminho_longo.is_file() {
                        continue;
                    }
                    if sync_arquivos::eh_arquivo_aposentado_zip(&arq.caminho_relativo) {
                        let nome_zip = arq
                            .caminho_relativo
                            .rsplit('/')
                            .next()
                            .unwrap_or(&arq.caminho_relativo);
                        if let Some(id_ap) = construir_id_aposentado_librarian(&bid, nome_zip)
                            && let Ok(claro) = std::fs::read(&caminho_longo)
                        {
                            let cab = CabecalhoObjeto {
                                versao_formato: VERSAO_FORMATO_PADDED,
                                chave_versao: v_banc,
                                key_id: k_banc.key_id(),
                                compressao: Compressao::Nenhuma,
                                sinal_atencao: false,
                                objeto_tag: *blake3::hash(id_ap.as_bytes()).as_bytes(),
                            };
                            let aad = AadObjeto {
                                escopo_id: escopo_banc.clone(),
                                chave_versao: v_banc,
                                tipo_objeto: "aposentado".into(),
                                id_objeto: id_ap.clone(),
                            };
                            if let Ok(blob) = cifrar_objeto(k_banc.as_bytes(), &cab, &aad, &claro) {
                                aposentados.push((id_ap, blob));
                            }
                        }
                        continue;
                    }

                    let Ok(mut f) = File::open(&caminho_longo) else {
                        continue;
                    };
                    for (idx, chunk_info) in arq.chunks.iter().enumerate() {
                        let chunk_hash =
                            derivar_chunk_hash_librarian(k_banc.as_bytes(), &chunk_info.blake3);
                        if !chunks_vistos.insert(chunk_hash) {
                            continue;
                        }
                        let offset = (idx as u64).saturating_mul(TAMANHO_CHUNK_CARGA as u64);
                        if f.seek(SeekFrom::Start(offset)).is_err() {
                            break;
                        }
                        let mut buf =
                            Vec::with_capacity((chunk_info.tamanho as usize).min(TAMANHO_CHUNK_CARGA));
                        if (&f).take(TAMANHO_CHUNK_CARGA as u64).read_to_end(&mut buf).is_err() {
                            break;
                        }
                        if buf.len() != chunk_info.tamanho as usize {
                            continue;
                        }
                        let (hash_selado, blob) = selar_chunk_librarian(
                            &bid,
                            &arq.caminho_relativo,
                            &buf,
                            &k_banc,
                            v_banc,
                        )?;
                        chunks.push((hash_selado, blob));
                    }
                }
            }

            // Cofre da bancada (`cofre:<bid>` — estritamente sem compressão e com padding AEAD M1).
            let arq_cofre = Path::new(&b.caminho).join(cofre::ARQUIVO);
            if arq_cofre.exists()
                && let Some((v_cof, k_cof)) = anel.k_cofre_sync_vigente(&bid)
                && let Ok(conn_cof) = cofre::abrir_com_device(&b.caminho, &dev)
            {
                let escopo_cof = crate::contratos_v1::escopo_cofre(&bid);
                let mut apos_seq = 0i64;
                loop {
                    let ops = cofre::ler_ops_cofre_desde(&conn_cof, apos_seq, 500)?;
                    if ops.is_empty() {
                        break;
                    }
                    apos_seq = ops.last().map(|o| o.seq).unwrap_or(apos_seq);
                    for mut op in ops {
                        let op_cifrada = if op.device_id == dev.device_id {
                            normalizar_autor_local_para_dono(&mut op, &dev.device_id, &identidade.dono_id);
                            selar_op_cofre_padded(&bid, &op, &anel, &signing)?.1
                        } else if let Some(sig) = op.assinatura.clone()
                            && let Some((autor_pub, versao_relay)) = resolver_autor_para_relay(
                                &estado,
                                &op.device_id,
                                &escopo_cof,
                                v_cof,
                            )
                        {
                            let k_relay = anel
                                .k_cofre_sync_versao(&bid, versao_relay)
                                .unwrap_or(k_cof);
                            selar_op_cofre_retransmitida_padded(
                                &bid,
                                &op,
                                op.seq,
                                autor_pub,
                                sig,
                                k_relay,
                                versao_relay,
                            )?
                        } else {
                            continue;
                        };
                        let eh_tombstone = op.tipo_op == "tombstone";
                        objetos.push(construir_objeto_ingestao_de_op_cifrada(
                            &escopo_cof,
                            &op_cifrada,
                            &op.hlc,
                            eh_tombstone,
                            &signing,
                        )?);
                    }
                }
            }
        }

        // 3. Escopos `canal:<uuid>` (Chat/Swarm) quando o banco do chat está isolado ou presente.
        let acesso_chat = self
            .sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acesso();
        let tem_chat_local =
            acesso_chat.eh_isolado() || self.pasta_atelier.join("chat.db").exists();
        if tem_chat_local && !anel.k_canal.is_empty() {
            let _ = acesso_chat.com(|conn_chat| {
                let canais = crate::conversa::chat::sync::listar_canais_sincronizaveis(conn_chat)?;
                for cid in canais {
                    if anel.k_canal_vigente(&cid).is_none() {
                        continue;
                    }
                    let escopo_c = sync_chat::escopo_canal(&cid);
                    let mut apos = 0i64;
                    loop {
                        let ops = crate::conversa::chat::sync::listar_ops_canal_desde(
                            conn_chat, &cid, apos, 500,
                        )?;
                        if ops.is_empty() {
                            break;
                        }
                        apos = ops.last().map(|o| o.seq).unwrap_or(apos);
                        for op in ops {
                            if let Ok((_, op_cif)) = selar_op_chat_padded(
                                &op,
                                &identidade.dono_id,
                                &dev.device_id,
                                &anel,
                                &signing,
                            ) && let Ok(obj_ing) = construir_objeto_ingestao_de_op_cifrada(
                                &escopo_c,
                                &op_cif,
                                &op.hlc,
                                op.operacao == "tombstone",
                                &signing,
                            ) {
                                objetos.push(obj_ing);
                            }
                        }
                    }
                }
                Ok(())
            });
        }

        Ok(PayloadPushLibrarian {
            eventos_log,
            envelopes,
            objetos,
            chunks,
            aposentados,
        })
    }

    /// Fallback `par > librarian` de P1 + arquivos: baixa log, envelopes, catálogo, objetos P1/Cofre
    /// e chunks faltantes diretamente do Librarian conectado (útil quando todos os demais `Par`es estão offline).
    pub async fn puxar_do_librarian(self: &Arc<Self>) -> ResRede<ResultadoPullLibrarian> {
        let (mut sessao, _lib_pub, lib_id, _addr, _lib_atestado) =
            self.abrir_sessao_librarian_disponivel().await?;

        let mut res = ResultadoPullLibrarian::default();

        // 1. Baixa e mescla log de dispositivos.
        let eventos_remotos = sessao.baixar_log().await?;
        if !eventos_remotos.is_empty() {
            let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let identidade = cat.obter_identidade()?.ok_or_else(|| {
                ErroRede::Invalido("identidade ausente no catálogo local".into())
            })?;
            let locais = cat.listar_log_dispositivos()?;
            let agora = agora_unix();
            match mesclar_cadeias(&identidade.raiz_pub, &locais, &eventos_remotos) {
                Ok(ResultadoMescla::Convergiu { eventos, .. }) => {
                    if eventos.len() > locais.len() || eventos != locais {
                        let novos = eventos.len().saturating_sub(locais.len());
                        cat.reaplicar_log(&eventos, agora)?;
                        self.invalidar_cache_seguranca_carga();
                        res.eventos_log_novos = novos;
                    }
                }
                Ok(ResultadoMescla::RebaseDisjunto { cadeia_vencedora, .. }) => {
                    let novos = cadeia_vencedora.len().saturating_sub(locais.len());
                    cat.reaplicar_log(&cadeia_vencedora, agora)?;
                    self.invalidar_cache_seguranca_carga();
                    res.eventos_log_novos = novos;
                }
                Ok(ResultadoMescla::Conflito { motivo, .. }) => {
                    return Err(ErroRede::ConflitoLog(motivo));
                }
                Err(e) => return Err(e),
            }
        }

        // 2. Baixa e aplica envelopes destinados a este dispositivo.
        let meu_x25519 = {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let id = cat.obter_identidade()?.ok_or_else(|| {
                ErroRede::Invalido("identidade ausente no catálogo local".into())
            })?;
            let anel = self
                .chaveiro
                .carregar_anel(&id.dono_id)?
                .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente".into()))?;
            anel.device_x25519_pub()
        };
        let envelopes_rem = sessao.baixar_envelopes(Some(meu_x25519)).await?;
        if !envelopes_rem.is_empty() {
            res.envelopes_aplicados = self.aplicar_envelopes_recebidos(&envelopes_rem).await?;
        }

        // 3. Lista escopos disponíveis no Librarian e baixa catálogo + bancadas + cofres.
        let escopos = sessao.listar_escopos().await?;
        let mut objetos_por_escopo: BTreeMap<String, Vec<ObjetoServidoLibrarian>> = BTreeMap::new();
        for esc in &escopos {
            let lista = sessao.baixar_objetos_escopo(&esc.escopo_id).await?;
            objetos_por_escopo.insert(esc.escopo_id.clone(), lista);
        }

        // 4. Aplica `catalogo_dono` se presente.
        if let Some(objs_cat) = objetos_por_escopo.get("catalogo_dono")
            && let Some(mais_recente) = objs_cat.iter().max_by_key(|o| o.cabecalho.seq)
        {
            let g_cat = Arc::clone(self);
            let obj_clone = mais_recente.clone();
            tokio::task::spawn_blocking(move || g_cat.aplicar_objeto_catalogo_do_librarian(&obj_clone))
                .await
                .map_err(|e| ErroRede::Io(format!("falha aplicando catálogo do Librarian: {e}")))??;
        }

        // 5. Aplica objetos de cada `bancada:<id>` e `cofre:<id>`.
        let g_ap = Arc::clone(self);
        let lib_id_ap = lib_id.clone();
        let (objs_ap, cofs_ap) = tokio::task::spawn_blocking(move || {
            g_ap.aplicar_objetos_workspaces_e_cofres_do_librarian(&lib_id_ap, &objetos_por_escopo)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha aplicando objetos do Librarian: {e}")))??;
        res.objetos_aplicados = objs_ap;
        res.cofres_aplicados = cofs_ap;

        // 6. Reconcilia P2 pendentes e baixa chunks ausentes usando a mesma sessão do Librarian!
        let g_p2 = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || g_p2.enfileirar_p2_pendentes_todos_workspaces()).await;
        res.chunks_baixados = self.baixar_chunks_com_sessao_librarian(&mut sessao).await?;

        Ok(res)
    }

    fn aplicar_objeto_catalogo_do_librarian(&self, obj: &ObjetoServidoLibrarian) -> ResRede<()> {
        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade ausente no catálogo local".into())
        })?;
        let estado = cat.reconstruir_estado_atual()?;
        let mut anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente".into()))?;
        let chaves_cat: HashMap<u32, ChaveSimetrica> = anel
            .k_catalogo
            .iter()
            .map(|(&v, k)| (v, ChaveSimetrica::de_bytes(*k)))
            .collect();

        let selado = CatalogoSyncSelado {
            payload_cifrado: obj.envelope_cifrado.clone(),
            chave_versao: obj.cabecalho.chave_versao,
            seq_max_log: obj.cabecalho.seq,
            emissor_pub: obj.device_pub,
            assinatura_ed25519: obj.cabecalho.assinatura_ed25519.clone(),
        };
        let payload = abrir_e_validar_catalogo_sync(
            &selado,
            &obj.device_pub,
            |v| chaves_cat.get(&v),
            &estado,
            &identidade.dono_id,
            &identidade.raiz_pub,
            &identidade.r_pub,
        )?;
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(format!("erro carregando device.toml: {e}")))?;
        let res_ap = aplicar_payload_catalogo_sync(
            &mut cat,
            &mut anel,
            &payload,
            PapelDispositivo::Par,
            agora_unix(),
        )?;
        if res_ap.anel_atualizado {
            self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
        }
        let workspaces_rede = cat.obter_ou_listar_workspaces_sync()?;
        let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
        {
            let mut cfg = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
            let conc = conciliar_workspaces_com_config(
                &self.pasta_atelier,
                &mut cfg,
                &cat,
                &workspaces_rede,
                &dev,
            )?;
            if conc.config_mudou {
                let _ = workspace::salvar_em(&caminho_cfg, &cfg);
                if !Arc::ptr_eq(&self.cfg, &cfg_arc) {
                    let mut cfg_self = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                    cfg_self.workspaces = cfg.workspaces.clone();
                }
            }
        }
        self.invalidar_cache_seguranca_carga();
        Ok(())
    }

    fn aplicar_objetos_workspaces_e_cofres_do_librarian(
        &self,
        peer_label: &str,
        objetos_por_escopo: &BTreeMap<String, Vec<ObjetoServidoLibrarian>>,
    ) -> ResRede<(u64, u64)> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade ausente no catálogo local".into())
        })?;
        let estado = cat.reconstruir_estado_atual()?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente".into()))?;
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(format!("erro carregando device.toml: {e}")))?;

        let mut total_objs = 0u64;
        let mut total_cofres = 0u64;

        for (escopo, lista) in objetos_por_escopo {
            if lista.is_empty() {
                continue;
            }
            if let Some(bid) = escopo.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE) {
                if !self.workspace_habilitado_localmente(bid) {
                    continue;
                }
                let Some((_, caminho_banc, _)) = self.resolver_workspace_por_chave_ou_id(bid) else {
                    continue;
                };
                let Some(mapa_k) = anel.k_workspace.get(bid) else {
                    continue;
                };
                let chaves_banc: HashMap<u32, ChaveSimetrica> = mapa_k
                    .iter()
                    .map(|(&v, k)| (v, ChaveSimetrica::de_bytes(*k)))
                    .collect();
                let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho_banc), &dev)?;
                let pasta_banc = Path::new(&caminho_banc);

                // Separa objetos <= MAX_BYTES_OP_UNICA_CIFRADA (lote normal) dos eventuais > 2.8 MiB (4 MiB padded).
                let mut normais = Vec::new();
                let mut grandes = Vec::new();
                for o in lista {
                    if o.envelope_cifrado.len() <= MAX_BYTES_OP_UNICA_CIFRADA {
                        normais.push(o.clone());
                    } else {
                        grandes.push(o);
                    }
                }
                let agora_ms_u64 = agora_ms();
                let agora_ms_i64 = i64::try_from(agora_ms_u64).unwrap_or(i64::MAX);
                for lote in dividir_ops_em_lotes_p1(bid, &normais) {
                    let r = aplicar_lote_remoto_com_supressao(
                        &conn,
                        Some(pasta_banc),
                        bid,
                        peer_label,
                        &dev,
                        &lote,
                        |v| chaves_banc.get(&v),
                        &estado,
                        &identidade.dono_id,
                        agora_ms_i64,
                        Some(&self.supressao_eco),
                    )?;
                    total_objs += u64::from(r.aplicadas);
                }
                for obj_g in grandes {
                    let op_cif = OpCifradaP1 {
                        op_id: obj_g.cabecalho.op_id.clone(),
                        seq: obj_g.cabecalho.seq.max(1),
                        device_pub: obj_g.device_pub,
                        assinatura_ed25519: obj_g.cabecalho.assinatura_ed25519.clone(),
                        envelope_cifrado: obj_g.envelope_cifrado.clone(),
                    };
                    if let OpP1Validada::Permitida { op, .. } = abrir_e_validar_op_p1_detalhada(
                        bid,
                        &op_cif,
                        |v| chaves_banc.get(&v),
                        &estado,
                        &identidade.dono_id,
                        agora_ms_i64,
                    )? {
                        let _ = crate::sync::aplicador::aplicar_op_remota(
                            &conn,
                            &op,
                            &dev,
                            agora_ms_u64,
                            Some(pasta_banc),
                        )?;
                        total_objs += 1;
                    }
                }
            } else if let Some(bid) = escopo.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_COFRE_WIRE) {
                if !self.workspace_habilitado_localmente(bid) {
                    continue;
                }
                let Some((_, caminho_banc, _)) = self.resolver_workspace_por_chave_ou_id(bid) else {
                    continue;
                };
                if !anel.k_cofre_sync.contains_key(bid) {
                    continue;
                }
                let conn_cof = cofre::abrir_com_device(&caminho_banc, &dev)?;
                // Agrupa por autor (`device_pub` = Par ativo que emitiu a op) para validar política de papel.
                let mut por_autor: BTreeMap<[u8; 32], Vec<&ObjetoServidoLibrarian>> = BTreeMap::new();
                for o in lista {
                    por_autor.entry(o.device_pub).or_default().push(o);
                }
                for (autor_pub, grupo) in por_autor {
                    let autor_device_id = estado
                        .dispositivos
                        .get(&autor_pub)
                        .map(|r| r.device_id.as_str())
                        .unwrap_or(peer_label);
                    let mut grupo_ord = grupo;
                    grupo_ord.sort_by_key(|o| o.cabecalho.seq);
                    for sub in grupo_ord.chunks(MAX_OPS_POR_LOTE) {
                        let ops: Vec<OpCifradaP1> = sub
                            .iter()
                            .map(|o| OpCifradaP1 {
                                op_id: o.cabecalho.op_id.clone(),
                                seq: o.cabecalho.seq.max(1),
                                device_pub: o.device_pub,
                                assinatura_ed25519: o.cabecalho.assinatura_ed25519.clone(),
                                envelope_cifrado: o.envelope_cifrado.clone(),
                            })
                            .collect();
                        let seq_inicio = ops.first().map(|o| o.seq).unwrap_or(1);
                        let seq_fim = ops.last().map(|o| o.seq).unwrap_or(seq_inicio).max(seq_inicio);
                        let chave_versao = sub.first().map(|o| o.cabecalho.chave_versao).unwrap_or(1);
                        let lote_cofre = LoteCofre {
                            workspace_id: bid.to_string(),
                            chave_versao,
                            seq_inicio,
                            seq_fim,
                            mais_disponiveis: false,
                            ops,
                        };
                        let r = aplicar_lote_cofre_remoto(
                            &conn_cof,
                            bid,
                            &autor_pub,
                            autor_device_id,
                            &dev,
                            &lote_cofre,
                            &anel,
                            &estado,
                            &identidade.dono_id,
                            i64::try_from(agora_ms()).unwrap_or(i64::MAX),
                        )?;
                        total_cofres += u64::from(r.aplicadas);
                    }
                }
            } else if let Some(cid) = escopo.strip_prefix(PREFIXO_ESCOPO_CANAL) {
                if !anel.k_canal.contains_key(cid) {
                    continue;
                }
                let acesso_chat = self
                    .sync_chat
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .acesso();
                if !acesso_chat.eh_isolado() && !self.pasta_atelier.join("chat.db").exists() {
                    continue;
                }
                let agora_ms_i64 = i64::try_from(agora_ms()).unwrap_or(i64::MAX);
                let mut abertas = Vec::new();
                for o in lista {
                    let op_cif = OpCifradaP1 {
                        op_id: o.cabecalho.op_id.clone(),
                        seq: o.cabecalho.seq.max(1),
                        device_pub: o.device_pub,
                        assinatura_ed25519: o.cabecalho.assinatura_ed25519.clone(),
                        envelope_cifrado: o.envelope_cifrado.clone(),
                    };
                    if let DecisaoOpChat::Valida(aberta) = abrir_e_validar_op_chat_classificado(
                        cid,
                        &o.device_pub,
                        &op_cif,
                        &anel,
                        &estado,
                        &identidade.dono_id,
                        &dev.device_id,
                        agora_ms_i64,
                    ) {
                        abertas.push(aberta.op);
                    }
                }
                if !abertas.is_empty() {
                    let _ = acesso_chat.com(|conn_chat| {
                        let r = crate::conversa::chat::sync::aplicar_lote_remoto(
                            conn_chat,
                            cid,
                            &dev.device_id,
                            &abertas,
                        )?;
                        total_objs += u64::from(r.aplicadas);
                        Ok(())
                    });
                }
            }
        }

        Ok((total_objs, total_cofres))
    }

    /// Fallback `par > librarian` para chunks P0/P2: chamado automaticamente por `bombear_fila_carga`
    /// quando nenhum `Par` online está disponível/autorizado para os chunks pendentes.
    pub(super) async fn baixar_chunks_pendentes_do_librarian(self: &Arc<Self>) -> ResRede<u64> {
        let tem_pendentes = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tem_pendentes();
        if !tem_pendentes {
            return Ok(0);
        }
        if self.listar_librarians_conhecidos().is_empty() {
            return Ok(0);
        }
        let (mut sessao, _lib_pub, _lib_id, _addr, _atestado) =
            self.abrir_sessao_librarian_disponivel().await?;
        self.baixar_chunks_com_sessao_librarian(&mut sessao).await
    }

    async fn baixar_chunks_com_sessao_librarian(
        self: &Arc<Self>,
        sessao: &mut SessaoLibrarianCliente<ClientTlsStream<TcpStream>>,
    ) -> ResRede<u64> {
        let _guard = self.librarian_carga_lock.lock().await;
        let cache = {
            let g = Arc::clone(self);
            tokio::task::spawn_blocking(move || g.obter_cache_seguranca_carga())
                .await
                .map_err(|e| ErroRede::Io(format!("falha ao carregar cache de carga: {e}")))??
        };
        let workspaces_habilitados: HashSet<String> = cache
            .anel
            .k_workspace
            .keys()
            .filter(|bid| self.workspace_habilitado_localmente(bid))
            .cloned()
            .collect();
        if workspaces_habilitados.is_empty() {
            return Ok(0);
        }

        // Usa uma chave sintética fixa para reservar slots da FilaCarga durante o fallback síncrono.
        let lib_slot_pub = [0xFEu8; 32];
        let mut baixados = 0u64;

        loop {
            let prox = self
                .fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .proximo_chunk_a_pedir(lib_slot_pub, &workspaces_habilitados);
            let Some(sel) = prox else {
                break;
            };

            let Some((_, caminho_banc, _)) = self.resolver_workspace_por_chave_ou_id(&sel.workspace_id)
            else {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_pedido_em_voo(sel.pedido_id, Some(lib_slot_pub));
                continue;
            };
            let arq_opt = {
                let arq_db = workspace::banco_da(&caminho_banc);
                Connection::open_with_flags(
                    &arq_db,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .ok()
                .and_then(|conn| sync_arquivos::buscar_por_uuid(&conn, &sel.arquivo_uuid).ok().flatten())
            };
            let Some(arq) = arq_opt else {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_pedido_em_voo(sel.pedido_id, Some(lib_slot_pub));
                continue;
            };
            let Some(chunk_info) = arq.chunks.get(sel.indice_chunk as usize) else {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_pedido_em_voo(sel.pedido_id, Some(lib_slot_pub));
                continue;
            };
            let Some(mapa_k) = cache.anel.k_workspace.get(&sel.workspace_id) else {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_pedido_em_voo(sel.pedido_id, Some(lib_slot_pub));
                continue;
            };
            let chaves_sim: HashMap<u32, ChaveSimetrica> = mapa_k
                .iter()
                .map(|(&v, k)| (v, ChaveSimetrica::de_bytes(*k)))
                .collect();

            // Tenta da versão mais recente para a mais antiga da chave da bancada (anel histórico).
            let mut versoes: Vec<u32> = mapa_k.keys().copied().collect();
            versoes.sort_unstable_by(|a, b| b.cmp(a));
            let mut dados_chunk: Option<Vec<u8>> = None;
            for v in versoes {
                let k = &chaves_sim[&v];
                let chunk_hash = derivar_chunk_hash_librarian(k.as_bytes(), &chunk_info.blake3);
                if let Ok(Some(blob)) = sessao.ler_chunk(chunk_hash).await
                    && let Ok(dec) = abrir_chunk_librarian(
                        &sel.workspace_id,
                        &chunk_hash,
                        chunk_info.tamanho,
                        &chunk_info.blake3,
                        &blob,
                        |ver| chaves_sim.get(&ver),
                    )
                {
                    dados_chunk = Some(dec);
                    break;
                }
            }

            let Some(dados) = dados_chunk else {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_pedido_em_voo(sel.pedido_id, Some(lib_slot_pub));
                continue;
            };

            let tam_chunk = dados.len() as u64;
            let pasta_at = self.pasta_atelier.clone();
            let bid = sel.workspace_id.clone();
            let uuid = sel.arquivo_uuid.clone();
            let cam_rel = sel.caminho_relativo.clone();
            let sha = sel.sha256_total.clone();
            let total_chunks = arq.chunks.len() as u32;
            let tam_total = arq.tamanho_bytes;
            let idx = sel.indice_chunk;
            let grav = tokio::task::spawn_blocking(move || {
                gravar_chunk_staging(
                    &pasta_at,
                    &bid,
                    &uuid,
                    &cam_rel,
                    &sha,
                    tam_total,
                    total_chunks,
                    idx,
                    &dados,
                )
            })
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao gravar staging do Librarian: {e}")))?;

            if grav.is_err() {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_pedido_em_voo(sel.pedido_id, None);
                continue;
            }

            baixados += 1;
            let concluido = self
                .fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .marcar_chunk_concluido(sel.pedido_id, tam_chunk);
            if let Some((_, _, _, _, true)) = concluido {
                let prontos = self
                    .fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .listar_prontas_para_finalizar();
                for item in prontos {
                    self.finalizar_staging_e_notificar(item).await;
                }
            }
        }

        // Finaliza quaisquer arquivos remanescentes já completos (ex.: 0 bytes).
        let prontos: Vec<ItemFilaCarga> = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listar_prontas_para_finalizar();
        for item in prontos {
            self.finalizar_staging_e_notificar(item).await;
        }

        Ok(baixados)
    }

    /// Renova o atestado de vigência de 180d usando a testemunha do Librarian quando pares estiverem offline.
    ///
    /// Se `forcar == false`, só renova quando `precisa_renovar(&atestado_atual, agora)` for `true` (>= 7 dias).
    pub async fn renovar_vigencia_via_librarian(
        self: &Arc<Self>,
        agora_override: Option<i64>,
        forcar: bool,
    ) -> ResRede<AtestadoVigencia> {
        let agora = agora_override.unwrap_or_else(agora_unix);
        let atestado_parcial = {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let identidade = cat.obter_identidade()?.ok_or_else(|| {
                ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
            })?;
            let estado = cat.reconstruir_estado_atual()?;
            let anel = self
                .chaveiro
                .carregar_anel(&identidade.dono_id)?
                .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente".into()))?;
            let device_pub = anel.device_ed25519_pub();
            if !forcar {
                let reg_at = cat.obter_atestado(&device_pub)?.ok_or_else(|| {
                    ErroRede::VigenciaInvalida("atestado local ausente no catálogo".into())
                })?;
                if !precisa_renovar(&reg_at.atestado, agora) {
                    return Ok(reg_at.atestado);
                }
            }
            let reg = estado.dispositivos.get(&device_pub).ok_or_else(|| {
                ErroRede::NaoAutorizado("dispositivo local não consta no log assinado".into())
            })?;
            let signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
            criar_atestado_renovacao(
                &identidade.dono_id,
                reg.papel,
                reg.capacidades.clone(),
                estado.cabeca_log,
                agora,
                &signing,
            )?
        };

        let (mut sessao, _lib_pub, _lib_id, _addr, _lib_atestado) =
            self.abrir_sessao_librarian_disponivel().await?;
        let renovado = sessao.pedir_testemunha(atestado_parcial).await?;
        self.aplicar_atestado_renovado(renovado.clone(), agora).await?;

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "vigencia_renovada",
            "emitido_em": renovado.emitido_em,
            "expira_em": renovado.expira_em,
            "via": "librarian",
        }));
        Ok(renovado)
    }

    /// Restore do zero (`ALPN atelier-restore/1`): autentica um PC virgem (pasta vazia, sem
    /// `atelier.db` nem `catalogo_dono.db`) usando apenas a Chave de Recuperação e o endereço do
    /// Librarian, baixa e verifica o log, abre os envelopes de `R_pub`, delega este novo dispositivo
    /// com a raiz, decifra catálogo/bancadas/cofres/arquivos e zera a raiz da RAM imediatamente.
    pub async fn restaurar_do_librarian(
        self: &Arc<Self>,
        codigo_recuperacao: &str,
        endereco_librarian: SocketAddr,
        nome_dispositivo: &str,
        interfaces: Option<Vec<String>>,
        porta: Option<u16>,
    ) -> ResRede<ResultadoRestoreLibrarian> {
        self.chaveiro_diagnosticar_async().await?;
        if self.caminho_catalogo().exists() {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            if cat.obter_identidade()?.is_some() {
                return Err(ErroRede::ConflitoLog(
                    "este computador já pertence a uma Rede Pessoal; restore do zero exige pasta virgem".into(),
                ));
            }
        }

        let semente = SementeOffline::de_codigo(codigo_recuperacao)?;
        let raiz = semente.derivar_raiz();
        let dono_id = raiz.dono_id();
        let raiz_pub = raiz.dono_pub();
        let r_pub = raiz.r_pub();
        let agora_secs = agora_unix();

        // 1. Conecta via `atelier-restore/1`, baixa o pacote inteiro e valida o Librarian contra o log assinado.
        let mut sessao_restore = conectar_librarian_restore(endereco_librarian, &raiz).await?;
        let (pacote, estado_log) = sessao_restore
            .baixar_e_verificar_pacote(&raiz, agora_secs)
            .await?;

        // 2. Abre os envelopes destinados a `R_pub`, conferindo pertencimento ao histórico do log assinado.
        let hashes_autorizados_hist =
            extrair_hashes_envelopes_autorizados_historico(&pacote.eventos_log);
        let mut k_rede_map: BTreeMap<u32, [u8; 32]> = BTreeMap::new();
        let mut k_catalogo_map: BTreeMap<u32, [u8; 32]> = BTreeMap::new();
        let mut k_workspace_map: BTreeMap<String, BTreeMap<u32, [u8; 32]>> = BTreeMap::new();
        let mut k_cofre_map: BTreeMap<String, BTreeMap<u32, [u8; 32]>> = BTreeMap::new();
        let mut k_canal_map: BTreeMap<String, BTreeMap<u32, [u8; 32]>> = BTreeMap::new();

        for env in &pacote.envelopes {
            if env.destinatario_pub != r_pub {
                continue;
            }
            if !hashes_autorizados_hist.is_empty()
                && !hashes_autorizados_hist.contains(&env.hash_blake3)
            {
                return Err(ErroRede::AssinaturaInvalida(format!(
                    "envelope '{}' v{} de R_pub não consta no log assinado de dispositivos",
                    env.escopo_id, env.chave_versao
                )));
            }
            let chave = raiz.abrir_envelope_recuperacao(env)?;
            match env.tipo_chave {
                TipoChave::Rede => {
                    k_rede_map.insert(env.chave_versao, *chave.as_bytes());
                }
                TipoChave::Catalogo => {
                    k_catalogo_map.insert(env.chave_versao, *chave.as_bytes());
                }
                TipoChave::Workspace => {
                    if let Some(bid) = env.escopo_id.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE) {
                        k_workspace_map
                            .entry(bid.to_string())
                            .or_default()
                            .insert(env.chave_versao, *chave.as_bytes());
                    }
                }
                TipoChave::CofreSync => {
                    if let Some(bid) = env.escopo_id.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_COFRE_WIRE) {
                        k_cofre_map
                            .entry(bid.to_string())
                            .or_default()
                            .insert(env.chave_versao, *chave.as_bytes());
                    }
                }
                TipoChave::Canal => {
                    if let Some(cid) = env.escopo_id.strip_prefix(PREFIXO_ESCOPO_CANAL) {
                        k_canal_map
                            .entry(cid.to_string())
                            .or_default()
                            .insert(env.chave_versao, *chave.as_bytes());
                    }
                }
            }
        }
        if k_rede_map.is_empty() {
            return Err(ErroRede::Cripto(
                "nenhum envelope de K_rede para R_pub encontrado no Librarian".into(),
            ));
        }

        // 3. Gera nova encarnação do dispositivo virgem (novo device_id + chaves Ed25519/X25519).
        let mut dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(format!("erro criando device.toml no restore: {e}")))?;
        if !nome_dispositivo.trim().is_empty() {
            dev.nome = nome_dispositivo.trim().to_string();
        }

        let mut ed_priv = Zeroizing::new([0u8; 32]);
        let mut x_priv = Zeroizing::new([0u8; 32]);
        getrandom::getrandom(&mut *ed_priv)
            .map_err(|e| ErroRede::Cripto(format!("CSPRNG indisponível: {e}")))?;
        getrandom::getrandom(&mut *x_priv)
            .map_err(|e| ErroRede::Cripto(format!("CSPRNG indisponível: {e}")))?;
        let device_signing = SigningKey::from_bytes(&ed_priv);
        let device_pub = device_signing.verifying_key().to_bytes();
        let device_x25519_pub = PublicKey::from(&StaticSecret::from(*x_priv)).to_bytes();

        let anel = AnelChavesRede {
            device_ed25519_priv: *ed_priv,
            device_x25519_priv: *x_priv,
            k_rede: k_rede_map,
            k_catalogo: k_catalogo_map,
            k_workspace: k_workspace_map,
            k_cofre_sync: k_cofre_map,
            k_canal: k_canal_map,
        };

        // 4. Re-sela envelopes para o novo dispositivo e emite evento `Delegar` assinado pela raiz.
        let mut envelopes_novo_pc = Vec::new();
        let mut chaves_versao: BTreeMap<String, u32> = BTreeMap::new();
        if let Some((&v, k)) = anel.k_rede.iter().next_back() {
            chaves_versao.insert("rede".into(), v);
            envelopes_novo_pc.push(criar_envelope_chave(
                "rede",
                v,
                TipoChave::Rede,
                &device_x25519_pub,
                k,
            )?);
        }
        if let Some((&v, k)) = anel.k_catalogo.iter().next_back() {
            chaves_versao.insert("catalogo_dono".into(), v);
            envelopes_novo_pc.push(criar_envelope_chave(
                "catalogo_dono",
                v,
                TipoChave::Catalogo,
                &device_x25519_pub,
                k,
            )?);
        }
        for (bid, mapa) in &anel.k_workspace {
            let esc = crate::contratos_v1::escopo_workspace(&bid);
            if let Some((&v_max, _)) = mapa.iter().next_back() {
                chaves_versao.insert(esc.clone(), v_max);
            }
            for (&v, k) in mapa {
                envelopes_novo_pc.push(criar_envelope_chave(
                    &esc,
                    v,
                    TipoChave::Workspace,
                    &device_x25519_pub,
                    k,
                )?);
            }
        }
        for (bid, mapa) in &anel.k_cofre_sync {
            let esc = crate::contratos_v1::escopo_cofre(&bid);
            if let Some((&v_max, _)) = mapa.iter().next_back() {
                chaves_versao.insert(esc.clone(), v_max);
            }
            for (&v, k) in mapa {
                envelopes_novo_pc.push(criar_envelope_chave(
                    &esc,
                    v,
                    TipoChave::CofreSync,
                    &device_x25519_pub,
                    k,
                )?);
            }
        }
        for (cid, mapa) in &anel.k_canal {
            let esc = format!("{PREFIXO_ESCOPO_CANAL}{cid}");
            if let Some((&v_max, _)) = mapa.iter().next_back() {
                chaves_versao.insert(esc.clone(), v_max);
            }
            for (&v, k) in mapa {
                envelopes_novo_pc.push(criar_envelope_chave(
                    &esc,
                    v,
                    TipoChave::Canal,
                    &device_x25519_pub,
                    k,
                )?);
            }
        }

        let payload_del = PayloadDelegar {
            device_id: dev.device_id.clone(),
            x25519_pub: device_x25519_pub,
            nome: dev.nome.clone(),
            papel: PapelDispositivo::Par,
            capacidades: vec!["admin".into()],
            os: os_normalizado().to_string(),
            agentes_disponiveis: Vec::new(),
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: envelopes_novo_pc.iter().map(|e| e.hash_blake3).collect(),
            chaves_versao,
        };
        let chave_raiz = raiz.chave_assinatura_raiz();
        let ev_delegar = EventoLogDispositivos::criar_delegar(
            estado_log.cabeca_log.seq + 1,
            estado_log.cabeca_log.hash,
            device_pub,
            &payload_del,
            crate::db::agora(),
            &chave_raiz,
        )?;
        let mut eventos_completos = pacote.eventos_log.clone();
        eventos_completos.push(ev_delegar.clone());
        let estado_final = reconstruir_estado(&raiz_pub, &eventos_completos)?;

        // Publica a delegação deste novo PC no log do Librarian ainda na sessão de restore!
        let _ = sessao_restore.sessao.anexar_log(vec![ev_delegar]).await?;

        let atestado_local = criar_atestado_inicial(
            &dono_id,
            PapelDispositivo::Par,
            vec!["admin".into()],
            estado_final.cabeca_log,
            agora_secs,
            &device_signing,
            &chave_raiz,
        )?;

        // Zera material raiz sensível da RAM imediatamente!
        drop(chave_raiz);
        drop(raiz);
        drop(semente);

        // 5. Decifra `catalogo_dono` (se presente) para recuperar nick, bancadas, preferências e atestados.
        let mut nick = "dono".to_string();
        let mut nick_atualizado_em = 0i64;
        let mut workspaces_cat: Vec<WorkspaceCatalogo> = Vec::new();
        let mut atestados_pares: Vec<AtestadoVigencia> = vec![sessao_restore.servidor.atestado.clone()];
        let mut payload_cat_opt = None;

        if let Some(objs_cat) = pacote.objetos.get("catalogo_dono")
            && let Some(mais_recente) = objs_cat.iter().max_by_key(|o| o.cabecalho.seq)
        {
            let chaves_cat: HashMap<u32, ChaveSimetrica> = anel
                .k_catalogo
                .iter()
                .map(|(&v, k)| (v, ChaveSimetrica::de_bytes(*k)))
                .collect();
            let selado = CatalogoSyncSelado {
                payload_cifrado: mais_recente.envelope_cifrado.clone(),
                chave_versao: mais_recente.cabecalho.chave_versao,
                seq_max_log: mais_recente.cabecalho.seq,
                emissor_pub: mais_recente.device_pub,
                assinatura_ed25519: mais_recente.cabecalho.assinatura_ed25519.clone(),
            };
            if let Ok(p) = abrir_e_validar_catalogo_sync(
                &selado,
                &mais_recente.device_pub,
                |v| chaves_cat.get(&v),
                &estado_final,
                &dono_id,
                &raiz_pub,
                &r_pub,
            ) {
                nick = p.nick.clone();
                nick_atualizado_em = p.nick_atualizado_em;
                for b in &p.workspaces {
                    workspaces_cat.push(WorkspaceCatalogo {
                        workspace_id: b.workspace_id.clone(),
                        nome: b.nome.clone(),
                        chave_versao_vigente: b.chave_versao_vigente,
                        chave_versao_cofre: b.chave_versao_cofre,
                        metadados_json: b.metadados_json.clone(),
                        atualizado_em: crate::db::agora(),
                    });
                }
                for at in &p.atestados {
                    if !atestados_pares.iter().any(|a| a.device_pub == at.device_pub) {
                        atestados_pares.push(at.clone());
                    }
                }
                payload_cat_opt = Some((mais_recente.device_pub, p));
            }
        }
        // Fallback: se o catálogo não trouxe bancadas, deriva a lista dos escopos `bancada:<id>` no pacote.
        if workspaces_cat.is_empty() {
            for esc in pacote.objetos.keys() {
                if let Some(bid) = esc.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE) {
                    workspaces_cat.push(WorkspaceCatalogo {
                        workspace_id: bid.to_string(),
                        nome: format!("bancada-{}", &bid[..bid.len().min(8)]),
                        chave_versao_vigente: anel
                            .k_workspace_vigente(bid)
                            .map(|(v, _)| v)
                            .unwrap_or(1),
                        chave_versao_cofre: anel
                            .k_cofre_sync_vigente(bid)
                            .map(|(v, _)| v)
                            .unwrap_or(1),
                        metadados_json: "{}".into(),
                        atualizado_em: crate::db::agora(),
                    });
                }
            }
        }

        // 6. Salva o anel de chaves no chaveiro e inicializa `catalogo_dono.db` atomicamente.
        let mut anel = anel;
        self.chaveiro.guardar_anel(&dono_id, &anel)?;
        let mut todos_envelopes = pacote.envelopes.clone();
        todos_envelopes.extend(envelopes_novo_pc);

        let identidade = IdentidadeRede {
            dono_id: dono_id.clone(),
            raiz_pub,
            r_pub,
            nick,
            tag: tag_de_id(&raiz_pub),
            criado_em: crate::db::agora(),
            nick_atualizado_em,
        };
        let lib_pub = sessao_restore.servidor.device_pub;
        let lib_device_id = estado_final
            .dispositivos
            .get(&lib_pub)
            .map(|r| r.device_id.clone())
            .unwrap_or_else(|| format!("librarian-{}", hex_minusculo(&lib_pub[..6])));
        let addr_lib_str = endereco_librarian.to_string();

        {
            let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            cat.entrar_rede_atomica(
                &identidade,
                &eventos_completos,
                &atestado_local,
                &atestados_pares,
                &todos_envelopes,
                &workspaces_cat,
                &[],
                agora_secs,
            )?;
            cat.atualizar_contato_dispositivo(
                &lib_pub,
                std::slice::from_ref(&addr_lib_str),
                &crate::db::agora(),
            )?;
            if let Some((_, p_cat)) = payload_cat_opt {
                if let Ok(res_cat) = aplicar_payload_catalogo_sync(
                    &mut cat,
                    &mut anel,
                    &p_cat,
                    PapelDispositivo::Par,
                    agora_secs,
                ) && res_cat.anel_atualizado
                {
                    let _ = self.chaveiro.guardar_anel(&dono_id, &anel);
                }
            }
        }

        // 7. Configura `config.toml` e cria pastas/bancos locais para todas as bancadas restauradas.
        let workspaces_restaurados = {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let workspaces_sync = cat.obter_ou_listar_workspaces_sync()?;
            let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
            let mut cfg = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado = "ativa".into();
            if let Some(ifaces) = interfaces {
                cfg.preferencias.rede.interfaces = ifaces;
            }
            if let Some(p) = porta {
                cfg.preferencias.rede.porta = p;
            }
            let entry_lib = cfg
                .preferencias
                .rede
                .enderecos_pares
                .entry(lib_device_id.clone())
                .or_default();
            if !entry_lib.contains(&addr_lib_str) {
                entry_lib.insert(0, addr_lib_str.clone());
            }
            let _ = conciliar_workspaces_com_config(
                &self.pasta_atelier,
                &mut cfg,
                &cat,
                &workspaces_sync,
                &dev,
            )?;
            let nomes: Vec<String> = cfg.workspaces.iter().map(|b| b.nome.clone()).collect();
            let _ = workspace::salvar_em(&caminho_cfg, &cfg);
            if !Arc::ptr_eq(&self.cfg, &cfg_arc) {
                let mut cfg_self = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                *cfg_self = cfg.clone();
            }
            nomes
        };
        self.invalidar_cache_seguranca_carga();

        // 8. Aplica todos os objetos de bancadas e cofres + restaura chunks e aposentados do pacote!
        let (objetos_restaurados, cofres_restaurados) = self
            .aplicar_objetos_workspaces_e_cofres_do_librarian(&lib_device_id, &pacote.objetos)?;

        let mut chunks_restaurados = 0u64;
        let mut aposentados_restaurados = 0u64;

        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        for b in &workspaces_cfg {
            let Some(bid) = super::gerente::ler_workspace_id_existente(&b.caminho) else {
                continue;
            };
            let Some(mapa_k) = anel.k_workspace.get(&bid) else {
                continue;
            };
            let chaves_sim: HashMap<u32, ChaveSimetrica> = mapa_k
                .iter()
                .map(|(&v, k)| (v, ChaveSimetrica::de_bytes(*k)))
                .collect();
            let mut versoes: Vec<u32> = mapa_k.keys().copied().collect();
            versoes.sort_unstable_by(|a, b| b.cmp(a));

            let pasta_banc = Path::new(&b.caminho);
            let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&b.caminho), &dev)?;
            let ativos = sync_arquivos::listar_ativos_sob_prefixo(&conn, "")?;
            for arq in ativos {
                if arq.apagado_em.is_some()
                    || arq.estado_local == "local"
                    || sync_arquivos::eh_arquivo_aposentado_zip(&arq.caminho_relativo)
                {
                    continue;
                }
                let _ = carregar_ou_inicializar_staging(&self.pasta_atelier, &bid, &arq)?;
                let mut todos_ok = true;
                for (idx, chunk_info) in arq.chunks.iter().enumerate() {
                    let mut decifrado = None;
                    for &v in &versoes {
                        let k = &chaves_sim[&v];
                        let h = derivar_chunk_hash_librarian(k.as_bytes(), &chunk_info.blake3);
                        if let Some(blob) = pacote.chunks.get(&h)
                            && let Ok(dec) = abrir_chunk_librarian(
                                &bid,
                                &h,
                                chunk_info.tamanho,
                                &chunk_info.blake3,
                                blob,
                                |ver| chaves_sim.get(&ver),
                            )
                        {
                            decifrado = Some(dec);
                            break;
                        }
                    }
                    let Some(dados) = decifrado else {
                        todos_ok = false;
                        break;
                    };
                    gravar_chunk_staging(
                        &self.pasta_atelier,
                        &bid,
                        &arq.arquivo_uuid,
                        &arq.caminho_relativo,
                        &arq.sha256_total,
                        arq.tamanho_bytes,
                        arq.chunks.len() as u32,
                        idx as u32,
                        &dados,
                    )?;
                    chunks_restaurados += 1;
                }
                if todos_ok {
                    let _ = finalizar_arquivo_staging_com_modo_e_supressao(
                        &self.pasta_atelier,
                        pasta_banc,
                        &conn,
                        &bid,
                        &arq.arquivo_uuid,
                        &dev.device_id,
                        sync_arquivos::fs_case_insensitive_padrao(),
                        Some(&self.supressao_eco),
                    )?;
                }
            }

            // Aposentados pertencentes a esta bancada (`<bancada_id>--<nome>.zip`).
            let prefixo_ap = format!("{bid}--");
            for (info_ap, blob_ap) in &pacote.aposentados {
                let Some(nome_zip) = info_ap.id.strip_prefix(&prefixo_ap) else {
                    continue;
                };
                if let Ok(cab) = desserializar_cabecalho(blob_ap)
                    && let Some(k) = chaves_sim.get(&cab.chave_versao)
                {
                    let aad = AadObjeto {
                        escopo_id: crate::contratos_v1::escopo_workspace(&bid),
                        chave_versao: cab.chave_versao,
                        tipo_objeto: "aposentado".into(),
                        id_objeto: info_ap.id.clone(),
                    };
                    if let Ok((_, claro)) =
                        decifrar_objeto(k.as_bytes(), &aad, blob_ap, 128 * 1024 * 1024)
                    {
                        let dir_ap = pasta_banc.join("aposentados");
                        let _ = std::fs::create_dir_all(&dir_ap);
                        if std::fs::write(dir_ap.join(nome_zip), claro).is_ok() {
                            aposentados_restaurados += 1;
                        }
                    }
                }
            }
        }

        // Sobe os ouvintes se o ambiente permitir (ignora erro se não houver interfaces elegíveis).
        let _ = self.iniciar_ouvintes_internos().await;

        Ok(ResultadoRestoreLibrarian {
            dono_id,
            device_id: dev.device_id,
            workspaces_restaurados,
            objetos_restaurados,
            cofres_restaurados,
            chunks_restaurados,
            aposentados_restaurados,
        })
    }
}

struct PayloadPushLibrarian {
    eventos_log: Vec<EventoLogDispositivos>,
    envelopes: Vec<EnvelopeChave>,
    objetos: Vec<ObjetoIngestaoLibrarian>,
    chunks: Vec<([u8; 32], Vec<u8>)>,
    aposentados: Vec<(String, Vec<u8>)>,
}
