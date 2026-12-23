//! Protocolo cifrado de sincronização do Cofre por bancada (`cofre:<bancada_id>`, v0.5.0 §§3.1, 3.4 e 5.6).
//!
//! ## Garantias duras de segurança
//! - **Chave dedicada:** usa exclusivamente `K_cofre_sync_vN` do [`AnelChavesRede`], estritamente separada
//!   tanto de `K_bancada_vN` quanto da chave local SQLite3MC em repouso.
//! - **Proibição absoluta de compressão:** toda op do cofre trafega com [`Compressao::Nenhuma`]; qualquer
//!   envelope com compressão é rejeitado antes mesmo de tentar decifrar.
//! - **Recusa estrita por papel:** apenas dispositivos com [`PapelDispositivo::Par`] podem enviar, emitir ou
//!   receber lotes do cofre — [`PapelDispositivo::Companion`] e [`PapelDispositivo::Librarian`] são rejeitados
//!   imediatamente com [`ErroRede::NaoAutorizado`].
//! - **Corte de segurança pelo log assinado (ZERO HLC):** dispositivos revogados ou aposentados são filtrados
//!   exclusivamente por `versao_corte_para(device_pub, "cofre:<bancada_id>")` e `ultimo_seq_aposentado`.
//! - **Zero vazamento de segredos:** plaintexts vivem em `Zeroizing<Vec<u8>>` e nenhuma mensagem de erro ou
//!   log inclui valores ou `payload_json` de segredos.

use std::collections::BTreeMap;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::cofre::{
    self, OpCofre, ResultadoAplicacaoCofre, atualizar_assinatura_op_cofre,
    atualizar_watermark_cofre, ler_ops_cofre_para_peer,
};
use crate::sync::identidade::{Autor, DeviceLocal, validar_hlc_remoto};

use super::{VERSAO_FORMATO, VERSAO_FORMATO_PADDED};
use super::chaveiro::AnelChavesRede;
use super::cripto::{
    calcular_objeto_tag, cifrar_objeto, decifrar_objeto, derivar_chave_dedup,
    desserializar_cabecalho, key_id,
};
use super::log_dispositivos::EstadoConfianca;
use super::protocolo_p1::{
    LIMITE_DESCOMPRESSAO_OP, MAX_BYTES_LOTE_CIFRADO, MAX_BYTES_OP_UNICA_CIFRADA, MAX_OPS_POR_LOTE,
    MensagemP1, OpCifradaP1, particionar_lote_ops,
};
use super::tipos::{
    AadObjeto, CabecalhoObjeto, Compressao, ErroRede, EstadoDispositivo, PapelDispositivo,
    RegistroDispositivo, ResRede,
};

const DOMINIO_ASSINATURA_OP_COFRE: &[u8] = b"atelier-cofre-op-v1\0";

/// Limite máximo de plaintext para uma operação do cofre (4 MiB; sem compressão).
pub const LIMITE_PLAINTEXT_OP_COFRE: usize = LIMITE_DESCOMPRESSAO_OP;

/// Lote de operações cifradas do cofre trafegado em [`MensagemP1::CofreOpsLote`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LoteCofre {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub chave_versao: u32,
    pub seq_inicio: i64,
    pub seq_fim: i64,
    pub mais_disponiveis: bool,
    pub ops: Vec<OpCifradaP1>,
}

impl From<LoteCofre> for MensagemP1 {
    fn from(lote: LoteCofre) -> Self {
        MensagemP1::CofreOpsLote {
            workspace_id: lote.workspace_id,
            chave_versao: lote.chave_versao,
            seq_inicio: lote.seq_inicio,
            seq_fim: lote.seq_fim,
            mais_disponiveis: lote.mais_disponiveis,
            ops: lote.ops,
        }
    }
}

/// Resultado consolidado da aplicação de um [`LoteCofre`] remoto em 1 única transação `BEGIN IMMEDIATE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultadoAplicacaoLoteCofre {
    pub ate_seq: i64,
    pub ultimo_hlc: String,
    pub aplicadas: u32,
    pub ignoradas_duplicata: u32,
    pub ignoradas_antigas: u32,
    pub descartadas_relay: u32,
}

// ---------- helpers de domínio, JSON canônico e validação ----------

fn escopo_cofre(workspace_id: &str) -> String {
    format!("cofre:{workspace_id}")
}

fn validar_campo_dominio(valor: &str, nome: &str) -> ResRede<()> {
    if valor.trim().is_empty() {
        return Err(ErroRede::FormatoInvalido(format!(
            "campo '{nome}' do cofre não pode ser vazio"
        )));
    }
    if valor.as_bytes().contains(&0) {
        return Err(ErroRede::FormatoInvalido(format!(
            "campo '{nome}' do cofre não pode conter byte nulo"
        )));
    }
    Ok(())
}

fn escrever_json_canonico(v: &Value, out: &mut Vec<u8>) -> ResRede<()> {
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            serde_json::to_writer(&mut *out, v).map_err(|_| {
                ErroRede::FormatoInvalido("erro serializando valor JSON canônico do cofre".into())
            })?;
        }
        Value::Array(arr) => {
            out.push(b'[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                escrever_json_canonico(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            out.push(b'{');
            let ordenado: BTreeMap<&str, &Value> =
                map.iter().map(|(k, val)| (k.as_str(), val)).collect();
            for (i, (k, val)) in ordenado.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, k).map_err(|_| {
                    ErroRede::FormatoInvalido(
                        "erro serializando chave JSON canônica do cofre".into(),
                    )
                })?;
                out.push(b':');
                escrever_json_canonico(val, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn canonicalizar_json_str(texto: &str, contexto: &str) -> ResRede<Zeroizing<Vec<u8>>> {
    let val: Value = serde_json::from_str(texto).map_err(|_| {
        ErroRede::FormatoInvalido(format!("JSON inválido em {contexto} da op do cofre"))
    })?;
    let mut out = Zeroizing::new(Vec::new());
    escrever_json_canonico(&val, &mut out)?;
    Ok(out)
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
    vk.verify_strict(mensagem, &sig).map_err(|_| {
        ErroRede::AssinaturaInvalida(format!("assinatura Ed25519 inválida em {contexto}"))
    })
}

fn exigir_par_ativo<'a>(
    estado: &'a EstadoConfianca,
    device_pub: &[u8; 32],
    contexto: &str,
) -> ResRede<&'a RegistroDispositivo> {
    if estado.revogados.contains(device_pub) {
        return Err(ErroRede::DispositivoRevogado(format!(
            "{contexto} está revogado"
        )));
    }
    let reg = estado.dispositivos.get(device_pub).ok_or_else(|| {
        ErroRede::NaoAutorizado(format!("{contexto} não consta no log assinado"))
    })?;
    if reg.papel != PapelDispositivo::Par {
        return Err(ErroRede::NaoAutorizado(format!(
            "{contexto} com papel '{}' não tem permissão para sincronizar o cofre",
            reg.papel.as_str()
        )));
    }
    match reg.status {
        EstadoDispositivo::Ativo => Ok(reg),
        EstadoDispositivo::Revogado => Err(ErroRede::DispositivoRevogado(format!(
            "{contexto} está revogado"
        ))),
        EstadoDispositivo::Aposentado => Err(ErroRede::NaoAutorizado(format!(
            "{contexto} está aposentado"
        ))),
        EstadoDispositivo::Suspenso => Err(ErroRede::NaoAutorizado(format!(
            "{contexto} está suspenso por conflito no log"
        ))),
    }
}

fn exigir_autor_op_cofre<'a>(
    estado: &'a EstadoConfianca,
    device_pub: &[u8; 32],
    escopo_id: &str,
    chave_versao: u32,
) -> ResRede<(&'a RegistroDispositivo, Option<i64>)> {
    let reg = estado.dispositivos.get(device_pub).ok_or_else(|| {
        ErroRede::NaoAutorizado("autor da operação do cofre não consta no log de confiança".into())
    })?;
    if reg.papel != PapelDispositivo::Par {
        return Err(ErroRede::NaoAutorizado(format!(
            "dispositivo com papel '{}' não pode emitir operações do cofre",
            reg.papel.as_str()
        )));
    }
    match reg.status {
        EstadoDispositivo::Ativo => {
            if chave_versao == 0 {
                return Err(ErroRede::FormatoInvalido(
                    "chave_versao 0 inválida na operação do cofre".into(),
                ));
            }
            Ok((reg, None))
        }
        EstadoDispositivo::Revogado => {
            let versao_corte = estado.versao_corte_para(device_pub, escopo_id);
            if chave_versao == 0 || versao_corte == 0 || chave_versao > versao_corte {
                return Err(ErroRede::DispositivoRevogado(format!(
                    "op do cofre de dispositivo revogado rejeitada em '{escopo_id}': chave_versao={chave_versao} excede versao_corte={versao_corte}"
                )));
            }
            Ok((reg, None))
        }
        EstadoDispositivo::Aposentado => {
            let versao_corte = estado.versao_corte_para(device_pub, escopo_id);
            if chave_versao == 0 || versao_corte == 0 || chave_versao > versao_corte {
                return Err(ErroRede::NaoAutorizado(format!(
                    "op do cofre de dispositivo aposentado rejeitada em '{escopo_id}': chave_versao={chave_versao} excede versao_corte={versao_corte}"
                )));
            }
            let teto_seq = estado
                .ultimo_seq_aposentado
                .get(device_pub)
                .and_then(|m| m.get(escopo_id))
                .copied();
            Ok((reg, teto_seq))
        }
        EstadoDispositivo::Suspenso => Err(ErroRede::NaoAutorizado(
            "autor da operação do cofre está suspenso por conflito no log".into(),
        )),
    }
}

enum ResAutorRelay {
    Pronto([u8; 32], u32),
    DefinitivamenteInvalido,
    Recuperavel(ErroRede),
}

