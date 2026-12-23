//! Protocolo P1 trafegado sobre `canal_urgente` mTLS (v0.5.0, §§4, 5.1–5.5 e 7.1):
//!
//! - Envelopes cifrados (`XChaCha20-Poly1305`) e assinados com `Ed25519` estrito (`verify_strict`)
//!   para operações de bancada (`SyncOp`) e catálogo global do dono (`PayloadCatalogoSync`).
//! - Limites rígidos anti-DoS de lote (quantidade de ops e bytes cifrados) verificados antes
//!   da decifragem e da descompressão.
//! - Mensagens P1 (`CatalogoSyncPedido/Resposta`, `WatermarksPedido/Resposta`, `SyncOpsLote`,
//!   `SyncAck` e `FronteiraP1`) com blobs `Vec<u8>` sempre serializados em Base64 compacto.
//! - Rastreador verificável da Fronteira P1 (`RastreadorFronteiraP1`) com alvo congelado,
//!   detecção real de lacunas fora de ordem e regra de rebase após poda (§5.2 e §7.1).

use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::sync::identidade::validar_hlc_remoto;
use crate::sync::log::SyncOp;

use super::{VERSAO_FORMATO, VERSAO_FORMATO_PADDED};
use super::catalogo::PreferenciaGlobalSync;
use super::cripto::{
    ChaveSimetrica, calcular_objeto_tag, cifrar_objeto, decifrar_objeto, desserializar_cabecalho,
};
use super::log_dispositivos::{EstadoConfianca, EventoLogDispositivos};
use super::tipos::{
    AadObjeto, AtestadoVigencia, CabecalhoObjeto, Compressao, EnvelopeChave, ErroRede,
    EstadoDispositivo, PapelDispositivo, RegistroDispositivo, ResRede, serde_bytes_b64,
};

/// Quantidade máxima de operações `SyncOp` permitida em um único `SyncOpsLote`.
pub const MAX_OPS_POR_LOTE: usize = 64;

/// Soma máxima de bytes cifrados (`envelope_cifrado`) por `SyncOpsLote` com múltiplas ops
/// (1,5 MiB — bem abaixo de `LIMITE_FRAME_PADRAO = 4 MiB`, deixando folga para Base64 e JSON).
pub const MAX_BYTES_LOTE_CIFRADO: usize = 1_572_864;

/// Limite máximo de bytes cifrados (`envelope_cifrado`) para um `SyncOpsLote` com **1 única op**
/// (~2,67 MiB — em Base64 + metadados JSON ainda cabe com folga dentro de `LIMITE_FRAME_PADRAO = 4 MiB`,
/// impedindo que uma op grande individual trave a bancada).
pub const MAX_BYTES_OP_UNICA_CIFRADA: usize = 2_800_000;

/// Limite rígido de bytes descomprimidos ao decifrar uma `SyncOp` (4 MiB, anti-zip-bomb).
pub const LIMITE_DESCOMPRESSAO_OP: usize = 4 * 1024 * 1024;

/// Limite rígido de bytes descomprimidos ao decifrar `PayloadCatalogoSync` (4 MiB).
pub const LIMITE_DESCOMPRESSAO_CATALOGO: usize = 4 * 1024 * 1024;

/// Limiar a partir do qual payloads JSON são comprimidos com `Compressao::Deflate` (>= 512 B).
pub const LIMIAR_COMPRESSAO_OP: usize = 512;

const DOMINIO_ASSINATURA_OP: &[u8] = b"atelier-sync-op-v1\0";
const DOMINIO_ASSINATURA_CATALOGO: &[u8] = b"atelier-catalogo-sync-v1\0";

// ---------- Tipos do protocolo P1 ----------

/// Operação `SyncOp` cifrada sob `K_bancada_vN` e assinada em `Ed25519` pelo dispositivo emissor.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OpCifradaP1 {
    pub op_id: String,
    pub seq: i64,
    pub device_pub: [u8; 32],
    #[serde(with = "serde_bytes_b64")]
    pub assinatura_ed25519: Vec<u8>,
    #[serde(with = "serde_bytes_b64")]
    pub envelope_cifrado: Vec<u8>,
}

/// Entrada de bancada sincronizada dentro de `PayloadCatalogoSync`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCatalogoSync {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub nome: String,
    pub chave_versao_vigente: u32,
    pub chave_versao_cofre: u32,
    pub atualizado_em: i64,
    pub metadados_json: String,
}

/// Entrada de canal de chat (`K_canal_vN`) dentro de `PayloadCatalogoSync`.
///
/// `chave_versao_vigente` é sempre derivada da autoridade do log assinado de dispositivos
/// (`EstadoConfianca::chave_versao_vigente["canal:<uuid>"]`), nunca de `atualizado_em` isolado.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CanalCatalogoSync {
    pub canal_uuid: String,
    pub chave_versao_vigente: u32,
    pub atualizado_em: i64,
}

/// Estado sincronizável do catálogo global do dono (`catalogo_dono`, §5.1).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PayloadCatalogoSync {
    pub dono_id: String,
    pub raiz_pub: [u8; 32],
    pub r_pub: [u8; 32],
    pub nick: String,
    pub nick_atualizado_em: i64,
    pub tag: String,
    #[serde(default)]
    pub eventos_log: Vec<EventoLogDispositivos>,
    #[serde(default)]
    pub atestados: Vec<AtestadoVigencia>,
    #[serde(default)]
    pub envelopes: Vec<EnvelopeChave>,
    #[serde(default)]
    #[serde(rename = "bancadas")]
    pub workspaces: Vec<WorkspaceCatalogoSync>,
    #[serde(default)]
    pub preferencias: Vec<PreferenciaGlobalSync>,
    #[serde(default)]
    pub meus_enderecos: Vec<String>,
    /// `bancada_id`s que este nó (`PapelDispositivo::Par`) possui localmente e sincroniza ativamente
    /// (nunca incluindo bancadas ocultas/privadas). Retrocompatível via `#[serde(default)]`.
    #[serde(default)]
    #[serde(rename = "minhas_bancadas_ativas")]
    pub meus_workspaces_ativos: Vec<String>,
    /// `true` quando o emissor (v0.5.4+) entende as mensagens `MensagemP1::Chat*`.
    /// Pares v0.5.3 não enviam o campo e são lidos como `false` (`#[serde(default)]`).
    #[serde(default)]
    pub suporta_sync_chat: bool,
    /// Canais de chat com `K_canal` vigente no log assinado. Enviado **exclusivamente** a
    /// destinatários `PapelDispositivo::Par` (vazio para `Companion`/`Librarian`).
    #[serde(default)]
    pub canais: Vec<CanalCatalogoSync>,
}

/// Envelope cifrado e assinado de `PayloadCatalogoSync` pronto para envio em `CatalogoSyncResposta`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CatalogoSyncSelado {
    #[serde(with = "serde_bytes_b64")]
    pub payload_cifrado: Vec<u8>,
    pub chave_versao: u32,
    pub seq_max_log: i64,
    pub emissor_pub: [u8; 32],
    #[serde(with = "serde_bytes_b64")]
    pub assinatura_ed25519: Vec<u8>,
}

/// Lote de operações cifradas trafegado em `MensagemP1::SyncOpsLote`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyncOpsLote {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub chave_versao: u32,
    pub seq_inicio: i64,
    pub seq_fim: i64,
    pub mais_disponiveis: bool,
    pub ops: Vec<OpCifradaP1>,
}

/// Resumo verificável da fronteira P1 de uma bancada em relação a um par (§7.1).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FronteiraP1 {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub seq_alvo_congelado: i64,
    pub aplicado_ate_seq: i64,
    pub inbox_pendentes: u64,
    pub sem_lacunas: bool,
    pub em_dia: bool,
}

/// Quadros JSON do protocolo P1 trafegados sobre `canal_urgente`.
///
/// Usa `#[serde(tag = "tipo", rename_all = "snake_case")]` com tags disjuntos de
/// `MensagemControleRede` (`renovar_pedido`, `renovar_resposta`, `sincronizar_log`,
/// `erro_controle`) para integração sem quebra no canal urgente.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum MensagemP1 {
    CatalogoSyncPedido {
        ultimo_seq_log: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash_cabeca: Option<[u8; 32]>,
        versao_catalogo: u32,
    },
    CatalogoSyncResposta(CatalogoSyncSelado),
    WatermarksPedido {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        meu_max_seq_local: i64,
        meu_ultimo_hlc: String,
        poda_epoca: i64,
        poda_cutoff_hlc: String,
        #[serde(default)]
        encarnacao_id: String,
    },
    WatermarksResposta {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        seq_alvo_congelado: i64,
        ultimo_seq_que_tenho_de_ti: i64,
        poda_epoca: i64,
        poda_cutoff_hlc: String,
        precisa_rebase: bool,
        #[serde(default)]
        #[serde(rename = "bancada_ausente")]
        workspace_ausente: bool,
        #[serde(default)]
        encarnacao_id: String,
    },
    SyncOpsLote(SyncOpsLote),
    SyncAck {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        ate_seq: i64,
        ultimo_hlc: String,
        aplicadas: u32,
        enfileiradas_inbox: u32,
        conflitos_salvos: u32,
    },
    FronteiraP1(FronteiraP1),
    CofreWatermarksPedido {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        meu_max_seq_local: i64,
        meu_ultimo_hlc: String,
        poda_epoca: i64,
        poda_cutoff_hlc: String,
        #[serde(default)]
        encarnacao_id: String,
    },
    CofreWatermarksResposta {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        seq_alvo_congelado: i64,
        ultimo_seq_que_tenho_de_ti: i64,
        poda_epoca: i64,
        poda_cutoff_hlc: String,
        precisa_rebase: bool,
        #[serde(default)]
        cofre_ausente: bool,
        #[serde(default)]
        encarnacao_id: String,
    },
    CofreOpsLote {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        chave_versao: u32,
        seq_inicio: i64,
        seq_fim: i64,
        mais_disponiveis: bool,
        ops: Vec<OpCifradaP1>,
    },
    CofreAck {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        ate_seq: i64,
        ultimo_hlc: String,
        aplicadas: u32,
    },
    /// Sync de chat por canal (`K_canal_vN`). Só deve ser enviado a pares que anunciaram
    /// `suporta_sync_chat = true` no `PayloadCatalogoSync` (pares v0.5.3 não conhecem a tag).
    ChatWatermarksPedido {
        canal_uuid: String,
        meu_max_seq_local: i64,
        meu_ultimo_hlc: String,
        poda_epoca: i64,
        poda_cutoff_hlc: String,
        #[serde(default)]
        encarnacao_id: String,
    },
    ChatWatermarksResposta {
        canal_uuid: String,
        seq_alvo_congelado: i64,
        ultimo_seq_que_tenho_de_ti: i64,
        poda_epoca: i64,
        poda_cutoff_hlc: String,
        precisa_rebase: bool,
        #[serde(default)]
        canal_ausente: bool,
        #[serde(default)]
        encarnacao_id: String,
    },
    ChatOpsLote {
        canal_uuid: String,
        chave_versao: u32,
        seq_inicio: i64,
        seq_fim: i64,
        mais_disponiveis: bool,
        ops: Vec<OpCifradaP1>,
    },
    ChatAck {
        canal_uuid: String,
        ate_seq: i64,
        ultimo_hlc: String,
        aplicadas: u32,
        enfileiradas_inbox: u32,
    },
}

impl From<CatalogoSyncSelado> for MensagemP1 {
    fn from(selado: CatalogoSyncSelado) -> Self {
        MensagemP1::CatalogoSyncResposta(selado)
    }
}

impl From<SyncOpsLote> for MensagemP1 {
    fn from(lote: SyncOpsLote) -> Self {
        MensagemP1::SyncOpsLote(lote)
    }
}

impl From<FronteiraP1> for MensagemP1 {
    fn from(fronteira: FronteiraP1) -> Self {
        MensagemP1::FronteiraP1(fronteira)
    }
}

// ---------- Helpers internos de validação e assinatura ----------

fn validar_campo_dominio(valor: &str, nome: &str) -> ResRede<()> {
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

fn exigir_dispositivo_ativo<'a>(
    estado_confianca: &'a EstadoConfianca,
    device_pub: &[u8; 32],
    contexto: &str,
) -> ResRede<&'a RegistroDispositivo> {
    if estado_confianca.revogados.contains(device_pub) {
        return Err(ErroRede::DispositivoRevogado(format!(
            "dispositivo emissor de {contexto} está revogado"
        )));
    }
    let reg = estado_confianca.dispositivos.get(device_pub).ok_or_else(|| {
        ErroRede::NaoAutorizado(format!(
            "dispositivo emissor de {contexto} não consta no log assinado"
        ))
    })?;
    match reg.status {
        EstadoDispositivo::Ativo => Ok(reg),
        EstadoDispositivo::Revogado => Err(ErroRede::DispositivoRevogado(format!(
            "dispositivo emissor de {contexto} está revogado"
        ))),
        EstadoDispositivo::Aposentado => Err(ErroRede::NaoAutorizado(format!(
            "dispositivo emissor de {contexto} está aposentado"
        ))),
        EstadoDispositivo::Suspenso => Err(ErroRede::NaoAutorizado(format!(
            "dispositivo emissor de {contexto} está suspenso por conflito no log"
        ))),
    }
}

fn verificar_assinatura_estrita(
    emissor_pub: &[u8; 32],
    assinatura: &[u8],
    mensagem: &[u8],
    contexto: &str,
) -> ResRede<()> {
    let sig_bytes: [u8; 64] = assinatura.try_into().map_err(|_| {
        ErroRede::AssinaturaInvalida(format!(
            "assinatura Ed25519 de {contexto} com tamanho inválido ({} bytes)",
            assinatura.len()
        ))
    })?;
    let vk = VerifyingKey::from_bytes(emissor_pub).map_err(|e| {
        ErroRede::AssinaturaInvalida(format!(
            "chave pública Ed25519 inválida em {contexto}: {e}"
        ))
    })?;
    let sig = Signature::from_bytes(&sig_bytes);
    vk.verify_strict(mensagem, &sig).map_err(|e| {
        ErroRede::AssinaturaInvalida(format!(
            "assinatura Ed25519 inválida em {contexto}: {e}"
        ))
    })
}

fn escolher_compressao(tamanho_plaintext: usize) -> Compressao {
    if tamanho_plaintext >= LIMIAR_COMPRESSAO_OP {
        Compressao::Deflate
    } else {
        Compressao::Nenhuma
    }
}

// ---------- Cifra e assinatura de SyncOp ----------

