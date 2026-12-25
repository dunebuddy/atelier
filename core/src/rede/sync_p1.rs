//! Motor de sincronização P1 ao vivo/offline de `atelier.db` (v0.5.0, §§5.2–5.5 e 7.1).
//!
//! Todas as funções operam exclusivamente sobre `&Connection` síncrona (aberta via
//! `db::abrir_com_device` dentro de `tokio::task::spawn_blocking`), jamais cruzando `.await`
//! para manter acesso WAL sem lock contention.

use std::collections::BTreeSet;
use std::path::Path;

use ed25519_dalek::SigningKey;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use crate::db::{self, Erro};
use crate::sync::aplicador::{
    OpcoesAplicacao, PREFIXO_NAO_AUTORIZADO, ResultadoAplicacao, aplicar_op_remota_com_opcoes,
};
use crate::sync::arquivos::AcaoDiscoArquivoPendente;
use crate::sync::identidade::{Autor, DeviceLocal};
use crate::sync::log::{ChaveLocal, SyncOp, ler_poda_info, registrar_upsert};

use super::cripto::ChaveSimetrica;
use super::log_dispositivos::EstadoConfianca;
use super::protocolo_p1::{
    MAX_BYTES_LOTE_CIFRADO, MAX_BYTES_OP_UNICA_CIFRADA, MAX_OPS_POR_LOTE, OpCifradaP1, SyncOpsLote,
    OpP1Validada, abrir_e_validar_op_p1_detalhada, particionar_lote_ops, selar_op_p1,
    selar_op_p1_retransmitida,
    validar_limites_lote,
};
use super::tipos::{ErroRede, PapelDispositivo, ResRede};

const PREFIXO_META_RX_SEQ: &str = "wm_rx_seq:";
const PREFIXO_META_PEER_ENCARNACAO: &str = "wm_peer_encarnacao:";
const LOTE_SEMENTE_SYNC: i64 = 200;

/// Snapshot dos watermarks locais de uma bancada em relação a um par específico.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstadoWatermarkWorkspace {
    pub workspace_id: String,
    pub meu_max_seq_local: i64,
    pub meu_ultimo_hlc: String,
    pub ultimo_seq_enviado: i64,
    pub ultimo_hlc_recebido: String,
    pub poda_epoca: i64,
    pub poda_cutoff_hlc: String,
    pub inbox_pendentes: u64,
    pub encarnacao_id: String,
}

/// Resultado consolidado da aplicação de um [`SyncOpsLote`] recebido da rede.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultadoAplicacaoLote {
    pub ate_seq: i64,
    pub seqs_aplicados: Vec<i64>,
    pub ultimo_hlc: String,
    pub aplicadas: u32,
    pub enfileiradas_inbox: u32,
    pub conflitos_salvos: u32,
    pub inbox_pendentes: u64,
    pub conversa_ids_afetados: Vec<i64>,
    /// UUIDs de arquivos em `sync_arquivos` inseridos/atualizados que ainda precisam de download P2.
    pub arquivos_remotos_novos: Vec<String>,
    /// UUIDs de arquivos em `sync_arquivos` removidos via tombstone (para cancelar eventual download).
    pub arquivos_removidos: Vec<String>,
    /// Quantidade de conflitos de arquivo preservados em `.atelier-versoes/` ao aplicar este lote.
    pub arquivos_conflito_salvos: u32,
    /// Quantidade de ações de reconciliação em disco aplicadas pós-commit (rename, move, dedup, remoção).
    pub acoes_disco_aplicadas: usize,
    /// Caminhos de backup preservados em `.atelier-versoes/` durante a reconciliação pós-commit:
    /// `(arquivo_uuid, caminho_relativo_original, caminho_backup_relativo)` (M9).
    pub backups_conflito_salvos: Vec<(String, String, String)>,
}

/// Converte um caminho absoluto dentro de `pasta_bancada` para caminho relativo POSIX (M9).
pub(crate) fn caminho_relativo_no_workspace(pasta_workspace: &Path, alvo: &Path) -> Option<String> {
    let base_canon = std::fs::canonicalize(pasta_workspace).ok();
    let rel = alvo
        .strip_prefix(pasta_workspace)
        .ok()
        .or_else(|| {
            base_canon
                .as_deref()
                .and_then(|b| alvo.strip_prefix(b).ok())
        })?;
    let partes: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if partes.is_empty() {
        None
    } else {
        Some(partes.join("/"))
    }
}

fn parse_json(texto: &str, padrao: Value) -> Value {
    serde_json::from_str(texto).unwrap_or(padrao)
}

fn ler_workspace_id(conn: &Connection) -> ResRede<String> {
    let bid: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    bid.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroRede::Invalido("bancada_id ausente em sync_meta".into()))
}

/// Lê o maior `seq` do emissor `peer_device_id` já recebido/confirmado localmente nesta bancada
/// (persistido em `sync_meta` sem alterar o schema SQL).
pub fn ler_ultimo_seq_recebido(conn: &Connection, peer_device_id: &str) -> ResRede<i64> {
    let chave = format!("{PREFIXO_META_RX_SEQ}{peer_device_id}");
    let val: Option<String> = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = ?1", [&chave], |r| r.get(0))
        .optional()?;
    Ok(val
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(0))
}

/// Avança monotonicamente o maior `seq` recebido de `peer_device_id` em `sync_meta`.
pub fn registrar_ultimo_seq_recebido(
    conn: &Connection,
    peer_device_id: &str,
    ate_seq: i64,
) -> ResRede<()> {
    if ate_seq <= 0 {
        return Ok(());
    }
    let atual = ler_ultimo_seq_recebido(conn, peer_device_id)?;
    let novo = atual.max(ate_seq);
    if novo > atual {
        let chave = format!("{PREFIXO_META_RX_SEQ}{peer_device_id}");
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES (?1, ?2)
             ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
            params![chave, novo.to_string()],
        )?;
    }
    Ok(())
}

/// Retorna o maior `seq` em `sync_ops` elegível para envio ao par `peer_device_id`
/// (`device_id != peer_device_id`), ou `0` se não houver operações elegíveis.
pub fn max_seq_para_peer(conn: &Connection, peer_device_id: &str) -> ResRede<i64> {
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM sync_ops WHERE device_id != ?1",
        [peer_device_id],
        |r| r.get(0),
    )?;
    Ok(seq.max(0))
}

/// Lê o `encarnacao_id` persistido em `sync_meta` desta bancada (vazio se ausente).
pub fn ler_encarnacao_id(conn: &Connection) -> ResRede<String> {
    let val: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'encarnacao_id'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(val.map(|s| s.trim().to_string()).unwrap_or_default())
}

/// M6: Verifica se `encarnacao_remota` do par `peer_device_id` divergiu do valor gravado em
/// `sync_meta` (`wm_peer_encarnacao:<peer_device_id>`).
///
/// Quando o banco remoto foi recriado com um novo `encarnacao_id` (não vazio e diferente do
/// anterior), zera `sync_watermarks.ultimo_seq_enviado`, `ultimo_hlc_recebido` e `wm_rx_seq:<peer>`
/// para que todas as ops desde `seq 1` sejam reenviadas e recebidas sem pular `seq <= N`.
/// Retorna `true` se houve reset de watermarks por mudança de encarnação.
pub fn verificar_e_atualizar_encarnacao_peer(
    conn: &Connection,
    peer_device_id: &str,
    encarnacao_remota: &str,
) -> ResRede<bool> {
    let nova = encarnacao_remota.trim();
    if nova.is_empty() || peer_device_id.trim().is_empty() {
        return Ok(false);
    }

    let chave_enc = format!("{PREFIXO_META_PEER_ENCARNACAO}{peer_device_id}");
    let anterior: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = ?1",
            [&chave_enc],
            |r| r.get(0),
        )
        .optional()?
        .map(|s: String| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if anterior.as_deref() == Some(nova) {
        return Ok(false);
    }

    let mudou_de_existente = anterior.is_some();
    if mudou_de_existente {
        let agora_iso = db::agora();
        conn.execute(
            "UPDATE sync_watermarks
             SET ultimo_seq_enviado = 0, ultimo_hlc_recebido = '', atualizado_em = ?2
             WHERE peer_device_id = ?1",
            params![peer_device_id, agora_iso],
        )?;
        let chave_rx = format!("{PREFIXO_META_RX_SEQ}{peer_device_id}");
        conn.execute("DELETE FROM sync_meta WHERE chave = ?1", [&chave_rx])?;
    }

    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES (?1, ?2)
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        params![chave_enc, nova],
    )?;

    Ok(mudou_de_existente)
}

/// Lê o estado atual de watermarks, poda e caixa de entrada causal de uma bancada para `peer_device_id`.
pub fn ler_estado_watermark(
    conn: &Connection,
    peer_device_id: &str,
) -> ResRede<EstadoWatermarkWorkspace> {
    let workspace_id = ler_workspace_id(conn)?;
    let encarnacao_id = ler_encarnacao_id(conn)?;

    let meu_max_seq_local: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM sync_ops",
        [],
        |r| r.get(0),
    )?;

    let meu_ultimo_hlc: String = conn
        .query_row(
            "SELECT hlc FROM sync_ops ORDER BY hlc DESC, seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default();

    let (ultimo_seq_enviado, ultimo_hlc_recebido): (i64, String) = conn
        .query_row(
            "SELECT ultimo_seq_enviado, ultimo_hlc_recebido FROM sync_watermarks WHERE peer_device_id = ?1",
            [peer_device_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((0, String::new()));

    let (poda_epoca, poda_cutoff_hlc) = ler_poda_info(conn)
        .map_err(|e| ErroRede::Invalido(format!("falha ao ler poda_info: {e}")))?;

    let inbox_pendentes: i64 =
        conn.query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))?;

    Ok(EstadoWatermarkWorkspace {
        workspace_id,
        meu_max_seq_local: meu_max_seq_local.max(0),
        meu_ultimo_hlc,
        ultimo_seq_enviado: ultimo_seq_enviado.max(0),
        ultimo_hlc_recebido,
        poda_epoca,
        poda_cutoff_hlc,
        inbox_pendentes: inbox_pendentes.max(0) as u64,
        encarnacao_id,
    })
}