fn resolver_autor_cofre_para_relay(
    estado: &EstadoConfianca,
    device_id: &str,
    escopo_id: &str,
    chave_versao_vigente: u32,
) -> ResAutorRelay {
    if chave_versao_vigente == 0 {
        return ResAutorRelay::Recuperavel(ErroRede::Cripto(
            "K_cofre_sync vigente temporariamente indisponível para relay".into(),
        ));
    }
    let Some(reg) = estado
        .dispositivos
        .values()
        .find(|r| r.device_id == device_id)
    else {
        return ResAutorRelay::Recuperavel(ErroRede::NaoAutorizado(
            "autor da op do cofre ainda não consta no log de confiança local".into(),
        ));
    };
    if reg.papel != PapelDispositivo::Par {
        return ResAutorRelay::DefinitivamenteInvalido;
    }
    match reg.status {
        EstadoDispositivo::Ativo => ResAutorRelay::Pronto(reg.device_pub, chave_versao_vigente),
        EstadoDispositivo::Revogado | EstadoDispositivo::Aposentado => {
            let corte = estado.versao_corte_para(&reg.device_pub, escopo_id);
            if corte == 0 {
                ResAutorRelay::DefinitivamenteInvalido
            } else {
                ResAutorRelay::Pronto(reg.device_pub, corte.min(chave_versao_vigente))
            }
        }
        EstadoDispositivo::Suspenso => ResAutorRelay::Recuperavel(ErroRede::NaoAutorizado(
            "autor da op do cofre está suspenso aguardando arbitragem".into(),
        )),
    }
}

// ---------- Assinatura, cifra e abertura de OpCofre ----------

fn hash_canonico_op_cofre(op: &OpCofre) -> ResRede<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    let mut alimentar = |campo: &[u8]| {
        h.update(&(campo.len() as u64).to_be_bytes());
        h.update(campo);
    };
    alimentar(op.op_id.as_bytes());
    alimentar(op.hlc.as_bytes());
    alimentar(op.device_id.as_bytes());
    alimentar(op.entidade_uuid.as_bytes());
    alimentar(&op.objeto_tag);
    alimentar(op.tipo_op.as_bytes());

    let payload_canon = canonicalizar_json_str(&op.payload_json, "payload_json")?;
    alimentar(&payload_canon);

    let autor_canon = canonicalizar_json_str(&op.autor_json, "autor_json")?;
    alimentar(&autor_canon);

    Ok(*h.finalize().as_bytes())
}

/// Domínio canônico assinado em Ed25519 para uma [`OpCofre`]:
/// `b"atelier-cofre-op-v1\0" || bancada_id || "\0" || op_id || "\0" || hlc || "\0" || entidade_uuid || "\0" || device_pub (32B) || hash_canonico_op_cofre(op) (32B)`.
///
/// Independente de `seq` local e `origem`, permitindo relay autêntico A → B → C mesmo sob
/// nova versão rotacionada de `K_cofre_sync`.
pub fn bytes_para_assinar_op_cofre(
    workspace_id: &str,
    op: &OpCofre,
    device_pub: &[u8; 32],
) -> ResRede<Vec<u8>> {
    validar_campo_dominio(workspace_id, "bancada_id")?;
    validar_campo_dominio(&op.op_id, "op_id")?;
    validar_campo_dominio(&op.hlc, "hlc")?;
    validar_campo_dominio(&op.device_id, "device_id")?;
    validar_campo_dominio(&op.entidade_uuid, "entidade_uuid")?;
    validar_campo_dominio(&op.tipo_op, "tipo_op")?;

    let hash_canonico = hash_canonico_op_cofre(op)?;
    let mut buf = Vec::with_capacity(
        DOMINIO_ASSINATURA_OP_COFRE.len()
            + workspace_id.len()
            + op.op_id.len()
            + op.hlc.len()
            + op.entidade_uuid.len()
            + 4
            + 32
            + 32,
    );
    buf.extend_from_slice(DOMINIO_ASSINATURA_OP_COFRE);
    buf.extend_from_slice(workspace_id.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op.op_id.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op.hlc.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op.entidade_uuid.as_bytes());
    buf.push(0);
    buf.extend_from_slice(device_pub);
    buf.extend_from_slice(&hash_canonico);
    Ok(buf)
}

fn cifrar_envelope_op_cofre(
    workspace_id: &str,
    op: &OpCofre,
    seq_envio: i64,
    k_cofre_sync: &[u8; 32],
    chave_versao: u32,
) -> ResRede<Vec<u8>> {
    validar_campo_dominio(workspace_id, "bancada_id")?;
    validar_campo_dominio(&op.op_id, "op_id")?;
    validar_campo_dominio(&op.hlc, "hlc")?;
    validar_campo_dominio(&op.device_id, "device_id")?;
    validar_campo_dominio(&op.entidade_uuid, "entidade_uuid")?;
    validar_campo_dominio(&op.tipo_op, "tipo_op")?;
    if seq_envio <= 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq da OpCofre deve ser positivo, recebido {seq_envio}"
        )));
    }
    if chave_versao == 0 {
        return Err(ErroRede::FormatoInvalido(
            "chave_versao da OpCofre deve ser >= 1".into(),
        ));
    }

    let mut op_envio = op.clone();
    op_envio.seq = seq_envio;
    op_envio.assinatura = None;

    let plaintext = Zeroizing::new(serde_json::to_vec(&op_envio).map_err(|_| {
        ErroRede::FormatoInvalido(format!("erro serializando OpCofre '{}'", op.op_id))
    })?);
    if plaintext.len() > LIMITE_PLAINTEXT_OP_COFRE {
        return Err(ErroRede::FormatoInvalido(format!(
            "OpCofre '{}' ({} bytes) excede o limite máximo ({LIMITE_PLAINTEXT_OP_COFRE} bytes)",
            op.op_id,
            plaintext.len()
        )));
    }

    let k_dedup = Zeroizing::new(derivar_chave_dedup(k_cofre_sync));
    let objeto_tag = calcular_objeto_tag(&k_dedup, "segredos", &op.entidade_uuid);
    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO,
        chave_versao,
        key_id: key_id(k_cofre_sync),
        // REGRA DURA (§3.4 / §5.6): operações do cofre JAMAIS são comprimidas.
        compressao: Compressao::Nenhuma,
        sinal_atencao: false,
        objeto_tag,
    };
    let aad = AadObjeto {
        escopo_id: escopo_cofre(workspace_id),
        chave_versao,
        tipo_objeto: "cofre_op".to_string(),
        id_objeto: op.op_id.clone(),
    };

    cifrar_objeto(k_cofre_sync, &cabecalho, &aad, &plaintext)
}

fn cifrar_envelope_op_cofre_padded(
    workspace_id: &str,
    op: &OpCofre,
    seq_envio: i64,
    k_cofre_sync: &[u8; 32],
    chave_versao: u32,
) -> ResRede<Vec<u8>> {
    validar_campo_dominio(workspace_id, "bancada_id")?;
    validar_campo_dominio(&op.op_id, "op_id")?;
    validar_campo_dominio(&op.hlc, "hlc")?;
    validar_campo_dominio(&op.entidade_uuid, "entidade_uuid")?;
    validar_campo_dominio(&op.device_id, "device_id")?;
    if seq_envio <= 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "seq da OpCofre deve ser positivo, recebido {seq_envio}"
        )));
    }
    let mut op_envio = op.clone();
    op_envio.seq = seq_envio;
    op_envio.assinatura = None;
    let plaintext = Zeroizing::new(serde_json::to_vec(&op_envio).map_err(|_| {
        ErroRede::FormatoInvalido(format!("erro serializando OpCofre '{}'", op.op_id))
    })?);
    if plaintext.len() > LIMITE_PLAINTEXT_OP_COFRE {
        return Err(ErroRede::FormatoInvalido(format!(
            "OpCofre '{}' ({} bytes) excede o limite máximo ({LIMITE_PLAINTEXT_OP_COFRE} bytes)",
            op.op_id,
            plaintext.len()
        )));
    }
    let k_dedup = Zeroizing::new(derivar_chave_dedup(k_cofre_sync));
    let objeto_tag = calcular_objeto_tag(&k_dedup, "segredos", &op.entidade_uuid);
    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO_PADDED,
        chave_versao,
        key_id: key_id(k_cofre_sync),
        compressao: Compressao::Nenhuma,
        sinal_atencao: false,
        objeto_tag,
    };
    let aad = AadObjeto {
        escopo_id: escopo_cofre(workspace_id),
        chave_versao,
        tipo_objeto: "cofre_op".to_string(),
        id_objeto: op.op_id.clone(),
    };
    cifrar_objeto(k_cofre_sync, &cabecalho, &aad, &plaintext)
}

/// Variante de [`selar_op_cofre`] com padding AEAD determinístico em faixas (`VERSAO_FORMATO_PADDED`, M1),
/// mantendo `Compressao::Nenhuma` obrigatório para o cofre.
pub fn selar_op_cofre_padded(
    workspace_id: &str,
    op: &OpCofre,
    anel: &AnelChavesRede,
    device_signing: &SigningKey,
) -> ResRede<(u32, OpCifradaP1)> {
    let (chave_versao, k_cofre_sync) = anel.k_cofre_sync_vigente(workspace_id).ok_or_else(|| {
        ErroRede::Cripto(format!(
            "K_cofre_sync vigente indisponível para a bancada '{workspace_id}'"
        ))
    })?;
    let envelope_cifrado =
        cifrar_envelope_op_cofre_padded(workspace_id, op, op.seq, k_cofre_sync, chave_versao)?;
    let device_pub = device_signing.verifying_key().to_bytes();
    let msg_assinar = bytes_para_assinar_op_cofre(workspace_id, op, &device_pub)?;
    let assinatura_ed25519 = device_signing.sign(&msg_assinar).to_bytes().to_vec();

    Ok((
        chave_versao,
        OpCifradaP1 {
            op_id: op.op_id.clone(),
            seq: op.seq,
            device_pub,
            assinatura_ed25519,
            envelope_cifrado,
        },
    ))
}

/// Variante de [`selar_op_cofre_retransmitida`] com padding AEAD determinístico em faixas (`VERSAO_FORMATO_PADDED`, M1).
#[allow(clippy::too_many_arguments)]
pub fn selar_op_cofre_retransmitida_padded(
    workspace_id: &str,
    op: &OpCofre,
    seq_envio: i64,
    autor_device_pub: [u8; 32],
    assinatura_original: Vec<u8>,
    k_cofre_sync: &[u8; 32],
    chave_versao: u32,
) -> ResRede<OpCifradaP1> {
    let envelope_cifrado =
        cifrar_envelope_op_cofre_padded(workspace_id, op, seq_envio, k_cofre_sync, chave_versao)?;
    let msg_assinar = bytes_para_assinar_op_cofre(workspace_id, op, &autor_device_pub)?;
    verificar_assinatura_estrita(
        &autor_device_pub,
        &assinatura_original,
        &msg_assinar,
        "OpCofre retransmitida",
    )?;
    Ok(OpCifradaP1 {
        op_id: op.op_id.clone(),
        seq: seq_envio,
        device_pub: autor_device_pub,
        assinatura_ed25519: assinatura_original,
        envelope_cifrado,
    })
}