fn escrever_json_canonico(v: &serde_json::Value, out: &mut Vec<u8>) -> ResRede<()> {
    match v {
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {
            serde_json::to_writer(&mut *out, v).map_err(|e| {
                ErroRede::FormatoInvalido(format!("erro serializando valor JSON canônico: {e}"))
            })?;
        }
        serde_json::Value::Array(arr) => {
            out.push(b'[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                escrever_json_canonico(item, out)?;
            }
            out.push(b']');
        }
        serde_json::Value::Object(map) => {
            out.push(b'{');
            let ordenado: BTreeMap<&str, &serde_json::Value> =
                map.iter().map(|(k, val)| (k.as_str(), val)).collect();
            for (i, (k, val)) in ordenado.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, k).map_err(|e| {
                    ErroRede::FormatoInvalido(format!("erro serializando chave JSON canônica: {e}"))
                })?;
                out.push(b':');
                escrever_json_canonico(val, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn serializar_json_canonico(v: &serde_json::Value) -> ResRede<Vec<u8>> {
    let mut out = Vec::new();
    escrever_json_canonico(v, &mut out)?;
    Ok(out)
}

/// Hash BLAKE3 canônico independente de nó dos campos semânticos de uma [`SyncOp`]:
/// `op_id`, `hlc`, `device_id`, `tabela`, `entidade_uuid`, `objeto_tag`, `tipo_op`, `payload`
/// (JSON canônico), `hlc_anterior`, `device_anterior` e `autor_json` — excluindo `seq` local,
/// `origem`, `assinatura` e `criado_em` para permitir relay autêntico multi-hop (A → B → C).
fn hash_canonico_op(op: &SyncOp) -> ResRede<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    let mut alimentar = |campo: &[u8]| {
        h.update(&(campo.len() as u64).to_be_bytes());
        h.update(campo);
    };
    alimentar(op.op_id.as_bytes());
    alimentar(op.hlc.as_bytes());
    alimentar(op.device_id.as_bytes());
    alimentar(op.tabela.as_bytes());
    alimentar(op.entidade_uuid.as_bytes());
    alimentar(&op.objeto_tag);
    alimentar(op.tipo_op.as_bytes());

    let payload_canon = serializar_json_canonico(&op.payload)?;
    alimentar(&payload_canon);

    let hlc_anterior = op
        .contexto_causal
        .get("hlc_anterior")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let device_anterior = op
        .contexto_causal
        .get("device_anterior")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    alimentar(hlc_anterior.as_bytes());
    alimentar(device_anterior.as_bytes());

    let autor_json = serde_json::to_vec(&op.autor)
        .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando autor da SyncOp: {e}")))?;
    alimentar(&autor_json);

    Ok(*h.finalize().as_bytes())
}

/// Domínio canônico assinado em Ed25519 para uma `SyncOp` P1:
/// `b"atelier-sync-op-v1\0" || bancada_id || "\0" || op_id || "\0" || hlc || "\0" || tabela || "\0" || entidade_uuid || "\0" || device_pub (32B) || hash_canonico_op(op) (32B)`.
///
/// Depende apenas dos campos canônicos independentes de nó (excluindo `seq` local, `origem` e
/// `assinatura`), permitindo que um nó intermediário B retransmita uma op de A para C preservando
/// a assinatura Ed25519 original de A mesmo com outro `seq` local e sob nova versão de `K_bancada`.
pub fn bytes_para_assinar_op(
    workspace_id: &str,
    op: &SyncOp,
    device_pub: &[u8; 32],
) -> ResRede<Vec<u8>> {
    let hash_canonico = hash_canonico_op(op)?;
    let mut buf = Vec::with_capacity(
        DOMINIO_ASSINATURA_OP.len()
            + workspace_id.len()
            + op.op_id.len()
            + op.hlc.len()
            + op.tabela.len()
            + op.entidade_uuid.len()
            + 5
            + 32
            + 32,
    );
    buf.extend_from_slice(DOMINIO_ASSINATURA_OP);
    buf.extend_from_slice(workspace_id.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op.op_id.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op.hlc.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op.tabela.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op.entidade_uuid.as_bytes());
    buf.push(0);
    buf.extend_from_slice(device_pub);
    buf.extend_from_slice(&hash_canonico);
    Ok(buf)
}

/// Indica se uma [`SyncOp`] deve marcar `sinal_atencao = true` no cabeçalho AEAD autenticado
/// (contrato v0.5.1/v0.6.0 para notificações / Companion).
pub fn op_requer_sinal_atencao(op: &SyncOp) -> bool {
    match op.tabela.as_str() {
        "conversa_eventos" => matches!(
            op.payload.get("tipo").and_then(|v| v.as_str()),
            Some("pergunta" | "permissao" | "erro" | "ajuda")
        ),
        "conversa_tarefas" => {
            op.payload.get("estado").and_then(|v| v.as_str()) == Some("feita")
        }
        "versoes" => {
            op.payload
                .get("conflito")
                .and_then(|v| v.as_bool())
                == Some(true)
        }
        _ => false,
    }
}

fn cifrar_envelope_op_p1_versao(
    workspace_id: &str,
    op: &SyncOp,
    seq_envio: i64,
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
    versao_formato: u8,
) -> ResRede<Vec<u8>> {
    validar_campo_dominio(workspace_id, "bancada_id")?;
    validar_campo_dominio(&op.op_id, "op_id")?;
    validar_campo_dominio(&op.hlc, "hlc")?;
    validar_campo_dominio(&op.tabela, "tabela")?;
    validar_campo_dominio(&op.entidade_uuid, "entidade_uuid")?;
    validar_campo_dominio(&op.device_id, "device_id")?;
    if seq_envio <= 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq da SyncOp deve ser positivo, recebido {seq_envio}"
        )));
    }

    let mut op_envio = op.clone();
    op_envio.seq = seq_envio;
    op_envio.assinatura = None;

    let plaintext = serde_json::to_vec(&op_envio)
        .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando SyncOp: {e}")))?;
    if plaintext.len() > LIMITE_DESCOMPRESSAO_OP {
        return Err(ErroRede::FormatoInvalido(format!(
            "SyncOp ({} bytes) excede o limite máximo ({LIMITE_DESCOMPRESSAO_OP} bytes)",
            plaintext.len()
        )));
    }

    let objeto_tag = calcular_objeto_tag(k_workspace.as_bytes(), &op.tabela, &op.entidade_uuid);
    let cabecalho = CabecalhoObjeto {
        versao_formato,
        chave_versao,
        key_id: k_workspace.key_id(),
        compressao: escolher_compressao(plaintext.len()),
        sinal_atencao: op_requer_sinal_atencao(op),
        objeto_tag,
    };
    let aad = AadObjeto {
        escopo_id: crate::contratos_v1::escopo_workspace(&workspace_id),
        chave_versao,
        tipo_objeto: "sync_op".to_string(),
        id_objeto: op.op_id.clone(),
    };

    cifrar_objeto(k_workspace.as_bytes(), &cabecalho, &aad, &plaintext)
}

fn cifrar_envelope_op_p1(
    workspace_id: &str,
    op: &SyncOp,
    seq_envio: i64,
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
) -> ResRede<Vec<u8>> {
    cifrar_envelope_op_p1_versao(
        workspace_id,
        op,
        seq_envio,
        k_workspace,
        chave_versao,
        VERSAO_FORMATO,
    )
}

/// Variante de [`selar_op_p1`] com padding AEAD determinístico em faixas (`VERSAO_FORMATO_PADDED`, M1)
/// para ingestão Zero-Knowledge no Librarian.
pub fn selar_op_p1_padded(
    workspace_id: &str,
    op: &SyncOp,
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
    device_signing: &SigningKey,
) -> ResRede<OpCifradaP1> {
    let envelope_cifrado = cifrar_envelope_op_p1_versao(
        workspace_id,
        op,
        op.seq,
        k_workspace,
        chave_versao,
        VERSAO_FORMATO_PADDED,
    )?;
    let device_pub = device_signing.verifying_key().to_bytes();
    let msg_assinar = bytes_para_assinar_op(workspace_id, op, &device_pub)?;
    let assinatura_ed25519 = device_signing.sign(&msg_assinar).to_bytes().to_vec();

    Ok(OpCifradaP1 {
        op_id: op.op_id.clone(),
        seq: op.seq,
        device_pub,
        assinatura_ed25519,
        envelope_cifrado,
    })
}

/// Variante de [`selar_op_p1_retransmitida`] com padding AEAD determinístico em faixas (`VERSAO_FORMATO_PADDED`, M1).
#[allow(clippy::too_many_arguments)]
pub fn selar_op_p1_retransmitida_padded(
    workspace_id: &str,
    op: &SyncOp,
    seq_envio: i64,
    autor_device_pub: [u8; 32],
    assinatura_original: Vec<u8>,
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
) -> ResRede<OpCifradaP1> {
    let envelope_cifrado = cifrar_envelope_op_p1_versao(
        workspace_id,
        op,
        seq_envio,
        k_workspace,
        chave_versao,
        VERSAO_FORMATO_PADDED,
    )?;
    let msg_assinar = bytes_para_assinar_op(workspace_id, op, &autor_device_pub)?;
    verificar_assinatura_estrita(
        &autor_device_pub,
        &assinatura_original,
        &msg_assinar,
        "SyncOp P1 retransmitida",
    )?;

    Ok(OpCifradaP1 {
        op_id: op.op_id.clone(),
        seq: seq_envio,
        device_pub: autor_device_pub,
        assinatura_ed25519: assinatura_original,
        envelope_cifrado,
    })
}

/// Serializa, cifra sob `K_bancada_vN` (AAD sem `dono_id`) e assina uma `SyncOp` para envio P1.
pub fn selar_op_p1(
    workspace_id: &str,
    op: &SyncOp,
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
    device_signing: &SigningKey,
) -> ResRede<OpCifradaP1> {
    let envelope_cifrado = cifrar_envelope_op_p1(workspace_id, op, op.seq, k_workspace, chave_versao)?;
    let device_pub = device_signing.verifying_key().to_bytes();
    let msg_assinar = bytes_para_assinar_op(workspace_id, op, &device_pub)?;
    let assinatura_ed25519 = device_signing.sign(&msg_assinar).to_bytes().to_vec();

    Ok(OpCifradaP1 {
        op_id: op.op_id.clone(),
        seq: op.seq,
        device_pub,
        assinatura_ed25519,
        envelope_cifrado,
    })
}

/// Re-cifra uma `SyncOp` originada por outro dispositivo sob `K_bancada_vN` (com `seq_envio`
/// do nó intermediário), preservando intacta a assinatura Ed25519 original do autor para relay
/// autêntico multi-hop (A → B → C).
#[allow(clippy::too_many_arguments)]
pub fn selar_op_p1_retransmitida(
    workspace_id: &str,
    op: &SyncOp,
    seq_envio: i64,
    autor_device_pub: [u8; 32],
    assinatura_original: Vec<u8>,
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
) -> ResRede<OpCifradaP1> {
    let envelope_cifrado = cifrar_envelope_op_p1(workspace_id, op, seq_envio, k_workspace, chave_versao)?;
    let msg_assinar = bytes_para_assinar_op(workspace_id, op, &autor_device_pub)?;
    verificar_assinatura_estrita(
        &autor_device_pub,
        &assinatura_original,
        &msg_assinar,
        "SyncOp P1 retransmitida",
    )?;

    Ok(OpCifradaP1 {
        op_id: op.op_id.clone(),
        seq: seq_envio,
        device_pub: autor_device_pub,
        assinatura_ed25519: assinatura_original,
        envelope_cifrado,
    })
}

/// Decifra e valida estritamente uma `OpCifradaP1` recebida da rede:
///
/// 1. Exige que `op_cifrada.device_pub` esteja `Ativo` em `estado_confianca`.
/// 2. Lê o cabeçalho do envelope, obtém `K_bancada` da `chave_versao` indicada e decifra com
///    `AadObjeto` esperado e limite `LIMITE_DESCOMPRESSAO_OP`.
/// 3. Valida consistência de `op_id`, `seq > 0`, `op.device_id == registro.device_id` e `objeto_tag`.
/// 4. Verifica assinatura `Ed25519` com `verify_strict` sobre `bytes_para_assinar_op(...)`.
/// Resultado detalhado de [`abrir_e_validar_op_p1_detalhada`], distinguindo ops plenamente
/// autorizadas de ops **criptograficamente autênticas** (assinatura Ed25519, AAD, `objeto_tag`,
/// `dono_id` e HLC já validados) mas proibidas exclusivamente por política de papel (A2).
#[derive(Clone, Debug)]
pub(crate) enum OpP1Validada {
    Permitida {
        op: SyncOp,
        papel: PapelDispositivo,
    },
    ProibidaPorPapel {
        op_id: String,
        seq: i64,
        papel: PapelDispositivo,
        motivo: String,
        dispositivo_ativo: bool,
    },
}

fn validar_politica_papel_op_p1(papel: PapelDispositivo, op: &SyncOp) -> Result<(), String> {
    // Blindagem de papel (C2 / A2):
    // - `Librarian` é estritamente zero-knowledge e jamais pode emitir ops P1 de domínio;
    // - `Companion` nunca pode emitir ops nas tabelas de conversa/tarefas e, em `sync_arquivos`,
    //   só pode operar estritamente sob `itens/` (bloqueando `conversas/` e `aposentados/`).
    match papel {
        PapelDispositivo::Par => Ok(()),
        PapelDispositivo::Librarian => Err(format!(
            "dispositivo com papel 'librarian' não pode emitir operações P1 na tabela '{}'",
            op.tabela
        )),
        PapelDispositivo::Companion => {
            if matches!(
                op.tabela.as_str(),
                "conversas" | "conversa_tarefas" | "conversa_eventos" | crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE
            ) {
                return Err(format!(
                    "dispositivo com papel 'companion' não pode sincronizar operações na tabela '{}'",
                    op.tabela
                ));
            }
            if op.tabela == "sync_arquivos" {
                let eh_sob_itens = |cam: &str| {
                    let low = cam.to_ascii_lowercase();
                    low.starts_with("itens/")
                        && cam.len() > "itens/".len()
                        && !cam.contains('\\')
                };
                match op.tipo_op.as_str() {
                    "upsert" => {
                        let caminho_rel = op
                            .payload
                            .get("caminho_relativo")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if !eh_sob_itens(caminho_rel) {
                            return Err(format!(
                                "dispositivo com papel 'companion' só pode sincronizar 'sync_arquivos' sob 'itens/' (recebido '{caminho_rel}')"
                            ));
                        }
                    }
                    "tombstone" => {
                        if let Some(caminho_rel) = op
                            .payload
                            .get("caminho_relativo")
                            .and_then(|v| v.as_str())
                            && !eh_sob_itens(caminho_rel)
                        {
                            return Err(format!(
                                "tombstone de 'companion' em 'sync_arquivos' não pode apontar para fora de 'itens/' (recebido '{caminho_rel}')"
                            ));
                        }
                    }
                    outro => {
                        return Err(format!(
                            "tipo_op '{outro}' não autorizado para 'companion' em 'sync_arquivos'"
                        ));
                    }
                }
            }
            Ok(())
        }
    }
}

/// 5. Quando `op.autor.tipo == "humano"`, exige `op.autor.id == dono_id_esperado`.
/// 6. Valida deriva de HLC remoto (`<= agora_ms + 5 min`).
/// 7. Aplica política de papel (`Companion`/`Librarian`) após toda a verificação criptográfica.
/// 8. Popula `op.assinatura = Some(op_cifrada.assinatura_ed25519)` para persistência e relay multi-hop.
pub fn abrir_e_validar_op_p1<'a, F>(
    workspace_id: &str,
    op_cifrada: &OpCifradaP1,
    obter_chave_versao: F,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
) -> ResRede<SyncOp>
where
    F: Fn(u32) -> Option<&'a ChaveSimetrica>,
{
    match abrir_e_validar_op_p1_detalhada(
        workspace_id,
        op_cifrada,
        obter_chave_versao,
        estado_confianca,
        dono_id_esperado,
        agora_ms,
    )? {
        OpP1Validada::Permitida { op, .. } => Ok(op),
        OpP1Validada::ProibidaPorPapel { motivo, .. } => Err(ErroRede::NaoAutorizado(motivo)),
    }
}