fn ler_ops_para_peer_janela(
    conn: &Connection,
    peer_device_id: &str,
    desde_seq: i64,
    limite: usize,
) -> ResRede<Vec<SyncOp>> {
    let mut st = conn.prepare(
        "SELECT seq, op_id, device_id, hlc, tabela, entidade_uuid, objeto_tag, tipo_op,
                contexto_causal, payload, autor_json, assinatura, origem, criado_em
         FROM sync_ops
         WHERE seq > ?1 AND device_id != ?2
         ORDER BY seq ASC
         LIMIT ?3",
    )?;
    let linhas = st
        .query_map(params![desde_seq, peer_device_id, limite as i64], |r| {
            let ctx_str: String = r.get(8)?;
            let pay_str: String = r.get(9)?;
            let autor_str: String = r.get(10)?;
            let autor: Autor = serde_json::from_str(&autor_str).unwrap_or(Autor {
                tipo: "humano".into(),
                id: String::new(),
                handle: "@desconhecido".into(),
                tag: "2222".into(),
            });
            Ok(SyncOp {
                seq: r.get(0)?,
                op_id: r.get(1)?,
                device_id: r.get(2)?,
                hlc: r.get(3)?,
                tabela: r.get(4)?,
                entidade_uuid: r.get(5)?,
                objeto_tag: r.get(6)?,
                tipo_op: r.get(7)?,
                contexto_causal: parse_json(&ctx_str, json!({})),
                payload: parse_json(&pay_str, json!({})),
                autor,
                assinatura: r.get(11)?,
                origem: r.get(12)?,
                criado_em: r.get(13)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(linhas)
}

/// Lê e sela o próximo [`SyncOpsLote`] de operações pendentes (`seq > desde_seq` e
/// `device_id != peer_device_id`) respeitando [`MAX_OPS_POR_LOTE`] (64) e
/// [`MAX_BYTES_LOTE_CIFRADO`] (1,5 MiB).
///
/// - Operações locais (`op.device_id == local_device_id`) são assinadas com `local_signing` via
///   [`selar_op_p1`] (persistindo `sync_ops.assinatura` se ainda estiver `NULL`);
/// - Operações retransmitidas de outros nós usam a assinatura Ed25519 original preservada em
///   `sync_ops.assinatura` + `resolver_relay(&op.device_id)` (que devolve `(autor_pub, versao_relay, k_relay)`)
///   via [`selar_op_p1_retransmitida`]. Para autores `Revogado`/`Aposentado`, `resolver_relay`
///   fornece a chave histórica `versao_corte` do anel para selar o envelope sem depender de HLC.
///   Se o autor original não for elegível ou a chave/assinatura estiver indisponível, a operação
///   é pulada com segurança sem interromper o lote.
#[allow(clippy::too_many_arguments)]
pub fn ler_lote_para_peer<F>(
    conn: &Connection,
    workspace_id: &str,
    peer_device_id: &str,
    desde_seq: i64,
    k_workspace: &ChaveSimetrica,
    chave_versao: u32,
    local_device_id: &str,
    dono_id: &str,
    local_signing: &SigningKey,
    resolver_relay: F,
) -> ResRede<Option<SyncOpsLote>>
where
    F: Fn(&str) -> Option<([u8; 32], u32, ChaveSimetrica)>,
{
    let mut cursor = desde_seq.max(0);
    let mut cifradas: Vec<OpCifradaP1> = Vec::new();
    let mut bytes_acumulados: usize = 0;
    let mut mais_disponiveis = false;
    let mut ultimo_seq_varrido = cursor;
    let mut ops_puladas: usize = 0;

    'externo: loop {
        let janela = ler_ops_para_peer_janela(conn, peer_device_id, cursor, MAX_OPS_POR_LOTE + 1)?;
        if janela.is_empty() {
            break;
        }
        let ha_mais_apos_janela = janela.len() > MAX_OPS_POR_LOTE;
        let limite_iter = janela.len().min(MAX_OPS_POR_LOTE);

        for (idx, mut op) in janela.into_iter().take(limite_iter).enumerate() {
            let selada_opt = if op.device_id == local_device_id {
                // Operações locais gravadas pela Fatia 1 usam `autor.id = device_id`;
                // ao selar para a rede P1, vinculamos a autoria humana ao `dono_id` da rede.
                let mut autor_normalizado = false;
                if op.autor.tipo.trim().eq_ignore_ascii_case("humano")
                    && op.autor.id == local_device_id
                    && !dono_id.trim().is_empty()
                {
                    op.autor.id = dono_id.to_string();
                    autor_normalizado = true;
                }
                match selar_op_p1(workspace_id, &op, k_workspace, chave_versao, local_signing) {
                    Ok(selada) => {
                        if op.assinatura.is_none() || autor_normalizado {
                            if let Ok(autor_str) = serde_json::to_string(&op.autor) {
                                let _ = conn.execute(
                                    "UPDATE sync_ops SET autor_json = ?1, assinatura = ?2 WHERE seq = ?3",
                                    params![autor_str, &selada.assinatura_ed25519, op.seq],
                                );
                            }
                        }
                        Some(selada)
                    }
                    Err(e) => {
                        // M2: Op local acima de LIMITE_DESCOMPRESSAO_OP ou inválida nunca trava o seq!
                        ops_puladas = ops_puladas.saturating_add(1);
                        eprintln!(
                            "[atelier-sync] aviso: pulando SyncOp local '{}' (seq={}) na bancada '{}': {e}",
                            op.op_id, op.seq, workspace_id
                        );
                        None
                    }
                }
            } else {
                match (
                    op.assinatura.as_ref().filter(|s| s.len() == 64),
                    resolver_relay(&op.device_id),
                ) {
                    (Some(sig), Some((autor_pub, versao_relay, k_relay))) => {
                        match selar_op_p1_retransmitida(
                            workspace_id,
                            &op,
                            op.seq,
                            autor_pub,
                            sig.clone(),
                            &k_relay,
                            versao_relay,
                        ) {
                            Ok(s) => Some(s),
                            Err(e) => {
                                ops_puladas = ops_puladas.saturating_add(1);
                                eprintln!(
                                    "[atelier-sync] aviso: pulando SyncOp retransmitida '{}' (seq={}) na bancada '{}': {e}",
                                    op.op_id, op.seq, workspace_id
                                );
                                None
                            }
                        }
                    }
                    _ => None,
                }
            };

            let Some(selada) = selada_opt else {
                cursor = op.seq;
                ultimo_seq_varrido = op.seq;
                continue;
            };

            let tam = selada.envelope_cifrado.len();
            if tam > MAX_BYTES_OP_UNICA_CIFRADA {
                // M2: Op cifrada acima do limite de op única é pulada com segurança, avançando `seq_fim`.
                ops_puladas = ops_puladas.saturating_add(1);
                eprintln!(
                    "[atelier-sync] aviso: pulando SyncOp '{}' (seq={}) na bancada '{}': {} bytes cifrados excede limite de op única ({} bytes)",
                    op.op_id, op.seq, workspace_id, tam, MAX_BYTES_OP_UNICA_CIFRADA
                );
                cursor = op.seq;
                ultimo_seq_varrido = op.seq;
                continue;
            }

            if tam > MAX_BYTES_LOTE_CIFRADO {
                if cifradas.is_empty() {
                    // M2: Op grande (entre 1,5 MiB e MAX_BYTES_OP_UNICA_CIFRADA) segue sozinha em lote de 1 item.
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

    if ops_puladas > 0 {
        eprintln!(
            "[atelier-sync] aviso: {ops_puladas} op(s) pulada(s) ao montar lote P1 da bancada '{workspace_id}' até seq={ultimo_seq_varrido}"
        );
    }

    let seq_inicio = (desde_seq.max(0) + 1).max(1);
    if cifradas.is_empty() {
        // M1/M2: Se todas as ops após `desde_seq` precisaram ser puladas (ex.: autor suspenso,
        // revogado pós-revogação ou op acima do limite), devolve um lote vazio avançando `seq_fim`
        // até `ultimo_seq_varrido` para que `FronteiraP1` e `ultimo_seq_enviado` nunca travem!
        if ultimo_seq_varrido > desde_seq.max(0) {
            return Ok(Some(SyncOpsLote {
                workspace_id: workspace_id.to_string(),
                chave_versao,
                seq_inicio,
                seq_fim: ultimo_seq_varrido,
                mais_disponiveis: false,
                ops: Vec::new(),
            }));
        }
        return Ok(None);
    }

    // Garantia adicional de conformidade com `particionar_lote_ops`.
    let (lote_ops, particionou_mais) = particionar_lote_ops(cifradas);
    if lote_ops.is_empty() {
        return Ok(None);
    }
    let mais_final = mais_disponiveis || particionou_mais;
    let seq_fim = if particionou_mais {
        lote_ops.last().map(|o| o.seq).unwrap_or(seq_inicio)
    } else {
        ultimo_seq_varrido
            .max(lote_ops.last().map(|o| o.seq).unwrap_or(seq_inicio))
    };

    Ok(Some(SyncOpsLote {
        workspace_id: workspace_id.to_string(),
        chave_versao,
        seq_inicio,
        seq_fim,
        mais_disponiveis: mais_final,
        ops: lote_ops,
    }))
}

/// Valida, decifra e aplica um [`SyncOpsLote`] recebido da rede sobre `conn`.
///
/// - Valida `validar_limites_lote(lote)` **antes** de decifrar qualquer envelope;
/// - Valida e decifra todas as ops do lote em memória **antes** de gravar qualquer mudança no SQLite,
///   rejeitando o lote inteiro em caso de assinatura inválida, HLC futuro, autor falso ou dispositivo
///   revogado/suspenso;
/// - Aplica cada op via [`crate::sync::aplicador::aplicar_op_remota`] (que grava `sync_ops` com
///   `origem = 'remoto'` e `assinatura`, trata `sync_inbox`, `props_hlc` e conflitos em `versoes`);
/// - Atualiza `sync_watermarks` (`ultimo_hlc_recebido`, `atualizado_em`) e `wm_rx_seq:<peer>` em
///   `sync_meta`.
#[allow(clippy::too_many_arguments)]
pub fn aplicar_lote_remoto<'a, F>(
    conn: &Connection,
    workspace_dir: Option<&Path>,
    workspace_id: &str,
    peer_device_id: &str,
    local_device: &DeviceLocal,
    lote: &SyncOpsLote,
    obter_chave_versao: F,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
) -> ResRede<ResultadoAplicacaoLote>
where
    F: Fn(u32) -> Option<&'a ChaveSimetrica>,
{
    aplicar_lote_remoto_com_supressao(
        conn,
        workspace_dir,
        workspace_id,
        peer_device_id,
        local_device,
        lote,
        obter_chave_versao,
        estado_confianca,
        dono_id_esperado,
        agora_ms,
        None,
    )
}

/// Variante de [`aplicar_lote_remoto`] que registra previamente no [`super::watcher::MapaSupressaoEco`]
/// quaisquer caminhos de `sync_arquivos` que possam ser removidos, renomeados ou movidos no disco
/// durante a reconciliação remota, evitando ecos duplicados no watcher.
#[allow(clippy::too_many_arguments)]
pub fn aplicar_lote_remoto_com_supressao<'a, F>(
    conn: &Connection,
    workspace_dir: Option<&Path>,
    workspace_id: &str,
    peer_device_id: &str,
    local_device: &DeviceLocal,
    lote: &SyncOpsLote,
    obter_chave_versao: F,
    estado_confianca: &EstadoConfianca,
    dono_id_esperado: &str,
    agora_ms: i64,
    supressao_eco: Option<&super::watcher::MapaSupressaoEco>,
) -> ResRede<ResultadoAplicacaoLote>
where
    F: Fn(u32) -> Option<&'a ChaveSimetrica>,
{
    // 1. Limites anti-DoS antes de decifrar qualquer envelope.
    validar_limites_lote(lote)?;
    if lote.workspace_id != workspace_id {
        return Err(ErroRede::FormatoInvalido(format!(
            "lote P1 para bancada '{}' recebido na bancada '{}'",
            lote.workspace_id, workspace_id
        )));
    }
    let agora_ms_u64 = u64::try_from(agora_ms)
        .map_err(|_| ErroRede::Invalido(format!("agora_ms inválido (negativo): {agora_ms}")))?;

    // 2. Validação criptográfica e semântica de TODAS as ops antes de tocar no SQLite.
    //    - Fraude criptográfica / assinatura inválida / par revogado ou suspenso aborta o lote inteiro (`Err`).
    //    - A2: Op isolada com assinatura Ed25519 válida de dispositivo `Ativo` proibida apenas por
    //      política de papel (`Companion`/`Librarian`) é descartada sem travar as demais ops nem o `SyncAck`.
    let mut ops_validadas: Vec<(i64, SyncOp, bool)> = Vec::with_capacity(lote.ops.len());
    let mut max_seq_descartada_papel: i64 = 0;
    for op_cifrada in &lote.ops {
        match abrir_e_validar_op_p1_detalhada(
            workspace_id,
            op_cifrada,
            &obter_chave_versao,
            estado_confianca,
            dono_id_esperado,
            agora_ms,
        )? {
            OpP1Validada::Permitida { op, papel } => {
                ops_validadas.push((
                    op_cifrada.seq,
                    op,
                    papel == PapelDispositivo::Companion,
                ));
            }
            OpP1Validada::ProibidaPorPapel {
                op_id,
                seq,
                papel,
                motivo,
                dispositivo_ativo,
            } => {
                if !dispositivo_ativo {
                    return Err(ErroRede::NaoAutorizado(motivo));
                }
                if seq > max_seq_descartada_papel {
                    max_seq_descartada_papel = seq;
                }
                eprintln!(
                    "[atelier-sync] aviso: descartando SyncOp isolada '{op_id}' (seq={seq}) proibida pela política do papel '{}' na bancada '{workspace_id}': {motivo}",
                    papel.as_str()
                );
            }
        }
    }

    // 3. M7 / M3: Abre UMA ÚNICA transação `BEGIN IMMEDIATE ... COMMIT` envolvendo todas as ops
    //    do lote + `sync_watermarks` + `wm_rx_seq`, **sem** nenhum I/O de disco de `sync_arquivos`
    //    (`SHA-256`, `rename`, `remove_file`, `.atelier-versoes/`) sob o lock de escrita SQLite!
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;

    let conflitos_antes = contar_conflitos_texto_workspace(&tx)?;
    let mut aplicadas: u32 = 0;
    let mut enfileiradas_inbox: u32 = 0;
    let mut conflitos_diretos: u32 = 0;
    let mut arquivos_conflito_salvos: u32 = 0;
    let mut seqs_aplicados: Vec<i64> = Vec::with_capacity(ops_validadas.len());
    let mut conversa_ids_afetados = BTreeSet::<i64>::new();
    let mut arquivos_remotos_novos = BTreeSet::<String>::new();
    let mut arquivos_removidos = BTreeSet::<String>::new();
    let mut acoes_disco_pendentes: Vec<AcaoDiscoArquivoPendente> = Vec::new();
    let mut ate_seq: i64 = lote.seq_fim.max(max_seq_descartada_papel).max(0);
    let mut ultimo_hlc = String::new();

    for (seq_remoto, op, eh_companion) in &ops_validadas {
        if *seq_remoto > ate_seq {
            ate_seq = *seq_remoto;
        }
        let opcoes = OpcoesAplicacao {
            restringir_arquivos_somente_itens: *eh_companion,
            adiar_efeitos_disco_arquivos: true,
        };
        let res_ap = match aplicar_op_remota_com_opcoes(
            &tx,
            op,
            local_device,
            agora_ms_u64,
            workspace_dir,
            &opcoes,
            Some(&mut acoes_disco_pendentes),
        ) {
            Ok(r) => r,
            Err(Erro::Invalido(msg)) if msg.starts_with(PREFIXO_NAO_AUTORIZADO) => {
                // A2: Op isolada proibida pela política de papel no aplicador (o SavepointGuard
                // interno já reverteu a op sem gravar em `sync_ops`/`sync_tombstones`); descarta
                // apenas esta op para manter o restante do lote e não travar o stream P1.
                eprintln!(
                    "[atelier-sync] aviso: descartando SyncOp isolada '{}' (seq={}) rejeitada por política de papel no aplicador na bancada '{workspace_id}': {msg}",
                    op.op_id, seq_remoto
                );
                continue;
            }
            Err(outro) => {
                return Err(ErroRede::Invalido(format!(
                    "falha aplicando SyncOp '{}': {outro}",
                    op.op_id
                )));
            }
        };
        if op.hlc.as_str() > ultimo_hlc.as_str() {
            ultimo_hlc = op.hlc.clone();
        }
        match res_ap {
            ResultadoAplicacao::Aplicada {
                conflito_salvo,
                ramo_conflito_uuid,
                ..
            } => {
                aplicadas = aplicadas.saturating_add(1);
                if conflito_salvo {
                    conflitos_diretos = conflitos_diretos.saturating_add(1);
                    if op.tabela == "sync_arquivos" {
                        arquivos_conflito_salvos = arquivos_conflito_salvos.saturating_add(1);
                    }
                }
                if op.tabela == "sync_arquivos" {
                    if op.tipo_op == "tombstone" {
                        arquivos_remotos_novos.remove(&op.entidade_uuid);
                        arquivos_removidos.insert(op.entidade_uuid.clone());
                    } else if op.tipo_op == "upsert" {
                        arquivos_removidos.remove(&op.entidade_uuid);
                        arquivos_remotos_novos.insert(op.entidade_uuid.clone());
                    }
                }
                coletar_conversas_afetadas_por_op(
                    &tx,
                    op,
                    ramo_conflito_uuid.as_deref(),
                    &mut conversa_ids_afetados,
                );
            }
            ResultadoAplicacao::EnfileiradaInbox { .. } => {
                enfileiradas_inbox = enfileiradas_inbox.saturating_add(1);
            }
            ResultadoAplicacao::IgnoradaDuplicata
            | ResultadoAplicacao::IgnoradaAntigaOuTombstone => {}
        }
        seqs_aplicados.push(*seq_remoto);
    }

    let conflitos_depois = contar_conflitos_texto_workspace(&tx)?;
    let conflitos_delta = conflitos_depois.saturating_sub(conflitos_antes) as u32;
    let mut conflitos_salvos = conflitos_diretos.max(conflitos_delta);

    // 4. Atualiza `sync_watermarks` (`ultimo_hlc_recebido`, `atualizado_em`) e `wm_rx_seq:<peer>`.
    let agora_iso = db::agora();
    tx.execute(
        "INSERT INTO sync_watermarks (peer_device_id, ultimo_seq_enviado, ultimo_hlc_recebido, atualizado_em)
         VALUES (?1, 0, ?2, ?3)
         ON CONFLICT(peer_device_id) DO UPDATE SET
             ultimo_hlc_recebido = CASE
                 WHEN excluded.ultimo_hlc_recebido > sync_watermarks.ultimo_hlc_recebido
                 THEN excluded.ultimo_hlc_recebido
                 ELSE sync_watermarks.ultimo_hlc_recebido
             END,
             atualizado_em = excluded.atualizado_em",
        params![peer_device_id, ultimo_hlc, agora_iso],
    )?;
    registrar_ultimo_seq_recebido(&tx, peer_device_id, ate_seq)?;

    let inbox_pendentes: i64 =
        tx.query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))?;

    tx.commit()?;

    // 5. M3: Somente APÓS o `COMMIT` (sem segurar `BEGIN IMMEDIATE`), executa os efeitos de disco
    //    de `sync_arquivos` (`SHA-256`, `rename`, `remove_file`, `.atelier-versoes/`), registrando
    //    previamente `MapaSupressaoEco` com precisão (apenas `registrar_remocao` em `caminho_anterior`
    //    de rename ou no caminho de tombstone — nunca no caminho novo de um upsert comum).
    let mut backups_conflito_salvos: Vec<(String, String, String)> = Vec::new();
    let mut acoes_disco_aplicadas: usize = 0;
    if let Some(dir) = workspace_dir {
        for acao in &acoes_disco_pendentes {
            if let Some(sup) = supressao_eco {
                let houve_rename = acao
                    .caminho_anterior
                    .as_deref()
                    .is_some_and(|ant| ant != acao.caminho_relativo);
                if acao.foi_apagado {
                    if let Some(ant_loc) = acao.caminho_local_anterior.as_deref() {
                        sup.registrar_remocao(workspace_id, ant_loc);
                    }
                    if let Some(ant) = acao.caminho_anterior.as_deref() {
                        sup.registrar_remocao(workspace_id, ant);
                    }
                    sup.registrar_remocao(workspace_id, &acao.caminho_relativo);
                } else {
                    if houve_rename {
                        if let Some(ant_loc) = acao.caminho_local_anterior.as_deref() {
                            sup.registrar_remocao(workspace_id, ant_loc);
                        }
                        if let Some(ant) = acao.caminho_anterior.as_deref() {
                            sup.registrar_remocao(workspace_id, ant);
                        }
                    }
                    sup.registrar_escrita(workspace_id, &acao.caminho_relativo, &acao.sha256_total);
                }
            }
            match crate::sync::arquivos::executar_acao_disco_arquivo_pos_commit(conn, dir, acao) {
                Ok(Some(backup)) => {
                    acoes_disco_aplicadas = acoes_disco_aplicadas.saturating_add(1);
                    arquivos_conflito_salvos = arquivos_conflito_salvos.saturating_add(1);
                    conflitos_salvos = conflitos_salvos.saturating_add(1);
                    if let Some(bk_rel) = caminho_relativo_no_workspace(dir, &backup) {
                        backups_conflito_salvos.push((
                            acao.arquivo_uuid.clone(),
                            acao.caminho_relativo.clone(),
                            bk_rel,
                        ));
                    }
                }
                Ok(None) => {
                    acoes_disco_aplicadas = acoes_disco_aplicadas.saturating_add(1);
                }
                Err(e) => {
                    eprintln!(
                        "[atelier-sync] aviso: reconciliação de disco pós-commit falhou para '{}' ('{}'): {e}",
                        acao.arquivo_uuid, acao.caminho_relativo
                    );
                }
            }
        }
    }

    // 6. Filtra apenas UUIDs efetivamente ativos e ainda não-locais após o dedup pós-commit.
    let mut arquivos_pendentes_final = Vec::new();
    for uuid in arquivos_remotos_novos {
        if let Ok(Some(arq)) = crate::sync::arquivos::buscar_por_uuid(conn, &uuid)
            && arq.apagado_em.is_none()
            && arq.estado_local != "local"
        {
            arquivos_pendentes_final.push(uuid);
        }
    }

    Ok(ResultadoAplicacaoLote {
        ate_seq,
        seqs_aplicados,
        ultimo_hlc,
        aplicadas,
        enfileiradas_inbox,
        conflitos_salvos,
        inbox_pendentes: inbox_pendentes.max(0) as u64,
        conversa_ids_afetados: conversa_ids_afetados.into_iter().collect(),
        arquivos_remotos_novos: arquivos_pendentes_final,
        arquivos_removidos: arquivos_removidos.into_iter().collect(),
        arquivos_conflito_salvos,
        acoes_disco_aplicadas,
        backups_conflito_salvos,
    })
}

fn coletar_conversas_afetadas_por_op(
    conn: &Connection,
    op: &SyncOp,
    ramo_conflito_uuid: Option<&str>,
    out: &mut BTreeSet<i64>,
) {
    fn inserir_por_uuid(conn: &Connection, u: &str, out: &mut BTreeSet<i64>) {
        if let Ok(Some(id)) = crate::conversa::banco::conversa_id_por_uuid(conn, u) {
            out.insert(id);
        }
    }
    match op.tabela.as_str() {
        "conversas" => {
            inserir_por_uuid(conn, &op.entidade_uuid, out);
            if let Some(pai_u) = op.payload.get("pai_uuid").and_then(Value::as_str) {
                inserir_por_uuid(conn, pai_u, out);
            }
        }
        "conversa_eventos" => {
            if let Some(cu) = op.payload.get("conversa_uuid").and_then(Value::as_str) {
                inserir_por_uuid(conn, cu, out);
            } else if let Ok(Some(cid)) = conn
                .query_row(
                    "SELECT conversa_id FROM conversa_eventos WHERE evento_uuid = ?1",
                    [&op.entidade_uuid],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
            {
                out.insert(cid);
            }
        }
        "conversa_tarefas" => {
            if let Ok(Some((pai_id, conv_id))) = conn
                .query_row(
                    "SELECT pai_id, conversa_id FROM conversa_tarefas WHERE uuid = ?1",
                    [&op.entidade_uuid],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                )
                .optional()
            {
                out.insert(pai_id);
                out.insert(conv_id);
            } else {
                if let Some(pu) = op.payload.get("pai_uuid").and_then(Value::as_str) {
                    inserir_por_uuid(conn, pu, out);
                }
                if let Some(cu) = op.payload.get("conversa_uuid").and_then(Value::as_str) {
                    inserir_por_uuid(conn, cu, out);
                }
            }
        }
        _ => {}
    }
    if let Some(ru) = ramo_conflito_uuid {
        inserir_por_uuid(conn, ru, out);
    }
}

/// Avança monotonicamente `sync_watermarks.ultimo_seq_enviado = MAX(ultimo_seq_enviado, ate_seq)`
/// ao receber `SyncAck` do par `peer_device_id`.
pub fn registrar_ack_enviado(
    conn: &Connection,
    peer_device_id: &str,
    ate_seq: i64,
    agora_iso: &str,
) -> ResRede<()> {
    if ate_seq < 0 {
        return Err(ErroRede::FormatoInvalido(format!(
            "ate_seq negativo em SyncAck: {ate_seq}"
        )));
    }
    conn.execute(
        "INSERT INTO sync_watermarks (peer_device_id, ultimo_seq_enviado, ultimo_hlc_recebido, atualizado_em)
         VALUES (?1, ?2, '', ?3)
         ON CONFLICT(peer_device_id) DO UPDATE SET
             ultimo_seq_enviado = MAX(sync_watermarks.ultimo_seq_enviado, excluded.ultimo_seq_enviado),
             atualizado_em = excluded.atualizado_em",
        params![peer_device_id, ate_seq, agora_iso],
    )?;
    Ok(())
}

/// Conta quantas operações locais (`origem = 'local'`) ainda não foram confirmadas por todos os
/// `peers_ativos` informados (usando o menor `ultimo_seq_enviado` entre eles; `0` se ausente).
pub fn contar_pendencias_workspace(conn: &Connection, peers_ativos: &[String]) -> ResRede<u64> {
    if peers_ativos.is_empty() {
        return Ok(0);
    }
    let mut min_enviado = i64::MAX;
    for peer in peers_ativos {
        let seq: i64 = conn
            .query_row(
                "SELECT ultimo_seq_enviado FROM sync_watermarks WHERE peer_device_id = ?1",
                [peer],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        min_enviado = min_enviado.min(seq.max(0));
    }
    if min_enviado == i64::MAX {
        return Ok(0);
    }
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sync_ops WHERE origem = 'local' AND seq > ?1",
        [min_enviado],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as u64)
}

/// Conta quantas versões de conflito de texto (`versoes.conflito = 1`) existem na bancada.
pub fn contar_conflitos_texto_workspace(conn: &Connection) -> ResRede<u64> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM versoes WHERE conflito = 1",
        [],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as u64)
}

fn executar_tx_imediata<T, F>(conn: &Connection, f: F) -> ResRede<T>
where
    F: FnOnce(&Connection) -> ResRede<T>,
{
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let out = f(&tx)?;
    tx.commit()?;
    Ok(out)
}

fn semear_tabela_por_id(
    conn: &Connection,
    tabela: &str,
    filtro_extra: &str,
    dev: &DeviceLocal,
    autor: &Autor,
    workspace_dir: Option<&Path>,
) -> ResRede<usize> {
    let mut geradas = 0usize;
    let mut ultimo_id = i64::MIN;
    let sql = format!(
        "SELECT id FROM {tabela} \
         WHERE id > ?1 {filtro_extra} \
           AND (uuid IS NULL OR uuid = '' \
                OR NOT EXISTS (SELECT 1 FROM sync_ops WHERE tabela = '{tabela}' AND entidade_uuid = {tabela}.uuid)) \
         ORDER BY id ASC \
         LIMIT ?2"
    );

    loop {
        let (n, novo_ultimo) = executar_tx_imediata(conn, |tx| {
            let ids: Vec<i64> = tx
                .prepare(&sql)?
                .query_map(params![ultimo_id, LOTE_SEMENTE_SYNC], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let mut ultimo = ultimo_id;
            let mut cont = 0usize;
            for id in ids {
                registrar_upsert(tx, tabela, ChaveLocal::Id(id), None, None, dev, autor, workspace_dir)
                    .map_err(|e| ErroRede::Invalido(format!("bootstrap {tabela} id={id}: {e}")))?;
                ultimo = id;
                cont += 1;
            }
            Ok((cont, ultimo))
        })?;
        geradas += n;
        ultimo_id = novo_ultimo;
        if (n as i64) < LOTE_SEMENTE_SYNC {
            break;
        }
    }
    Ok(geradas)
}

fn semear_tipo_propriedades(
    conn: &Connection,
    dev: &DeviceLocal,
    autor: &Autor,
    workspace_dir: Option<&Path>,
) -> ResRede<usize> {
    let mut geradas = 0usize;
    let mut ultimo_tid = i64::MIN;
    let mut ultimo_pid = i64::MIN;
    let sql = "SELECT tp.tipo_id, tp.propriedade_id
               FROM tipo_propriedades tp
               JOIN tipos t ON t.id = tp.tipo_id
               JOIN propriedades p ON p.id = tp.propriedade_id
               WHERE (tp.tipo_id > ?1 OR (tp.tipo_id = ?1 AND tp.propriedade_id > ?2))
                 AND NOT EXISTS (
                     SELECT 1 FROM sync_ops
                     WHERE tabela = 'tipo_propriedades'
                       AND entidade_uuid = (t.uuid || ':' || p.uuid)
                 )
               ORDER BY tp.tipo_id ASC, tp.propriedade_id ASC
               LIMIT ?3";

    loop {
        let (n, novo_tid, novo_pid) = executar_tx_imediata(conn, |tx| {
            let pares: Vec<(i64, i64)> = tx
                .prepare(sql)?
                .query_map(params![ultimo_tid, ultimo_pid, LOTE_SEMENTE_SYNC], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<Result<_, _>>()?;
            let mut ut = ultimo_tid;
            let mut up = ultimo_pid;
            let mut cont = 0usize;
            for (tid, pid) in pares {
                registrar_upsert(
                    tx,
                    "tipo_propriedades",
                    ChaveLocal::Par(tid, pid),
                    None,
                    None,
                    dev,
                    autor,
                    workspace_dir,
                )
                .map_err(|e| ErroRede::Invalido(format!("bootstrap tipo_propriedades ({tid},{pid}): {e}")))?;
                ut = tid;
                up = pid;
                cont += 1;
            }
            Ok((cont, ut, up))
        })?;
        geradas += n;
        ultimo_tid = novo_tid;
        ultimo_pid = novo_pid;
        if (n as i64) < LOTE_SEMENTE_SYNC {
            break;
        }
    }
    Ok(geradas)
}

fn semear_conversa_eventos(
    conn: &Connection,
    dev: &DeviceLocal,
    autor: &Autor,
    workspace_dir: Option<&Path>,
) -> ResRede<usize> {
    let mut geradas = 0usize;
    let mut ultimo_cid = i64::MIN;
    let mut ultimo_seq = i64::MIN;
    let sql = "SELECT conversa_id, seq FROM conversa_eventos
               WHERE (conversa_id > ?1 OR (conversa_id = ?1 AND seq > ?2))
                 AND (evento_uuid IS NULL OR evento_uuid = ''
                      OR NOT EXISTS (
                          SELECT 1 FROM sync_ops
                          WHERE tabela = 'conversa_eventos'
                            AND entidade_uuid = conversa_eventos.evento_uuid
                      ))
               ORDER BY conversa_id ASC, seq ASC
               LIMIT ?3";

    loop {
        let (n, novo_cid, novo_seq) = executar_tx_imediata(conn, |tx| {
            let pares: Vec<(i64, i64)> = tx
                .prepare(sql)?
                .query_map(params![ultimo_cid, ultimo_seq, LOTE_SEMENTE_SYNC], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<Result<_, _>>()?;
            let mut uc = ultimo_cid;
            let mut us = ultimo_seq;
            let mut cont = 0usize;
            for (cid, seq) in pares {
                registrar_upsert(
                    tx,
                    "conversa_eventos",
                    ChaveLocal::Par(cid, seq),
                    None,
                    None,
                    dev,
                    autor,
                    workspace_dir,
                )
                .map_err(|e| ErroRede::Invalido(format!("bootstrap conversa_eventos ({cid},{seq}): {e}")))?;
                uc = cid;
                us = seq;
                cont += 1;
            }
            Ok((cont, uc, us))
        })?;
        geradas += n;
        ultimo_cid = novo_cid;
        ultimo_seq = novo_seq;
        if (n as i64) < LOTE_SEMENTE_SYNC {
            break;
        }
    }
    Ok(geradas)
}

fn semear_sync_arquivos(
    conn: &Connection,
    dev: &DeviceLocal,
    autor: &Autor,
    workspace_dir: Option<&Path>,
) -> ResRede<usize> {
    let mut geradas = 0usize;
    let mut ultimo_uuid = String::new();
    loop {
        let (n, novo_uuid) = executar_tx_imediata(conn, |tx| {
            let uuids: Vec<String> = tx
                .prepare(
                    "SELECT a.arquivo_uuid
                     FROM sync_arquivos a
                     WHERE a.apagado_em IS NULL
                       AND a.arquivo_uuid > ?1
                       AND NOT EXISTS (
                           SELECT 1 FROM sync_ops o
                           WHERE o.tabela = 'sync_arquivos'
                             AND o.entidade_uuid = a.arquivo_uuid
                             AND o.tipo_op = 'upsert'
                       )
                     ORDER BY a.arquivo_uuid ASC
                     LIMIT ?2",
                )?
                .query_map(params![&ultimo_uuid, LOTE_SEMENTE_SYNC], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let mut uu = ultimo_uuid.clone();
            let mut cont = 0usize;
            for uuid in uuids {
                registrar_upsert(
                    tx,
                    "sync_arquivos",
                    ChaveLocal::Uuid(uuid.clone()),
                    None,
                    None,
                    dev,
                    autor,
                    workspace_dir,
                )
                .map_err(|e| ErroRede::Invalido(format!("bootstrap sync_arquivos ({uuid}): {e}")))?;
                uu = uuid;
                cont += 1;
            }
            Ok((cont, uu))
        })?;
        geradas += n;
        ultimo_uuid = novo_uuid;
        if (n as i64) < LOTE_SEMENTE_SYNC {
            break;
        }
    }
    Ok(geradas)
}

fn semear_bancadas(
    conn: &Connection,
    dev: &DeviceLocal,
    autor: &Autor,
    workspace_dir: Option<&Path>,
) -> ResRede<usize> {
    let mut geradas = 0usize;
    let mut ultimo_uuid = String::new();
    loop {
        let (n, novo_uuid) = executar_tx_imediata(conn, |tx| {
            let uuids: Vec<String> = tx
                .prepare(
                    "SELECT w.uuid
                     FROM workspaces w
                     WHERE w.apagado_em IS NULL
                       AND w.uuid > ?1
                       AND NOT EXISTS (
                           SELECT 1 FROM sync_ops o
                           WHERE o.tabela = 'workspaces'
                             AND o.entidade_uuid = w.uuid
                             AND o.tipo_op = 'upsert'
                       )
                     ORDER BY w.uuid ASC
                     LIMIT ?2",
                )?
                .query_map(params![&ultimo_uuid, LOTE_SEMENTE_SYNC], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let mut uu = ultimo_uuid.clone();
            let mut cont = 0usize;
            for uuid in uuids {
                registrar_upsert(
                    tx,
                    crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE,
                    ChaveLocal::Uuid(uuid.clone()),
                    None,
                    None,
                    dev,
                    autor,
                    workspace_dir,
                )
                .map_err(|e| ErroRede::Invalido(format!("bootstrap workspaces ({uuid}): {e}")))?;
                uu = uuid;
                cont += 1;
            }
            Ok((cont, uu))
        })?;
        geradas += n;
        ultimo_uuid = novo_uuid;
        if (n as i64) < LOTE_SEMENTE_SYNC {
            break;
        }
    }
    Ok(geradas)
}

/// Garante uma única vez (`sync_meta.sync_bootstrap_feito = '1'`) que todas as entidades pré-existentes
/// na bancada (ex.: propriedades/tipos/visões da migration ou dados criados antes da v0.5.0) que ainda
/// não possuem `upsert` em `sync_ops` sejam registradas em ordem topológica para replicação completa.
///
/// M4: Processa cada tabela em lotes curtos de no máximo 200 registros por transação
/// `BEGIN IMMEDIATE ... COMMIT`, sendo totalmente retomável e idempotente em caso de erro
/// transitório (`SQLITE_BUSY`); só grava `sync_bootstrap_feito = '1'` após concluir todas as tabelas.
pub fn semear_sync_ops_iniciais(
    conn: &Connection,
    dev: &DeviceLocal,
    workspace_dir: Option<&Path>,
) -> ResRede<usize> {
    let ja_feito: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'sync_bootstrap_feito'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if ja_feito.as_deref() == Some("1") {
        return Ok(0);
    }

    let autor = Autor::humano_local(dev);
    let mut geradas: usize = 0;

    // 1. Tabelas base de esquema
    geradas += semear_tabela_por_id(conn, "tipos", "", dev, &autor, workspace_dir)?;
    geradas += semear_tabela_por_id(conn, "propriedades", "", dev, &autor, workspace_dir)?;

    // 2. `tipo_propriedades` (chave composta `tipo_id, propriedade_id`)
    geradas += semear_tipo_propriedades(conn, dev, &autor, workspace_dir)?;

    // 3. Demais tabelas simples em ordem topológica
    for tabela in ["modelos", "itens", "notas", "visoes", "versoes", "consultas"] {
        geradas += semear_tabela_por_id(conn, tabela, "", dev, &autor, workspace_dir)?;
    }
    // `conversas`: raízes primeiro (`pai_id IS NULL`), depois filhas
    geradas += semear_tabela_por_id(conn, "conversas", "AND pai_id IS NULL", dev, &autor, workspace_dir)?;
    geradas += semear_tabela_por_id(conn, "conversas", "AND pai_id IS NOT NULL", dev, &autor, workspace_dir)?;

    // 4. `conversa_eventos` (chave composta `conversa_id, seq`)
    geradas += semear_conversa_eventos(conn, dev, &autor, workspace_dir)?;

    // 5. `conversa_tarefas`
    geradas += semear_tabela_por_id(conn, "conversa_tarefas", "", dev, &autor, workspace_dir)?;

    // 6. `sync_arquivos` (manifesto de arquivos P1 ativos)
    geradas += semear_sync_arquivos(conn, dev, &autor, workspace_dir)?;

    // 7. Bancadas ativas do workspace (tabela `workspaces`)
    geradas += semear_bancadas(conn, dev, &autor, workspace_dir)?;

    // Só marca como concluído após TODAS as tabelas terminarem com sucesso!
    executar_tx_imediata(conn, |tx| {
        tx.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('sync_bootstrap_feito', '1')
             ON CONFLICT(chave) DO UPDATE SET valor = '1'",
            [],
        )?;
        Ok(())
    })?;

    Ok(geradas)
}

#[cfg(test)]
mod testes {
    use std::collections::{BTreeMap, HashMap};

    use super::*;
    use crate::db::abrir_em_memoria_com_device;
    use crate::rede::log_dispositivos::{
        EventoLogDispositivos, PayloadDelegar, PayloadRevogar, reconstruir_estado,
    };
    use crate::rede::tipos::{EstadoWorker, PapelDispositivo};
    use crate::sync::identidade::agora_ms;
    use crate::sync::log::{ChaveLocal, registrar_upsert};

    fn signing(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn payload_del(device_id: &str, nome: &str, admin: bool) -> PayloadDelegar {
        PayloadDelegar {
            device_id: device_id.into(),
            x25519_pub: [0x42; 32],
            nome: nome.into(),
            papel: PapelDispositivo::Par,
            capacidades: if admin {
                vec!["admin".into(), "sync".into()]
            } else {
                vec!["sync".into()]
            },
            os: "linux".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: BTreeMap::new(),
        }
    }

    fn configurar_banco(dev: &DeviceLocal, workspace_id: &str) -> Connection {
        let conn = abrir_em_memoria_com_device(dev).unwrap();
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)
             ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
            [workspace_id],
        )
        .unwrap();
        conn
    }

    fn cenario_tres_nos() -> (
        SigningKey,
        SigningKey,
        SigningKey,
        SigningKey,
        EstadoConfianca,
        HashMap<String, [u8; 32]>,
    ) {
        let raiz = signing(0x01);
        let dev_a = signing(0x11);
        let dev_b = signing(0x22);
        let dev_c = signing(0x33);

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            dev_a.verifying_key().to_bytes(),
            &payload_del("dev-a", "PC-A", true),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            dev_b.verifying_key().to_bytes(),
            &payload_del("dev-b", "PC-B", true),
            "2026-12-18T10:01:00Z",
            &dev_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            dev_c.verifying_key().to_bytes(),
            &payload_del("dev-c", "PC-C", true),
            "2026-12-18T10:02:00Z",
            &dev_a,
        )
        .unwrap();

        let estado = reconstruir_estado(&raiz.verifying_key().to_bytes(), &[e1, e2, e3]).unwrap();
        let mut pubs = HashMap::new();
        pubs.insert("dev-a".to_string(), dev_a.verifying_key().to_bytes());
        pubs.insert("dev-b".to_string(), dev_b.verifying_key().to_bytes());
        pubs.insert("dev-c".to_string(), dev_c.verifying_key().to_bytes());

        (raiz, dev_a, dev_b, dev_c, estado, pubs)
    }

    #[test]
    fn sync_p1_relay_multi_hop_a_para_b_para_c_e_pendencias() {
        let (_raiz, sk_a, sk_b, _sk_c, estado, pubs) = cenario_tres_nos();
        let dono_id = "dono-paulo-p1";
        let bid = "bancada-p1-relay";
        let k1 = ChaveSimetrica::de_bytes([0xAA; 32]);
        let k2 = ChaveSimetrica::de_bytes([0xBB; 32]);

        let dev_a = DeviceLocal::para_teste("dev-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-b", "linux");
        let dev_c = DeviceLocal::para_teste("dev-c", "linux");

        let conn_a = configurar_banco(&dev_a, bid);
        let conn_b = configurar_banco(&dev_b, bid);
        let conn_c = configurar_banco(&dev_c, bid);

        // A cria um item (gera ops locais de item + nota de criação em A)
        let id_item = db::criar_item(
            &conn_a,
            &json!({ "titulo": "Documento Multi-Hop", "corpo": "Escrito em A" }),
        )
        .unwrap();
        assert!(id_item > 0);
        let ops_a = contar_pendencias_workspace(&conn_a, &["dev-b".into()]).unwrap();
        assert!(ops_a >= 1);

        // A sela lote sob K1 e envia para B
        let lote_ab = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            0,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .expect("deve haver lote de A para B");
        assert_eq!(lote_ab.ops.len() as u64, ops_a);
        assert!(!lote_ab.mais_disponiveis);

        // B aplica lote de A (armazena op com origem='remoto' e assinatura original de A!)
        let mut anel = BTreeMap::new();
        anel.insert(1u32, k1.clone());
        anel.insert(2u32, k2.clone());

        let res_b = aplicar_lote_remoto(
            &conn_b,
            None,
            bid,
            "dev-a",
            &dev_b,
            &lote_ab,
            |v| anel.get(&v),
            &estado,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        assert_eq!(res_b.aplicadas as u64, ops_a);
        assert_eq!(res_b.inbox_pendentes, 0);

        // A registra SyncAck de B -> pendências de A caem para 0!
        registrar_ack_enviado(&conn_a, "dev-b", res_b.ate_seq, &db::agora()).unwrap();
        assert_eq!(
            contar_pendencias_workspace(&conn_a, &["dev-b".into()]).unwrap(),
            0
        );

        // B também cria um item local
        db::criar_item(
            &conn_b,
            &json!({ "titulo": "Documento de B", "corpo": "Escrito em B" }),
        )
        .unwrap();
        let ops_b = contar_pendencias_workspace(&conn_b, &["dev-a".into()]).unwrap();
        assert!(ops_b >= 1);

        // B envia para A: NÃO devolve as ops de A (device_id != 'dev-a'), envia apenas as de B!
        let lote_ba = ler_lote_para_peer(
            &conn_b,
            bid,
            "dev-a",
            0,
            &k2,
            2,
            &dev_b.device_id,
            dono_id,
            &sk_b,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .expect("lote de B para A");
        assert_eq!(lote_ba.ops.len() as u64, ops_b);
        assert!(lote_ba.ops.iter().all(|o| o.device_pub == sk_b.verifying_key().to_bytes()));

        // B retransmite para C sob K2 rotacionada: leva tanto as ops de A (com assinatura original de A!)
        // quanto as ops locais de B!
        let lote_bc = ler_lote_para_peer(
            &conn_b,
            bid,
            "dev-c",
            0,
            &k2,
            2,
            &dev_b.device_id,
            dono_id,
            &sk_b,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .expect("lote de B para C");
        assert_eq!(lote_bc.ops.len() as u64, ops_a + ops_b);
        assert_eq!(
            lote_bc.ops[0].device_pub,
            sk_a.verifying_key().to_bytes(),
            "op retransmitida deve preservar device_pub de A"
        );
        assert_eq!(
            lote_bc.ops[0].assinatura_ed25519, lote_ab.ops[0].assinatura_ed25519,
            "op retransmitida deve preservar assinatura Ed25519 original de A"
        );

        // C aplica lote de B -> converge ambos os documentos!
        let res_c = aplicar_lote_remoto(
            &conn_c,
            None,
            bid,
            "dev-b",
            &dev_c,
            &lote_bc,
            |v| anel.get(&v),
            &estado,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        assert_eq!(res_c.aplicadas as u64, ops_a + ops_b);

        let itens_c = db::listar_itens(&conn_c, &db::Filtro::default()).unwrap();
        let titulos: Vec<String> = itens_c.into_iter().map(|i| i.titulo).collect();
        assert!(titulos.contains(&"Documento Multi-Hop".to_string()));
        assert!(titulos.contains(&"Documento de B".to_string()));
    }

    #[test]
    fn aplicar_lote_remoto_rejeita_lote_inteiro_se_qualquer_op_for_fraudulenta() {
        let (_raiz, sk_a, _sk_b, _sk_c, estado, pubs) = cenario_tres_nos();
        let dono_id = "dono-paulo-fraude";
        let bid = "bancada-fraude";
        let k1 = ChaveSimetrica::de_bytes([0xCC; 32]);

        let dev_a = DeviceLocal::para_teste("dev-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-b", "linux");
        let conn_a = configurar_banco(&dev_a, bid);
        let conn_b = configurar_banco(&dev_b, bid);

        db::criar_item(&conn_a, &json!({ "titulo": "Item 1 legitimo" })).unwrap();
        db::criar_item(&conn_a, &json!({ "titulo": "Item 2 adulterado" })).unwrap();

        let mut lote = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            0,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .unwrap();
        assert!(lote.ops.len() >= 2);

        // Adultera a assinatura apenas da última op do lote
        let last = lote.ops.len() - 1;
        lote.ops[last].assinatura_ed25519[0] ^= 0xFF;

        let err = aplicar_lote_remoto(
            &conn_b,
            None,
            bid,
            "dev-a",
            &dev_b,
            &lote,
            |v| (v == 1).then_some(&k1),
            &estado,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap_err();
        assert!(matches!(err, ErroRede::AssinaturaInvalida(_)));

        // Nem a 1ª op (legítima) foi aplicada em B!
        let itens_b = db::listar_itens(&conn_b, &db::Filtro::default()).unwrap();
        assert!(
            itens_b.is_empty(),
            "lote com fraude na 2ª op não pode aplicar parcialmente a 1ª op"
        );
    }

    #[test]
    fn ler_lote_pula_op_retransmitida_de_autor_revogado_sem_travar_lote() {
        let raiz = signing(0x01);
        let sk_a = signing(0x11);
        let sk_b = signing(0x22);
        let sk_rev = signing(0x33);

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            sk_a.verifying_key().to_bytes(),
            &payload_del("dev-a", "A", true),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            sk_b.verifying_key().to_bytes(),
            &payload_del("dev-b", "B", true),
            "2026-12-18T10:01:00Z",
            &sk_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            sk_rev.verifying_key().to_bytes(),
            &payload_del("dev-rev", "Rev", false),
            "2026-12-18T10:02:00Z",
            &sk_a,
        )
        .unwrap();
        let estado_antes =
            reconstruir_estado(&raiz.verifying_key().to_bytes(), &[e1.clone(), e2.clone(), e3.clone()])
                .unwrap();

        let mut nova_versao = BTreeMap::new();
        nova_versao.insert("rede".into(), 2);
        nova_versao.insert("catalogo_dono".into(), 2);
        let e4 = EventoLogDispositivos::criar_revogar(
            4,
            e3.hash,
            sk_rev.verifying_key().to_bytes(),
            &PayloadRevogar {
                nova_chave_versao: nova_versao,
                ..PayloadRevogar::default()
            },
            "2026-12-18T10:03:00Z",
            &sk_a,
        )
        .unwrap();
        let estado_depois =
            reconstruir_estado(&raiz.verifying_key().to_bytes(), &[e1, e2, e3, e4]).unwrap();

        let dono_id = "dono-paulo-rev";
        let bid = "bancada-rev";
        let k1 = ChaveSimetrica::de_bytes([0xDD; 32]);

        let dev_rev = DeviceLocal::para_teste("dev-rev", "linux");
        let dev_b = DeviceLocal::para_teste("dev-b", "linux");
        let conn_rev = configurar_banco(&dev_rev, bid);
        let conn_b = configurar_banco(&dev_b, bid);

        // `dev-rev` cria op antes de ser revogado e envia para B
        db::criar_item(&conn_rev, &json!({ "titulo": "Do revogado" })).unwrap();
        let lote_rev = ler_lote_para_peer(
            &conn_rev,
            bid,
            "dev-b",
            0,
            &k1,
            1,
            &dev_rev.device_id,
            dono_id,
            &sk_rev,
            |_| None,
        )
        .unwrap()
        .unwrap();
        aplicar_lote_remoto(
            &conn_b,
            None,
            bid,
            "dev-rev",
            &dev_b,
            &lote_rev,
            |_| Some(&k1),
            &estado_antes,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();

        // Agora `dev-rev` foi revogado; B cria uma op local depois
        let id_b = db::criar_item(&conn_b, &json!({ "titulo": "Legitimo de B" })).unwrap();
        assert!(id_b > 0);

        // Ao montar lote em B para A usando `estado_depois`, resolver_device_pub devolve None para dev-rev
        let lote_para_a = ler_lote_para_peer(
            &conn_b,
            bid,
            "dev-a",
            0,
            &k1,
            1,
            &dev_b.device_id,
            dono_id,
            &sk_b,
            |dev_id| {
                estado_depois
                    .dispositivos
                    .values()
                    .find(|r| {
                        r.device_id == dev_id
                            && r.status == crate::rede::tipos::EstadoDispositivo::Ativo
                    })
                    .map(|r| (r.device_pub, 1, k1.clone()))
            },
        )
        .unwrap()
        .expect("lote deve conter a op legitima de B");
        assert!(lote_para_a.ops.len() >= 1);
        assert!(
            lote_para_a
                .ops
                .iter()
                .all(|o| o.device_pub == sk_b.verifying_key().to_bytes())
        );
    }

    #[test]
    fn contar_conflitos_e_particionamento_mais_de_64_ops() {
        let (_raiz, sk_a, _sk_b, _sk_c, _estado, pubs) = cenario_tres_nos();
        let dono_id = "dono-paulo-lote";
        let bid = "bancada-lote";
        let k1 = ChaveSimetrica::de_bytes([0xEE; 32]);
        let dev_a = DeviceLocal::para_teste("dev-a", "linux");
        let autor = Autor::humano_local(&dev_a);
        let conn_a = configurar_banco(&dev_a, bid);

        let id = db::criar_item(&conn_a, &json!({ "titulo": "Base" })).unwrap();
        let iniciais: i64 = conn_a
            .query_row("SELECT COUNT(*) FROM sync_ops", [], |r| r.get(0))
            .unwrap();
        let extras = 70 - iniciais;
        for _ in 0..extras {
            registrar_upsert(&conn_a, "itens", ChaveLocal::Id(id), None, None, &dev_a, &autor, None)
                .unwrap();
        }

        let lote1 = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            0,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .unwrap();
        assert_eq!(lote1.ops.len(), MAX_OPS_POR_LOTE);
        assert!(lote1.mais_disponiveis);

        let lote2 = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            lote1.seq_fim,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .unwrap();
        assert_eq!(lote2.ops.len(), 6);
        assert!(!lote2.mais_disponiveis);

        // Conflito de texto em versoes
        assert_eq!(contar_conflitos_texto_workspace(&conn_a).unwrap(), 0);
        conn_a
            .execute(
                "INSERT INTO versoes (alvo, alvo_id, conteudo, autor, conflito, criado_em)
                 VALUES ('item', ?1, 'versao conflitante', 'Paulo', 1, '2026-12-18T10:00:00Z')",
                [id],
            )
            .unwrap();
        assert_eq!(contar_conflitos_texto_workspace(&conn_a).unwrap(), 1);

        let wm = ler_estado_watermark(&conn_a, "dev-b").unwrap();
        assert_eq!(wm.workspace_id, bid);
        assert_eq!(wm.meu_max_seq_local, 70);
        assert_eq!(wm.ultimo_seq_enviado, 0);
        assert_eq!(wm.inbox_pendentes, 0);
    }

    #[test]
    fn m6_encarnacao_id_recriado_zera_watermark_e_reenvia_desde_seq_1() {
        let (_raiz, sk_a, _sk_b, _sk_c, estado, pubs) = cenario_tres_nos();
        let dono_id = "dono-paulo-m6";
        let bid = "bancada-m6";
        let k1 = ChaveSimetrica::de_bytes([0xAB; 32]);

        let dev_a = DeviceLocal::para_teste("dev-a", "linux");
        let mut dev_b1 = DeviceLocal::para_teste("dev-b", "linux");
        dev_b1.encarnacao_id = "enc-b-v1".into();

        let conn_a = configurar_banco(&dev_a, bid);
        let conn_b1 = configurar_banco(&dev_b1, bid);

        db::criar_item(&conn_a, &json!({ "titulo": "Doc 1" })).unwrap();
        db::criar_item(&conn_a, &json!({ "titulo": "Doc 2" })).unwrap();

        let wm_b1 = ler_estado_watermark(&conn_b1, "dev-a").unwrap();
        assert_eq!(wm_b1.encarnacao_id, "enc-b-v1");

        // Primeira troca registra encarnação de B em A (não reseta).
        assert!(!verificar_e_atualizar_encarnacao_peer(&conn_a, "dev-b", &wm_b1.encarnacao_id).unwrap());

        let lote1 = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            0,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .unwrap();
        let res_b1 = aplicar_lote_remoto(
            &conn_b1,
            None,
            bid,
            "dev-a",
            &dev_b1,
            &lote1,
            |_| Some(&k1),
            &estado,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        registrar_ack_enviado(&conn_a, "dev-b", res_b1.ate_seq, &db::agora()).unwrap();
        registrar_ultimo_seq_recebido(&conn_a, "dev-b", 5).unwrap();

        let wm_a_antes = ler_estado_watermark(&conn_a, "dev-b").unwrap();
        assert!(wm_a_antes.ultimo_seq_enviado > 0);
        assert_eq!(ler_ultimo_seq_recebido(&conn_a, "dev-b").unwrap(), 5);
        assert!(
            ler_lote_para_peer(
                &conn_a,
                bid,
                "dev-b",
                wm_a_antes.ultimo_seq_enviado,
                &k1,
                1,
                &dev_a.device_id,
                dono_id,
                &sk_a,
                |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
            )
            .unwrap()
            .is_none()
        );

        // B recria o atelier.db com novo encarnacao_id!
        let mut dev_b2 = DeviceLocal::para_teste("dev-b", "linux");
        dev_b2.encarnacao_id = "enc-b-v2-recriado".into();
        let conn_b2 = configurar_banco(&dev_b2, bid);
        let wm_b2 = ler_estado_watermark(&conn_b2, "dev-a").unwrap();
        assert_eq!(wm_b2.encarnacao_id, "enc-b-v2-recriado");

        // A detecta nova encarnação -> zera ultimo_seq_enviado e wm_rx_seq:dev-b!
        assert!(verificar_e_atualizar_encarnacao_peer(&conn_a, "dev-b", &wm_b2.encarnacao_id).unwrap());
        let wm_a_depois = ler_estado_watermark(&conn_a, "dev-b").unwrap();
        assert_eq!(wm_a_depois.ultimo_seq_enviado, 0);
        assert_eq!(ler_ultimo_seq_recebido(&conn_a, "dev-b").unwrap(), 0);

        // A reenvia todas as ops desde seq 1 para o banco recriado de B!
        let lote_reenvio = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            wm_a_depois.ultimo_seq_enviado,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .expect("deve reenviar todas as ops desde seq 1 após troca de encarnacao_id");
        assert_eq!(lote_reenvio.seq_inicio, 1);
        assert_eq!(lote_reenvio.ops.len(), lote1.ops.len());

        aplicar_lote_remoto(
            &conn_b2,
            None,
            bid,
            "dev-a",
            &dev_b2,
            &lote_reenvio,
            |_| Some(&k1),
            &estado,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        let itens_b2 = db::listar_itens(&conn_b2, &db::Filtro::default()).unwrap();
        assert_eq!(itens_b2.len(), 2);
    }

    #[test]
    fn m1_repasse_pre_revogacao_aceito_pos_revogacao_rejeitado_e_sem_trava_de_seq() {
        use crate::rede::cripto::desserializar_cabecalho;
        use crate::rede::protocolo_p1::{RastreadorFronteiraP1, resolver_autor_para_relay};
        use crate::sync::identidade::Hlc;

        let raiz = signing(0x01);
        let sk_a = signing(0x11);
        let sk_b = signing(0x22);
        let sk_c = signing(0x33);
        let sk_r = signing(0x44);

        let bid = "bancada-m1";
        let escopo_m1 = format!("bancada:{bid}");
        let mut p_a = payload_del("dev-a", "A", true);
        p_a.chaves_versao.insert("rede".into(), 1);
        p_a.chaves_versao.insert("catalogo_dono".into(), 1);
        p_a.chaves_versao.insert(escopo_m1.clone(), 1);

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            sk_a.verifying_key().to_bytes(),
            &p_a,
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            sk_b.verifying_key().to_bytes(),
            &payload_del("dev-b", "B", true),
            "2026-12-18T10:01:00Z",
            &sk_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            sk_c.verifying_key().to_bytes(),
            &payload_del("dev-c", "C", true),
            "2026-12-18T10:02:00Z",
            &sk_a,
        )
        .unwrap();
        let e4 = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            sk_r.verifying_key().to_bytes(),
            &payload_del("dev-r", "R", false),
            "2026-12-18T10:03:00Z",
            &sk_a,
        )
        .unwrap();
        let estado_antes = reconstruir_estado(
            &raiz.verifying_key().to_bytes(),
            &[e1.clone(), e2.clone(), e3.clone(), e4.clone()],
        )
        .unwrap();

        let agora_s = (agora_ms() / 1000) as i64;
        // R cria item X AGORA (sob v1, antes de ser revogado)!
        let dono_id = "dono-paulo-m1";
        let k1 = ChaveSimetrica::de_bytes([0x55; 32]);
        let k2 = ChaveSimetrica::de_bytes([0x66; 32]);
        let obter_k = |v: u32| match v {
            1 => Some(&k1),
            2 => Some(&k2),
            _ => None,
        };

        let dev_a = DeviceLocal::para_teste("dev-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-b", "linux");
        let dev_c = DeviceLocal::para_teste("dev-c", "linux");
        let dev_r = DeviceLocal::para_teste("dev-r", "linux");
        let conn_a = configurar_banco(&dev_a, bid);
        let conn_b = configurar_banco(&dev_b, bid);
        let conn_c = configurar_banco(&dev_c, bid);
        let conn_r = configurar_banco(&dev_r, bid);

        let id_x = db::criar_item(&conn_r, &json!({ "titulo": "Item X de R pre-revogacao" })).unwrap();
        assert!(id_x > 0);
        let lote_rb = ler_lote_para_peer(
            &conn_r,
            bid,
            "dev-b",
            0,
            &k1,
            1,
            &dev_r.device_id,
            dono_id,
            &sk_r,
            |_| None,
        )
        .unwrap()
        .unwrap();
        aplicar_lote_remoto(
            &conn_b,
            None,
            bid,
            "dev-r",
            &dev_b,
            &lote_rb,
            obter_k,
            &estado_antes,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();

        // R é revogado em `rev_ts = agora_s + 10` com rotação v1 -> v2 (versao_corte de R = 1).
        let rev_ts = agora_s + 10;
        let mut nv = BTreeMap::new();
        nv.insert("rede".into(), 2);
        nv.insert("catalogo_dono".into(), 2);
        nv.insert(escopo_m1.clone(), 2);
        let e5 = EventoLogDispositivos::criar_revogar(
            5,
            e4.hash,
            sk_r.verifying_key().to_bytes(),
            &PayloadRevogar {
                nova_chave_versao: nv,
                ..PayloadRevogar::default()
            },
            rev_ts.to_string(),
            &sk_a,
        )
        .unwrap();
        let estado_depois =
            reconstruir_estado(&raiz.verifying_key().to_bytes(), &[e1, e2, e3, e4, e5]).unwrap();
        assert_eq!(
            estado_depois.versao_corte_para(&sk_r.verifying_key().to_bytes(), &escopo_m1),
            1
        );

        let resolver_relay = |d: &str| {
            let (pub_a, v_r) = resolver_autor_para_relay(&estado_depois, d, &escopo_m1, 2)?;
            let k = obter_k(v_r)?.clone();
            Some((pub_a, v_r, k))
        };

        // A recebe X de B (retransmitido por B sob v1 histórica mesmo já estando em v2!), cria nota em v2 e envia para B.
        let lote_ba = ler_lote_para_peer(
            &conn_b,
            bid,
            "dev-a",
            0,
            &k2,
            2,
            &dev_b.device_id,
            dono_id,
            &sk_b,
            resolver_relay,
        )
        .unwrap()
        .unwrap();
        assert!(
            lote_ba.ops.iter().all(|o| {
                desserializar_cabecalho(&o.envelope_cifrado).unwrap().chave_versao == 1
            }),
            "op histórica de R deve ser selada sob a chave de corte v1 (nunca v2)"
        );
        aplicar_lote_remoto(
            &conn_a,
            None,
            bid,
            "dev-b",
            &dev_a,
            &lote_ba,
            obter_k,
            &estado_depois,
            dono_id,
            (rev_ts * 1000 + 20_000) as i64,
        )
        .unwrap();
        let item_x_em_a = db::listar_itens(&conn_a, &db::Filtro::default()).unwrap()[0].id;
        db::anotar(&conn_a, item_x_em_a, "Nota nova de A apos revogacao de R", "paulo").unwrap();

        let lote_ab = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            0,
            &k2,
            2,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            resolver_relay,
        )
        .unwrap()
        .unwrap();
        aplicar_lote_remoto(
            &conn_b,
            None,
            bid,
            "dev-a",
            &dev_b,
            &lote_ab,
            obter_k,
            &estado_depois,
            dono_id,
            (rev_ts * 1000 + 20_000) as i64,
        )
        .unwrap();

        // C reconecta a B após a revogação de R (ambos já em v2!) -> recebe X (selado em v1) + nota de A (selada em v2) sem travar sync_inbox!
        let lote_bc = ler_lote_para_peer(
            &conn_b,
            bid,
            "dev-c",
            0,
            &k2,
            2,
            &dev_b.device_id,
            dono_id,
            &sk_b,
            resolver_relay,
        )
        .unwrap()
        .unwrap();
        let pub_r = sk_r.verifying_key().to_bytes();
        let pub_a = sk_a.verifying_key().to_bytes();
        for op_c in &lote_bc.ops {
            let v_cab = desserializar_cabecalho(&op_c.envelope_cifrado).unwrap().chave_versao;
            if op_c.device_pub == pub_r {
                assert_eq!(v_cab, 1, "relay de R revogado deve usar chave histórica v1");
            } else if op_c.device_pub == pub_a {
                assert_eq!(v_cab, 2, "relay de A ativo deve usar chave vigente v2");
            }
        }
        let res_c = aplicar_lote_remoto(
            &conn_c,
            None,
            bid,
            "dev-b",
            &dev_c,
            &lote_bc,
            obter_k,
            &estado_depois,
            dono_id,
            (rev_ts * 1000 + 20_000) as i64,
        )
        .unwrap();
        assert_eq!(res_c.inbox_pendentes, 0, "sync_inbox de C não pode travar!");
        let itens_c = db::listar_itens(&conn_c, &db::Filtro::default()).unwrap();
        assert!(itens_c.iter().any(|i| i.titulo == "Item X de R pre-revogacao"));
        let notas_c: Vec<String> = conn_c
            .prepare("SELECT texto FROM notas WHERE item_id = ?1")
            .unwrap()
            .query_map([itens_c[0].id], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(notas_c.iter().any(|n| n.contains("Nota nova de A")));

        // Op forjada por R com HLC RETROATIVO (<= rev_ts) porém em chave_versao v2 pós-revogação é REJEITADA!
        let hlc_retro = Hlc {
            wall_ms: ((rev_ts - 60) as u64) * 1000,
            logical: 0,
            device_id: "dev-r".into(),
        }
        .to_string();
        let mut op_forjada = SyncOp {
            seq: 99,
            op_id: "op-forjada-pos-rev".into(),
            device_id: "dev-r".into(),
            hlc: hlc_retro,
            tabela: "itens".into(),
            entidade_uuid: "uuid-forjado".into(),
            objeto_tag: Vec::new(),
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({ "titulo": "Forjado com HLC retroativo em v2" }),
            autor: Autor {
                tipo: "humano".into(),
                id: dono_id.into(),
                handle: "@paulo".into(),
                tag: "abcd".into(),
            },
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let sel_forjada = selar_op_p1(bid, &op_forjada, &k2, 2, &sk_r).unwrap();
        op_forjada.assinatura = Some(sel_forjada.assinatura_ed25519.clone());
        let lote_forjado = SyncOpsLote {
            workspace_id: bid.into(),
            chave_versao: 2,
            seq_inicio: 99,
            seq_fim: 99,
            mais_disponiveis: false,
            ops: vec![sel_forjada],
        };
        assert!(matches!(
            aplicar_lote_remoto(
                &conn_c,
                None,
                bid,
                "dev-r",
                &dev_c,
                &lote_forjado,
                obter_k,
                &estado_depois,
                dono_id,
                (rev_ts * 1000 + 20_000) as i64,
            ),
            Err(ErroRede::DispositivoRevogado(_))
        ));

        // Se uma op no final do log de B for pulada (ex.: autor suspenso/desconhecido),
        // `ler_lote_para_peer` devolve lote vazio com `seq_fim` avançado para não travar FronteiraP1!
        let seq_antes_skip = max_seq_para_peer(&conn_b, "dev-c").unwrap();
        conn_b
            .execute(
                "INSERT INTO sync_ops (op_id, device_id, hlc, tabela, entidade_uuid, objeto_tag, tipo_op, contexto_causal, payload, autor_json, assinatura, origem, criado_em)
                 VALUES ('op-skip-final', 'dev-suspenso', '0000019780000000-0000-dev-suspenso', 'itens', 'u-skip', X'', 'upsert', '{}', '{}', '{}', NULL, 'remoto', ?1)",
                [db::agora()],
            )
            .unwrap();
        let seq_apos_skip = max_seq_para_peer(&conn_b, "dev-c").unwrap();
        assert!(seq_apos_skip > seq_antes_skip);

        let lote_skip = ler_lote_para_peer(
            &conn_b,
            bid,
            "dev-c",
            seq_antes_skip,
            &k2,
            2,
            &dev_b.device_id,
            dono_id,
            &sk_b,
            resolver_relay,
        )
        .unwrap()
        .expect("deve emitir lote de avanço de seq_fim quando ops finais são puladas");
        assert!(lote_skip.ops.is_empty());
        assert_eq!(lote_skip.seq_fim, seq_apos_skip);

        let mut rastreador = RastreadorFronteiraP1::novo();
        let pub_b = sk_b.verifying_key().to_bytes();
        rastreador.congelar_alvo(bid, pub_b, seq_apos_skip, seq_antes_skip);
        let res_skip = aplicar_lote_remoto(
            &conn_c,
            None,
            bid,
            "dev-b",
            &dev_c,
            &lote_skip,
            obter_k,
            &estado_depois,
            dono_id,
            (rev_ts * 1000 + 20_000) as i64,
        )
        .unwrap();
        let fr = rastreador.registrar_intervalo_aplicado(
            bid,
            pub_b,
            lote_skip.seq_inicio,
            res_skip.ate_seq,
            &res_skip.seqs_aplicados,
        );
        assert!(fr.em_dia, "FronteiraP1 não pode travar quando ops finais foram puladas");
    }

    /// Gera texto ASCII pseudo-aleatório de alta entropia (incompressível pelo Deflate) de tamanho `n`.
    fn texto_incompressivel(n: usize) -> String {
        const ALFABETO: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::with_capacity(n);
        let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..n {
            // xorshift64*
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            let idx = ((s.wrapping_mul(0x2545_F491_4F6C_DD1D)) >> 58) as usize;
            out.push(ALFABETO[idx] as char);
        }
        out
    }

    #[test]
    fn m2_op_grande_2mib_segue_sozinha_e_op_acima_de_4mib_pula_sem_travar() {
        let (_raiz, sk_a, _sk_b, _sk_c, estado, pubs) = cenario_tres_nos();
        let dono_id = "dono-paulo-m2";
        let bid = "bancada-m2";
        let k1 = ChaveSimetrica::de_bytes([0x7A; 32]);

        let dev_a = DeviceLocal::para_teste("dev-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-b", "linux");
        let conn_a = configurar_banco(&dev_a, bid);
        let conn_b = configurar_banco(&dev_b, bid);

        // (a) Op grande (~2 MiB cifrado): gera texto pseudo-aleatório (~2,7 MiB ASCII 6-bit/byte -> ~2,0 MiB após Deflate!)
        let corpo_grande = texto_incompressivel(2_750_000);
        db::criar_item(
            &conn_a,
            &json!({ "titulo": "Doc Grande 2MiB", "corpo": corpo_grande }),
        )
        .unwrap();

        let lote_grande = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            0,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .expect("lote com op grande ~2 MiB deve ser produzido");

        assert_eq!(lote_grande.ops.len(), 1, "op grande deve seguir sozinha em lote de 1 item");
        let tam_cifrado = lote_grande.ops[0].envelope_cifrado.len();
        assert!(
            tam_cifrado > MAX_BYTES_LOTE_CIFRADO && tam_cifrado <= MAX_BYTES_OP_UNICA_CIFRADA,
            "esperado envelope cifrado entre {MAX_BYTES_LOTE_CIFRADO} e {MAX_BYTES_OP_UNICA_CIFRADA}, obtido {tam_cifrado}"
        );
        validar_limites_lote(&lote_grande).expect("validar_limites_lote deve aceitar op única até MAX_BYTES_OP_UNICA_CIFRADA");

        // Aplica em B e verifica que o documento inteiro chegou intacto!
        let res_grande = aplicar_lote_remoto(
            &conn_b,
            None,
            bid,
            "dev-a",
            &dev_b,
            &lote_grande,
            |_| Some(&k1),
            &estado,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        assert_eq!(res_grande.aplicadas, 1);

        let itens_b = db::listar_itens(&conn_b, &db::Filtro::default()).unwrap();
        let doc_b = itens_b
            .iter()
            .find(|i| i.titulo == "Doc Grande 2MiB")
            .expect("documento grande deve existir em B");
        let lido_b = db::ler_item(&conn_b, doc_b.id).unwrap();
        assert_eq!(lido_b.corpo.as_deref(), Some(corpo_grande.as_str()));

        // Se havia mais ops (ex.: nota automática se houver), drena até ficar zerado antes da parte (b)
        let mut cursor = lote_grande.seq_fim;
        while let Some(lote_extra) = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            cursor,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        {
            aplicar_lote_remoto(
                &conn_b,
                None,
                bid,
                "dev-a",
                &dev_b,
                &lote_extra,
                |_| Some(&k1),
                &estado,
                dono_id,
                agora_ms() as i64,
            )
            .unwrap();
            cursor = lote_extra.seq_fim;
        }

        // (b) Op acima do limite (> 4 MiB JSON) seguida por uma op normal:
        //     a gigante é pulada com segurança, `seq_fim` avança e a op seguinte (`seq + 1`) sincroniza!
        let corpo_gigante = "X".repeat(4 * 1024 * 1024 + 64 * 1024);
        let id_gigante = db::criar_item(
            &conn_a,
            &json!({ "titulo": "Doc Gigante >4MiB", "corpo": corpo_gigante }),
        )
        .unwrap();
        let seq_gigante: i64 = conn_a
            .query_row(
                "SELECT seq FROM sync_ops WHERE tabela = 'itens' ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(seq_gigante > cursor);

        // Cria a op seguinte normal (`seq > seq_gigante`)
        db::criar_item(
            &conn_a,
            &json!({ "titulo": "Doc Apos Gigante", "corpo": "Deve sincronizar normalmente" }),
        )
        .unwrap();
        let seq_seguinte = max_seq_para_peer(&conn_a, "dev-b").unwrap();
        assert!(seq_seguinte > seq_gigante);

        let lote_pos_gigante = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            cursor,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .expect("ler_lote_para_peer não pode falhar nem travar diante de op >4MiB");

        assert_eq!(lote_pos_gigante.seq_fim, seq_seguinte);
        assert!(
            !lote_pos_gigante.ops.is_empty(),
            "op seguinte à gigante deve entrar no lote"
        );
        assert!(
            lote_pos_gigante.ops.iter().all(|o| o.seq != seq_gigante),
            "op gigante (seq={seq_gigante}) deve ter sido pulada"
        );

        let res_pos = aplicar_lote_remoto(
            &conn_b,
            None,
            bid,
            "dev-a",
            &dev_b,
            &lote_pos_gigante,
            |_| Some(&k1),
            &estado,
            dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        assert!(res_pos.aplicadas >= 1);
        assert_eq!(res_pos.ate_seq, seq_seguinte);

        let itens_b_final = db::listar_itens(&conn_b, &db::Filtro::default()).unwrap();
        assert!(
            itens_b_final.iter().any(|i| i.titulo == "Doc Apos Gigante"),
            "op seguinte à op >4MiB deve convergir normalmente em B"
        );
        assert!(
            !itens_b_final.iter().any(|i| i.titulo == "Doc Gigante >4MiB"),
            "op >4MiB pulada não deve travar nem corromper B"
        );

        // Caso extra: se uma op >4MiB for a ÚLTIMA op do banco (sem nada depois),
        // devolve lote vazio avançando `seq_fim` para que watermark/FronteiraP1 avancem!
        let autor_a = Autor::humano_local(&dev_a);
        registrar_upsert(
            &conn_a,
            "itens",
            ChaveLocal::Id(id_gigante),
            None,
            None,
            &dev_a,
            &autor_a,
            None,
        )
        .unwrap();
        let seq_gigante_final = max_seq_para_peer(&conn_a, "dev-b").unwrap();
        assert!(seq_gigante_final > seq_seguinte);
        let lote_vazio_avanco = ler_lote_para_peer(
            &conn_a,
            bid,
            "dev-b",
            seq_seguinte,
            &k1,
            1,
            &dev_a.device_id,
            dono_id,
            &sk_a,
            |d| pubs.get(d).map(|&p| (p, 1, k1.clone())),
        )
        .unwrap()
        .expect("op gigante final deve gerar lote de avanço de seq_fim");
        assert!(lote_vazio_avanco.ops.is_empty());
        assert_eq!(lote_vazio_avanco.seq_fim, seq_gigante_final);
    }

    #[test]
    fn m4_semear_sync_ops_iniciais_em_lotes_curtos_retomavel_e_idempotente() {
        let dev = DeviceLocal::para_teste("dev-m4", "linux");
        let conn = configurar_banco(&dev, "bancada-m4");

        // Insere 245 itens diretamente no SQLite (simulando base pré-existente antes da v0.5.0)
        // para exigir múltiplos lotes de 200 registros em `semear_sync_ops_iniciais`.
        conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
        for i in 1..=245 {
            conn.execute(
                "INSERT INTO itens (codigo, titulo, corpo, props, criado_em, atualizado_em, uuid)
                 VALUES (?1, ?2, 'corpo', '{}', '2026-12-18T10:00:00Z', '2026-12-18T10:00:00Z', ?3)",
                params![format!("m4{i:05}"), format!("Item Legado {i}"), format!("uuid-m4-{i}")],
            )
            .unwrap();
        }
        conn.execute_batch("COMMIT;").unwrap();

        // Remove qualquer `sync_ops` existente para simular bootstrap limpo
        conn.execute("DELETE FROM sync_ops", []).unwrap();
        conn.execute("DELETE FROM sync_meta WHERE chave = 'sync_bootstrap_feito'", [])
            .unwrap();

        let geradas = semear_sync_ops_iniciais(&conn, &dev, None).unwrap();
        assert!(geradas >= 245, "esperava ao menos 245 ops semeadas, obteve {geradas}");

        let ops_itens: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_ops WHERE tabela = 'itens'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ops_itens, 245);

        let flag: String = conn
            .query_row(
                "SELECT valor FROM sync_meta WHERE chave = 'sync_bootstrap_feito'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flag, "1");

        // 2ª chamada é idempotente e retorna 0
        assert_eq!(semear_sync_ops_iniciais(&conn, &dev, None).unwrap(), 0);

        // Simula retomada (flag limpa mas parte já semeada): não duplica ops já existentes!
        conn.execute("DELETE FROM sync_meta WHERE chave = 'sync_bootstrap_feito'", [])
            .unwrap();
        let retentativa = semear_sync_ops_iniciais(&conn, &dev, None).unwrap();
        assert_eq!(retentativa, 0, "retomada não deve duplicar ops já gravadas");
        let ops_itens_depois: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_ops WHERE tabela = 'itens'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ops_itens_depois, 245);
    }
}