/// Cifra sob `anel.k_cofre_sync_vigente(bancada_id)` (com `Compressao::Nenhuma` obrigatório e
/// `AadObjeto` sem `dono_id`) e assina em Ed25519 uma [`OpCofre`] local.
///
/// Retorna `(chave_versao, OpCifradaP1)`.
pub fn selar_op_cofre(
    workspace_id: &str,
    op: &OpCofre,
    anel: &AnelChavesRede,
    device_signing: &SigningKey,
) -> ResRede<(u32, OpCifradaP1)> {
    let (chave_versao, k_cofre_sync) = anel.k_cofre_sync_vigente(workspace_id).ok_or_else(|| {
        ErroRede::Cripto(format!(
            "K_cofre_sync vigente indisponível para a bancada '{workspace_id}'"
        ))
    })?;
    let envelope_cifrado =
        cifrar_envelope_op_cofre(workspace_id, op, op.seq, k_cofre_sync, chave_versao)?;
    let device_pub = device_signing.verifying_key().to_bytes();
    let msg_assinar = bytes_para_assinar_op_cofre(workspace_id, op, &device_pub)?;
    let assinatura_ed25519 = device_signing.sign(&msg_assinar).to_bytes().to_vec();

    Ok((
        chave_versao,
        OpCifradaP1 {
            op_id: op.op_id.clone(),
            seq: op.seq,
            device_pub,
            assinatura_ed25519,
            envelope_cifrado,
        },
    ))
}

/// Re-cifra uma [`OpCofre`] originada por outro par sob `k_cofre_sync` (`chave_versao`) com
/// `seq_envio` local do nó intermediário, preservando a assinatura Ed25519 original do autor
/// para relay autêntico A → B → C.
#[allow(clippy::too_many_arguments)]
pub fn selar_op_cofre_retransmitida(
    workspace_id: &str,
    op: &OpCofre,
    seq_envio: i64,
    autor_device_pub: [u8; 32],
    assinatura_original: Vec<u8>,
    k_cofre_sync: &[u8; 32],
    chave_versao: u32,
) -> ResRede<OpCifradaP1> {
    let envelope_cifrado =
        cifrar_envelope_op_cofre(workspace_id, op, seq_envio, k_cofre_sync, chave_versao)?;
    let msg_assinar = bytes_para_assinar_op_cofre(workspace_id, op, &autor_device_pub)?;
    verificar_assinatura_estrita(
        &autor_device_pub,
        &assinatura_original,
        &msg_assinar,
        "OpCofre retransmitida",
    )?;

    Ok(OpCifradaP1 {
        op_id: op.op_id.clone(),
        seq: seq_envio,
        device_pub: autor_device_pub,
        assinatura_ed25519: assinatura_original,
        envelope_cifrado,
    })
}

enum DecisaoOpCofre {
    Valida(OpCofre),
    DescartarRelay {
        erro_original: ErroRede,
        motivo_seguro: String,
    },
    AbortarLote(ErroRede),
}

fn abrir_e_validar_op_cofre_classificado(
    workspace_id: &str,
    remetente_pub: &[u8; 32],
    op_cifrada: &OpCifradaP1,
    anel: &AnelChavesRede,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
) -> DecisaoOpCofre {
    macro_rules! tentar_fatal {
        ($expr:expr) => {
            match $expr {
                Ok(v) => v,
                Err(e) => return DecisaoOpCofre::AbortarLote(e),
            }
        };
    }

    tentar_fatal!(validar_campo_dominio(workspace_id, "bancada_id"));
    tentar_fatal!(validar_campo_dominio(&op_cifrada.op_id, "op_id"));
    if op_cifrada.seq <= 0 {
        return DecisaoOpCofre::AbortarLote(ErroRede::FormatoInvalido(format!(
            "seq da OpCofre deve ser positivo, recebido {}",
            op_cifrada.seq
        )));
    }
    if dono_id_esperado.trim().is_empty() {
        return DecisaoOpCofre::AbortarLote(ErroRede::Invalido(
            "dono_id_esperado não pode ser vazio".into(),
        ));
    }
    let agora_ms_u64 = tentar_fatal!(
        u64::try_from(agora_ms)
            .map_err(|_| ErroRede::Invalido(format!("agora_ms inválido (negativo): {agora_ms}")))
    );

    // 1. Recusa estrita do remetente direto (`Companion`/`Librarian` ou inativo/revogado).
    tentar_fatal!(exigir_par_ativo(
        estado_confianca,
        remetente_pub,
        "remetente do cofre"
    ));

    // 2. Cabeçalho + proibição absoluta de compressão antes de decifrar.
    let cab = tentar_fatal!(desserializar_cabecalho(&op_cifrada.envelope_cifrado));
    if cab.compressao != Compressao::Nenhuma {
        return DecisaoOpCofre::AbortarLote(ErroRede::Cripto(
            "compressão é estritamente proibida para operações do cofre".into(),
        ));
    }

    let eh_relay_terceiro = op_cifrada.device_pub != *remetente_pub;

    // 3. Papel do autor + corte de segurança pelo log assinado (ZERO HLC).
    let escopo_id = escopo_cofre(workspace_id);
    let (reg_autor, teto_seq_aposentado) = match exigir_autor_op_cofre(
        estado_confianca,
        &op_cifrada.device_pub,
        &escopo_id,
        cab.chave_versao,
    ) {
        Ok(v) => v,
        Err(e) => {
            if eh_relay_terceiro
                && let Some(reg) = estado_confianca.dispositivos.get(&op_cifrada.device_pub)
                && reg.papel == PapelDispositivo::Par
                && matches!(
                    reg.status,
                    EstadoDispositivo::Revogado
                        | EstadoDispositivo::Suspenso
                        | EstadoDispositivo::Aposentado
                )
            {
                let motivo_seguro = format!(
                    "autor terceiro ({:?}) bloqueado pelo log assinado em '{escopo_id}' (chave_versao={})",
                    reg.status, cab.chave_versao
                );
                return DecisaoOpCofre::DescartarRelay {
                    erro_original: e,
                    motivo_seguro,
                };
            }
            return DecisaoOpCofre::AbortarLote(e);
        }
    };

    // 4. Decifragem sob `K_cofre_sync` da versão indicada.
    let k_cofre_sync = tentar_fatal!(
        anel.k_cofre_sync_versao(workspace_id, cab.chave_versao)
            .ok_or_else(|| {
                ErroRede::Cripto(format!(
                    "K_cofre_sync da bancada '{workspace_id}' versão {} indisponível",
                    cab.chave_versao
                ))
            })
    );
    let aad = AadObjeto {
        escopo_id,
        chave_versao: cab.chave_versao,
        tipo_objeto: "cofre_op".to_string(),
        id_objeto: op_cifrada.op_id.clone(),
    };
    let (cab_dec, plaintext_raw) = tentar_fatal!(decifrar_objeto(
        k_cofre_sync,
        &aad,
        &op_cifrada.envelope_cifrado,
        LIMITE_PLAINTEXT_OP_COFRE,
    ));
    let plaintext = Zeroizing::new(plaintext_raw);
    if cab_dec.compressao != Compressao::Nenhuma {
        return DecisaoOpCofre::AbortarLote(ErroRede::Cripto(
            "compressão é estritamente proibida para operações do cofre".into(),
        ));
    }

    // 5. Desserialização sem jamais vazar conteúdo/valor no erro.
    let mut op: OpCofre = tentar_fatal!(serde_json::from_slice(&plaintext).map_err(|_| {
        ErroRede::FormatoInvalido(format!(
            "payload JSON inválido na OpCofre '{}'",
            op_cifrada.op_id
        ))
    }));
    tentar_fatal!(validar_campo_dominio(&op.op_id, "op.op_id"));
    tentar_fatal!(validar_campo_dominio(&op.hlc, "op.hlc"));
    tentar_fatal!(validar_campo_dominio(&op.device_id, "op.device_id"));
    tentar_fatal!(validar_campo_dominio(&op.entidade_uuid, "op.entidade_uuid"));
    tentar_fatal!(validar_campo_dominio(&op.tipo_op, "op.tipo_op"));

    if op.op_id != op_cifrada.op_id {
        return DecisaoOpCofre::AbortarLote(ErroRede::FormatoInvalido(format!(
            "op_id interno ('{}') diverge do envelope ('{}')",
            op.op_id, op_cifrada.op_id
        )));
    }
    if op.seq != op_cifrada.seq || op.seq <= 0 {
        return DecisaoOpCofre::AbortarLote(ErroRede::FormatoInvalido(format!(
            "seq interno ({}) diverge do envelope ({})",
            op.seq, op_cifrada.seq
        )));
    }
    if op.device_id != reg_autor.device_id {
        return DecisaoOpCofre::AbortarLote(ErroRede::NaoAutorizado(format!(
            "op.device_id ('{}') diverge do dispositivo autenticado ('{}')",
            op.device_id, reg_autor.device_id
        )));
    }

    let k_dedup = Zeroizing::new(derivar_chave_dedup(k_cofre_sync));
    let tag_esperada = calcular_objeto_tag(&k_dedup, "segredos", &op.entidade_uuid);
    if cab_dec.objeto_tag != tag_esperada {
        return DecisaoOpCofre::AbortarLote(ErroRede::FormatoInvalido(
            "objeto_tag do cabeçalho do cofre diverge de entidade_uuid".into(),
        ));
    }

    // 6. Assinatura Ed25519 estrita (`verify_strict`).
    let msg_assinar = tentar_fatal!(bytes_para_assinar_op_cofre(
        workspace_id,
        &op,
        &op_cifrada.device_pub
    ));
    tentar_fatal!(verificar_assinatura_estrita(
        &op_cifrada.device_pub,
        &op_cifrada.assinatura_ed25519,
        &msg_assinar,
        "OpCofre",
    ));

    // 7. Validação de autoria humana.
    let autor: Autor = tentar_fatal!(serde_json::from_str(&op.autor_json).map_err(|_| {
        ErroRede::FormatoInvalido(format!(
            "autor_json inválido na OpCofre '{}'",
            op.op_id
        ))
    }));
    if autor.tipo.trim().eq_ignore_ascii_case("humano") && autor.id != dono_id_esperado {
        return DecisaoOpCofre::AbortarLote(ErroRede::NaoAutorizado(format!(
            "autor humano '{}' na OpCofre '{}' diverge do dono_id esperado",
            autor.id, op.op_id
        )));
    }

    // 8. Deriva futura de HLC (+5 min) e teto opcional de aposentadoria.
    if let Err(e) = validar_hlc_remoto(&op.hlc, agora_ms_u64) {
        let erro_hlc = ErroRede::Invalido(format!(
            "HLC remoto rejeitado na OpCofre '{}': {e}",
            op.op_id
        ));
        if eh_relay_terceiro {
            return DecisaoOpCofre::DescartarRelay {
                erro_original: erro_hlc,
                motivo_seguro: format!("HLC remoto do autor terceiro rejeitado: {e}"),
            };
        }
        return DecisaoOpCofre::AbortarLote(erro_hlc);
    }
    if let Some(teto) = teto_seq_aposentado
        && op.seq > teto
    {
        let erro_teto = ErroRede::NaoAutorizado(format!(
            "OpCofre '{}' de dispositivo aposentado excede ultimo_seq_por_escopo ({} > {teto})",
            op.op_id, op.seq
        ));
        if eh_relay_terceiro {
            return DecisaoOpCofre::DescartarRelay {
                erro_original: erro_teto,
                motivo_seguro: format!(
                    "op de autor terceiro aposentado excede teto de seq ({} > {teto})",
                    op.seq
                ),
            };
        }
        return DecisaoOpCofre::AbortarLote(erro_teto);
    }

    // 9. Preserva assinatura original de A para persistência e relay A → B → C.
    op.assinatura = Some(op_cifrada.assinatura_ed25519.clone());
    DecisaoOpCofre::Valida(op)
}