/// Variante interna usada pelo receptor de lotes P1 (`sync_p1`) para distinguir fraude/erro
/// criptográfico (`Err`, que aborta o lote inteiro) de uma op isolada autêntica mas proibida
/// por política de papel de dispositivo ativo (`Ok(OpP1Validada::ProibidaPorPapel)`).
pub(crate) fn abrir_e_validar_op_p1_detalhada<'a, F>(
    workspace_id: &str,
    op_cifrada: &OpCifradaP1,
    obter_chave_versao: F,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
) -> ResRede<OpP1Validada>
where
    F: Fn(u32) -> Option<&'a ChaveSimetrica>,
{
    validar_campo_dominio(workspace_id, "bancada_id")?;
    validar_campo_dominio(&op_cifrada.op_id, "op_id")?;
    if op_cifrada.seq <= 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq da OpCifradaP1 deve ser positivo, recebido {}",
            op_cifrada.seq
        )));
    }
    if dono_id_esperado.trim().is_empty() {
        return Err(ErroRede::Invalido(
            "dono_id_esperado não pode ser vazio".into(),
        ));
    }
    let agora_ms_u64 = u64::try_from(agora_ms)
        .map_err(|_| ErroRede::Invalido(format!("agora_ms inválido (negativo): {agora_ms}")))?;

    // 1. Ler cabeçalho para obter `chave_versao` antes de decifrar e validar autorização
    //    pelo log assinado (M1 — ZERO HLC na decisão de segurança):
    //    - `Ativo`: qualquer `chave_versao` válida no anel;
    //    - `Suspenso` ou desconhecido: sempre rejeitado;
    //    - `Revogado`: somente se `chave_versao > 0 && chave_versao <= versao_corte_para(pub, escopo)`;
    //    - `Aposentado`: mesmo corte de `chave_versao` + teto opcional `ultimo_seq_aposentado`.
    let escopo_id = crate::contratos_v1::escopo_workspace(&workspace_id);
    let cabecalho = desserializar_cabecalho(&op_cifrada.envelope_cifrado)?;
    let (registro, teto_seq_aposentado) = exigir_dispositivo_autor_op(
        estado_confianca,
        &op_cifrada.device_pub,
        &escopo_id,
        cabecalho.chave_versao,
        "SyncOp P1",
    )?;

    // 2. Localizar versão da chave e decifrar com AAD esperado.
    let k_workspace = obter_chave_versao(cabecalho.chave_versao).ok_or_else(|| {
        ErroRede::Cripto(format!(
            "chave de bancada '{workspace_id}' versão {} indisponível",
            cabecalho.chave_versao
        ))
    })?;
    let aad = AadObjeto {
        escopo_id,
        chave_versao: cabecalho.chave_versao,
        tipo_objeto: "sync_op".to_string(),
        id_objeto: op_cifrada.op_id.clone(),
    };
    let (cabecalho_dec, plaintext) = decifrar_objeto(
        k_workspace.as_bytes(),
        &aad,
        &op_cifrada.envelope_cifrado,
        LIMITE_DESCOMPRESSAO_OP,
    )?;

    // 3. Desserializar e conferir consistência estrutural e de identidade.
    let mut op: SyncOp = serde_json::from_slice(&plaintext).map_err(|e| {
        ErroRede::FormatoInvalido(format!("payload JSON de SyncOp inválido: {e}"))
    })?;
    validar_campo_dominio(&op.op_id, "op.op_id")?;
    validar_campo_dominio(&op.hlc, "op.hlc")?;
    validar_campo_dominio(&op.tabela, "op.tabela")?;
    validar_campo_dominio(&op.entidade_uuid, "op.entidade_uuid")?;
    validar_campo_dominio(&op.device_id, "op.device_id")?;

    if op.op_id != op_cifrada.op_id {
        return Err(ErroRede::FormatoInvalido(format!(
            "op_id interno ('{}') diverge do envelope ('{}')",
            op.op_id, op_cifrada.op_id
        )));
    }
    if op.seq != op_cifrada.seq || op.seq <= 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq interno ({}) diverge do envelope ({})",
            op.seq, op_cifrada.seq
        )));
    }
    if op.device_id != registro.device_id {
        return Err(ErroRede::NaoAutorizado(format!(
            "op.device_id ('{}') diverge do dispositivo autenticado ('{}')",
            op.device_id, registro.device_id
        )));
    }
    let tag_esperada = calcular_objeto_tag(k_workspace.as_bytes(), &op.tabela, &op.entidade_uuid);
    if cabecalho_dec.objeto_tag != tag_esperada {
        return Err(ErroRede::FormatoInvalido(
            "objeto_tag do cabeçalho diverge de (tabela, entidade_uuid)".into(),
        ));
    }

    // 4. Assinatura Ed25519 estrita sobre o domínio canônico independente de nó
    //    (SEMPRE validada ANTES da política de papel para jamais mascarar fraude/forja como A2!).
    let msg_assinar = bytes_para_assinar_op(workspace_id, &op, &op_cifrada.device_pub)?;
    verificar_assinatura_estrita(
        &op_cifrada.device_pub,
        &op_cifrada.assinatura_ed25519,
        &msg_assinar,
        "SyncOp P1",
    )?;

    // 5. Autoria humana deve corresponder ao `dono_id` esperado.
    if op.autor.tipo.trim().eq_ignore_ascii_case("humano") && op.autor.id != dono_id_esperado {
        return Err(ErroRede::NaoAutorizado(format!(
            "autor humano '{}' diverge do dono_id esperado '{dono_id_esperado}'",
            op.autor.id
        )));
    }

    // 6. Validação da deriva futura de HLC (<= agora_ms + 5 min; HLC nunca arbitra segurança)
    //    e teto opcional `ultimo_seq_aposentado` para dispositivos aposentados.
    validar_hlc_remoto(&op.hlc, agora_ms_u64).map_err(|e| {
        ErroRede::Invalido(format!("HLC remoto rejeitado na op '{}': {e}", op.op_id))
    })?;
    if let Some(teto_seq) = teto_seq_aposentado
        && op.seq > teto_seq
    {
        return Err(ErroRede::NaoAutorizado(format!(
            "op '{}' de dispositivo aposentado excede ultimo_seq_por_escopo ({} > {teto_seq})",
            op.op_id, op.seq
        )));
    }

    // 7. Blindagem de papel (C2 / A2): somente após todas as provas criptográficas e de identidade.
    if let Err(motivo) = validar_politica_papel_op_p1(registro.papel, &op) {
        return Ok(OpP1Validada::ProibidaPorPapel {
            op_id: op.op_id,
            seq: op.seq,
            papel: registro.papel,
            motivo,
            dispositivo_ativo: registro.status == EstadoDispositivo::Ativo,
        });
    }

    // 8. Preserva a assinatura original de A para persistência em `sync_ops.assinatura` e relay multi-hop.
    op.assinatura = Some(op_cifrada.assinatura_ed25519.clone());

    Ok(OpP1Validada::Permitida {
        op,
        papel: registro.papel,
    })
}

// ---------- Cifra e assinatura de PayloadCatalogoSync ----------

/// Domínio canônico assinado em Ed25519 para `PayloadCatalogoSync`:
/// `b"atelier-catalogo-sync-v1\0" || chave_versao (be4) || seq_max_log (be8) || emissor_pub (32B) || BLAKE3(plaintext_json) (32B)`.
pub fn bytes_para_assinar_catalogo(
    chave_versao: u32,
    seq_max_log: i64,
    emissor_pub: &[u8; 32],
    plaintext_json: &[u8],
) -> Vec<u8> {
    let hash_plaintext = blake3::hash(plaintext_json);
    let mut buf = Vec::with_capacity(DOMINIO_ASSINATURA_CATALOGO.len() + 4 + 8 + 32 + 32);
    buf.extend_from_slice(DOMINIO_ASSINATURA_CATALOGO);
    buf.extend_from_slice(&chave_versao.to_be_bytes());
    buf.extend_from_slice(&seq_max_log.to_be_bytes());
    buf.extend_from_slice(emissor_pub);
    buf.extend_from_slice(hash_plaintext.as_bytes());
    buf
}

/// Cifra e assina um `PayloadCatalogoSync` sob `K_catalogo_vN` para envio em `CatalogoSyncResposta`.
pub fn selar_catalogo_sync(
    payload: &PayloadCatalogoSync,
    k_catalogo: &ChaveSimetrica,
    chave_versao: u32,
    seq_max_log: i64,
    device_signing: &SigningKey,
) -> ResRede<CatalogoSyncSelado> {
    if seq_max_log < 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq_max_log negativo: {seq_max_log}"
        )));
    }
    if payload.dono_id.trim().is_empty() {
        return Err(ErroRede::FormatoInvalido(
            "dono_id vazio em PayloadCatalogoSync".into(),
        ));
    }

    let plaintext = serde_json::to_vec(payload).map_err(|e| {
        ErroRede::FormatoInvalido(format!("erro serializando PayloadCatalogoSync: {e}"))
    })?;
    if plaintext.len() > LIMITE_DESCOMPRESSAO_CATALOGO {
        return Err(ErroRede::FormatoInvalido(format!(
            "PayloadCatalogoSync ({} bytes) excede o limite máximo ({LIMITE_DESCOMPRESSAO_CATALOGO} bytes)",
            plaintext.len()
        )));
    }

    let objeto_tag = calcular_objeto_tag(k_catalogo.as_bytes(), "catalogo_sync", "catalogo_dono");
    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO,
        chave_versao,
        key_id: k_catalogo.key_id(),
        compressao: escolher_compressao(plaintext.len()),
        sinal_atencao: false,
        objeto_tag,
    };
    let aad = AadObjeto {
        escopo_id: "catalogo_dono".to_string(),
        chave_versao,
        tipo_objeto: "catalogo_sync".to_string(),
        id_objeto: seq_max_log.to_string(),
    };

    let payload_cifrado = cifrar_objeto(k_catalogo.as_bytes(), &cabecalho, &aad, &plaintext)?;
    let emissor_pub = device_signing.verifying_key().to_bytes();
    let msg_assinar =
        bytes_para_assinar_catalogo(chave_versao, seq_max_log, &emissor_pub, &plaintext);
    let assinatura_ed25519 = device_signing.sign(&msg_assinar).to_bytes().to_vec();

    Ok(CatalogoSyncSelado {
        payload_cifrado,
        chave_versao,
        seq_max_log,
        emissor_pub,
        assinatura_ed25519,
    })
}

/// Variante de [`selar_catalogo_sync`] com padding AEAD determinístico (`VERSAO_FORMATO_PADDED`, M1)
/// para armazenamento Zero-Knowledge no Librarian.
pub fn selar_catalogo_sync_padded(
    payload: &PayloadCatalogoSync,
    k_catalogo: &ChaveSimetrica,
    chave_versao: u32,
    seq_max_log: i64,
    device_signing: &SigningKey,
) -> ResRede<CatalogoSyncSelado> {
    if seq_max_log < 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq_max_log negativo: {seq_max_log}"
        )));
    }
    if payload.dono_id.trim().is_empty() {
        return Err(ErroRede::FormatoInvalido(
            "dono_id vazio em PayloadCatalogoSync".into(),
        ));
    }
    let plaintext = serde_json::to_vec(payload).map_err(|e| {
        ErroRede::FormatoInvalido(format!("erro serializando PayloadCatalogoSync: {e}"))
    })?;
    if plaintext.len() > LIMITE_DESCOMPRESSAO_CATALOGO {
        return Err(ErroRede::FormatoInvalido(format!(
            "PayloadCatalogoSync ({} bytes) excede o limite máximo ({LIMITE_DESCOMPRESSAO_CATALOGO} bytes)",
            plaintext.len()
        )));
    }
    let objeto_tag = calcular_objeto_tag(k_catalogo.as_bytes(), "catalogo_sync", "catalogo_dono");
    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO_PADDED,
        chave_versao,
        key_id: k_catalogo.key_id(),
        compressao: escolher_compressao(plaintext.len()),
        sinal_atencao: false,
        objeto_tag,
    };
    let aad = AadObjeto {
        escopo_id: "catalogo_dono".to_string(),
        chave_versao,
        tipo_objeto: "catalogo_sync".to_string(),
        id_objeto: seq_max_log.to_string(),
    };
    let payload_cifrado = cifrar_objeto(k_catalogo.as_bytes(), &cabecalho, &aad, &plaintext)?;
    let emissor_pub = device_signing.verifying_key().to_bytes();
    let msg_assinar =
        bytes_para_assinar_catalogo(chave_versao, seq_max_log, &emissor_pub, &plaintext);
    let assinatura_ed25519 = device_signing.sign(&msg_assinar).to_bytes().to_vec();

    Ok(CatalogoSyncSelado {
        payload_cifrado,
        chave_versao,
        seq_max_log,
        emissor_pub,
        assinatura_ed25519,
    })
}

/// Abre e valida estritamente um [`CatalogoSyncSelado`]:
///
/// - Exige `envelope.emissor_pub == *par_pub_tls` e que o par esteja `Ativo` em `estado_confianca`.
/// - Decifra sob `K_catalogo` da versão indicada com limite `LIMITE_DESCOMPRESSAO_CATALOGO`.
/// - Verifica assinatura `Ed25519` estrita (`verify_strict`).
/// - Exige imutabilidade de `dono_id`, `raiz_pub` e `r_pub` (divergência → `ErroRede::ConflitoLog`).
#[allow(clippy::too_many_arguments)]
pub fn abrir_e_validar_catalogo_sync<'a, F>(
    envelope: &CatalogoSyncSelado,
    par_pub_tls: &[u8; 32],
    obter_k_catalogo: F,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    raiz_pub_esperada: &[u8; 32],
    r_pub_esperada: &[u8; 32],
) -> ResRede<PayloadCatalogoSync>
where
    F: Fn(u32) -> Option<&'a ChaveSimetrica>,
{
    if envelope.seq_max_log < 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq_max_log negativo no catálogo sync: {}",
            envelope.seq_max_log
        )));
    }
    if &envelope.emissor_pub != par_pub_tls {
        return Err(ErroRede::NaoAutorizado(
            "emissor_pub do catálogo sync diverge da identidade autenticada no túnel TLS".into(),
        ));
    }
    let _ = exigir_dispositivo_ativo(estado_confianca, par_pub_tls, "catálogo sync")?;

    let cabecalho = desserializar_cabecalho(&envelope.payload_cifrado)?;
    if cabecalho.chave_versao != envelope.chave_versao {
        return Err(ErroRede::FormatoInvalido(format!(
            "chave_versao do cabeçalho ({}) diverge do envelope ({})",
            cabecalho.chave_versao, envelope.chave_versao
        )));
    }
    let k_catalogo = obter_k_catalogo(envelope.chave_versao).ok_or_else(|| {
        ErroRede::Cripto(format!(
            "K_catalogo versão {} indisponível",
            envelope.chave_versao
        ))
    })?;
    let aad = AadObjeto {
        escopo_id: "catalogo_dono".to_string(),
        chave_versao: envelope.chave_versao,
        tipo_objeto: "catalogo_sync".to_string(),
        id_objeto: envelope.seq_max_log.to_string(),
    };
    let (_, plaintext) = decifrar_objeto(
        k_catalogo.as_bytes(),
        &aad,
        &envelope.payload_cifrado,
        LIMITE_DESCOMPRESSAO_CATALOGO,
    )?;

    let msg_assinar = bytes_para_assinar_catalogo(
        envelope.chave_versao,
        envelope.seq_max_log,
        &envelope.emissor_pub,
        &plaintext,
    );
    verificar_assinatura_estrita(
        par_pub_tls,
        &envelope.assinatura_ed25519,
        &msg_assinar,
        "catálogo sync",
    )?;

    let payload: PayloadCatalogoSync = serde_json::from_slice(&plaintext).map_err(|e| {
        ErroRede::FormatoInvalido(format!("JSON de PayloadCatalogoSync inválido: {e}"))
    })?;

    if payload.dono_id != dono_id_esperado {
        return Err(ErroRede::ConflitoLog(format!(
            "dono_id imutável divergente no catálogo sync: esperado '{dono_id_esperado}', recebido '{}'",
            payload.dono_id
        )));
    }
    if &payload.raiz_pub != raiz_pub_esperada {
        return Err(ErroRede::ConflitoLog(
            "raiz_pub imutável divergente no catálogo sync".into(),
        ));
    }
    if &payload.r_pub != r_pub_esperada {
        return Err(ErroRede::ConflitoLog(
            "r_pub imutável divergente no catálogo sync".into(),
        ));
    }

    Ok(payload)
}