/// Valida e decifra estritamente uma [`OpCifradaP1`] do cofre:
///
/// 1. Recusa imediatamente com [`ErroRede::NaoAutorizado`] se `remetente_pub` ou
///    `op_cifrada.device_pub` for `Companion` ou `Librarian` (apenas `Par`).
/// 2. Rejeita qualquer cabeçalho com `compressao != Compressao::Nenhuma`.
/// 3. Valida corte de segurança pelo log assinado (`versao_corte_para(pub, "cofre:<bancada_id>")`)
///    e `teto_seq_aposentado` — zero HLC como corte de segurança.
/// 4. Decifra sob `anel.k_cofre_sync_versao(bancada_id, cab.chave_versao)` + AAD `cofre:<bancada_id>`.
/// 5. Confere consistência estrutural, `objeto_tag` com `derivar_chave_dedup`, `verify_strict`
///    Ed25519, `autor.id == dono_id_esperado` (quando humano) e deriva de HLC (`+5 min`).
pub fn abrir_e_validar_op_cofre(
    workspace_id: &str,
    remetente_pub: &[u8; 32],
    op_cifrada: &OpCifradaP1,
    anel: &AnelChavesRede,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
) -> ResRede<OpCofre> {
    match abrir_e_validar_op_cofre_classificado(
        workspace_id,
        remetente_pub,
        op_cifrada,
        anel,
        estado_confianca,
        dono_id_esperado,
        agora_ms,
    ) {
        DecisaoOpCofre::Valida(op) => Ok(op),
        DecisaoOpCofre::DescartarRelay { erro_original, .. } => Err(erro_original),
        DecisaoOpCofre::AbortarLote(e) => Err(e),
    }
}

// ---------- Limites e leitura/aplicação de lotes do Cofre ----------

/// Valida limites anti-DoS de um [`LoteCofre`] **antes** de decifrar qualquer envelope.
pub fn validar_limites_lote_cofre(lote: &LoteCofre) -> ResRede<()> {
    if lote.ops.len() > MAX_OPS_POR_LOTE {
        return Err(ErroRede::FormatoInvalido(format!(
            "lote do cofre excede o limite de operações: {} > {MAX_OPS_POR_LOTE}",
            lote.ops.len()
        )));
    }
    if lote.ops.len() == 1 {
        let tam = lote.ops[0].envelope_cifrado.len();
        if tam > MAX_BYTES_OP_UNICA_CIFRADA {
            return Err(ErroRede::FormatoInvalido(format!(
                "lote do cofre com 1 operação excede o limite de bytes cifrados: {tam} > {MAX_BYTES_OP_UNICA_CIFRADA}"
            )));
        }
    } else {
        let mut bytes_total: usize = 0;
        for op in &lote.ops {
            bytes_total = bytes_total.saturating_add(op.envelope_cifrado.len());
            if bytes_total > MAX_BYTES_LOTE_CIFRADO {
                return Err(ErroRede::FormatoInvalido(format!(
                    "lote do cofre excede o limite de bytes cifrados: {bytes_total} > {MAX_BYTES_LOTE_CIFRADO}"
                )));
            }
        }
    }
    if !lote.ops.is_empty() && (lote.seq_inicio <= 0 || lote.seq_fim < lote.seq_inicio) {
        return Err(ErroRede::FormatoInvalido(format!(
            "intervalo de seq inválido no lote do cofre: {}..={}",
            lote.seq_inicio, lote.seq_fim
        )));
    }
    Ok(())
}

/// Normaliza `autor.id = dono_id` em ops locais gravadas sem rede (quando `autor.tipo == "humano"`
/// e `autor.id == local_device_id`), mantendo coerência entre `autor_json` e `payload_json.autor_json`.
pub(super) fn normalizar_autor_local_para_dono(
    op: &mut OpCofre,
    local_device_id: &str,
    dono_id: &str,
) -> bool {
    if dono_id.trim().is_empty() {
        return false;
    }
    let Ok(mut autor) = serde_json::from_str::<Autor>(&op.autor_json) else {
        return false;
    };
    if !autor.tipo.trim().eq_ignore_ascii_case("humano") || autor.id != local_device_id {
        return false;
    }
    autor.id = dono_id.to_string();
    let Ok(novo_autor_str) = serde_json::to_string(&autor) else {
        return false;
    };
    op.autor_json = novo_autor_str;

    if let Ok(mut pay_val) = serde_json::from_str::<Value>(&op.payload_json)
        && let Some(obj) = pay_val.as_object_mut()
        && obj.contains_key("autor_json")
        && let Ok(autor_val) = serde_json::to_value(&autor)
    {
        obj.insert("autor_json".into(), autor_val);
        if let Ok(novo_pay) = serde_json::to_string(&pay_val) {
            op.payload_json = novo_pay;
        }
    }
    true
}

/// Lê e sela o próximo [`LoteCofre`] de `cofre.db` para `peer_pub` / `peer_device_id`
/// (`seq > desde_seq AND device_id != peer_device_id`).
///
/// - Recusa imediatamente com [`ErroRede::NaoAutorizado`] se `peer_pub` for `Companion` ou `Librarian`.
/// - Sela ops locais com `anel.k_cofre_sync_vigente(bancada_id)` (e persiste `assinatura` em `cofre_sync_ops`).
/// - Sela ops retransmitidas preservando a assinatura original do autor (usando `versao_corte` se
///   o autor original tiver sido revogado/aposentado antes do corte).
/// - Respeita [`MAX_OPS_POR_LOTE`], [`MAX_BYTES_LOTE_CIFRADO`] e [`MAX_BYTES_OP_UNICA_CIFRADA`].
#[allow(clippy::too_many_arguments)]
pub fn ler_lote_cofre_para_peer(
    conn: &Connection,
    workspace_id: &str,
    peer_pub: &[u8; 32],
    peer_device_id: &str,
    desde_seq: i64,
    anel: &AnelChavesRede,
    estado_confianca: &EstadoConfianca,
    local_device_id: &str,
    dono_id: &str,
    local_signing: &SigningKey,
) -> ResRede<Option<LoteCofre>> {
    // Recusa estrita: nunca montar/enviar lote do cofre para Companion ou Librarian.
    let reg_peer = exigir_par_ativo(estado_confianca, peer_pub, "destinatário do cofre")?;
    if reg_peer.device_id != peer_device_id {
        return Err(ErroRede::NaoAutorizado(
            "peer_device_id diverge do registro autenticado no log de confiança".into(),
        ));
    }

    let (chave_versao_vigente, _) = anel.k_cofre_sync_vigente(workspace_id).ok_or_else(|| {
        ErroRede::Cripto(format!(
            "K_cofre_sync vigente indisponível para a bancada '{workspace_id}'"
        ))
    })?;
    let escopo_id = escopo_cofre(workspace_id);

    let mut cursor = desde_seq.max(0);
    let mut cifradas: Vec<OpCifradaP1> = Vec::new();
    let mut bytes_acumulados: usize = 0;
    let mut mais_disponiveis = false;
    let mut ultimo_seq_varrido = cursor;
    let mut erro_recuperavel: Option<ErroRede> = None;

    enum SelagemItem {
        Selada(OpCifradaP1),
        PularDefinitivo,
        PararRecuperavel(ErroRede),
    }

    'externo: loop {
        let janela = ler_ops_cofre_para_peer(conn, peer_device_id, cursor, MAX_OPS_POR_LOTE + 1)
            .map_err(|e| ErroRede::Invalido(format!("falha lendo cofre_sync_ops: {e}")))?;
        if janela.is_empty() {
            break;
        }
        let ha_mais_apos_janela = janela.len() > MAX_OPS_POR_LOTE;
        let limite_iter = janela.len().min(MAX_OPS_POR_LOTE);

        for (idx, mut op) in janela.into_iter().take(limite_iter).enumerate() {
            let resultado_item = if op.device_id == local_device_id {
                let normalizou = normalizar_autor_local_para_dono(&mut op, local_device_id, dono_id);
                match selar_op_cofre(workspace_id, &op, anel, local_signing) {
                    Ok((_, selada)) => {
                        if op.assinatura.is_none() || normalizou {
                            let pay_opt = normalizou.then_some(op.payload_json.as_str());
                            let _ = atualizar_assinatura_op_cofre(
                                conn,
                                op.seq,
                                &op.autor_json,
                                pay_opt,
                                &selada.assinatura_ed25519,
                            );
                        }
                        SelagemItem::Selada(selada)
                    }
                    Err(ErroRede::FormatoInvalido(_)) => SelagemItem::PularDefinitivo,
                    Err(e) => SelagemItem::PararRecuperavel(e),
                }
            } else {
                match op.assinatura.as_ref().filter(|s| s.len() == 64) {
                    None => SelagemItem::PularDefinitivo,
                    Some(sig) => match resolver_autor_cofre_para_relay(
                        estado_confianca,
                        &op.device_id,
                        &escopo_id,
                        chave_versao_vigente,
                    ) {
                        ResAutorRelay::DefinitivamenteInvalido => SelagemItem::PularDefinitivo,
                        ResAutorRelay::Recuperavel(e) => SelagemItem::PararRecuperavel(e),
                        ResAutorRelay::Pronto(autor_pub, versao_relay) => {
                            match anel.k_cofre_sync_versao(workspace_id, versao_relay) {
                                None => SelagemItem::PararRecuperavel(ErroRede::Cripto(format!(
                                    "chave de relay K_cofre_sync v{versao_relay} temporariamente indisponível para '{}'",
                                    workspace_id
                                ))),
                                Some(k_relay) => match selar_op_cofre_retransmitida(
                                    workspace_id,
                                    &op,
                                    op.seq,
                                    autor_pub,
                                    sig.clone(),
                                    k_relay,
                                    versao_relay,
                                ) {
                                    Ok(selada) => SelagemItem::Selada(selada),
                                    Err(
                                        ErroRede::FormatoInvalido(_)
                                        | ErroRede::AssinaturaInvalida(_),
                                    ) => SelagemItem::PularDefinitivo,
                                    Err(e) => SelagemItem::PararRecuperavel(e),
                                },
                            }
                        }
                    },
                }
            };

            let selada = match resultado_item {
                SelagemItem::Selada(s) => s,
                SelagemItem::PularDefinitivo => {
                    cursor = op.seq;
                    ultimo_seq_varrido = op.seq;
                    continue;
                }
                SelagemItem::PararRecuperavel(e) => {
                    // NÃO avança `ultimo_seq_varrido` além desta op recuperável:
                    // devolve o que já acumulou (com `mais_disponiveis = false`) ou
                    // retorna o erro recuperável se for a primeira op (sem queimar watermark).
                    erro_recuperavel = Some(e);
                    mais_disponiveis = false;
                    break 'externo;
                }
            };

            let tam = selada.envelope_cifrado.len();
            if tam > MAX_BYTES_OP_UNICA_CIFRADA {
                cursor = op.seq;
                ultimo_seq_varrido = op.seq;
                continue;
            }
            if tam > MAX_BYTES_LOTE_CIFRADO {
                if cifradas.is_empty() {
                    ultimo_seq_varrido = op.seq;
                    cifradas.push(selada);
                    if idx + 1 < limite_iter || ha_mais_apos_janela {
                        mais_disponiveis = true;
                    }
                    break 'externo;
                }
                mais_disponiveis = true;
                break 'externo;
            }
            if cifradas.len() >= MAX_OPS_POR_LOTE
                || bytes_acumulados.saturating_add(tam) > MAX_BYTES_LOTE_CIFRADO
            {
                mais_disponiveis = true;
                break 'externo;
            }

            bytes_acumulados = bytes_acumulados.saturating_add(tam);
            cursor = op.seq;
            ultimo_seq_varrido = op.seq;
            cifradas.push(selada);

            if cifradas.len() >= MAX_OPS_POR_LOTE {
                if idx + 1 < limite_iter || ha_mais_apos_janela {
                    mais_disponiveis = true;
                }
                break 'externo;
            }
        }

        if !ha_mais_apos_janela {
            break;
        }
    }

    let seq_inicio = (desde_seq.max(0) + 1).max(1);
    if cifradas.is_empty() {
        if ultimo_seq_varrido > desde_seq.max(0) {
            return Ok(Some(LoteCofre {
                workspace_id: workspace_id.to_string(),
                chave_versao: chave_versao_vigente,
                seq_inicio,
                seq_fim: ultimo_seq_varrido,
                mais_disponiveis: false,
                ops: Vec::new(),
            }));
        }
        if let Some(err) = erro_recuperavel {
            return Err(err);
        }
        return Ok(None);
    }

    let (lote_ops, particionou_mais) = particionar_lote_ops(cifradas);
    if lote_ops.is_empty() {
        return Ok(None);
    }
    let mais_final = mais_disponiveis || particionou_mais;
    let seq_fim = if particionou_mais {
        lote_ops.last().map(|o| o.seq).unwrap_or(seq_inicio)
    } else {
        ultimo_seq_varrido.max(lote_ops.last().map(|o| o.seq).unwrap_or(seq_inicio))
    };

    Ok(Some(LoteCofre {
        workspace_id: workspace_id.to_string(),
        chave_versao: chave_versao_vigente,
        seq_inicio,
        seq_fim,
        mais_disponiveis: mais_final,
        ops: lote_ops,
    }))
}

/// Pré-valida e decifra um [`LoteCofre`] em memória antes de abrir transação ou criar `cofre.db`:
/// - Rejeita imediatamente o lote inteiro se o remetente direto não for `Par` ativo ou se qualquer op
///   tiver assinatura Ed25519 inválida, cripto/AEAD adulterada, compressão proibida ou papel não-`Par`;
/// - Se o remetente direto for `Par` ativo honesto repassando (relay) op de autor terceiro revogado além
///   do corte, suspenso, aposentado além do corte/teto ou com HLC futuro (`> +5 min`), descarta apenas
///   essa op com aviso seguro (sem valor de segredo!) e mantém as demais ops válidas do lote.
#[allow(clippy::too_many_arguments)]
pub fn validar_lote_cofre_em_memoria(
    workspace_id: &str,
    remetente_pub: &[u8; 32],
    peer_device_id: &str,
    lote: &LoteCofre,
    anel: &AnelChavesRede,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
) -> ResRede<(Vec<(i64, OpCofre)>, u32)> {
    validar_limites_lote_cofre(lote)?;
    if lote.workspace_id != workspace_id {
        return Err(ErroRede::FormatoInvalido(format!(
            "lote do cofre para bancada '{}' recebido na bancada '{}'",
            lote.workspace_id, workspace_id
        )));
    }
    let reg_rem = exigir_par_ativo(estado_confianca, remetente_pub, "remetente do cofre")?;
    if reg_rem.device_id != peer_device_id {
        return Err(ErroRede::NaoAutorizado(
            "peer_device_id diverge do remetente autenticado no log de confiança".into(),
        ));
    }

    let mut ops_validadas: Vec<(i64, OpCofre)> = Vec::with_capacity(lote.ops.len());
    let mut descartadas_relay: u32 = 0;

    for op_cifrada in &lote.ops {
        match abrir_e_validar_op_cofre_classificado(
            workspace_id,
            remetente_pub,
            op_cifrada,
            anel,
            estado_confianca,
            dono_id_esperado,
            agora_ms,
        ) {
            DecisaoOpCofre::Valida(op) => ops_validadas.push((op_cifrada.seq, op)),
            DecisaoOpCofre::DescartarRelay { motivo_seguro, .. } => {
                eprintln!(
                    "atelier: cofre relay descartou op '{}' (seq {}): {motivo_seguro}",
                    op_cifrada.op_id, op_cifrada.seq
                );
                descartadas_relay = descartadas_relay.saturating_add(1);
            }
            DecisaoOpCofre::AbortarLote(e) => return Err(e),
        }
    }

    Ok((ops_validadas, descartadas_relay))
}