// ---------- Fragmentação em lotes seguros e limites anti-DoS ----------

/// Seleciona o primeiro lote de `ops` respeitando simultaneamente [`MAX_OPS_POR_LOTE`] (64),
/// [`MAX_BYTES_LOTE_CIFRADO`] (1,5 MiB) para múltiplas ops e [`MAX_BYTES_OP_UNICA_CIFRADA`]
/// (~2,67 MiB) quando uma única op grande segue sozinha no lote, retornando
/// `(lote, mais_disponiveis)`.
pub fn particionar_lote_ops(ops: Vec<OpCifradaP1>) -> (Vec<OpCifradaP1>, bool) {
    let mut lote = Vec::with_capacity(ops.len().min(MAX_OPS_POR_LOTE));
    let mut bytes_total: usize = 0;
    let mut iter = ops.into_iter();

    while let Some(op) = iter.next() {
        if lote.len() >= MAX_OPS_POR_LOTE {
            return (lote, true);
        }
        let tam = op.envelope_cifrado.len();
        if lote.is_empty() && tam > MAX_BYTES_LOTE_CIFRADO && tam <= MAX_BYTES_OP_UNICA_CIFRADA {
            lote.push(op);
            return (lote, iter.next().is_some());
        }
        if bytes_total.saturating_add(tam) > MAX_BYTES_LOTE_CIFRADO {
            return (lote, true);
        }
        bytes_total = bytes_total.saturating_add(tam);
        lote.push(op);
    }

    (lote, false)
}

/// Valida os limites anti-DoS de um [`SyncOpsLote`] **antes** de decifrar qualquer envelope.
pub fn validar_limites_lote(lote: &SyncOpsLote) -> ResRede<()> {
    if lote.ops.len() > MAX_OPS_POR_LOTE {
        return Err(ErroRede::FormatoInvalido(format!(
            "lote P1 excede o limite de operações: {} > {MAX_OPS_POR_LOTE}",
            lote.ops.len()
        )));
    }
    if lote.ops.len() == 1 {
        let tam = lote.ops[0].envelope_cifrado.len();
        if tam > MAX_BYTES_OP_UNICA_CIFRADA {
            return Err(ErroRede::FormatoInvalido(format!(
                "lote P1 com 1 operação excede o limite de bytes cifrados: {tam} > {MAX_BYTES_OP_UNICA_CIFRADA}"
            )));
        }
    } else {
        let mut bytes_total: usize = 0;
        for op in &lote.ops {
            bytes_total = bytes_total.saturating_add(op.envelope_cifrado.len());
            if bytes_total > MAX_BYTES_LOTE_CIFRADO {
                return Err(ErroRede::FormatoInvalido(format!(
                    "lote P1 excede o limite de bytes cifrados: {bytes_total} > {MAX_BYTES_LOTE_CIFRADO}"
                )));
            }
        }
    }
    if !lote.ops.is_empty() && (lote.seq_inicio <= 0 || lote.seq_fim < lote.seq_inicio) {
        return Err(ErroRede::FormatoInvalido(format!(
            "intervalo de seq inválido no lote P1: {}..={}",
            lote.seq_inicio, lote.seq_fim
        )));
    }
    Ok(())
}

/// Determina a `chave_versao` permitida para relay/retransmissão P1 de uma op do autor
/// `device_pub` no escopo `escopo_id` (M1 — corte estrito pelo log assinado, ZERO HLC):
///
/// - `Ativo`: permitido com `chave_versao_envio` (desde que `> 0`);
/// - `Revogado` ou `Aposentado`: permitido **somente** se `versao_corte > 0`, devolvendo
///   `Some(versao_corte.min(chave_versao_envio))` para selar sob a chave pré-corte;
/// - `Suspenso` ou desconhecido: rejeitado (`None`).
pub(crate) fn autor_op_permitido_para_relay(
    estado_confianca: &EstadoConfianca,
    device_pub: &[u8; 32],
    escopo_id: &str,
    chave_versao_envio: u32,
) -> Option<u32> {
    if chave_versao_envio == 0 {
        return None;
    }
    let reg = estado_confianca.dispositivos.get(device_pub)?;
    match reg.status {
        EstadoDispositivo::Ativo => Some(chave_versao_envio),
        EstadoDispositivo::Revogado | EstadoDispositivo::Aposentado => {
            let versao_corte = estado_confianca.versao_corte_para(device_pub, escopo_id);
            if versao_corte == 0 {
                None
            } else {
                Some(versao_corte.min(chave_versao_envio))
            }
        }
        EstadoDispositivo::Suspenso => None,
    }
}

/// Resolve `(device_pub, versao_relay)` a partir de `device_id` usando [`autor_op_permitido_para_relay`].
pub(crate) fn resolver_autor_para_relay(
    estado_confianca: &EstadoConfianca,
    device_id: &str,
    escopo_id: &str,
    chave_versao_envio: u32,
) -> Option<([u8; 32], u32)> {
    let reg = estado_confianca
        .dispositivos
        .values()
        .find(|r| r.device_id == device_id)?;
    let versao_relay = autor_op_permitido_para_relay(
        estado_confianca,
        &reg.device_pub,
        escopo_id,
        chave_versao_envio,
    )?;
    Some((reg.device_pub, versao_relay))
}

fn exigir_dispositivo_autor_op<'a>(
    estado: &'a EstadoConfianca,
    device_pub: &[u8; 32],
    escopo_id: &str,
    chave_versao: u32,
    contexto: &str,
) -> ResRede<(&'a RegistroDispositivo, Option<i64>)> {
    let reg = estado.dispositivos.get(device_pub).ok_or_else(|| {
        ErroRede::NaoAutorizado(format!(
            "dispositivo emissor de {contexto} não consta no log de confiança"
        ))
    })?;
    match reg.status {
        EstadoDispositivo::Ativo => Ok((reg, None)),
        EstadoDispositivo::Revogado => {
            let versao_corte = estado.versao_corte_para(device_pub, escopo_id);
            if chave_versao == 0 || versao_corte == 0 || chave_versao > versao_corte {
                return Err(ErroRede::DispositivoRevogado(format!(
                    "op de dispositivo revogado rejeitada em '{escopo_id}': chave_versao={chave_versao} excede versao_corte={versao_corte}"
                )));
            }
            Ok((reg, None))
        }
        EstadoDispositivo::Aposentado => {
            let versao_corte = estado.versao_corte_para(device_pub, escopo_id);
            if chave_versao == 0 || versao_corte == 0 || chave_versao > versao_corte {
                return Err(ErroRede::NaoAutorizado(format!(
                    "op de dispositivo aposentado rejeitada em '{escopo_id}': chave_versao={chave_versao} excede versao_corte={versao_corte}"
                )));
            }
            let teto_seq = estado
                .ultimo_seq_aposentado
                .get(device_pub)
                .and_then(|m| m.get(escopo_id))
                .copied();
            Ok((reg, teto_seq))
        }
        EstadoDispositivo::Suspenso => Err(ErroRede::NaoAutorizado(format!(
            "dispositivo emissor de {contexto} está suspenso por conflito no log"
        ))),
    }
}

// ---------- Rastreador verificável da Fronteira P1 ----------

/// Estado da fronteira P1 rastreado para um par específico em uma bancada.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstadoParFronteiraP1 {
    pub seq_alvo_congelado: i64,
    pub aplicado_ate_seq: i64,
    pub seqs_fora_de_ordem: BTreeSet<i64>,
    pub inbox_pendentes: u64,
}

impl EstadoParFronteiraP1 {
    pub fn sem_lacunas(&self) -> bool {
        self.seqs_fora_de_ordem.is_empty()
    }

    pub fn em_dia(&self) -> bool {
        self.aplicado_ate_seq >= self.seq_alvo_congelado
            && self.inbox_pendentes == 0
            && self.sem_lacunas()
    }

    pub fn como_fronteira(&self, workspace_id: &str) -> FronteiraP1 {
        FronteiraP1 {
            workspace_id: workspace_id.to_string(),
            seq_alvo_congelado: self.seq_alvo_congelado,
            aplicado_ate_seq: self.aplicado_ate_seq,
            inbox_pendentes: self.inbox_pendentes,
            sem_lacunas: self.sem_lacunas(),
            em_dia: self.em_dia(),
        }
    }

    fn drenar_contiguos(&mut self) {
        while self
            .seqs_fora_de_ordem
            .remove(&(self.aplicado_ate_seq + 1))
        {
            self.aplicado_ate_seq += 1;
        }
    }
}

/// Rastreador verificável da Fronteira P1 por `(bancada_id, par_pub)` (§7.1).
///
/// Congela o `seq_alvo_congelado` no início de cada rodada de verificação, rastreia o prefixo
/// contíguo aplicado (`aplicado_ate_seq`) separando sequências recebidas fora de ordem
/// (`seqs_fora_de_ordem`) e só declara `em_dia = true` quando:
/// `aplicado_ate_seq >= seq_alvo_congelado && inbox_pendentes == 0 && sem_lacunas`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RastreadorFronteiraP1 {
    estados: BTreeMap<(String, [u8; 32]), EstadoParFronteiraP1>,
    /// Pares que responderam explicitamente `bancada_ausente = true` para `(bancada_id, par_pub)`.
    ausentes_no_par: BTreeSet<(String, [u8; 32])>,
}

impl RastreadorFronteiraP1 {
    pub fn novo() -> Self {
        Self::default()
    }

    /// Registra que `par_pub` respondeu `bancada_ausente = true` para `bancada_id`, dispensando
    /// a exigência de fronteira para esta combinação até que o par passe a possuir a bancada.
    pub fn marcar_workspace_ausente(&mut self, workspace_id: &str, par_pub: [u8; 32]) {
        let chave = (workspace_id.to_string(), par_pub);
        self.estados.remove(&chave);
        self.ausentes_no_par.insert(chave);
    }

    /// Remove a marcação de `bancada_ausente` para `(bancada_id, par_pub)`.
    pub fn limpar_workspace_ausente(&mut self, workspace_id: &str, par_pub: &[u8; 32]) {
        self.ausentes_no_par
            .remove(&(workspace_id.to_string(), *par_pub));
    }

    /// Informa se `par_pub` declarou explicitamente que não possui `bancada_id` localmente.
    pub fn workspace_ausente_no_par(&self, workspace_id: &str, par_pub: &[u8; 32]) -> bool {
        self.ausentes_no_par
            .contains(&(workspace_id.to_string(), *par_pub))
    }

    /// Congela o alvo anunciado por `par_pub` para `bancada_id` na rodada atual,
    /// inicializando ou avançando `aplicado_ate_seq` a partir do watermark local conhecido.
    pub fn congelar_alvo(
        &mut self,
        workspace_id: &str,
        par_pub: [u8; 32],
        seq_alvo_congelado: i64,
        aplicado_ate_seq_inicial: i64,
    ) -> FronteiraP1 {
        let alvo = seq_alvo_congelado.max(0);
        let base = aplicado_ate_seq_inicial.max(0);
        self.ausentes_no_par
            .remove(&(workspace_id.to_string(), par_pub));
        let entry = self
            .estados
            .entry((workspace_id.to_string(), par_pub))
            .or_insert_with(|| EstadoParFronteiraP1 {
                seq_alvo_congelado: alvo,
                aplicado_ate_seq: base,
                seqs_fora_de_ordem: BTreeSet::new(),
                inbox_pendentes: 0,
            });
        entry.seq_alvo_congelado = alvo;
        if base > entry.aplicado_ate_seq {
            entry.aplicado_ate_seq = base;
            entry.seqs_fora_de_ordem.retain(|&s| s > base);
            entry.drenar_contiguos();
        }
        entry.como_fronteira(workspace_id)
    }

    /// Registra que o `seq` proveniente de `par_pub` na `bancada_id` foi recebido/aplicado.
    ///
    /// Se `seq == aplicado_ate_seq + 1`, avança o prefixo contíguo drenando quaisquer `seq`
    /// que aguardavam em `seqs_fora_de_ordem`. Se `seq > aplicado_ate_seq + 1`, marca lacuna.
    pub fn registrar_seq_aplicado(
        &mut self,
        workspace_id: &str,
        par_pub: [u8; 32],
        seq: i64,
    ) -> FronteiraP1 {
        self.ausentes_no_par
            .remove(&(workspace_id.to_string(), par_pub));
        let entry = self
            .estados
            .entry((workspace_id.to_string(), par_pub))
            .or_insert_with(|| EstadoParFronteiraP1 {
                seq_alvo_congelado: 0,
                aplicado_ate_seq: 0,
                seqs_fora_de_ordem: BTreeSet::new(),
                inbox_pendentes: 0,
            });
        if seq > entry.aplicado_ate_seq {
            if seq == entry.aplicado_ate_seq + 1 {
                entry.aplicado_ate_seq = seq;
                entry.drenar_contiguos();
            } else {
                entry.seqs_fora_de_ordem.insert(seq);
            }
        }
        entry.como_fronteira(workspace_id)
    }

    /// Registra a aplicação de um lote contíguo `seq_inicio..=seq_fim` proveniente de `par_pub`.
    ///
    /// Quando `seq_inicio <= aplicado_ate_seq + 1`, avança o prefixo contíguo diretamente até
    /// `seq_fim` (suportando lacunas intencionais por filtragem de ops do próprio par ou compactação
    /// no emissor). Quando `seq_inicio > aplicado_ate_seq + 1`, registra os `seqs_presentes` em
    /// `seqs_fora_de_ordem` para sinalizar lacuna real até que o intervalo anterior chegue.
    pub fn registrar_intervalo_aplicado(
        &mut self,
        workspace_id: &str,
        par_pub: [u8; 32],
        seq_inicio: i64,
        seq_fim: i64,
        seqs_presentes: &[i64],
    ) -> FronteiraP1 {
        self.ausentes_no_par
            .remove(&(workspace_id.to_string(), par_pub));
        let entry = self
            .estados
            .entry((workspace_id.to_string(), par_pub))
            .or_insert_with(|| EstadoParFronteiraP1 {
                seq_alvo_congelado: 0,
                aplicado_ate_seq: 0,
                seqs_fora_de_ordem: BTreeSet::new(),
                inbox_pendentes: 0,
            });
        if seq_fim > entry.aplicado_ate_seq {
            if seq_inicio <= entry.aplicado_ate_seq + 1 {
                entry.aplicado_ate_seq = seq_fim;
                entry.seqs_fora_de_ordem.retain(|&s| s > seq_fim);
                entry.drenar_contiguos();
            } else {
                for &s in seqs_presentes {
                    if s > entry.aplicado_ate_seq {
                        entry.seqs_fora_de_ordem.insert(s);
                    }
                }
                if seqs_presentes.is_empty() {
                    entry.seqs_fora_de_ordem.insert(seq_fim);
                }
            }
        }
        entry.como_fronteira(workspace_id)
    }

    /// Remove todas as entradas rastreadas (ex.: ao pausar a rede).
    pub fn limpar(&mut self) {
        self.estados.clear();
        self.ausentes_no_par.clear();
    }

    /// Atualiza a contagem de operações presas na caixa de entrada causal (`sync_inbox`).
    pub fn atualizar_inbox(
        &mut self,
        workspace_id: &str,
        par_pub: [u8; 32],
        inbox_pendentes: u64,
    ) -> FronteiraP1 {
        let entry = self
            .estados
            .entry((workspace_id.to_string(), par_pub))
            .or_insert_with(|| EstadoParFronteiraP1 {
                seq_alvo_congelado: 0,
                aplicado_ate_seq: 0,
                seqs_fora_de_ordem: BTreeSet::new(),
                inbox_pendentes,
            });
        entry.inbox_pendentes = inbox_pendentes;
        entry.como_fronteira(workspace_id)
    }

    /// Consulta o estado consolidado [`FronteiraP1`] para `(bancada_id, par_pub)`.
    pub fn fronteira(&self, workspace_id: &str, par_pub: &[u8; 32]) -> Option<FronteiraP1> {
        self.estados
            .get(&(workspace_id.to_string(), *par_pub))
            .map(|e| e.como_fronteira(workspace_id))
    }

    /// Consulta os detalhes internos (incluindo `seqs_fora_de_ordem`) de `(bancada_id, par_pub)`.
    pub fn detalhes(
        &self,
        workspace_id: &str,
        par_pub: &[u8; 32],
    ) -> Option<&EstadoParFronteiraP1> {
        self.estados.get(&(workspace_id.to_string(), *par_pub))
    }

    /// Remove o rastreamento de `(bancada_id, par_pub)`.
    pub fn remover(&mut self, workspace_id: &str, par_pub: &[u8; 32]) -> Option<EstadoParFronteiraP1> {
        self.ausentes_no_par
            .remove(&(workspace_id.to_string(), *par_pub));
        self.estados.remove(&(workspace_id.to_string(), *par_pub))
    }

    /// Remove todas as bancadas rastreadas para `par_pub` (ex.: desconexão do par).
    pub fn remover_par(&mut self, par_pub: &[u8; 32]) {
        self.estados.retain(|(_, pub_key), _| pub_key != par_pub);
        self.ausentes_no_par.retain(|(_, pub_key)| pub_key != par_pub);
    }

    /// Remove todos os pares rastreados para `bancada_id` (ex.: Selective Sync desabilitou a bancada).
    pub fn remover_workspace(&mut self, workspace_id: &str) {
        self.estados.retain(|(bid, _), _| bid != workspace_id);
        self.ausentes_no_par.retain(|(bid, _)| bid != workspace_id);
    }