/// Valida, decifra e aplica um [`LoteCofre`] remoto em **1 única transação `BEGIN IMMEDIATE`**
/// dentro de `<bancada>/cofre.db` cifrado.
///
/// - Valida limites anti-DoS e papel `Par` ativo do remetente **antes** de decifrar.
/// - Valida e decifra todas as ops do lote em memória antes de abrir a transação, descartando
///   apenas ops problemáticas de terceiros em relay (sem envenenar o lote nem desconectar o par).
/// - Atualiza `cofre_sync_watermarks` atomicamente na mesma transação.
#[allow(clippy::too_many_arguments)]
pub fn aplicar_lote_cofre_remoto(
    conn: &Connection,
    workspace_id: &str,
    remetente_pub: &[u8; 32],
    peer_device_id: &str,
    local_device: &DeviceLocal,
    lote: &LoteCofre,
    anel: &AnelChavesRede,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
) -> ResRede<ResultadoAplicacaoLoteCofre> {
    let agora_ms_u64 = u64::try_from(agora_ms)
        .map_err(|_| ErroRede::Invalido(format!("agora_ms inválido (negativo): {agora_ms}")))?;

    let (ops_validadas, descartadas_relay) = validar_lote_cofre_em_memoria(
        workspace_id,
        remetente_pub,
        peer_device_id,
        lote,
        anel,
        estado_confianca,
        dono_id_esperado,
        agora_ms,
    )?;

    // 1 única transação `BEGIN IMMEDIATE` para todas as ops válidas do lote + watermark.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let mut aplicadas: u32 = 0;
    let mut ignoradas_duplicata: u32 = 0;
    let mut ignoradas_antigas: u32 = 0;
    let mut ate_seq: i64 = lote.seq_fim.max(0);
    let mut ultimo_hlc = String::new();

    for (seq_remoto, op) in &ops_validadas {
        if *seq_remoto > ate_seq {
            ate_seq = *seq_remoto;
        }
        if op.hlc.as_str() > ultimo_hlc.as_str() {
            ultimo_hlc = op.hlc.clone();
        }
        let res = cofre::aplicar_op_remota_cofre_com_device(&tx, op, local_device, agora_ms_u64)
            .map_err(|_| {
                ErroRede::Invalido(format!(
                    "falha aplicando OpCofre '{}' no cofre local",
                    op.op_id
                ))
            })?;
        match res {
            ResultadoAplicacaoCofre::Aplicada { .. } => aplicadas = aplicadas.saturating_add(1),
            ResultadoAplicacaoCofre::IgnoradaDuplicata => {
                ignoradas_duplicata = ignoradas_duplicata.saturating_add(1)
            }
            ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone => {
                ignoradas_antigas = ignoradas_antigas.saturating_add(1)
            }
        }
    }

    atualizar_watermark_cofre(&tx, peer_device_id, ate_seq, &ultimo_hlc)
        .map_err(|e| ErroRede::Invalido(format!("falha atualizando watermark do cofre: {e}")))?;

    tx.commit()?;

    Ok(ResultadoAplicacaoLoteCofre {
        ate_seq,
        ultimo_hlc,
        aplicadas,
        ignoradas_duplicata,
        ignoradas_antigas,
        descartadas_relay,
    })
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::cofre::{
        abrir_com_device, apagar_com_device, atualizar_com_device, criar_com_device,
        ler_ops_cofre_desde, ler_watermark_cofre, listar, valor,
    };
    use crate::rede::cripto::ChaveSimetrica;
    use crate::rede::log_dispositivos::{
        EventoLogDispositivos, PayloadAposentar, PayloadDelegar, PayloadRevogar,
        reconstruir_estado,
    };
    use crate::rede::tipos::EstadoWorker;
    use crate::sync::identidade::{Hlc, TETO_DERIVA_FUTURA_MS, agora_ms};
    use rusqlite::Connection;
    use std::path::PathBuf;
    use uuid::Uuid;

    const DONO_ID: &str = "dono-paulo-cofre-001";

    fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn payload_delegar(device_id: &str, nome: &str, papel: PapelDispositivo, admin: bool) -> PayloadDelegar {
        let capacidades = if admin {
            vec!["admin".into(), "sync".into()]
        } else {
            vec!["sync".into()]
        };
        PayloadDelegar {
            device_id: device_id.into(),
            x25519_pub: [0x55; 32],
            nome: nome.into(),
            papel,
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

    struct CenarioCofre {
        workspace_id: String,
        dev_a: SigningKey,
        dev_b: SigningKey,
        dev_c: SigningKey,
        dev_companion: SigningKey,
        dev_librarian: SigningKey,
        dev_revogado: SigningKey,
        dev_aposentado: SigningKey,
        estado: EstadoConfianca,
        anel: AnelChavesRede,
    }

    fn montar_cenario_cofre() -> CenarioCofre {
        let workspace_id = Uuid::new_v4().to_string();
        let escopo_c = escopo_cofre(&workspace_id);

        let raiz = signing_key(0x01);
        let dev_a = signing_key(0x11);
        let dev_b = signing_key(0x22);
        let dev_c = signing_key(0x33);
        let dev_companion = signing_key(0x44);
        let dev_librarian = signing_key(0x55);
        let dev_revogado = signing_key(0x66);
        let dev_aposentado = signing_key(0x77);

        let mut p1 = payload_delegar("dev-a", "PC-A", PapelDispositivo::Par, true);
        p1.chaves_versao.insert("rede".into(), 1);
        p1.chaves_versao.insert("catalogo_dono".into(), 1);
        p1.chaves_versao.insert(escopo_c.clone(), 1);
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            dev_a.verifying_key().to_bytes(),
            &p1,
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();

        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            dev_b.verifying_key().to_bytes(),
            &payload_delegar("dev-b", "PC-B", PapelDispositivo::Par, true),
            "2026-12-18T10:01:00Z",
            &dev_a,
        )
        .unwrap();

        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            dev_c.verifying_key().to_bytes(),
            &payload_delegar("dev-c", "PC-C", PapelDispositivo::Par, false),
            "2026-12-18T10:02:00Z",
            &dev_a,
        )
        .unwrap();

        let e4 = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            dev_companion.verifying_key().to_bytes(),
            &payload_delegar("dev-comp", "Android", PapelDispositivo::Companion, false),
            "2026-12-18T10:03:00Z",
            &dev_a,
        )
        .unwrap();

        let e5 = EventoLogDispositivos::criar_delegar(
            5,
            e4.hash,
            dev_librarian.verifying_key().to_bytes(),
            &payload_delegar("dev-lib", "NAS", PapelDispositivo::Librarian, false),
            "2026-12-18T10:04:00Z",
            &dev_a,
        )
        .unwrap();

        let e6 = EventoLogDispositivos::criar_delegar(
            6,
            e5.hash,
            dev_revogado.verifying_key().to_bytes(),
            &payload_delegar("dev-rev", "PC-Roubado", PapelDispositivo::Par, false),
            "2026-12-18T10:05:00Z",
            &dev_a,
        )
        .unwrap();

        // Revoga `dev_revogado` rotacionando `cofre:<bancada_id>` para v2 -> versao_corte = 1!
        let mut nova_versao = BTreeMap::new();
        nova_versao.insert("rede".into(), 2);
        nova_versao.insert("catalogo_dono".into(), 2);
        nova_versao.insert(escopo_c.clone(), 2);
        let e7 = EventoLogDispositivos::criar_revogar(
            7,
            e6.hash,
            dev_revogado.verifying_key().to_bytes(),
            &PayloadRevogar {
                motivo: Some("notebook roubado".into()),
                nova_chave_versao: nova_versao,
                ..PayloadRevogar::default()
            },
            "2026-12-18T10:06:00Z",
            &dev_a,
        )
        .unwrap();

        let e8 = EventoLogDispositivos::criar_delegar(
            8,
            e7.hash,
            dev_aposentado.verifying_key().to_bytes(),
            &payload_delegar("dev-apo", "PC-Antigo", PapelDispositivo::Par, false),
            "2026-12-18T10:07:00Z",
            &dev_a,
        )
        .unwrap();

        let mut ultimo_seq_apo = BTreeMap::new();
        ultimo_seq_apo.insert(escopo_c.clone(), 5i64);
        let e9 = EventoLogDispositivos::criar_aposentar(
            9,
            e8.hash,
            &PayloadAposentar {
                motivo: Some("aposentadoria limpa".into()),
                ultimo_seq_por_escopo: ultimo_seq_apo,
            },
            "2026-12-18T10:08:00Z",
            &dev_aposentado,
        )
        .unwrap();

        let eventos = vec![e1, e2, e3, e4, e5, e6, e7, e8, e9];
        let estado = reconstruir_estado(&raiz.verifying_key().to_bytes(), &eventos).unwrap();

        let mut anel = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        anel.k_cofre_sync
            .entry(workspace_id.clone())
            .or_default()
            .insert(1, [0xA1; 32]);
        anel.k_cofre_sync
            .entry(workspace_id.clone())
            .or_default()
            .insert(2, [0xB2; 32]);

        CenarioCofre {
            workspace_id,
            dev_a,
            dev_b,
            dev_c,
            dev_companion,
            dev_librarian,
            dev_revogado,
            dev_aposentado,
            estado,
            anel,
        }
    }

    fn op_cofre_exemplo(seq: i64, device_id: &str, wall_ms: u64) -> OpCofre {
        let uuid = format!("segredo-uuid-{seq}");
        let hlc = Hlc {
            wall_ms,
            logical: 0,
            device_id: device_id.into(),
        }
        .to_string();
        let autor = Autor {
            tipo: "humano".into(),
            id: DONO_ID.into(),
            handle: "@paulo".into(),
            tag: "7k2m".into(),
        };
        let autor_json = serde_json::to_string(&autor).unwrap();
        let payload_json = serde_json::json!({
            "uuid": uuid,
            "nome": format!("Segredo {seq}"),
            "descricao": "token sensível",
            "chave": "api_secret",
            "valor": format!("SUPER-SECRETO-VALOR-{seq}-{}", "X".repeat(800)),
            "documento": null,
            "criado_em": "2026-12-18T10:00:00Z",
            "atualizado_em": "2026-12-18T10:00:00Z",
            "hlc": hlc,
            "device_id": device_id,
            "autor_json": autor,
        })
        .to_string();
        OpCofre {
            seq,
            op_id: format!("cofre-op-{device_id}-{seq}"),
            hlc,
            device_id: device_id.into(),
            entidade_uuid: uuid,
            objeto_tag: vec![0x77; 32],
            tipo_op: "upsert".into(),
            payload_json,
            autor_json,
            origem: "local".into(),
            assinatura: None,
            criado_em: "2026-12-18T10:00:00Z".into(),
        }
    }

    fn criar_pasta_workspace_com_id(nome: &str, workspace_id: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "atelier-sync-cofre-{nome}-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(crate::workspace::ARQUIVO_BANCO)).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sync_meta (chave TEXT PRIMARY KEY, valor TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)",
            [workspace_id],
        )
        .unwrap();
        dir
    }

    #[test]
    fn round_trip_selar_e_abrir_sem_compressao_mesmo_payload_grande() {
        let cen = montar_cenario_cofre();
        let agora = agora_ms();
        let op = op_cofre_exemplo(1, "dev-a", agora);

        let (ver, selada) = selar_op_cofre(&cen.workspace_id, &op, &cen.anel, &cen.dev_a).unwrap();
        assert_eq!(ver, 2, "deve usar a versão vigente de K_cofre_sync");

        let cab = desserializar_cabecalho(&selada.envelope_cifrado).unwrap();
        assert_eq!(cab.chave_versao, 2);
        assert_eq!(
            cab.compressao,
            Compressao::Nenhuma,
            "cofre JAMAIS pode comprimir mesmo payloads grandes repetitivos"
        );

        let k2 = cen.anel.k_cofre_sync_versao(&cen.workspace_id, 2).unwrap();
        let k_dedup = derivar_chave_dedup(k2);
        assert_eq!(
            cab.objeto_tag,
            calcular_objeto_tag(&k_dedup, "segredos", &op.entidade_uuid)
        );

        let aberta = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_a.verifying_key().to_bytes(),
            &selada,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap();
        assert_eq!(aberta.op_id, op.op_id);
        assert_eq!(aberta.entidade_uuid, op.entidade_uuid);
        assert_eq!(aberta.payload_json, op.payload_json);
        assert_eq!(aberta.assinatura.as_deref(), Some(selada.assinatura_ed25519.as_slice()));
    }

    #[test]
    fn recusa_compressao_deflate_no_cofre() {
        let cen = montar_cenario_cofre();
        let agora = agora_ms();
        let op = op_cofre_exemplo(1, "dev-a", agora);
        let (_, selada) = selar_op_cofre(&cen.workspace_id, &op, &cen.anel, &cen.dev_a).unwrap();

        // 1. Envelope adulterado com byte de compressão Deflate (1) é rejeitado imediatamente.
        let mut forjada = selada.clone();
        forjada.envelope_cifrado[13] = 1; // Compressao::Deflate
        let err = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_a.verifying_key().to_bytes(),
            &forjada,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err, ErroRede::Cripto(_)));
        assert!(!err.to_string().contains("SUPER-SECRETO-VALOR"));

        // 2. Tentativa direta de cifrar com Deflate sob AAD `cofre:*` também falha em `cripto.rs`.
        let k = ChaveSimetrica::de_bytes([0xB2; 32]);
        let cab_deflate = CabecalhoObjeto {
            versao_formato: VERSAO_FORMATO,
            chave_versao: 2,
            key_id: k.key_id(),
            compressao: Compressao::Deflate,
            sinal_atencao: false,
            objeto_tag: [0u8; 32],
        };
        let aad = AadObjeto {
            escopo_id: escopo_cofre(&cen.workspace_id),
            chave_versao: 2,
            tipo_objeto: "cofre_op".into(),
            id_objeto: op.op_id.clone(),
        };
        assert!(cifrar_objeto(k.as_bytes(), &cab_deflate, &aad, b"segredo").is_err());
    }

    #[test]
    fn recusa_estrita_para_companion_e_librarian() {
        let cen = montar_cenario_cofre();
        let agora = agora_ms();
        let op_a = op_cofre_exemplo(1, "dev-a", agora);
        let (_, selada_a) = selar_op_cofre(&cen.workspace_id, &op_a, &cen.anel, &cen.dev_a).unwrap();

        // 1. Companion tentando enviar (como remetente) uma op válida de A -> NaoAutorizado.
        let err_comp_rem = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_companion.verifying_key().to_bytes(),
            &selada_a,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err_comp_rem, ErroRede::NaoAutorizado(_)));

        // 2. Librarian tentando enviar (como remetente) uma op válida de A -> NaoAutorizado.
        let err_lib_rem = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_librarian.verifying_key().to_bytes(),
            &selada_a,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err_lib_rem, ErroRede::NaoAutorizado(_)));

        // 3. Companion ou Librarian como AUTOR (mesmo retransmitido por um Par ativo B) -> NaoAutorizado.
        let op_comp = op_cofre_exemplo(2, "dev-comp", agora);
        let (_, selada_comp) =
            selar_op_cofre(&cen.workspace_id, &op_comp, &cen.anel, &cen.dev_companion).unwrap();
        let err_comp_aut = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            &selada_comp,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err_comp_aut, ErroRede::NaoAutorizado(_)));

        let op_lib = op_cofre_exemplo(3, "dev-lib", agora);
        let (_, selada_lib) =
            selar_op_cofre(&cen.workspace_id, &op_lib, &cen.anel, &cen.dev_librarian).unwrap();
        let err_lib_aut = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            &selada_lib,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err_lib_aut, ErroRede::NaoAutorizado(_)));

        // 4. `ler_lote_cofre_para_peer` recusa montar lote destinado a Companion ou Librarian!
        let dir = criar_pasta_workspace_com_id("recusa-peer", &cen.workspace_id);
        let b_str = dir.to_string_lossy().to_string();
        let dev_a_local = DeviceLocal::para_teste("dev-a", "linux");
        criar_com_device(&b_str, "Token", "", "k", "val", None, &dev_a_local).unwrap();
        let conn = abrir_com_device(&b_str, &dev_a_local).unwrap();

        let err_lote_comp = ler_lote_cofre_para_peer(
            &conn,
            &cen.workspace_id,
            &cen.dev_companion.verifying_key().to_bytes(),
            "dev-comp",
            0,
            &cen.anel,
            &cen.estado,
            "dev-a",
            DONO_ID,
            &cen.dev_a,
        )
        .unwrap_err();
        assert!(matches!(err_lote_comp, ErroRede::NaoAutorizado(_)));

        let err_lote_lib = ler_lote_cofre_para_peer(
            &conn,
            &cen.workspace_id,
            &cen.dev_librarian.verifying_key().to_bytes(),
            "dev-lib",
            0,
            &cen.anel,
            &cen.estado,
            "dev-a",
            DONO_ID,
            &cen.dev_a,
        )
        .unwrap_err();
        assert!(matches!(err_lote_lib, ErroRede::NaoAutorizado(_)));

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corte_pos_revogacao_por_chave_versao_e_teto_aposentado() {
        let cen = montar_cenario_cofre();
        let agora = agora_ms();

        // Anel contendo apenas v1 (pré-revogação) para simular selagem antes do corte.
        let mut anel_v1 = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        anel_v1
            .k_cofre_sync
            .entry(cen.workspace_id.clone())
            .or_default()
            .insert(1, [0xA1; 32]);

        // 1. Op de `dev_revogado` selada em v1 (<= versao_corte=1), retransmitida por `dev_b` ativo,
        //    é ACEITA mesmo com HLC posterior ao evento de revogação (ZERO HLC como corte de segurança!).
        let op_pre = op_cofre_exemplo(1, "dev-rev", agora);
        let (ver_pre, selada_pre) =
            selar_op_cofre(&cen.workspace_id, &op_pre, &anel_v1, &cen.dev_revogado).unwrap();
        assert_eq!(ver_pre, 1);
        let aberta_pre = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            &selada_pre,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap();
        assert_eq!(aberta_pre.op_id, op_pre.op_id);

        // 2. Op de `dev_revogado` selada em v2 (> versao_corte=1) é REJEITADA com `DispositivoRevogado`,
        //    mesmo com HLC antigo no passado!
        let op_pos = op_cofre_exemplo(2, "dev-rev", agora.saturating_sub(60_000));
        let (ver_pos, selada_pos) =
            selar_op_cofre(&cen.workspace_id, &op_pos, &cen.anel, &cen.dev_revogado).unwrap();
        assert_eq!(ver_pos, 2);
        let err_pos = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            &selada_pos,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err_pos, ErroRede::DispositivoRevogado(_)));

        // 3. Dispositivo aposentado (`ultimo_seq_por_escopo = 5`, `versao_corte = 2`):
        //    seq=5 aceita, seq=6 rejeitada!
        let op_apo_ok = op_cofre_exemplo(5, "dev-apo", agora);
        let (_, selada_apo_ok) =
            selar_op_cofre(&cen.workspace_id, &op_apo_ok, &cen.anel, &cen.dev_aposentado).unwrap();
        assert!(
            abrir_e_validar_op_cofre(
                &cen.workspace_id,
                &cen.dev_b.verifying_key().to_bytes(),
                &selada_apo_ok,
                &cen.anel,
                &cen.estado,
                DONO_ID,
                agora as i64,
            )
            .is_ok()
        );

        let op_apo_excede = op_cofre_exemplo(6, "dev-apo", agora);
        let (_, selada_apo_excede) =
            selar_op_cofre(&cen.workspace_id, &op_apo_excede, &cen.anel, &cen.dev_aposentado)
                .unwrap();
        let err_apo = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            &selada_apo_excede,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err_apo, ErroRede::NaoAutorizado(_)));

        // 4. Deriva futura de HLC (> +5 min) é rejeitada.
        let op_fut = op_cofre_exemplo(7, "dev-a", agora + TETO_DERIVA_FUTURA_MS + 10_000);
        let (_, selada_fut) =
            selar_op_cofre(&cen.workspace_id, &op_fut, &cen.anel, &cen.dev_a).unwrap();
        let err_fut = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_a.verifying_key().to_bytes(),
            &selada_fut,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(err_fut, ErroRede::Invalido(_)));
    }

    #[test]
    fn relay_autentico_multi_hop_a_para_b_para_c_com_rotacao_de_chave() {
        let cen = montar_cenario_cofre();
        let agora = agora_ms() as i64;

        let dir_a = criar_pasta_workspace_com_id("relay-a", &cen.workspace_id);
        let dir_b = criar_pasta_workspace_com_id("relay-b", &cen.workspace_id);
        let dir_c = criar_pasta_workspace_com_id("relay-c", &cen.workspace_id);
        let ba = dir_a.to_string_lossy().to_string();
        let bb = dir_b.to_string_lossy().to_string();
        let bc = dir_c.to_string_lossy().to_string();

        let dev_a_loc = DeviceLocal::para_teste("dev-a", "linux");
        let dev_b_loc = DeviceLocal::para_teste("dev-b", "windows");
        let dev_c_loc = DeviceLocal::para_teste("dev-c", "linux");

        // Em A: cria 2 segredos, atualiza o 1º e apaga o 2º.
        let id1 = criar_com_device(
            &ba,
            "Chave AWS",
            "prod",
            "aws_secret",
            "segredo-v1",
            Some("#DOC1"),
            &dev_a_loc,
        )
        .unwrap();
        let id2 = criar_com_device(
            &ba,
            "Token Temporário",
            "",
            "tmp_tok",
            "apagar-depois",
            None,
            &dev_a_loc,
        )
        .unwrap();
        atualizar_com_device(
            &ba,
            id1,
            &serde_json::json!({ "valor": "segredo-v2-final" }),
            &dev_a_loc,
        )
        .unwrap();
        apagar_com_device(&ba, id2, &dev_a_loc).unwrap();

        // Anel de A usa v1 inicialmente; B e C têm v1 e v2 (v2 vigente em B).
        let mut anel_a = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        anel_a
            .k_cofre_sync
            .entry(cen.workspace_id.clone())
            .or_default()
            .insert(1, [0xA1; 32]);

        let conn_a = abrir_com_device(&ba, &dev_a_loc).unwrap();
        let conn_b = abrir_com_device(&bb, &dev_b_loc).unwrap();
        let conn_c = abrir_com_device(&bc, &dev_c_loc).unwrap();

        // Hop 1: A -> B sob K_cofre_sync v1.
        let lote_ab = ler_lote_cofre_para_peer(
            &conn_a,
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            "dev-b",
            0,
            &anel_a,
            &cen.estado,
            "dev-a",
            DONO_ID,
            &cen.dev_a,
        )
        .unwrap()
        .expect("lote A->B deve existir");
        assert_eq!(lote_ab.chave_versao, 1);
        assert_eq!(lote_ab.ops.len(), 4);

        let res_b = aplicar_lote_cofre_remoto(
            &conn_b,
            &cen.workspace_id,
            &cen.dev_a.verifying_key().to_bytes(),
            "dev-a",
            &dev_b_loc,
            &lote_ab,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora,
        )
        .unwrap();
        assert_eq!(res_b.aplicadas, 4);
        assert_eq!(ler_watermark_cofre(&conn_b, "dev-a").unwrap().ultimo_seq_recebido, 4);

        // Confirma estado em B: 1 segredo vivo com valor atualizado, 2º apagado.
        let lista_b = listar(&bb, None, None).unwrap();
        assert_eq!(lista_b.len(), 1);
        assert_eq!(lista_b[0].nome, "Chave AWS");
        assert_eq!(valor(&bb, lista_b[0].id).unwrap(), "segredo-v2-final");

        // Em B também cria um segredo local para garantir seq diferente de A no relay!
        let _id_b = criar_com_device(
            &bb,
            "Segredo Local B",
            "",
            "b_key",
            "valor-de-b",
            None,
            &dev_b_loc,
        )
        .unwrap();

        // Hop 2: B -> C sob K_cofre_sync v2 (rotacionada!), retransmitindo as 4 ops de A
        // (com assinatura Ed25519 ORIGINAL de A!) + 1 op local de B!
        let lote_bc = ler_lote_cofre_para_peer(
            &conn_b,
            &cen.workspace_id,
            &cen.dev_c.verifying_key().to_bytes(),
            "dev-c",
            0,
            &cen.anel,
            &cen.estado,
            "dev-b",
            DONO_ID,
            &cen.dev_b,
        )
        .unwrap()
        .expect("lote B->C deve existir");
        assert_eq!(lote_bc.chave_versao, 2);
        assert_eq!(lote_bc.ops.len(), 5);
        // As 4 primeiras ops mantêm `device_pub == dev_a` (relay autêntico, não re-assinadas por B!).
        for op_relay in &lote_bc.ops[..4] {
            assert_eq!(op_relay.device_pub, cen.dev_a.verifying_key().to_bytes());
        }
        assert_eq!(lote_bc.ops[4].device_pub, cen.dev_b.verifying_key().to_bytes());

        let res_c = aplicar_lote_cofre_remoto(
            &conn_c,
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            "dev-b",
            &dev_c_loc,
            &lote_bc,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora,
        )
        .unwrap();
        assert_eq!(res_c.aplicadas, 5);

        // C convergiu 100% para o estado exato de A + B!
        let lista_c = listar(&bc, None, None).unwrap();
        assert_eq!(lista_c.len(), 2);
        let aws_c = lista_c.iter().find(|s| s.nome == "Chave AWS").unwrap();
        let b_c = lista_c.iter().find(|s| s.nome == "Segredo Local B").unwrap();
        assert_eq!(valor(&bc, aws_c.id).unwrap(), "segredo-v2-final");
        assert_eq!(valor(&bc, b_c.id).unwrap(), "valor-de-b");

        // Reaplicar o mesmo lote em C é 100% idempotente.
        let res_c_dup = aplicar_lote_cofre_remoto(
            &conn_c,
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            "dev-b",
            &dev_c_loc,
            &lote_bc,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora,
        )
        .unwrap();
        assert_eq!(res_c_dup.aplicadas, 0);
        assert_eq!(res_c_dup.ignoradas_duplicata, 5);

        // E todas as ops de C guardam `origem = 'remota'` e assinatura preservada!
        let ops_c = ler_ops_cofre_desde(&conn_c, 0, 10).unwrap();
        assert_eq!(ops_c.len(), 5);
        assert!(ops_c.iter().all(|o| o.origem == "remota" && o.assinatura.is_some()));

        drop(conn_a);
        drop(conn_b);
        drop(conn_c);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
        let _ = std::fs::remove_dir_all(&dir_c);
    }

    #[test]
    fn remetente_nao_queima_watermark_em_op_recuperavel_de_relay() {
        let mut cen = montar_cenario_cofre();
        let agora = agora_ms();
        let dir_b = criar_pasta_workspace_com_id("recup-b", &cen.workspace_id);
        let bb = dir_b.to_string_lossy().to_string();
        let dev_b_loc = DeviceLocal::para_teste("dev-b", "linux");

        // Op 1 (seq 1): local válida de B.
        criar_com_device(&bb, "Local B1", "", "kb1", "v1", None, &dev_b_loc).unwrap();

        let conn_b = abrir_com_device(&bb, &dev_b_loc).unwrap();

        // Op 2 (seq 2): op remota válida de A gravada em B (com assinatura real de A).
        let op_a = op_cofre_exemplo(1, "dev-a", agora);
        let (_, sel_a) = selar_op_cofre(&cen.workspace_id, &op_a, &cen.anel, &cen.dev_a).unwrap();
        let op_a_remota = abrir_e_validar_op_cofre(
            &cen.workspace_id,
            &cen.dev_a.verifying_key().to_bytes(),
            &sel_a,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap();
        cofre::aplicar_op_remota_cofre_com_device(&conn_b, &op_a_remota, &dev_b_loc, agora)
            .unwrap();

        // Op 3 (seq 3): local válida de B após a op de A.
        criar_com_device(&bb, "Local B2", "", "kb2", "v2", None, &dev_b_loc).unwrap();

        // Suspende temporariamente `dev_a` no estado de confiança (aguardando ArbitrarRaiz).
        cen.estado
            .dispositivos
            .get_mut(&cen.dev_a.verifying_key().to_bytes())
            .unwrap()
            .status = EstadoDispositivo::Suspenso;

        // 1. Lendo desde seq 0: acumula apenas Op 1 (seq 1), para ANTES da Op 2 suspensa sem avançar seq_fim!
        let lote_parcial = ler_lote_cofre_para_peer(
            &conn_b,
            &cen.workspace_id,
            &cen.dev_c.verifying_key().to_bytes(),
            "dev-c",
            0,
            &cen.anel,
            &cen.estado,
            "dev-b",
            DONO_ID,
            &cen.dev_b,
        )
        .unwrap()
        .expect("deve devolver lote parcial com a op 1 válida anterior");
        assert_eq!(lote_parcial.ops.len(), 1);
        assert_eq!(lote_parcial.seq_fim, 1);
        assert!(!lote_parcial.mais_disponiveis);

        // 2. Lendo desde seq 1 (agora Op 2 suspensa é a 1ª op): retorna Err recuperável sem queimar watermark!
        let err = ler_lote_cofre_para_peer(
            &conn_b,
            &cen.workspace_id,
            &cen.dev_c.verifying_key().to_bytes(),
            "dev-c",
            1,
            &cen.anel,
            &cen.estado,
            "dev-b",
            DONO_ID,
            &cen.dev_b,
        )
        .unwrap_err();
        assert!(matches!(err, ErroRede::NaoAutorizado(_)));

        // 3. Assim que `dev_a` volta a Ativo (após ArbitrarRaiz), Op 2 e Op 3 são enviadas normalmente!
        cen.estado
            .dispositivos
            .get_mut(&cen.dev_a.verifying_key().to_bytes())
            .unwrap()
            .status = EstadoDispositivo::Ativo;
        let lote_apos = ler_lote_cofre_para_peer(
            &conn_b,
            &cen.workspace_id,
            &cen.dev_c.verifying_key().to_bytes(),
            "dev-c",
            1,
            &cen.anel,
            &cen.estado,
            "dev-b",
            DONO_ID,
            &cen.dev_b,
        )
        .unwrap()
        .expect("após reativação de dev_a, ops 2 e 3 devem sair normalmente");
        assert_eq!(lote_apos.ops.len(), 2);
        assert_eq!(lote_apos.seq_fim, 3);

        drop(conn_b);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn receptor_descarta_op_terceiro_revogado_ou_hlc_futuro_sem_envenenar_lote_mas_aborta_adulterada()
    {
        let cen = montar_cenario_cofre();
        let agora = agora_ms();
        let dir_c = criar_pasta_workspace_com_id("relay-filtro-c", &cen.workspace_id);
        let bc = dir_c.to_string_lossy().to_string();
        let dev_c_loc = DeviceLocal::para_teste("dev-c", "linux");
        let conn_c = abrir_com_device(&bc, &dev_c_loc).unwrap();

        // Op 1 válida de A.
        let op_ok1 = op_cofre_exemplo(1, "dev-a", agora);
        let (_, sel_ok1) = selar_op_cofre(&cen.workspace_id, &op_ok1, &cen.anel, &cen.dev_a).unwrap();

        // Op 2 de terceiro revogado (dev_revogado) cifrada sob v2 (> versao_corte = 1) -> descartada no relay!
        let op_rev = op_cofre_exemplo(2, "dev-rev", agora);
        let (_, sel_rev) =
            selar_op_cofre(&cen.workspace_id, &op_rev, &cen.anel, &cen.dev_revogado).unwrap();

        // Op 3 de terceiro ativo (dev_a) com HLC +10 min no futuro -> descartada no relay!
        let op_fut = op_cofre_exemplo(3, "dev-a", agora + TETO_DERIVA_FUTURA_MS + 300_000);
        let (_, sel_fut) = selar_op_cofre(&cen.workspace_id, &op_fut, &cen.anel, &cen.dev_a).unwrap();

        // Op 4 válida de B (o próprio remetente Par ativo).
        let op_ok2 = op_cofre_exemplo(4, "dev-b", agora);
        let (_, sel_ok2) = selar_op_cofre(&cen.workspace_id, &op_ok2, &cen.anel, &cen.dev_b).unwrap();

        let lote_misto = LoteCofre {
            workspace_id: cen.workspace_id.clone(),
            chave_versao: 2,
            seq_inicio: 1,
            seq_fim: 4,
            mais_disponiveis: false,
            ops: vec![sel_ok1.clone(), sel_rev, sel_fut, sel_ok2],
        };

        let res = aplicar_lote_cofre_remoto(
            &conn_c,
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            "dev-b",
            &dev_c_loc,
            &lote_misto,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap();
        assert_eq!(res.aplicadas, 2);
        assert_eq!(res.descartadas_relay, 2);
        assert_eq!(res.ate_seq, 4);
        assert_eq!(listar(&bc, None, None).unwrap().len(), 2);

        // Já uma op de terceiro com assinatura Ed25519 adulterada DEVE continuar abortando o lote inteiro!
        let mut sel_sig_ruim = sel_ok1;
        sel_sig_ruim.seq = 5;
        sel_sig_ruim.assinatura_ed25519[0] ^= 0xFF;
        let lote_adulterado = LoteCofre {
            workspace_id: cen.workspace_id.clone(),
            chave_versao: 2,
            seq_inicio: 5,
            seq_fim: 5,
            mais_disponiveis: false,
            ops: vec![sel_sig_ruim],
        };
        let err = aplicar_lote_cofre_remoto(
            &conn_c,
            &cen.workspace_id,
            &cen.dev_b.verifying_key().to_bytes(),
            "dev-b",
            &dev_c_loc,
            &lote_adulterado,
            &cen.anel,
            &cen.estado,
            DONO_ID,
            agora as i64,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            ErroRede::AssinaturaInvalida(_) | ErroRede::FormatoInvalido(_)
        ));

        drop(conn_c);
        let _ = std::fs::remove_dir_all(&dir_c);
    }
}