    /// Regra de rebase após poda (§5.2): um nó que retorna com watermark mais antigo que a época
    /// de poda remota deve executar rebase limpo antes de aplicar deltas incrementais.
    pub fn precisa_rebase(
        poda_epoca_remota: i64,
        poda_cutoff_remoto: &str,
        poda_epoca_local: i64,
        meu_ultimo_hlc_recebido: &str,
    ) -> bool {
        poda_epoca_remota > poda_epoca_local
            && (meu_ultimo_hlc_recebido.is_empty()
                || meu_ultimo_hlc_recebido < poda_cutoff_remoto)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::rede::cripto::criar_envelope_chave;
    use crate::rede::log_dispositivos::{
        EventoLogDispositivos, PayloadAposentar, PayloadDelegar, PayloadRevogar, reconstruir_estado,
    };
    use crate::rede::tipos::{AssinaturaAtestado, CabecaLog, EstadoWorker, PapelDispositivo, TipoChave};
    use crate::sync::identidade::{Autor, Hlc, TETO_DERIVA_FUTURA_MS};
    use serde_json::json;

    // 2026-12-18T10:10:00Z em ms — posterior aos eventos de `montar_cenario_rede` (10:00..10:06Z).
    const AGORA_MS: i64 = 1_797_588_600_000;
    const REVOGADO_EM_MS: u64 = 1_797_588_180_000; // 2026-12-18T10:03:00Z
    const DONO_ID: &str = "dono-paulo-001";

    fn signing_key_de(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn payload_delegar(device_id: &str, nome: &str, admin: bool) -> PayloadDelegar {
        let capacidades = if admin {
            vec!["admin".into(), "sync".into()]
        } else {
            vec!["sync".into()]
        };
        PayloadDelegar {
            device_id: device_id.into(),
            x25519_pub: [0x42; 32],
            nome: nome.into(),
            papel: PapelDispositivo::Par,
            capacidades,
            os: "linux".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: BTreeMap::new(),
        }
    }

    struct CenarioRede {
        raiz: SigningKey,
        dev_a: SigningKey,
        dev_b: SigningKey,
        dev_revogado: SigningKey,
        dev_aposentado: SigningKey,
        dev_suspenso: SigningKey,
        eventos: Vec<EventoLogDispositivos>,
        estado: EstadoConfianca,
    }

    fn montar_cenario_rede() -> CenarioRede {
        let raiz = signing_key_de(0x01);
        let dev_a = signing_key_de(0x11);
        let dev_b = signing_key_de(0x22);
        let dev_revogado = signing_key_de(0x33);
        let dev_aposentado = signing_key_de(0x44);
        let dev_suspenso = signing_key_de(0x55);

        let mut p_e1 = payload_delegar("dev-a", "PC-A", true);
        p_e1.chaves_versao.insert("rede".into(), 1);
        p_e1.chaves_versao.insert("catalogo_dono".into(), 1);
        p_e1.chaves_versao.insert("bancada:bancada-a".into(), 1);
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            dev_a.verifying_key().to_bytes(),
            &p_e1,
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            dev_b.verifying_key().to_bytes(),
            &payload_delegar("dev-b", "PC-B", true),
            "2026-12-18T10:01:00Z",
            &dev_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            dev_revogado.verifying_key().to_bytes(),
            &payload_delegar("dev-rev", "PC-Revogado", false),
            "2026-12-18T10:02:00Z",
            &dev_a,
        )
        .unwrap();
        let mut nova_versao = BTreeMap::new();
        nova_versao.insert("rede".into(), 2);
        nova_versao.insert("catalogo_dono".into(), 2);
        nova_versao.insert("bancada:bancada-a".into(), 2);
        let e4 = EventoLogDispositivos::criar_revogar(
            4,
            e3.hash,
            dev_revogado.verifying_key().to_bytes(),
            &PayloadRevogar {
                motivo: Some("teste de revogação".into()),
                nova_chave_versao: nova_versao,
                ..PayloadRevogar::default()
            },
            "2026-12-18T10:03:00Z",
            &dev_a,
        )
        .unwrap();
        let e5 = EventoLogDispositivos::criar_delegar(
            5,
            e4.hash,
            dev_aposentado.verifying_key().to_bytes(),
            &payload_delegar("dev-apo", "PC-Aposentado", false),
            "2026-12-18T10:04:00Z",
            &dev_a,
        )
        .unwrap();
        let mut ultimo_seq_apo = BTreeMap::new();
        ultimo_seq_apo.insert("bancada:bancada-a".into(), 20i64);
        let e6 = EventoLogDispositivos::criar_aposentar(
            6,
            e5.hash,
            &PayloadAposentar {
                motivo: Some("aposentadoria teste".into()),
                ultimo_seq_por_escopo: ultimo_seq_apo,
            },
            "2026-12-18T10:05:00Z",
            &dev_aposentado,
        )
        .unwrap();
        let e7 = EventoLogDispositivos::criar_delegar(
            7,
            e6.hash,
            dev_suspenso.verifying_key().to_bytes(),
            &payload_delegar("dev-susp", "PC-Suspenso", true),
            "2026-12-18T10:06:00Z",
            &dev_a,
        )
        .unwrap();

        let eventos = vec![e1, e2, e3, e4, e5, e6, e7];
        let mut estado =
            reconstruir_estado(&raiz.verifying_key().to_bytes(), &eventos).unwrap();
        estado
            .dispositivos
            .get_mut(&dev_suspenso.verifying_key().to_bytes())
            .unwrap()
            .status = EstadoDispositivo::Suspenso;

        CenarioRede {
            raiz,
            dev_a,
            dev_b,
            dev_revogado,
            dev_aposentado,
            dev_suspenso,
            eventos,
            estado,
        }
    }

    fn op_exemplo(seq: i64, device_id: &str, wall_ms: u64, corpo: &str) -> SyncOp {
        let hlc = Hlc {
            wall_ms,
            logical: 0,
            device_id: device_id.into(),
        }
        .to_string();
        SyncOp {
            seq,
            op_id: format!("op-{device_id}-{seq}"),
            device_id: device_id.into(),
            hlc,
            tabela: "itens".into(),
            entidade_uuid: format!("item-uuid-{seq}"),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "uuid": format!("item-uuid-{seq}"),
                "titulo": "Documento de teste",
                "corpo": corpo,
            }),
            autor: Autor {
                tipo: "humano".into(),
                id: DONO_ID.into(),
                handle: "@paulo".into(),
                tag: "7k2m".into(),
            },
            assinatura: None,
            origem: "local".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
        }
    }

    #[test]
    fn op_p1_round_trip_e_rotacao_de_chave_workspace() {
        let cen = montar_cenario_rede();
        let k1 = ChaveSimetrica::de_bytes([0xA1; 32]);
        let k2 = ChaveSimetrica::de_bytes([0xB2; 32]);
        let mut anel = BTreeMap::new();
        anel.insert(1u32, k1.clone());
        anel.insert(2u32, k2.clone());

        // Op pequena (< 512 B) na versão antiga v1 -> Compressao::Nenhuma
        let op_v1 = op_exemplo(1, "dev-a", AGORA_MS as u64, "curto");
        let selada_v1 = selar_op_p1("bancada-1", &op_v1, &k1, 1, &cen.dev_a).unwrap();
        let cab_v1 = desserializar_cabecalho(&selada_v1.envelope_cifrado).unwrap();
        assert_eq!(cab_v1.chave_versao, 1);
        assert_eq!(cab_v1.compressao, Compressao::Nenhuma);

        // Op grande (>= 512 B) na versão rotacionada v2 -> Compressao::Deflate
        let mut op_v2 = op_exemplo(2, "dev-b", AGORA_MS as u64, &"conteudo repetitivo ".repeat(60));
        op_v2.autor = Autor {
            tipo: "agente".into(),
            id: "agente:claude".into(),
            handle: "@claude".into(),
            tag: "abcd".into(),
        };
        let selada_v2 = selar_op_p1("bancada-1", &op_v2, &k2, 2, &cen.dev_b).unwrap();
        let cab_v2 = desserializar_cabecalho(&selada_v2.envelope_cifrado).unwrap();
        assert_eq!(cab_v2.chave_versao, 2);
        assert_eq!(cab_v2.compressao, Compressao::Deflate);

        // Ambas abrem corretamente usando o anel histórico de versões e preservam a assinatura original
        let aberta_v1 = abrir_e_validar_op_p1(
            "bancada-1",
            &selada_v1,
            |v| anel.get(&v),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap();
        let mut esperado_v1 = op_v1.clone();
        esperado_v1.assinatura = Some(selada_v1.assinatura_ed25519.clone());
        assert_eq!(aberta_v1, esperado_v1);

        let aberta_v2 = abrir_e_validar_op_p1(
            "bancada-1",
            &selada_v2,
            |v| anel.get(&v),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap();
        let mut esperado_v2 = op_v2.clone();
        esperado_v2.assinatura = Some(selada_v2.assinatura_ed25519.clone());
        assert_eq!(aberta_v2, esperado_v2);
    }

    #[test]
    fn relay_autentico_multi_hop_preserva_assinatura_com_novo_seq_e_chave_rotacionada() {
        let cen = montar_cenario_rede();
        let k1 = ChaveSimetrica::de_bytes([0xA1; 32]);
        let k2 = ChaveSimetrica::de_bytes([0xB2; 32]);
        let mut anel = BTreeMap::new();
        anel.insert(1u32, k1.clone());
        anel.insert(2u32, k2.clone());

        // A cria op com seq=1, origem="local" e sela sob K_bancada v1
        let mut op_a = op_exemplo(1, "dev-a", AGORA_MS as u64, "texto multi-hop");
        op_a.objeto_tag = vec![0x77; 32];
        op_a.contexto_causal = json!({
            "hlc_anterior": "0000017499999990-0000-dev-a",
            "device_anterior": "dev-a",
        });
        let selada_ab = selar_op_p1("bancada-relay", &op_a, &k1, 1, &cen.dev_a).unwrap();

        // B recebe de A, abre e valida (obtém assinatura original de A)
        let mut op_em_b = abrir_e_validar_op_p1(
            "bancada-relay",
            &selada_ab,
            |v| anel.get(&v),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap();
        let sig_a = op_em_b.assinatura.clone().expect("assinatura de A preservada");
        assert_eq!(sig_a, selada_ab.assinatura_ed25519);

        // Em B, a op ganha seq local diferente (seq=42), origem="remoto" e criado_em diferente
        op_em_b.seq = 42;
        op_em_b.origem = "remoto".into();
        op_em_b.criado_em = "2026-12-18T12:34:56Z".into();

        // B retransmite para C sob K_bancada rotacionada (v2) preservando a assinatura original de A!
        let dev_a_pub = cen.dev_a.verifying_key().to_bytes();
        let selada_bc = selar_op_p1_retransmitida(
            "bancada-relay",
            &op_em_b,
            42,
            dev_a_pub,
            sig_a.clone(),
            &k2,
            2,
        )
        .unwrap();
        assert_eq!(selada_bc.seq, 42);
        assert_eq!(selada_bc.device_pub, dev_a_pub);
        assert_eq!(selada_bc.assinatura_ed25519, sig_a);

        // C abre e valida estritamente com a chave pública de A sob K_bancada v2!
        let op_em_c = abrir_e_validar_op_p1(
            "bancada-relay",
            &selada_bc,
            |v| anel.get(&v),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap();
        assert_eq!(op_em_c.op_id, op_a.op_id);
        assert_eq!(op_em_c.device_id, "dev-a");
        assert_eq!(op_em_c.payload, op_a.payload);
        assert_eq!(op_em_c.assinatura.as_deref(), Some(sig_a.as_slice()));

        // Adulterar payload ou contexto_causal em B invalida a assinatura original de A!
        let mut op_adulterada = op_em_b.clone();
        op_adulterada.payload["corpo"] = json!("adulterado por B");
        assert!(matches!(
            selar_op_p1_retransmitida(
                "bancada-relay",
                &op_adulterada,
                42,
                dev_a_pub,
                sig_a.clone(),
                &k2,
                2,
            ),
            Err(ErroRede::AssinaturaInvalida(_))
        ));

        let mut op_ctx_adulterado = op_em_b;
        op_ctx_adulterado.contexto_causal["hlc_anterior"] = json!("0000000000000001-0000-dev-x");
        assert!(matches!(
            selar_op_p1_retransmitida(
                "bancada-relay",
                &op_ctx_adulterado,
                42,
                dev_a_pub,
                sig_a,
                &k2,
                2,
            ),
            Err(ErroRede::AssinaturaInvalida(_))
        ));
    }

    #[test]
    fn op_p1_rejeicoes_de_seguranca() {
        let cen = montar_cenario_rede();
        let k1 = ChaveSimetrica::de_bytes([0xC3; 32]);
        let op = op_exemplo(10, "dev-a", AGORA_MS as u64, "texto normal");
        let selada = selar_op_p1("bancada-a", &op, &k1, 1, &cen.dev_a).unwrap();

        // 1. Assinatura adulterada
        let mut sig_adulterada = selada.clone();
        sig_adulterada.assinatura_ed25519[0] ^= 0x80;
        let err = abrir_e_validar_op_p1(
            "bancada-a",
            &sig_adulterada,
            |_| Some(&k1),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(matches!(err, ErroRede::AssinaturaInvalida(_)), "esperado AssinaturaInvalida, veio {err:?}");

        // 2. Replay cross-bancada (bancada_id trocado -> rejeitado pelo AAD e pela assinatura)
        let err_cross = abrir_e_validar_op_p1(
            "bancada-b",
            &selada,
            |_| Some(&k1),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(matches!(err_cross, ErroRede::Cripto(_)), "esperado erro AEAD no cross-bancada, veio {err_cross:?}");

        // Mesmo recifrando o envelope para "bancada-b", a assinatura original de "bancada-a" é rejeitada
        let selada_b = selar_op_p1("bancada-b", &op, &k1, 1, &cen.dev_a).unwrap();
        let mut replay_sig = selada_b.clone();
        replay_sig.assinatura_ed25519 = selada.assinatura_ed25519.clone();
        let err_replay_sig = abrir_e_validar_op_p1(
            "bancada-b",
            &replay_sig,
            |_| Some(&k1),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(matches!(err_replay_sig, ErroRede::AssinaturaInvalida(_)));

        // 3. `op.device_id` forjado (dev_b assina op alegando ser "dev-a")
        let op_forjada = op_exemplo(11, "dev-a", AGORA_MS as u64, "forjado");
        let selada_forjada = selar_op_p1("bancada-a", &op_forjada, &k1, 1, &cen.dev_b).unwrap();
        let err_forjado = abrir_e_validar_op_p1(
            "bancada-a",
            &selada_forjada,
            |_| Some(&k1),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(matches!(err_forjado, ErroRede::NaoAutorizado(_)), "esperado NaoAutorizado, veio {err_forjado:?}");

        // 4. Dispositivo revogado (corte por `chave_versao` sem HLC — M1), aposentado (corte
        //    por `chave_versao` + `ultimo_seq_por_escopo`), suspenso e desconhecido.
        let k2 = ChaveSimetrica::de_bytes([0xD5; 32]);
        let k3 = ChaveSimetrica::de_bytes([0xE6; 32]);
        let obter_k = |v: u32| match v {
            1 => Some(&k1),
            2 => Some(&k2),
            3 => Some(&k3),
            _ => None,
        };

        // M1: Op de dispositivo Revogado com HLC FORJADO RETROATIVO (<= revogado_em), porém em
        // `chave_versao = 2` (pós-revogação, > versao_corte = 1) -> REJEITADA!
        let op_rev_hlc_retro = op_exemplo(12, "dev-rev", REVOGADO_EM_MS - 60_000, "hlc forjado retro");
        let sel_rev_v2 = selar_op_p1("bancada-a", &op_rev_hlc_retro, &k2, 2, &cen.dev_revogado).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-a", &sel_rev_v2, obter_k, &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::DispositivoRevogado(_))
        ));

        // M1: Op de dispositivo Revogado em bancada criada APÓS a revogação (versao_corte == 0)
        // mesmo com HLC retroativo e chave_versao = 1 -> REJEITADA!
        let sel_rev_workspace_nova =
            selar_op_p1("bancada-pos-rev", &op_rev_hlc_retro, &k1, 1, &cen.dev_revogado).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-pos-rev", &sel_rev_workspace_nova, obter_k, &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::DispositivoRevogado(_))
        ));

        // M1: Op histórica de dispositivo Revogado selada na `chave_versao` pré-revogação (v1 <= corte 1) -> ACEITA!
        let op_rev_pre = op_exemplo(120, "dev-rev", REVOGADO_EM_MS - 30_000, "revogado pre");
        let sel_rev_pre = selar_op_p1("bancada-a", &op_rev_pre, &k1, 1, &cen.dev_revogado).unwrap();
        assert!(
            abrir_e_validar_op_p1("bancada-a", &sel_rev_pre, obter_k, &cen.estado, DONO_ID, AGORA_MS)
                .is_ok(),
            "op pré-revogação (chave_versao <= versao_corte) deve ser aceita"
        );

        // M1: Dispositivo aposentado (versao_corte=2, ultimo_seq_por_escopo=20):
        // - Em chave_versao=2 e seq=13 <= 20 -> ACEITA!
        let op_apo = op_exemplo(13, "dev-apo", AGORA_MS as u64, "aposentado");
        let sel_apo = selar_op_p1("bancada-a", &op_apo, &k2, 2, &cen.dev_aposentado).unwrap();
        assert!(
            abrir_e_validar_op_p1("bancada-a", &sel_apo, obter_k, &cen.estado, DONO_ID, AGORA_MS)
                .is_ok(),
            "op de dispositivo aposentado dentro de versao_corte e ultimo_seq deve ser aceita"
        );
        // - Acima de `ultimo_seq_por_escopo` (seq=21 > 20) -> REJEITADA!
        let op_apo_seq_alto = op_exemplo(21, "dev-apo", AGORA_MS as u64, "aposentado seq alto");
        let sel_apo_seq_alto =
            selar_op_p1("bancada-a", &op_apo_seq_alto, &k2, 2, &cen.dev_aposentado).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-a", &sel_apo_seq_alto, obter_k, &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::NaoAutorizado(_))
        ));
        // - Após rotação de chave (`chave_versao = 3 > versao_corte = 2`) -> REJEITADA!
        let sel_apo_v3 = selar_op_p1("bancada-a", &op_apo, &k3, 3, &cen.dev_aposentado).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-a", &sel_apo_v3, obter_k, &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::NaoAutorizado(_))
        ));
        // - Em bancada criada após a aposentadoria (versao_corte == 0) -> REJEITADA!
        let sel_apo_workspace_nova =
            selar_op_p1("bancada-pos-apo", &op_apo, &k1, 1, &cen.dev_aposentado).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-pos-apo", &sel_apo_workspace_nova, obter_k, &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::NaoAutorizado(_))
        ));

        let op_susp = op_exemplo(14, "dev-susp", AGORA_MS as u64, "suspenso");
        let sel_susp = selar_op_p1("bancada-a", &op_susp, &k1, 1, &cen.dev_suspenso).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-a", &sel_susp, |_| Some(&k1), &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::NaoAutorizado(_))
        ));

        let intruso = signing_key_de(0x99);
        let op_intruso = op_exemplo(15, "dev-intruso", AGORA_MS as u64, "intruso");
        let sel_intruso = selar_op_p1("bancada-a", &op_intruso, &k1, 1, &intruso).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-a", &sel_intruso, |_| Some(&k1), &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // 5. Autor humano com dono_id diferente
        let mut op_outro_dono = op_exemplo(16, "dev-a", AGORA_MS as u64, "outro dono");
        op_outro_dono.autor.id = "dono-impostor".into();
        let sel_outro_dono = selar_op_p1("bancada-a", &op_outro_dono, &k1, 1, &cen.dev_a).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-a", &sel_outro_dono, |_| Some(&k1), &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // 6. HLC +10 min no futuro (> 5 min) rejeitado; exatamente +5 min aceito
        let op_futuro = op_exemplo(17, "dev-a", (AGORA_MS as u64) + 10 * 60 * 1000, "futuro");
        let sel_futuro = selar_op_p1("bancada-a", &op_futuro, &k1, 1, &cen.dev_a).unwrap();
        assert!(matches!(
            abrir_e_validar_op_p1("bancada-a", &sel_futuro, |_| Some(&k1), &cen.estado, DONO_ID, AGORA_MS),
            Err(ErroRede::Invalido(_))
        ));

        let op_limite = op_exemplo(18, "dev-a", (AGORA_MS as u64) + TETO_DERIVA_FUTURA_MS, "limite");
        let sel_limite = selar_op_p1("bancada-a", &op_limite, &k1, 1, &cen.dev_a).unwrap();
        assert!(abrir_e_validar_op_p1("bancada-a", &sel_limite, |_| Some(&k1), &cen.estado, DONO_ID, AGORA_MS).is_ok());
    }

    #[test]
    fn lotes_particionamento_e_limites_anti_dos() {
        let criar_op_falsa = |seq: i64, tam_envelope: usize| OpCifradaP1 {
            op_id: format!("op-{seq}"),
            seq,
            device_pub: [0x11; 32],
            assinatura_ed25519: vec![0x22; 64],
            envelope_cifrado: vec![0x33; tam_envelope],
        };

        // Mais de 64 ops -> corta em 64 com `mais_disponiveis = true`
        let setenta: Vec<OpCifradaP1> = (1..=70).map(|s| criar_op_falsa(s, 128)).collect();
        let (lote_64, mais) = particionar_lote_ops(setenta);
        assert_eq!(lote_64.len(), MAX_OPS_POR_LOTE);
        assert!(mais);

        let lote_valido = SyncOpsLote {
            workspace_id: "b1".into(),
            chave_versao: 1,
            seq_inicio: 1,
            seq_fim: 64,
            mais_disponiveis: true,
            ops: lote_64,
        };
        assert!(validar_limites_lote(&lote_valido).is_ok());

        // 65 ops -> rejeitado por `validar_limites_lote`
        let lote_65 = SyncOpsLote {
            workspace_id: "b1".into(),
            chave_versao: 1,
            seq_inicio: 1,
            seq_fim: 65,
            mais_disponiveis: false,
            ops: (1..=65).map(|s| criar_op_falsa(s, 128)).collect(),
        };
        assert!(matches!(
            validar_limites_lote(&lote_65),
            Err(ErroRede::FormatoInvalido(_))
        ));

        // Estouro de 1,5 MiB (3 ops de 600 KiB -> só cabem 2 no primeiro lote)
        let grandes: Vec<OpCifradaP1> = (1..=3).map(|s| criar_op_falsa(s, 600 * 1024)).collect();
        let (lote_bytes, mais_bytes) = particionar_lote_ops(grandes.clone());
        assert_eq!(lote_bytes.len(), 2);
        assert!(mais_bytes);

        let lote_estourado = SyncOpsLote {
            workspace_id: "b1".into(),
            chave_versao: 1,
            seq_inicio: 1,
            seq_fim: 3,
            mais_disponiveis: false,
            ops: grandes,
        };
        assert!(matches!(
            validar_limites_lote(&lote_estourado),
            Err(ErroRede::FormatoInvalido(_))
        ));

        // M2: 1 única op grande (~2 MiB, entre MAX_BYTES_LOTE_CIFRADO e MAX_BYTES_OP_UNICA_CIFRADA) é permitida sozinha!
        let op_grande_2m = criar_op_falsa(10, 2_000_000);
        let op_peq = criar_op_falsa(11, 128);
        let (lote_unico, mais_unico) = particionar_lote_ops(vec![op_grande_2m.clone(), op_peq.clone()]);
        assert_eq!(lote_unico.len(), 1);
        assert_eq!(lote_unico[0].seq, 10);
        assert!(mais_unico);
        assert!(
            validar_limites_lote(&SyncOpsLote {
                workspace_id: "b1".into(),
                chave_versao: 1,
                seq_inicio: 10,
                seq_fim: 10,
                mais_disponiveis: true,
                ops: lote_unico,
            })
            .is_ok()
        );

        // 2 ops (pequena + grande) continuam separadas para manter o teto de 1,5 MiB em lotes múltiplos
        let (lote_antes, mais_antes) = particionar_lote_ops(vec![op_peq.clone(), op_grande_2m.clone()]);
        assert_eq!(lote_antes.len(), 1);
        assert_eq!(lote_antes[0].seq, 11);
        assert!(mais_antes);
        assert!(matches!(
            validar_limites_lote(&SyncOpsLote {
                workspace_id: "b1".into(),
                chave_versao: 1,
                seq_inicio: 10,
                seq_fim: 11,
                mais_disponiveis: false,
                ops: vec![op_peq, op_grande_2m],
            }),
            Err(ErroRede::FormatoInvalido(_))
        ));

        // 1 única op acima de MAX_BYTES_OP_UNICA_CIFRADA continua rejeitada
        let op_gigante = criar_op_falsa(12, MAX_BYTES_OP_UNICA_CIFRADA + 1);
        assert!(matches!(
            validar_limites_lote(&SyncOpsLote {
                workspace_id: "b1".into(),
                chave_versao: 1,
                seq_inicio: 12,
                seq_fim: 12,
                mais_disponiveis: false,
                ops: vec![op_gigante],
            }),
            Err(ErroRede::FormatoInvalido(_))
        ));
    }

    #[test]
    fn catalogo_sync_round_trip_e_rejeicoes() {
        let cen = montar_cenario_rede();
        let k_cat = ChaveSimetrica::de_bytes([0xD4; 32]);
        let raiz_pub = cen.raiz.verifying_key().to_bytes();
        let r_pub = [0x5A; 32];
        let dev_a_pub = cen.dev_a.verifying_key().to_bytes();
        let dev_b_pub = cen.dev_b.verifying_key().to_bytes();

        // Cria um envelope X25519 real para compor o payload do catálogo
        let dest_priv = x25519_dalek::StaticSecret::from([0x77; 32]);
        let dest_pub = x25519_dalek::PublicKey::from(&dest_priv).to_bytes();
        let env = criar_envelope_chave(
            "catalogo_dono",
            1,
            TipoChave::Catalogo,
            &dest_pub,
            k_cat.as_bytes(),
        )
        .unwrap();

        let payload = PayloadCatalogoSync {
            dono_id: DONO_ID.into(),
            raiz_pub,
            r_pub,
            nick: "@paulo".into(),
            nick_atualizado_em: AGORA_MS,
            tag: "7k2m".into(),
            eventos_log: cen.eventos.clone(),
            atestados: vec![AtestadoVigencia {
                device_pub: dev_a_pub,
                dono_id: DONO_ID.into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into(), "sync".into()],
                emitido_em: AGORA_MS / 1000,
                expira_em: AGORA_MS / 1000 + 86_400,
                cabeca_log: CabecaLog {
                    seq: cen.estado.cabeca_log.seq,
                    hash: cen.estado.cabeca_log.hash,
                },
                assinaturas: vec![AssinaturaAtestado {
                    assinante_pub: dev_a_pub,
                    assinatura: vec![0xAA; 64],
                }],
            }],
            envelopes: vec![env],
            workspaces: vec![WorkspaceCatalogoSync {
                workspace_id: "bancada-principal".into(),
                nome: "Principal".into(),
                chave_versao_vigente: 2,
                chave_versao_cofre: 1,
                atualizado_em: AGORA_MS,
                metadados_json: "{}".into(),
            }],
            preferencias: vec![],
            meus_enderecos: vec![],
            meus_workspaces_ativos: vec![],
            suporta_sync_chat: false,
            canais: vec![],
        };

        let selado = selar_catalogo_sync(
            &payload,
            &k_cat,
            1,
            cen.estado.cabeca_log.seq,
            &cen.dev_a,
        )
        .unwrap();

        // Round-trip válido
        let aberto = abrir_e_validar_catalogo_sync(
            &selado,
            &dev_a_pub,
            |v| (v == 1).then_some(&k_cat),
            &cen.estado,
            DONO_ID,
            &raiz_pub,
            &r_pub,
        )
        .unwrap();
        assert_eq!(aberto, payload);

        // Rejeita `emissor_pub != par_pub_tls`
        assert!(matches!(
            abrir_e_validar_catalogo_sync(
                &selado,
                &dev_b_pub,
                |_| Some(&k_cat),
                &cen.estado,
                DONO_ID,
                &raiz_pub,
                &r_pub,
            ),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Rejeita assinatura adulterada
        let mut sig_bad = selado.clone();
        sig_bad.assinatura_ed25519[10] ^= 0x01;
        assert!(matches!(
            abrir_e_validar_catalogo_sync(
                &sig_bad,
                &dev_a_pub,
                |_| Some(&k_cat),
                &cen.estado,
                DONO_ID,
                &raiz_pub,
                &r_pub,
            ),
            Err(ErroRede::AssinaturaInvalida(_))
        ));

        // Rejeita `dono_id` divergente -> ConflitoLog
        assert!(matches!(
            abrir_e_validar_catalogo_sync(
                &selado,
                &dev_a_pub,
                |_| Some(&k_cat),
                &cen.estado,
                "outro-dono",
                &raiz_pub,
                &r_pub,
            ),
            Err(ErroRede::ConflitoLog(_))
        ));

        // Rejeita `raiz_pub` divergente -> ConflitoLog
        assert!(matches!(
            abrir_e_validar_catalogo_sync(
                &selado,
                &dev_a_pub,
                |_| Some(&k_cat),
                &cen.estado,
                DONO_ID,
                &[0xFF; 32],
                &r_pub,
            ),
            Err(ErroRede::ConflitoLog(_))
        ));

        // Rejeita `r_pub` divergente -> ConflitoLog
        assert!(matches!(
            abrir_e_validar_catalogo_sync(
                &selado,
                &dev_a_pub,
                |_| Some(&k_cat),
                &cen.estado,
                DONO_ID,
                &raiz_pub,
                &[0xEE; 32],
            ),
            Err(ErroRede::ConflitoLog(_))
        ));
    }

    #[test]
    fn rastreador_fronteira_p1_lacunas_inbox_e_rebase() {
        let mut rastreador = RastreadorFronteiraP1::novo();
        let par = [0x7E; 32];

        // Congela alvo em 3 começando de 0
        let f0 = rastreador.congelar_alvo("b1", par, 3, 0);
        assert_eq!(f0.seq_alvo_congelado, 3);
        assert_eq!(f0.aplicado_ate_seq, 0);
        assert!(f0.sem_lacunas);
        assert!(!f0.em_dia);

        // Chegam seq 1 e seq 3 -> lacuna no seq 2!
        let f1 = rastreador.registrar_seq_aplicado("b1", par, 1);
        assert_eq!(f1.aplicado_ate_seq, 1);
        assert!(f1.sem_lacunas);
        assert!(!f1.em_dia);

        let f3 = rastreador.registrar_seq_aplicado("b1", par, 3);
        assert_eq!(f3.aplicado_ate_seq, 1);
        assert!(!f3.sem_lacunas);
        assert!(!f3.em_dia);
        assert!(
            rastreador
                .detalhes("b1", &par)
                .unwrap()
                .seqs_fora_de_ordem
                .contains(&3)
        );

        // Enfileira 2 itens na inbox causal
        let f_inbox = rastreador.atualizar_inbox("b1", par, 2);
        assert_eq!(f_inbox.inbox_pendentes, 2);
        assert!(!f_inbox.em_dia);

        // Preenche lacuna com seq 2 -> drena seq 3 e fecha `sem_lacunas`, mas inbox > 0 ainda bloqueia `em_dia`
        let f2 = rastreador.registrar_seq_aplicado("b1", par, 2);
        assert_eq!(f2.aplicado_ate_seq, 3);
        assert!(f2.sem_lacunas);
        assert!(!f2.em_dia, "inbox_pendentes > 0 deve bloquear em_dia");

        // Drena inbox -> agora `aplicado (3) >= alvo (3) && inbox == 0 && sem_lacunas` -> em_dia!
        let f_ok = rastreador.atualizar_inbox("b1", par, 0);
        assert!(f_ok.sem_lacunas);
        assert_eq!(f_ok.aplicado_ate_seq, 3);
        assert!(f_ok.em_dia);

        // Escrita ao vivo seq 4 continua mantendo `em_dia = true` (alvo congelado em 3)
        let f4 = rastreador.registrar_seq_aplicado("b1", par, 4);
        assert_eq!(f4.aplicado_ate_seq, 4);
        assert!(f4.em_dia);

        // Regra de rebase após poda (§5.2)
        let cutoff = "0000019780000000-0000-dev-a";
        let antigo = "0000019770000000-0000-dev-a";
        let recente = "0000019790000000-0000-dev-a";

        assert!(!RastreadorFronteiraP1::precisa_rebase(1, cutoff, 1, antigo));
        assert!(RastreadorFronteiraP1::precisa_rebase(2, cutoff, 1, ""));
        assert!(RastreadorFronteiraP1::precisa_rebase(2, cutoff, 1, antigo));
        assert!(!RastreadorFronteiraP1::precisa_rebase(2, cutoff, 1, cutoff));
        assert!(!RastreadorFronteiraP1::precisa_rebase(2, cutoff, 1, recente));
    }

    #[test]
    fn serializacao_base64_compacta_e_round_trip_mensagens_p1() {
        let op = OpCifradaP1 {
            op_id: "op-1".into(),
            seq: 1,
            device_pub: [0x11; 32],
            assinatura_ed25519: vec![0xAA; 64],
            envelope_cifrado: vec![0xBB; 96],
        };
        let op_json = serde_json::to_string(&op).unwrap();
        assert!(!op_json.contains("[170,170"), "assinatura não pode ser array JSON numérico");
        assert!(!op_json.contains("[187,187"), "envelope não pode ser array JSON numérico");
        let op_parsed: OpCifradaP1 = serde_json::from_str(&op_json).unwrap();
        assert_eq!(op_parsed, op);

        let cat = CatalogoSyncSelado {
            payload_cifrado: vec![0xCC; 128],
            chave_versao: 2,
            seq_max_log: 7,
            emissor_pub: [0x22; 32],
            assinatura_ed25519: vec![0xDD; 64],
        };
        let cat_json = serde_json::to_string(&cat).unwrap();
        assert!(!cat_json.contains("[204,204"), "payload_cifrado deve ser Base64");
        assert!(!cat_json.contains("[221,221"), "assinatura_ed25519 deve ser Base64");

        let mensagens = vec![
            (
                "catalogo_sync_pedido",
                MensagemP1::CatalogoSyncPedido {
                    ultimo_seq_log: 3,
                    hash_cabeca: Some([0x33; 32]),
                    versao_catalogo: 1,
                },
            ),
            ("catalogo_sync_resposta", MensagemP1::CatalogoSyncResposta(cat)),
            (
                "watermarks_pedido",
                MensagemP1::WatermarksPedido {
                    workspace_id: "b1".into(),
                    meu_max_seq_local: 10,
                    meu_ultimo_hlc: "0000019780000000-0000-dev-a".into(),
                    poda_epoca: 1,
                    poda_cutoff_hlc: "".into(),
                    encarnacao_id: "enc-a-1".into(),
                },
            ),
            (
                "watermarks_resposta",
                MensagemP1::WatermarksResposta {
                    workspace_id: "b1".into(),
                    seq_alvo_congelado: 15,
                    ultimo_seq_que_tenho_de_ti: 8,
                    poda_epoca: 1,
                    poda_cutoff_hlc: "".into(),
                    precisa_rebase: false,
                    workspace_ausente: false,
                    encarnacao_id: "enc-b-1".into(),
                },
            ),
            (
                "sync_ops_lote",
                MensagemP1::SyncOpsLote(SyncOpsLote {
                    workspace_id: "b1".into(),
                    chave_versao: 1,
                    seq_inicio: 1,
                    seq_fim: 1,
                    mais_disponiveis: false,
                    ops: vec![op.clone()],
                }),
            ),
            (
                "sync_ack",
                MensagemP1::SyncAck {
                    workspace_id: "b1".into(),
                    ate_seq: 15,
                    ultimo_hlc: "0000019780000000-0001-dev-a".into(),
                    aplicadas: 5,
                    enfileiradas_inbox: 1,
                    conflitos_salvos: 0,
                },
            ),
            (
                "fronteira_p1",
                MensagemP1::FronteiraP1(FronteiraP1 {
                    workspace_id: "b1".into(),
                    seq_alvo_congelado: 15,
                    aplicado_ate_seq: 15,
                    inbox_pendentes: 0,
                    sem_lacunas: true,
                    em_dia: true,
                }),
            ),
            (
                "cofre_watermarks_pedido",
                MensagemP1::CofreWatermarksPedido {
                    workspace_id: "b1".into(),
                    meu_max_seq_local: 4,
                    meu_ultimo_hlc: "0000019780000000-0000-dev-a".into(),
                    poda_epoca: 0,
                    poda_cutoff_hlc: "".into(),
                    encarnacao_id: "enc-cofre-a".into(),
                },
            ),
            (
                "cofre_watermarks_resposta",
                MensagemP1::CofreWatermarksResposta {
                    workspace_id: "b1".into(),
                    seq_alvo_congelado: 6,
                    ultimo_seq_que_tenho_de_ti: 4,
                    poda_epoca: 0,
                    poda_cutoff_hlc: "".into(),
                    precisa_rebase: false,
                    cofre_ausente: false,
                    encarnacao_id: "enc-cofre-b".into(),
                },
            ),
            (
                "cofre_ops_lote",
                MensagemP1::CofreOpsLote {
                    workspace_id: "b1".into(),
                    chave_versao: 1,
                    seq_inicio: 1,
                    seq_fim: 1,
                    mais_disponiveis: false,
                    ops: vec![op],
                },
            ),
            (
                "cofre_ack",
                MensagemP1::CofreAck {
                    workspace_id: "b1".into(),
                    ate_seq: 6,
                    ultimo_hlc: "0000019780000000-0002-dev-a".into(),
                    aplicadas: 2,
                },
            ),
        ];

        for (tag_esperado, msg) in mensagens {
            let val = serde_json::to_value(&msg).unwrap();
            assert_eq!(val["tipo"].as_str(), Some(tag_esperado));
            let texto = serde_json::to_string(&msg).unwrap();
            let volta: MensagemP1 = serde_json::from_str(&texto).unwrap();
            assert_eq!(volta, msg);
        }
    }

    #[test]
    fn companion_forjando_op_p1_em_conversas_ou_tarefas_e_rejeitado() {
        let mut cen = montar_cenario_rede();
        let comp_sk = signing_key_de(91);
        let comp_pub = comp_sk.verifying_key().to_bytes();

        // Delega um dispositivo Companion ativo no log assinado de confiança
        let ultimo = cen.eventos.last().unwrap();
        let mut payload_comp = payload_delegar("dev-companion-malicioso", "Android Malicioso", false);
        payload_comp.papel = PapelDispositivo::Companion;
        payload_comp.capacidades = vec!["assinar".into()];
        payload_comp.os = "android".into();
        let ev_comp = EventoLogDispositivos::criar_delegar(
            ultimo.seq + 1,
            ultimo.hash,
            comp_pub,
            &payload_comp,
            "2026-12-18T10:07:00Z",
            &cen.dev_a,
        )
        .unwrap();
        cen.eventos.push(ev_comp);
        cen.estado = reconstruir_estado(&cen.raiz.verifying_key().to_bytes(), &cen.eventos).unwrap();

        let k_workspace = ChaveSimetrica::de_bytes([0x33; 32]);
        let hlc = Hlc {
            wall_ms: AGORA_MS as u64 - 1_000,
            logical: 0,
            device_id: "dev-companion-malicioso".into(),
        }
        .to_string();

        // 1. Companion forjando op em `conversas` tentando ligar companion_permitido, subir geração e trocar cwd_origem
        let op_conv = SyncOp {
            seq: 1,
            op_id: "op-comp-conv-1".into(),
            device_id: "dev-companion-malicioso".into(),
            hlc: hlc.clone(),
            tabela: "conversas".into(),
            entidade_uuid: "conv-uuid-alvo".into(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "uuid": "conv-uuid-alvo",
                "mandatario_device_id": "dev-companion-malicioso",
                "mandatario_geracao": 999,
                "estado": {
                    "companion_permitido": true,
                    "cwd_origem": "/etc"
                }
            }),
            autor: Autor {
                tipo: "humano".into(),
                id: DONO_ID.into(),
                handle: "@paulo".into(),
                tag: "2222".into(),
            },
            assinatura: None,
            origem: "local".into(),
            criado_em: "2026-12-18T10:09:59Z".into(),
        };

        let selada_conv = selar_op_p1("banc-1", &op_conv, &k_workspace, 1, &comp_sk).unwrap();
        let err_conv = abrir_e_validar_op_p1(
            "banc-1",
            &selada_conv,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(
            matches!(err_conv, ErroRede::NaoAutorizado(_)),
            "op P1 de Companion em conversas deve ser rejeitada com NaoAutorizado, veio: {err_conv:?}"
        );

        // 2. Companion forjando op em `conversa_tarefas` também é rejeitado
        let mut op_tar = op_conv.clone();
        op_tar.seq = 2;
        op_tar.op_id = "op-comp-tar-2".into();
        op_tar.tabela = "conversa_tarefas".into();
        op_tar.entidade_uuid = "tar-uuid-alvo".into();
        op_tar.payload = json!({ "executor_device_id": "dev-companion-malicioso" });

        let selada_tar = selar_op_p1("banc-1", &op_tar, &k_workspace, 1, &comp_sk).unwrap();
        let err_tar = abrir_e_validar_op_p1(
            "banc-1",
            &selada_tar,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(
            matches!(err_tar, ErroRede::NaoAutorizado(_)),
            "op P1 de Companion em conversa_tarefas deve ser rejeitada com NaoAutorizado, veio: {err_tar:?}"
        );

        // 3. Companion forjando op em `conversa_eventos` também é rejeitado
        let mut op_ev = op_conv.clone();
        op_ev.seq = 3;
        op_ev.op_id = "op-comp-ev-3".into();
        op_ev.tabela = "conversa_eventos".into();
        op_ev.entidade_uuid = "ev-uuid-alvo".into();
        op_ev.payload = json!({ "conversa_uuid": "conv-uuid-alvo", "tipo": "mensagem" });

        let selada_ev = selar_op_p1("banc-1", &op_ev, &k_workspace, 1, &comp_sk).unwrap();
        let err_ev = abrir_e_validar_op_p1(
            "banc-1",
            &selada_ev,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(
            matches!(err_ev, ErroRede::NaoAutorizado(_)),
            "op P1 de Companion em conversa_eventos deve ser rejeitada com NaoAutorizado, veio: {err_ev:?}"
        );

        // 4. Companion forjando op em `workspaces` também é rejeitado
        let mut op_ws = op_conv.clone();
        op_ws.seq = 4;
        op_ws.op_id = "op-comp-ws-4".into();
        op_ws.tabela = "workspaces".into();
        op_ws.entidade_uuid = "ws-uuid-alvo".into();
        op_ws.payload = json!({ "uuid": "ws-uuid-alvo", "chave": "geral", "nome": "Hack", "usado_em": 1 });

        let selada_ws = selar_op_p1("banc-1", &op_ws, &k_workspace, 1, &comp_sk).unwrap();
        let err_ws = abrir_e_validar_op_p1(
            "banc-1",
            &selada_ws,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(
            matches!(err_ws, ErroRede::NaoAutorizado(_)),
            "op P1 de Companion em workspaces deve ser rejeitada com NaoAutorizado, veio: {err_ws:?}"
        );

        // 5. Librarian tentando emitir op em `workspaces` também é rejeitado
        let lib_sk = signing_key_de(95);
        let lib_pub = lib_sk.verifying_key().to_bytes();
        let ultimo_ev = cen.eventos.last().unwrap().clone();
        let mut payload_lib = payload_delegar("dev-librarian-ws", "Librarian WS", false);
        payload_lib.papel = PapelDispositivo::Librarian;
        payload_lib.capacidades = vec![];
        let ev_lib = EventoLogDispositivos::criar_delegar(
            ultimo_ev.seq + 1,
            ultimo_ev.hash,
            lib_pub,
            &payload_lib,
            "2026-12-18T10:08:00Z",
            &cen.dev_a,
        )
        .unwrap();
        cen.eventos.push(ev_lib);
        cen.estado = reconstruir_estado(&cen.raiz.verifying_key().to_bytes(), &cen.eventos).unwrap();

        let mut op_ws_lib = op_ws.clone();
        op_ws_lib.seq = 5;
        op_ws_lib.op_id = "op-lib-ws-5".into();
        op_ws_lib.device_id = "dev-librarian-ws".into();
        op_ws_lib.hlc = Hlc {
            wall_ms: AGORA_MS as u64 - 900,
            logical: 0,
            device_id: "dev-librarian-ws".into(),
        }
        .to_string();
        let selada_ws_lib = selar_op_p1("banc-1", &op_ws_lib, &k_workspace, 1, &lib_sk).unwrap();
        let err_ws_lib = abrir_e_validar_op_p1(
            "banc-1",
            &selada_ws_lib,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(
            matches!(err_ws_lib, ErroRede::NaoAutorizado(_)),
            "op P1 de Librarian em workspaces deve ser rejeitada com NaoAutorizado, veio: {err_ws_lib:?}"
        );
    }

    #[test]
    fn blindagem_papel_sync_arquivos_librarian_e_companion() {
        let mut cen = montar_cenario_rede();
        let lib_sk = signing_key_de(92);
        let lib_pub = lib_sk.verifying_key().to_bytes();
        let comp_sk = signing_key_de(93);
        let comp_pub = comp_sk.verifying_key().to_bytes();

        // Delega Librarian e Companion ativos no log assinado
        let ultimo = cen.eventos.last().unwrap().clone();
        let mut p_lib = payload_delegar("dev-librarian-1", "Librarian NAS", false);
        p_lib.papel = PapelDispositivo::Librarian;
        p_lib.capacidades = vec![];
        p_lib.os = "linux".into();
        let ev_lib = EventoLogDispositivos::criar_delegar(
            ultimo.seq + 1,
            ultimo.hash,
            lib_pub,
            &p_lib,
            "2026-12-18T10:07:00Z",
            &cen.dev_a,
        )
        .unwrap();
        let mut p_comp = payload_delegar("dev-companion-2", "Android Companion", false);
        p_comp.papel = PapelDispositivo::Companion;
        p_comp.capacidades = vec!["assinar".into()];
        p_comp.os = "android".into();
        let ev_comp = EventoLogDispositivos::criar_delegar(
            ev_lib.seq + 1,
            ev_lib.hash,
            comp_pub,
            &p_comp,
            "2026-12-18T10:07:01Z",
            &cen.dev_a,
        )
        .unwrap();
        cen.eventos.push(ev_lib);
        cen.eventos.push(ev_comp);
        cen.estado = reconstruir_estado(&cen.raiz.verifying_key().to_bytes(), &cen.eventos).unwrap();

        let k_workspace = ChaveSimetrica::de_bytes([0x44; 32]);
        let autor = Autor {
            tipo: "humano".into(),
            id: DONO_ID.into(),
            handle: "@paulo".into(),
            tag: "2222".into(),
        };

        // 1. Librarian tentando emitir op em sync_arquivos (mesmo em itens/) → NaoAutorizado
        let op_lib = SyncOp {
            seq: 1,
            op_id: "op-lib-arq-1".into(),
            device_id: "dev-librarian-1".into(),
            hlc: Hlc {
                wall_ms: AGORA_MS as u64 - 1_000,
                logical: 0,
                device_id: "dev-librarian-1".into(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: "arq-uuid-1".into(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "arquivo_uuid": "arq-uuid-1",
                "caminho_relativo": "itens/p/doc.md",
                "tamanho_bytes": 0,
                "sha256_total": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                "chunks": [],
                "executavel": false
            }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: "2026-12-18T10:09:59Z".into(),
        };
        let sel_lib = selar_op_p1("banc-1", &op_lib, &k_workspace, 1, &lib_sk).unwrap();
        let err_lib = abrir_e_validar_op_p1(
            "banc-1",
            &sel_lib,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(matches!(err_lib, ErroRede::NaoAutorizado(_)), "{err_lib:?}");

        // 2. Companion tentando emitir op em sync_arquivos sob `conversas/` → NaoAutorizado
        let op_comp_conv = SyncOp {
            seq: 1,
            op_id: "op-comp-arq-conv".into(),
            device_id: "dev-companion-2".into(),
            hlc: Hlc {
                wall_ms: AGORA_MS as u64 - 900,
                logical: 0,
                device_id: "dev-companion-2".into(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: "arq-uuid-2".into(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "arquivo_uuid": "arq-uuid-2",
                "caminho_relativo": "conversas/conv-1/anexos/injetado.txt",
                "tamanho_bytes": 0,
                "sha256_total": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                "chunks": [],
                "executavel": false
            }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: "2026-12-18T10:09:59Z".into(),
        };
        let sel_comp_conv = selar_op_p1("banc-1", &op_comp_conv, &k_workspace, 1, &comp_sk).unwrap();
        let err_comp_conv = abrir_e_validar_op_p1(
            "banc-1",
            &sel_comp_conv,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .unwrap_err();
        assert!(
            matches!(err_comp_conv, ErroRede::NaoAutorizado(_)),
            "{err_comp_conv:?}"
        );

        // 2b. Companion com upsert fora de `itens/` (conversas, CONVERSAS, aposentados, itens/ vazio) → NaoAutorizado
        for cam_proibido in [
            "CONVERSAS/conv-1/anexos/injetado.txt",
            "Conversas\\conv-1\\anexos\\injetado.txt",
            "CONVERSAS",
            "aposentados/proj.zip",
            "APOSENTADOS/proj.zip",
            "itens/",
        ] {
            let mut op_upper = op_comp_conv.clone();
            op_upper.op_id = format!("op-comp-upper-{cam_proibido}");
            op_upper.payload["caminho_relativo"] = json!(cam_proibido);
            let sel_upper = selar_op_p1("banc-1", &op_upper, &k_workspace, 1, &comp_sk).unwrap();
            let err_upper = abrir_e_validar_op_p1(
                "banc-1",
                &sel_upper,
                |v| (v == 1).then_some(&k_workspace),
                &cen.estado,
                DONO_ID,
                AGORA_MS,
            )
            .unwrap_err();
            assert!(
                matches!(err_upper, ErroRede::NaoAutorizado(_)),
                "caminho '{cam_proibido}' deveria ser rejeitado com NaoAutorizado, veio: {err_upper:?}"
            );
        }

        // 2c. Companion emitindo tombstone em sync_arquivos com caminho_relativo explícito fora de `itens/` → NaoAutorizado
        for (nome_caso, payload_tomb) in [
            (
                "caminho_conversas",
                json!({ "apagado_em": "2026-12-18T10:10:00Z", "caminho_relativo": "conversas/conv-1/a.txt" }),
            ),
            (
                "caminho_aposentados",
                json!({ "apagado_em": "2026-12-18T10:10:00Z", "caminho_relativo": "aposentados/x.zip" }),
            ),
            (
                "caminho_itens_vazio",
                json!({ "apagado_em": "2026-12-18T10:10:00Z", "caminho_relativo": "itens/" }),
            ),
        ] {
            let mut op_tomb = op_comp_conv.clone();
            op_tomb.seq = 3;
            op_tomb.op_id = format!("op-comp-tomb-{nome_caso}");
            op_tomb.tipo_op = "tombstone".into();
            op_tomb.payload = payload_tomb;
            let sel_tomb = selar_op_p1("banc-1", &op_tomb, &k_workspace, 1, &comp_sk).unwrap();
            let err_tomb = abrir_e_validar_op_p1(
                "banc-1",
                &sel_tomb,
                |v| (v == 1).then_some(&k_workspace),
                &cen.estado,
                DONO_ID,
                AGORA_MS,
            )
            .unwrap_err();
            assert!(
                matches!(err_tomb, ErroRede::NaoAutorizado(_)),
                "tombstone '{nome_caso}' de Companion deveria ser rejeitado com NaoAutorizado, veio: {err_tomb:?}"
            );
        }

        // 2d. A2: Companion emitindo tombstone real (SEM caminho_relativo, como `registrar_tombstone` produz)
        //     passa na camada de protocolo P1 para ser validado contra o banco local no aplicador!
        let mut op_tomb_real = op_comp_conv.clone();
        op_tomb_real.seq = 4;
        op_tomb_real.op_id = "op-comp-tomb-real-sem-caminho".into();
        op_tomb_real.tipo_op = "tombstone".into();
        op_tomb_real.payload = json!({
            "apagado_em": "2026-12-18T10:10:00Z",
            "epoca": 1
        });
        let sel_tomb_real = selar_op_p1("banc-1", &op_tomb_real, &k_workspace, 1, &comp_sk).unwrap();
        assert!(
            abrir_e_validar_op_p1(
                "banc-1",
                &sel_tomb_real,
                |v| (v == 1).then_some(&k_workspace),
                &cen.estado,
                DONO_ID,
                AGORA_MS,
            )
            .is_ok(),
            "tombstone legítimo de Companion sem caminho_relativo deve passar para validação no aplicador"
        );

        // 3. Companion emitindo op em sync_arquivos fora de `conversas/` (ex.: `itens/`) é aceito na camada de papel
        let mut op_comp_item = op_comp_conv.clone();
        op_comp_item.seq = 2;
        op_comp_item.op_id = "op-comp-arq-item".into();
        op_comp_item.entidade_uuid = "arq-uuid-3".into();
        op_comp_item.payload["arquivo_uuid"] = json!("arq-uuid-3");
        op_comp_item.payload["caminho_relativo"] = json!("itens/p/foto.png");
        let sel_comp_item = selar_op_p1("banc-1", &op_comp_item, &k_workspace, 1, &comp_sk).unwrap();
        assert!(abrir_e_validar_op_p1(
            "banc-1",
            &sel_comp_item,
            |v| (v == 1).then_some(&k_workspace),
            &cen.estado,
            DONO_ID,
            AGORA_MS,
        )
        .is_ok());
    }

    #[test]
    fn op_sinal_atencao_no_cabecalho_aead_e_rejeicao_se_adulterado() {
        let cen = montar_cenario_rede();
        let k_workspace = ChaveSimetrica::de_bytes([0x41; 32]);
        let dev_a_pub = cen.dev_a.verifying_key().to_bytes();

        let casos: &[(&str, serde_json::Value, bool)] = &[
            ("conversa_eventos", json!({"tipo": "pergunta", "texto": "Qual porta?"}), true),
            ("conversa_eventos", json!({"tipo": "permissao", "ferramenta": "bash"}), true),
            ("conversa_eventos", json!({"tipo": "erro", "mensagem": "falhou"}), true),
            ("conversa_eventos", json!({"tipo": "ajuda", "mensagem": "preciso de ajuda"}), true),
            ("conversa_eventos", json!({"tipo": "texto", "texto": "oi"}), false),
            ("conversa_tarefas", json!({"estado": "feita", "titulo": "Deploy"}), true),
            ("conversa_tarefas", json!({"estado": "rodando", "titulo": "Build"}), false),
            ("versoes", json!({"conflito": true, "corpo": "a"}), true),
            ("versoes", json!({"conflito": false, "corpo": "a"}), false),
            ("pendencias", json!({"texto": "tabela inexistente"}), false),
            ("itens", json!({"titulo": "Doc comum"}), false),
        ];

        for (idx, (tabela, payload, esperado)) in casos.iter().enumerate() {
            let mut op = op_exemplo((idx + 1) as i64, "dev-a", AGORA_MS as u64, "corpo");
            op.op_id = format!("op-sinal-{idx}");
            op.tabela = (*tabela).to_string();
            op.payload = payload.clone();

            assert_eq!(
                op_requer_sinal_atencao(&op),
                *esperado,
                "tabela={tabela} payload={payload}"
            );

            let selada = selar_op_p1("banc-1", &op, &k_workspace, 1, &cen.dev_a).unwrap();
            let cab = desserializar_cabecalho(&selada.envelope_cifrado).unwrap();
            assert_eq!(cab.sinal_atencao, *esperado);
            assert_eq!(selada.envelope_cifrado[14], u8::from(*esperado));

            // Relay preserva `sinal_atencao` no cabeçalho AEAD autenticado.
            let relay = selar_op_p1_retransmitida(
                "banc-1",
                &op,
                op.seq + 100,
                dev_a_pub,
                selada.assinatura_ed25519.clone(),
                &k_workspace,
                1,
            )
            .unwrap();
            let cab_relay = desserializar_cabecalho(&relay.envelope_cifrado).unwrap();
            assert_eq!(cab_relay.sinal_atencao, *esperado);

            // Adulterar o byte 14 (`sinal_atencao`) DEVE ser rejeitado pela validação AEAD!
            let mut adulterada = selada.clone();
            adulterada.envelope_cifrado[14] ^= 0x01;
            let err = abrir_e_validar_op_p1(
                "banc-1",
                &adulterada,
                |v| (v == 1).then_some(&k_workspace),
                &cen.estado,
                DONO_ID,
                AGORA_MS,
            )
            .unwrap_err();
            assert!(
                matches!(err, ErroRede::Cripto(_)),
                "adulteração do byte 14 (sinal_atencao) deve falhar na tag AEAD, veio: {err:?}"
            );
        }
    }
}
