//! Aplicador cru de sincronização (camada de storage sem efeitos colaterais de domínio).
//!
//! Aplica operações remotas (`SyncOp`) sobre as 12 tabelas de domínio diretamente no SQLite
//! com atomicidade via `SAVEPOINT`, idempotência por `op_id`, validação/avanço de HLC,
//! anti-ressurreição (tombstones + `poda_cutoff_hlc`), caixa de entrada causal (`sync_inbox`),
//! merge por propriedade (`props_hlc`), detecção causal de conflito em texto (`versoes`),
//! resolução determinística de colisões `UNIQUE`, *split-brain* offline em `conversa_eventos`
//! via ramo determinístico e `conversa.cortar` (§§5.2, 5.3, 5.4, 5.5, 6.1, 6.2).
//!
//! Regra dura: proibido `INSERT OR REPLACE` em qualquer tabela.

use crate::db::{self, Erro, Res};
use crate::sync::arquivos::AcaoDiscoArquivoPendente;
use crate::sync::identidade::{
    Autor, DeviceLocal, Hlc, comparar_lww, device_de_hlc, mesclar_hlc_remoto, validar_hlc_remoto,
};
use crate::sync::log::{SyncOp, calcular_objeto_tag, chave_tag_local, ler_poda_info};
use crate::sync::tradutor::{
    PREFIXO_PORTATIL, resto_portatil, resto_portatil_barra,
    ErroTraducao, RelacaoPendente, ResTrad, conversa_estado_para_local,
    evento_dados_para_local_tolerante, exigir_id_de_uuid, id_de_uuid, limpar_props_json,
    limpar_refs_prop_config, limpar_refs_visao_config, limpar_refs_visao_filtro,
    prop_config_para_local_tolerante, props_hlc_para_local_tolerante, props_para_local_completo,
    relativo_para_local, resolver_id_tolerante, retraduzir_relacao_para_local,
    tipo_prop_chave_para_local, versao_alvo_para_local, visao_config_para_local_tolerante,
    visao_filtro_para_local_tolerante,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use uuid::Uuid;

/// Resultado da tentativa de aplicação de uma operação remota (`SyncOp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultadoAplicacao {
    Aplicada {
        conflito_salvo: bool,
        ramo_conflito_uuid: Option<String>,
        drenadas_inbox: usize,
    },
    EnfileiradaInbox {
        dep_tabela: String,
        dep_uuid: String,
    },
    IgnoradaDuplicata,
    IgnoradaAntigaOuTombstone,
}

/// Guard RAII de `SAVEPOINT` SQLite que funciona tanto fora quanto dentro de uma transação já aberta.
struct SavepointGuard<'a> {
    conn: &'a Connection,
    nome: String,
    ativo: bool,
}

impl<'a> SavepointGuard<'a> {
    fn iniciar(conn: &'a Connection) -> Res<Self> {
        static CONTADOR: AtomicU64 = AtomicU64::new(1);
        let id = CONTADOR.fetch_add(1, AtomicOrdering::Relaxed);
        let nome = format!("sp_sync_ap_{id}");
        conn.execute_batch(&format!("SAVEPOINT {nome};"))?;
        Ok(Self {
            conn,
            nome,
            ativo: true,
        })
    }

    fn commit(mut self) -> Res<()> {
        self.conn
            .execute_batch(&format!("RELEASE SAVEPOINT {};", self.nome))?;
        self.ativo = false;
        Ok(())
    }

    fn rollback(mut self) -> Res<()> {
        self.conn.execute_batch(&format!(
            "ROLLBACK TO SAVEPOINT {}; RELEASE SAVEPOINT {};",
            self.nome, self.nome
        ))?;
        self.ativo = false;
        Ok(())
    }
}

impl Drop for SavepointGuard<'_> {
    fn drop(&mut self) {
        if self.ativo {
            let _ = self.conn.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {}; RELEASE SAVEPOINT {};",
                self.nome, self.nome
            ));
        }
    }
}

// ---------- helpers determinísticos e leitura de payload ----------

fn device_de_hlc_ou<'a>(hlc: &'a str, fallback: &'a str) -> &'a str {
    let d = device_de_hlc(hlc);
    if d.is_empty() { fallback } else { d }
}

/// Deriva um UUID canônico determinístico a partir dos primeiros 16 bytes de `BLAKE3(entrada)`.
fn uuid_de_blake3(entrada: &[u8]) -> String {
    let hash = blake3::hash(entrada);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash.as_bytes()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes).to_string()
}

/// UUID determinístico da versão de conflito (§5.2), convergente em todas as réplicas.
pub fn uuid_versao_conflito(
    tabela: &str,
    entidade_uuid: &str,
    hlc_vencedor: &str,
    hlc_perdedor: &str,
) -> String {
    let entrada = format!(
        "conflito-versao\0{tabela}\0{entidade_uuid}\0{hlc_vencedor}\0{hlc_perdedor}"
    );
    uuid_de_blake3(entrada.as_bytes())
}

/// UUID determinístico do ramo de conflito offline de conversa (§6.2).
pub fn uuid_ramo_conflito(conversa_uuid: &str, gen_perdedora: i64, dev_perdedor: &str) -> String {
    let entrada = format!("ramo-conflito\0{conversa_uuid}\0{gen_perdedora}\0{dev_perdedor}");
    uuid_de_blake3(entrada.as_bytes())
}

fn campo_str<'a>(v: &'a Value, campo: &str) -> Option<&'a str> {
    v.get(campo).and_then(Value::as_str)
}

fn campo_str_ou(v: &Value, campo: &str, padrao: &str) -> String {
    campo_str(v, campo).unwrap_or(padrao).to_string()
}

fn campo_str_opt(v: &Value, campo: &str) -> Option<String> {
    match v.get(campo) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn campo_i64_ou(v: &Value, campo: &str, padrao: i64) -> i64 {
    v.get(campo).and_then(Value::as_i64).unwrap_or(padrao)
}

fn campo_bool_i64(v: &Value, campo: &str, padrao: bool) -> i64 {
    match v.get(campo) {
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => i64::from(n.as_i64().unwrap_or(0) != 0),
        _ => i64::from(padrao),
    }
}

fn serializar_autor_payload(payload: &Value, fallback: &Autor) -> Res<String> {
    if let Some(a) = payload.get("autor_json") {
        if let Some(obj) = a.as_object() {
            if !obj.is_empty() {
                return Ok(a.to_string());
            }
        } else if let Some(s) = a.as_str() {
            let t = s.trim();
            if !t.is_empty() && t != "{}" {
                return Ok(t.to_string());
            }
        }
    }
    serde_json::to_string(fallback)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))
}

fn parse_obj(s: &str) -> Map<String, Value> {
    serde_json::from_str::<Value>(s)
        .ok()
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

fn tabela_valida(tabela: &str) -> bool {
    matches!(
        tabela,
        "tipos"
            | "propriedades"
            | "tipo_propriedades"
            | "modelos"
            | "itens"
            | "notas"
            | "visoes"
            | "versoes"
            | "consultas"
            | "conversas"
            | "conversa_eventos"
            | "conversa_tarefas"
            | "sync_arquivos"
            | crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE
    )
}

/// Prefixo padronizado em `Erro::Invalido` quando uma operação viola a política de autorização
/// por papel no aplicador (ex.: `Companion` fora de `itens/` em `sync_arquivos`, A2).
pub const PREFIXO_NAO_AUTORIZADO: &str = "nao_autorizado: ";

/// Opções de política e controle de efeitos colaterais ao aplicar uma operação remota (`SyncOp`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpcoesAplicacao {
    /// Quando `true` (autor com papel `Companion`), `sync_arquivos` fica estritamente restrito
    /// a caminhos sob `itens/` (tanto caminho novo quanto caminho pré-existente no banco, A2).
    pub restringir_arquivos_somente_itens: bool,
    /// Quando `true`, efeitos de disco de `sync_arquivos` (`SHA-256`, `rename`, `remove_file`,
    /// `.atelier-versoes/`) NÃO rodam dentro da transação SQLite — são acumulados em
    /// `acoes_disco` para execução pós-`COMMIT` (M3).
    pub adiar_efeitos_disco_arquivos: bool,
}

fn caminho_estritamente_sob_itens(caminho: &str) -> bool {
    let low = caminho.to_ascii_lowercase();
    low.starts_with("itens/") && caminho.len() > "itens/".len() && !caminho.contains('\\')
}

fn op_descende_de_local(op: &SyncOp, local_hlc: &str, local_dev: &str) -> bool {
    if local_hlc.trim().is_empty() {
        return false;
    }
    let hlc_ant = op
        .contexto_causal
        .get("hlc_anterior")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let dev_ant = op
        .contexto_causal
        .get("device_anterior")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    match (hlc_ant, dev_ant) {
        (Some(h), Some(d)) => {
            h == local_hlc && (d == local_dev || d == device_de_hlc_ou(local_hlc, local_dev))
        }
        _ => false,
    }
}

// ---------- ponto de entrada principal ----------

/// Aplica atomicamente uma operação remota `SyncOp` na camada crua do SQLite.
///
/// - Idempotente por `op_id`.
/// - Valida deriva futura de HLC (`<= agora_ms + 5 min`) e mescla HLC na transação.
/// - Respeita anti-ressurreição (tombstones e `poda_cutoff_hlc`).
/// - Enfileira em `sync_inbox` em caso de dependência ausente e drena dependentes ao aplicar pais.
pub fn aplicar_op_remota(
    conn: &Connection,
    op: &SyncOp,
    local_device: &DeviceLocal,
    agora_ms: u64,
    workspace_dir: Option<&Path>,
) -> Res<ResultadoAplicacao> {
    aplicar_op_remota_com_opcoes(
        conn,
        op,
        local_device,
        agora_ms,
        workspace_dir,
        &OpcoesAplicacao::default(),
        None,
    )
}

/// Variante completa de [`aplicar_op_remota`] com [`OpcoesAplicacao`] (política de autorização
/// por papel A2 e adiamento de efeitos de disco de `sync_arquivos` para pós-`COMMIT` M3).
pub fn aplicar_op_remota_com_opcoes(
    conn: &Connection,
    op: &SyncOp,
    local_device: &DeviceLocal,
    agora_ms: u64,
    workspace_dir: Option<&Path>,
    opcoes: &OpcoesAplicacao,
    acoes_disco: Option<&mut Vec<AcaoDiscoArquivoPendente>>,
) -> Res<ResultadoAplicacao> {
    if op.op_id.trim().is_empty() {
        return Err(Erro::Invalido("op_id vazio em SyncOp remota".into()));
    }

    // 1. Idempotência por op_id (leitura rápida antes de abrir savepoint)
    if op_ja_registrada(conn, &op.op_id)? {
        return Ok(ResultadoAplicacao::IgnoradaDuplicata);
    }

    // 2. Validação do HLC remoto (+5 min)
    validar_hlc_remoto(&op.hlc, agora_ms).map_err(Erro::Invalido)?;

    // 3. Execução atômica via SAVEPOINT (funciona com ou sem transação externa aberta)
    let sp = SavepointGuard::iniciar(conn)?;
    let res = aplicar_op_interna(
        conn,
        op,
        local_device,
        agora_ms,
        workspace_dir,
        true,
        opcoes,
        acoes_disco,
    )?;
    sp.commit()?;
    Ok(res)
}

fn op_ja_registrada(conn: &Connection, op_id: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_ops WHERE op_id = ?1)",
        [op_id],
        |r| r.get(0),
    )?)
}

fn gravar_sync_op_remota(conn: &Connection, op: &SyncOp) -> Res<()> {
    let objeto_tag = if op.objeto_tag.is_empty() {
        let chave = chave_tag_local(conn)?;
        calcular_objeto_tag(&chave, &op.tabela, &op.entidade_uuid).to_vec()
    } else {
        op.objeto_tag.clone()
    };
    let autor_str = serde_json::to_string(&op.autor)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar autor da op: {e}")))?;
    let criado_em = if op.criado_em.trim().is_empty() {
        db::agora()
    } else {
        op.criado_em.clone()
    };

    conn.execute(
        "INSERT INTO sync_ops \
         (op_id, device_id, hlc, tabela, entidade_uuid, objeto_tag, tipo_op, contexto_causal, payload, autor_json, assinatura, origem, criado_em) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'remoto', ?12) \
         ON CONFLICT(op_id) DO NOTHING",
        params![
            op.op_id,
            op.device_id,
            op.hlc,
            op.tabela,
            op.entidade_uuid,
            objeto_tag,
            op.tipo_op,
            op.contexto_causal.to_string(),
            op.payload.to_string(),
            autor_str,
            op.assinatura,
            criado_em,
        ],
    )?;
    Ok(())
}

fn enfileirar_inbox(
    conn: &Connection,
    op: &SyncOp,
    dep_tabela: &str,
    dep_uuid: &str,
) -> Res<()> {
    let op_json = serde_json::to_string(op)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar SyncOp para sync_inbox: {e}")))?;
    conn.execute(
        "INSERT INTO sync_inbox (op_id, dep_tabela, dep_uuid, hlc, op_json, recebido_em) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(op_id) DO NOTHING",
        params![op.op_id, dep_tabela, dep_uuid, op.hlc, op_json, db::agora()],
    )?;
    Ok(())
}

fn enfileirar_hidratacao_relacao(
    conn: &Connection,
    op_origem: &SyncOp,
    item_uuid: &str,
    pend: &RelacaoPendente,
    prop_hlc: &str,
    prop_dev: &str,
) -> Res<()> {
    let hid_op_id = format!("rel:{}:{}:{}", op_origem.op_id, pend.prop_uuid, pend.alvo_uuid);
    let hid_op = SyncOp {
        seq: 0,
        op_id: hid_op_id.clone(),
        device_id: prop_dev.to_string(),
        hlc: prop_hlc.to_string(),
        tabela: "itens".to_string(),
        entidade_uuid: item_uuid.to_string(),
        objeto_tag: vec![],
        tipo_op: "hidratar_relacao".to_string(),
        contexto_causal: json!({}),
        payload: json!({
            "item_uuid": item_uuid,
            "prop_uuid": pend.prop_uuid,
            "alvo_uuid": pend.alvo_uuid,
            "valor_original": pend.valor_original,
            "op_hlc": op_origem.hlc,
        }),
        autor: op_origem.autor.clone(),
        assinatura: None,
        origem: "remoto".to_string(),
        criado_em: op_origem.criado_em.clone(),
    };
    let op_json = serde_json::to_string(&hid_op)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar hidratação relacional: {e}")))?;
    conn.execute(
        "INSERT INTO sync_inbox (op_id, dep_tabela, dep_uuid, hlc, op_json, recebido_em) \
         VALUES (?1, 'itens', ?2, ?3, ?4, ?5) \
         ON CONFLICT(op_id) DO NOTHING",
        params![hid_op_id, pend.alvo_uuid, prop_hlc, op_json, db::agora()],
    )?;
    Ok(())
}

/// Hidrata uma propriedade relacional pendente em `itens.props` quando o item alvo chega (C3).
/// Respeita `um_so`, ordem original dos alvos e `props_hlc` (LWW por propriedade).
fn aplicar_hidratacao_relacao(conn: &Connection, hid_op: &SyncOp) -> Res<bool> {
    let p = &hid_op.payload;
    let item_uuid = campo_str(p, "item_uuid").unwrap_or(&hid_op.entidade_uuid);
    let Some(prop_uuid) = campo_str(p, "prop_uuid") else {
        return Ok(false);
    };
    let Some(valor_original) = p.get("valor_original") else {
        return Ok(false);
    };
    let op_hlc = campo_str(p, "op_hlc").unwrap_or(&hid_op.hlc);

    let Some((item_id, props_str, phlc_str, item_hlc)) = conn
        .query_row(
            "SELECT id, props, props_hlc, hlc FROM itens WHERE uuid = ?1",
            [item_uuid],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(false);
    };

    let Some((prop_id, especie, config_str)) = conn
        .query_row(
            "SELECT id, especie, config FROM propriedades WHERE uuid = ?1",
            [prop_uuid],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .optional()?
    else {
        return Ok(false);
    };
    if especie != "relacao" {
        return Ok(false);
    }

    let prop_key = prop_id.to_string();
    let mut props_map = parse_obj(&props_str);
    let mut phlc_map = parse_obj(&phlc_str);

    let h_atual = phlc_map
        .get(&prop_key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if props_map.contains_key(&prop_key) {
                item_hlc.as_str()
            } else {
                ""
            }
        });

    if !h_atual.is_empty()
        && comparar_lww(&hid_op.hlc, &hid_op.device_id, h_atual, device_de_hlc(h_atual))
            == Ordering::Less
    {
        return Ok(false);
    }

    let cfg: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
    let um_so = cfg.get("um_so").and_then(Value::as_bool).unwrap_or(false);
    let novo_valor = retraduzir_relacao_para_local(conn, valor_original, um_so, Some(op_hlc))
        .map_err(Erro::from)?;

    let mudou = props_map.get(&prop_key) != Some(&novo_valor);
    if mudou {
        props_map.insert(prop_key.clone(), novo_valor);
        if !hid_op.hlc.is_empty() && h_atual.is_empty() {
            phlc_map.insert(prop_key, Value::String(hid_op.hlc.clone()));
        }
        conn.execute(
            "UPDATE itens SET props = ?1, props_hlc = ?2 WHERE id = ?3",
            params![
                Value::Object(props_map).to_string(),
                Value::Object(phlc_map).to_string(),
                item_id,
            ],
        )?;
        db::indexar_mencoes(conn, item_id)?;
    }

    Ok(true)
}

/// Drena iterativamente todas as operações em `sync_inbox` desbloqueadas por `(dep_tabela, dep_uuid)`.
/// Cada item drenado roda isolado no seu próprio `SAVEPOINT` para que uma falha em uma op dependente
/// nunca reverta a op pai já aplicada nem interrompa as demais dependentes.
pub fn drenar_inbox(
    conn: &Connection,
    dep_tabela: &str,
    dep_uuid: &str,
    local_device: &DeviceLocal,
    agora_ms: u64,
    workspace_dir: Option<&Path>,
) -> Res<usize> {
    let mut fila: VecDeque<(String, String)> = VecDeque::new();
    fila.push_back((dep_tabela.to_string(), dep_uuid.to_string()));
    let mut total_drenadas = 0usize;

    while let Some((tab, uuid)) = fila.pop_front() {
        let pendentes: Vec<(String, String)> = conn
            .prepare(
                "SELECT op_id, op_json FROM sync_inbox \
                 WHERE dep_tabela = ?1 AND dep_uuid = ?2 \
                 ORDER BY hlc ASC, op_id ASC",
            )?
            .query_map(params![tab, uuid], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;

        for (pend_op_id, op_json) in pendentes {
            let sp_item = SavepointGuard::iniciar(conn)?;
            conn.execute("DELETE FROM sync_inbox WHERE op_id = ?1", [&pend_op_id])?;

            let pend_op: SyncOp = match serde_json::from_str(&op_json) {
                Ok(op) => op,
                Err(e) => {
                    let _ = sp_item.rollback();
                    eprintln!("atelier: op_json corrompido em sync_inbox ({pend_op_id}): {e}");
                    continue;
                }
            };

            if pend_op.tipo_op == "hidratar_relacao" {
                match aplicar_hidratacao_relacao(conn, &pend_op) {
                    Ok(aplicou) => {
                        sp_item.commit()?;
                        if aplicou {
                            total_drenadas += 1;
                        }
                    }
                    Err(e) => {
                        let _ = sp_item.rollback();
                        eprintln!("atelier: falha ao hidratar relação pendente ({pend_op_id}): {e}");
                    }
                }
                continue;
            }

            // Reaplica sem drenar recursivamente dentro da subchamada; enfileiramos os novos pais aqui.
            match aplicar_op_interna(
                conn,
                &pend_op,
                local_device,
                agora_ms,
                workspace_dir,
                false,
                &OpcoesAplicacao::default(),
                None,
            ) {
                Ok(ResultadoAplicacao::Aplicada {
                    ramo_conflito_uuid, ..
                }) => {
                    sp_item.commit()?;
                    total_drenadas += 1;
                    if pend_op.tipo_op == "upsert"
                        || (pend_op.tipo_op == "tombstone"
                            && matches!(pend_op.tabela.as_str(), "propriedades" | "tipos"))
                    {
                        fila.push_back((pend_op.tabela.clone(), pend_op.entidade_uuid.clone()));
                    }
                    if let Some(ramo_uuid) = ramo_conflito_uuid {
                        fila.push_back(("conversas".to_string(), ramo_uuid));
                    }
                }
                Ok(
                    ResultadoAplicacao::EnfileiradaInbox { .. }
                    | ResultadoAplicacao::IgnoradaDuplicata
                    | ResultadoAplicacao::IgnoradaAntigaOuTombstone,
                ) => {
                    sp_item.commit()?;
                }
                Err(e) => {
                    let _ = sp_item.rollback();
                    eprintln!("atelier: falha ao drenar op ({pend_op_id}) do sync_inbox: {e}");
                }
            }
        }
    }

    Ok(total_drenadas)
}

#[derive(Debug)]
enum DesfechoUnico {
    Aplicada {
        conflito_salvo: bool,
        ramo_conflito_uuid: Option<String>,
    },
    IgnoradaAntigaOuTombstone,
}

#[allow(clippy::too_many_arguments)]
fn aplicar_op_interna(
    conn: &Connection,
    op: &SyncOp,
    local_device: &DeviceLocal,
    agora_ms: u64,
    workspace_dir: Option<&Path>,
    deve_drenar: bool,
    opcoes: &OpcoesAplicacao,
    acoes_disco: Option<&mut Vec<AcaoDiscoArquivoPendente>>,
) -> Res<ResultadoAplicacao> {
    if op_ja_registrada(conn, &op.op_id)? {
        return Ok(ResultadoAplicacao::IgnoradaDuplicata);
    }

    // Mescla HLC remoto no relógio local dentro da transação
    mesclar_hlc_remoto(conn, &local_device.device_id, &op.hlc, agora_ms)?;

    let sp_op = SavepointGuard::iniciar(conn)?;
    let tentativa: ResTrad<DesfechoUnico> = match op.tipo_op.as_str() {
        "upsert" => {
            if !tabela_valida(&op.tabela) {
                Err(ErroTraducao::Invalido(format!(
                    "tabela não suportada no aplicador: {}",
                    op.tabela
                )))
            } else {
                aplicar_upsert(conn, op, workspace_dir, opcoes, acoes_disco)
            }
        }
        "tombstone" => {
            if !tabela_valida(&op.tabela) {
                Err(ErroTraducao::Invalido(format!(
                    "tabela não suportada em tombstone: {}",
                    op.tabela
                )))
            } else {
                aplicar_tombstone(conn, op, workspace_dir, opcoes, acoes_disco)
                    .map_err(ErroTraducao::from)
            }
        }
        "cortar" => aplicar_cortar(conn, op),
        outro => Err(ErroTraducao::Invalido(format!(
            "tipo_op não suportado no aplicador: {outro}"
        ))),
    };

    match tentativa {
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo,
            ramo_conflito_uuid,
        }) => {
            gravar_sync_op_remota(conn, op)?;
            sp_op.commit()?;

            let mut drenadas_inbox = 0usize;
            if deve_drenar {
                if op.tipo_op == "upsert"
                    || (op.tipo_op == "tombstone"
                        && matches!(op.tabela.as_str(), "propriedades" | "tipos"))
                {
                    drenadas_inbox += drenar_inbox(
                        conn,
                        &op.tabela,
                        &op.entidade_uuid,
                        local_device,
                        agora_ms,
                        workspace_dir,
                    )?;
                }
                if let Some(ref ramo_uuid) = ramo_conflito_uuid {
                    drenadas_inbox += drenar_inbox(
                        conn,
                        "conversas",
                        ramo_uuid,
                        local_device,
                        agora_ms,
                        workspace_dir,
                    )?;
                }
            }

            Ok(ResultadoAplicacao::Aplicada {
                conflito_salvo,
                ramo_conflito_uuid,
                drenadas_inbox,
            })
        }
        Ok(DesfechoUnico::IgnoradaAntigaOuTombstone) => {
            gravar_sync_op_remota(conn, op)?;
            sp_op.commit()?;
            Ok(ResultadoAplicacao::IgnoradaAntigaOuTombstone)
        }
        Err(ErroTraducao::DependenciaAusente { tabela, uuid }) => {
            // Reverte qualquer efeito parcial de domínio
            sp_op.rollback()?;
            // Se a dependência ausente já foi apagada definitivamente (tombstone >= op),
            // não deixa a operação presa para sempre em sync_inbox.
            if dependencia_tombstoned(conn, tabela, &uuid, &op.hlc, &op.device_id)? {
                gravar_sync_op_remota(conn, op)?;
                return Ok(ResultadoAplicacao::IgnoradaAntigaOuTombstone);
            }
            enfileirar_inbox(conn, op, tabela, &uuid)?;
            Ok(ResultadoAplicacao::EnfileiradaInbox {
                dep_tabela: tabela.to_string(),
                dep_uuid: uuid,
            })
        }
        Err(ErroTraducao::Banco(e)) => {
            let _ = sp_op.rollback();
            Err(e)
        }
        Err(ErroTraducao::Invalido(msg)) => {
            let _ = sp_op.rollback();
            Err(Erro::Invalido(msg))
        }
    }
}

// ---------- anti-ressurreição e tombstones (§5.2) ----------

fn entidade_existe_localmente(conn: &Connection, tabela: &str, entidade_uuid: &str) -> Res<bool> {
    match tabela {
        "tipo_propriedades" => match tipo_prop_chave_para_local(conn, entidade_uuid) {
            Ok((tid, pid)) => Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2)",
                params![tid, pid],
                |r| r.get(0),
            )?),
            Err(ErroTraducao::DependenciaAusente { .. }) => Ok(false),
            Err(e) => Err(Erro::from(e)),
        },
        "conversa_eventos" => Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversa_eventos WHERE evento_uuid = ?1)",
            [entidade_uuid],
            |r| r.get(0),
        )?),
        "sync_arquivos" => Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_arquivos WHERE arquivo_uuid = ?1)",
            [entidade_uuid],
            |r| r.get(0),
        )?),
        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE => Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE uuid = ?1)",
            [entidade_uuid],
            |r| r.get(0),
        )?),
        "tipos" | "propriedades" | "modelos" | "itens" | "notas" | "visoes" | "versoes"
        | "consultas" | "conversas" | "conversa_tarefas" => {
            Ok(id_de_uuid(conn, tabela_estatica(tabela)?, entidade_uuid)?.is_some())
        }
        _ => Err(Erro::Invalido(format!("tabela inválida: {tabela}"))),
    }
}

fn tabela_estatica(tabela: &str) -> Res<&'static str> {
    match tabela {
        "tipos" => Ok("tipos"),
        "propriedades" => Ok("propriedades"),
        "tipo_propriedades" => Ok("tipo_propriedades"),
        "modelos" => Ok("modelos"),
        "itens" => Ok("itens"),
        "notas" => Ok("notas"),
        "visoes" => Ok("visoes"),
        "versoes" => Ok("versoes"),
        "consultas" => Ok("consultas"),
        "conversas" => Ok("conversas"),
        "conversa_eventos" => Ok("conversa_eventos"),
        "conversa_tarefas" => Ok("conversa_tarefas"),
        "sync_arquivos" => Ok("sync_arquivos"),
        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE => Ok(crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE),
        _ => Err(Erro::Invalido(format!("tabela desconhecida: {tabela}"))),
    }
}

/// Verifica se um `upsert` deve ser bloqueado por `sync_tombstones` ou por `poda_cutoff_hlc`.
/// Retorna `true` se o `upsert` deve ser ignorado (anti-ressurreição).
fn bloqueado_por_anti_ressurreicao(conn: &Connection, op: &SyncOp) -> Res<bool> {
    // 1. Checa tombstone explícito em sync_tombstones
    let tomb: Option<(String, String)> = conn
        .query_row(
            "SELECT hlc, device_id FROM sync_tombstones WHERE tabela = ?1 AND entidade_uuid = ?2",
            params![op.tabela, op.entidade_uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    if let Some((tomb_hlc, tomb_dev)) = tomb {
        if comparar_lww(&tomb_hlc, &tomb_dev, &op.hlc, &op.device_id) != Ordering::Less {
            return Ok(true);
        }
    }

    // 2. Se a entidade NÃO existe localmente e há poda_cutoff_hlc >= op.hlc, nunca recria
    let existe = entidade_existe_localmente(conn, &op.tabela, &op.entidade_uuid)?;
    if !existe {
        let (_, cutoff_hlc) = ler_poda_info(conn)?;
        if !cutoff_hlc.is_empty() && op.hlc.as_str() <= cutoff_hlc.as_str() {
            return Ok(true);
        }
    }

    Ok(false)
}

fn aplicar_tombstone(
    conn: &Connection,
    op: &SyncOp,
    workspace_dir: Option<&Path>,
    opcoes: &OpcoesAplicacao,
    acoes_disco: Option<&mut Vec<AcaoDiscoArquivoPendente>>,
) -> Res<DesfechoUnico> {
    // A2: Autorização real de `Companion` em tombstone de `sync_arquivos` ANTES de gravar
    // qualquer entrada em `sync_tombstones`!
    if op.tabela == "sync_arquivos" && opcoes.restringir_arquivos_somente_itens {
        let caminho_existente: Option<String> = conn
            .query_row(
                "SELECT caminho_relativo FROM sync_arquivos WHERE arquivo_uuid = ?1",
                [&op.entidade_uuid],
                |r| r.get(0),
            )
            .optional()?;
        match caminho_existente {
            Some(cam) => {
                if !caminho_estritamente_sob_itens(&cam) {
                    return Err(Erro::Invalido(format!(
                        "{PREFIXO_NAO_AUTORIZADO}companion não pode apagar arquivo de sync_arquivos fora de 'itens/': '{cam}'"
                    )));
                }
            }
            None => {
                // Sem linha local provando pertencimento a `itens/`, nunca envenena `sync_tombstones`
                // nem trava o lote de outros dispositivos.
                return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
            }
        }
    }

    let (epoca_local, _) = ler_poda_info(conn)?;
    let epoca = campo_i64_ou(&op.payload, "epoca", epoca_local);
    let apagado_em = campo_str_ou(&op.payload, "apagado_em", &db::agora());
    let mut conflito_salvo = false;

    // Verifica tombstone já existente
    let tomb_atual: Option<(String, String)> = conn
        .query_row(
            "SELECT hlc, device_id FROM sync_tombstones WHERE tabela = ?1 AND entidade_uuid = ?2",
            params![op.tabela, op.entidade_uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    let mut tombstone_mais_novo = true;
    if let Some((t_hlc, t_dev)) = &tomb_atual {
        if comparar_lww(&op.hlc, &op.device_id, t_hlc, t_dev) != Ordering::Greater {
            tombstone_mais_novo = false;
        }
    }

    if tomb_atual.is_none() || tombstone_mais_novo {
        conn.execute(
            "INSERT INTO sync_tombstones (tabela, entidade_uuid, hlc, device_id, apagado_em, epoca) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(tabela, entidade_uuid) DO UPDATE SET \
                 hlc = excluded.hlc, \
                 device_id = excluded.device_id, \
                 apagado_em = excluded.apagado_em, \
                 epoca = excluded.epoca",
            params![
                op.tabela,
                op.entidade_uuid,
                op.hlc,
                op.device_id,
                apagado_em,
                epoca
            ],
        )?;
    }

    // Se a entidade existe localmente, só remove se local <= tombstone (LWW)
    match op.tabela.as_str() {
        "tipo_propriedades" => match tipo_prop_chave_para_local(conn, &op.entidade_uuid) {
            Ok((tid, pid)) => {
                let local_hlc: Option<String> = conn
                    .query_row(
                        "SELECT hlc FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2",
                        params![tid, pid],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(hlc_l) = local_hlc {
                    if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                        == Ordering::Greater
                    {
                        return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                    }
                    conn.execute(
                        "DELETE FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2",
                        params![tid, pid],
                    )?;
                }
            }
            Err(ErroTraducao::DependenciaAusente { .. }) => {}
            Err(e) => return Err(Erro::from(e)),
        },

        "conversa_eventos" => {
            let row: Option<(i64, i64, String)> = conn
                .query_row(
                    "SELECT conversa_id, seq, hlc FROM conversa_eventos WHERE evento_uuid = ?1",
                    [&op.entidade_uuid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((cid, seq, hlc_l)) = row {
                if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                    == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }
                conn.execute(
                    "DELETE FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
                    params![cid, seq],
                )?;
            }
        }

        "itens" => {
            let row: Option<(i64, String)> = conn
                .query_row(
                    "SELECT id, hlc FROM itens WHERE uuid = ?1",
                    [&op.entidade_uuid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((id, hlc_l)) = row {
                if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                    == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }
                conn.execute("DELETE FROM versoes WHERE alvo = 'item' AND alvo_id = ?1", [id])?;
                conn.execute(
                    "DELETE FROM versoes WHERE alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE item_id = ?1)",
                    [id],
                )?;
                conn.execute("DELETE FROM mencoes WHERE item_id = ?1", [id])?;
                conn.execute("DELETE FROM itens WHERE id = ?1", [id])?;
            }
        }

        "notas" => {
            let row: Option<(i64, i64, String)> = conn
                .query_row(
                    "SELECT id, item_id, hlc FROM notas WHERE uuid = ?1",
                    [&op.entidade_uuid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((id, item_id, hlc_l)) = row {
                if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                    == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }
                conn.execute("DELETE FROM versoes WHERE alvo = 'nota' AND alvo_id = ?1", [id])?;
                conn.execute("DELETE FROM notas WHERE id = ?1", [id])?;
                db::indexar_mencoes(conn, item_id)?;
            }
        }

        "propriedades" => {
            let row: Option<(i64, String)> = conn
                .query_row(
                    "SELECT id, hlc FROM propriedades WHERE uuid = ?1",
                    [&op.entidade_uuid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((id, hlc_l)) = row {
                if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                    == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }
                limpar_referencias_propriedade_tombstone(conn, id)?;
                conn.execute("DELETE FROM propriedades WHERE id = ?1", [id])?;
            }
        }

        "tipos" => {
            let row: Option<(i64, String)> = conn
                .query_row(
                    "SELECT id, hlc FROM tipos WHERE uuid = ?1",
                    [&op.entidade_uuid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((id, hlc_l)) = row {
                if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                    == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }
                limpar_referencias_tipo_tombstone(conn, id)?;
                conn.execute("DELETE FROM tipos WHERE id = ?1", [id])?;
            }
        }

        tab @ ("modelos" | "visoes" | "versoes" | "consultas" | "conversas"
        | "conversa_tarefas") => {
            let sql_sel = format!("SELECT id, hlc FROM {tab} WHERE uuid = ?1");
            let row: Option<(i64, String)> = conn
                .query_row(&sql_sel, [&op.entidade_uuid], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((id, hlc_l)) = row {
                if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                    == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }
                let sql_del = format!("DELETE FROM {tab} WHERE id = ?1");
                conn.execute(&sql_del, [id])?;
            }
        }

        "sync_arquivos" => {
            type LinhaTombArquivo = (
                String,
                Option<String>,
                String,
                String,
                String,
                Option<String>,
                Option<String>,
                String,
                bool,
            );
            let row: Option<LinhaTombArquivo> = conn
                .query_row(
                    "SELECT caminho_relativo, caminho_local_efetivo, sha256_total, hlc, device_id, \
                            apagado_em, ultimo_sha256_sincronizado, estado_local, conflito_local_pendente \
                     FROM sync_arquivos WHERE arquivo_uuid = ?1",
                    [&op.entidade_uuid],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get::<_, i64>(8)? != 0,
                        ))
                    },
                )
                .optional()?;
            if let Some((
                caminho_rel,
                caminho_local_efetivo,
                sha_l,
                hlc_l,
                dev_l,
                apagado_ant,
                ult_sync_l,
                est_l,
                conflito_pend_ant,
            )) = row
            {
                if comparar_lww(
                    &hlc_l,
                    device_de_hlc_ou(&hlc_l, &dev_l),
                    &op.hlc,
                    &op.device_id,
                ) == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }

                // C1: Detecção causal — se havia versão local ativa e o tombstone não descende dela,
                // força preservação do arquivo em disco em `.atelier-versoes/`.
                let ativo_local = apagado_ant.is_none() && est_l == "local";
                let descende = !ativo_local || op_descende_de_local(op, &hlc_l, &dev_l);
                let conflito_causal = (ativo_local && !descende) || conflito_pend_ant;
                let ultimo_sync_para_disco = if ativo_local && descende {
                    Some(sha_l.clone())
                } else {
                    ult_sync_l
                };

                conn.execute(
                    "UPDATE sync_arquivos \
                     SET apagado_em = ?1, hlc = ?2, device_id = ?3, estado_local = 'remoto', \
                         staging_baixados = 0, conflito_local_pendente = 0 \
                     WHERE arquivo_uuid = ?4",
                    params![apagado_em, op.hlc, op.device_id, op.entidade_uuid],
                )?;

                let acao = AcaoDiscoArquivoPendente {
                    arquivo_uuid: op.entidade_uuid.clone(),
                    caminho_relativo: caminho_rel.clone(),
                    caminho_anterior: Some(caminho_rel),
                    caminho_local_anterior: caminho_local_efetivo,
                    sha256_total: sha_l,
                    ultimo_sha256_sincronizado: ultimo_sync_para_disco,
                    foi_apagado: true,
                    conflito_causal,
                    device_id_op: op.device_id.clone(),
                };
                if opcoes.adiar_efeitos_disco_arquivos {
                    if let Some(lista) = acoes_disco {
                        lista.push(acao);
                    }
                } else if let Some(dir) = workspace_dir {
                    let backup = crate::sync::arquivos::executar_acao_disco_arquivo_pos_commit(
                        conn, dir, &acao,
                    )?;
                    if backup.is_some() {
                        conflito_salvo = true;
                    }
                }
            }
        }

        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE => {
            let local_hlc: Option<String> = conn
                .query_row(
                    "SELECT hlc FROM workspaces WHERE uuid = ?1",
                    [&op.entidade_uuid],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(hlc_l) = local_hlc {
                if comparar_lww(&hlc_l, device_de_hlc(&hlc_l), &op.hlc, &op.device_id)
                    == Ordering::Greater
                {
                    return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
                }
                conn.execute("DELETE FROM workspaces WHERE uuid = ?1", [&op.entidade_uuid])?;
            }
        }

        outra => return Err(Erro::Invalido(format!("tabela inválida em tombstone: {outra}"))),
    }

    // Limpa entradas mortas de sync_inbox que aguardavam a entidade apagada (ou eram upserts antigos dela).
    limpar_inbox_por_tombstone(conn, &op.tabela, &op.entidade_uuid, &op.hlc, &op.device_id)?;

    if !tombstone_mais_novo && tomb_atual.is_some() {
        Ok(DesfechoUnico::IgnoradaAntigaOuTombstone)
    } else {
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo,
            ramo_conflito_uuid: None,
        })
    }
}

fn dependencia_tombstoned(
    conn: &Connection,
    dep_tabela: &str,
    dep_uuid: &str,
    op_hlc: &str,
    op_dev: &str,
) -> Res<bool> {
    let tomb: Option<(String, String)> = conn
        .query_row(
            "SELECT hlc, device_id FROM sync_tombstones WHERE tabela = ?1 AND entidade_uuid = ?2",
            params![dep_tabela, dep_uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((t_hlc, t_dev)) = tomb {
        if comparar_lww(&t_hlc, &t_dev, op_hlc, op_dev) != Ordering::Less {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Remove referências a `prop_id` em `itens.props`/`props_hlc`, `modelos.props`,
/// `visoes.filtro`/`config` e `propriedades.config` antes de deletar a propriedade por tombstone (C2).
fn limpar_referencias_propriedade_tombstone(conn: &Connection, prop_id: i64) -> Res<()> {
    let rem_tipo = |_: i64| false;
    let rem_prop = |id: i64| id == prop_id;

    // 1. itens.props e itens.props_hlc
    {
        let linhas: Vec<(i64, String, String)> = conn
            .prepare(&format!(
                "SELECT id, props, props_hlc FROM itens \
                 WHERE json_extract(props, '$.\"{prop_id}\"') IS NOT NULL \
                    OR json_extract(props_hlc, '$.\"{prop_id}\"') IS NOT NULL"
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE itens SET props = ?1, props_hlc = ?2 WHERE id = ?3")?;
        for (iid, props_str, phlc_str) in linhas {
            let mut props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
            let mut phlc: Value = serde_json::from_str(&phlc_str).unwrap_or_else(|_| json!({}));
            let m1 = limpar_props_json(&mut props, &rem_prop);
            let m2 = limpar_props_json(&mut phlc, &rem_prop);
            if m1 || m2 {
                upd.execute(params![props.to_string(), phlc.to_string(), iid])?;
            }
        }
        conn.execute("DELETE FROM ligacoes WHERE prop_id = ?1", [prop_id])?;
    }

    // 2. modelos.props
    {
        let linhas: Vec<(i64, String)> = conn
            .prepare("SELECT id, props FROM modelos WHERE props != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE modelos SET props = ?1 WHERE id = ?2")?;
        for (mid, props_str) in linhas {
            let mut props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
            if limpar_props_json(&mut props, &rem_prop) {
                upd.execute(params![props.to_string(), mid])?;
            }
        }
    }

    // 3. visoes.filtro e visoes.config
    {
        let linhas: Vec<(i64, String, String)> = conn
            .prepare("SELECT id, filtro, config FROM visoes WHERE filtro != '{}' OR config != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE visoes SET filtro = ?1, config = ?2 WHERE id = ?3")?;
        for (vid, filtro_str, config_str) in linhas {
            let mut filtro: Value = serde_json::from_str(&filtro_str).unwrap_or_else(|_| json!({}));
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            let m1 = limpar_refs_visao_filtro(&mut filtro, &rem_tipo, &rem_prop);
            let m2 = limpar_refs_visao_config(&mut config, &rem_tipo, &rem_prop);
            if m1 || m2 {
                upd.execute(params![filtro.to_string(), config.to_string(), vid])?;
            }
        }
    }

    // 4. propriedades.config (outras propriedades)
    {
        let linhas: Vec<(i64, String)> = conn
            .prepare("SELECT id, config FROM propriedades WHERE id != ?1 AND config != '{}'")?
            .query_map([prop_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE propriedades SET config = ?1 WHERE id = ?2")?;
        for (pid, config_str) in linhas {
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            if limpar_refs_prop_config(&mut config, &rem_tipo, &rem_prop) {
                upd.execute(params![config.to_string(), pid])?;
            }
        }
    }

    Ok(())
}

/// Remove referências a `tipo_id` em `visoes.filtro`/`config` e `propriedades.config`
/// antes de deletar o tipo por tombstone (C2).
fn limpar_referencias_tipo_tombstone(conn: &Connection, tipo_id: i64) -> Res<()> {
    let rem_tipo = |id: i64| id == tipo_id;
    let rem_prop = |_: i64| false;

    // 1. visoes.filtro e visoes.config
    {
        let linhas: Vec<(i64, String, String)> = conn
            .prepare("SELECT id, filtro, config FROM visoes WHERE filtro != '{}' OR config != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE visoes SET filtro = ?1, config = ?2 WHERE id = ?3")?;
        for (vid, filtro_str, config_str) in linhas {
            let mut filtro: Value = serde_json::from_str(&filtro_str).unwrap_or_else(|_| json!({}));
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            let m1 = limpar_refs_visao_filtro(&mut filtro, &rem_tipo, &rem_prop);
            let m2 = limpar_refs_visao_config(&mut config, &rem_tipo, &rem_prop);
            if m1 || m2 {
                upd.execute(params![filtro.to_string(), config.to_string(), vid])?;
            }
        }
    }

    // 2. propriedades.config
    {
        let linhas: Vec<(i64, String)> = conn
            .prepare("SELECT id, config FROM propriedades WHERE config != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE propriedades SET config = ?1 WHERE id = ?2")?;
        for (pid, config_str) in linhas {
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            if limpar_refs_prop_config(&mut config, &rem_tipo, &rem_prop) {
                upd.execute(params![config.to_string(), pid])?;
            }
        }
    }

    Ok(())
}

fn limpar_inbox_por_tombstone(
    conn: &Connection,
    tabela: &str,
    entidade_uuid: &str,
    tomb_hlc: &str,
    tomb_dev: &str,
) -> Res<()> {
    let candidatas: Vec<(String, String, String, String, String)> = conn
        .prepare("SELECT op_id, dep_tabela, dep_uuid, hlc, op_json FROM sync_inbox")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<_, _>>()?;

    for (op_id, dep_tab, dep_u, hlc, op_json) in candidatas {
        let mesma_dep = dep_tab == tabela && dep_u == entidade_uuid;

        // Hidratação relacional pendente apontando para um item tombstoned morre junto
        if mesma_dep && op_id.starts_with("rel:") {
            conn.execute("DELETE FROM sync_inbox WHERE op_id = ?1", [&op_id])?;
            continue;
        }

        let pend_opt = serde_json::from_str::<SyncOp>(&op_json).ok();
        let mesma_entidade = !mesma_dep
            && pend_opt
                .as_ref()
                .is_some_and(|p| p.tabela == tabela && p.entidade_uuid == entidade_uuid);

        // Para dependências descartáveis (prop_uuid ou tipo_uuid dentro de JSONs/tipo opcional),
        // NÃO remove a op inteira: deixa `drenar_inbox` reaplicar descartando apenas a chave morta (C2).
        if mesma_dep {
            let dep_descartavel = pend_opt.as_ref().is_some_and(|p| {
                (dep_tab == "propriedades"
                    && matches!(p.tabela.as_str(), "itens" | "modelos" | "visoes" | "propriedades"))
                    || (dep_tab == "tipos"
                        && matches!(p.tabela.as_str(), "itens" | "visoes" | "propriedades"))
                    || (dep_tab == "conversa_tarefas" && p.tabela == "conversa_eventos")
            });
            if dep_descartavel {
                continue;
            }
        }

        let dev = device_de_hlc(&hlc);
        if comparar_lww(tomb_hlc, tomb_dev, &hlc, dev) == Ordering::Less {
            continue;
        }
        if mesma_dep || mesma_entidade {
            conn.execute("DELETE FROM sync_inbox WHERE op_id = ?1", [&op_id])?;
        }
    }
    Ok(())
}

// ---------- detecção causal de conflito em texto (§5.2) ----------

fn iso_de_hlc(hlc: &str) -> String {
    if let Ok(parsed) = Hlc::from_str(hlc) {
        if let Some(dt) = chrono::DateTime::from_timestamp_millis(parsed.wall_ms as i64) {
            return dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        }
    }
    "1970-01-01T00:00:00Z".to_string()
}

struct NoCausalTexto {
    hlc: String,
    device_id: String,
    hlc_anterior: Option<String>,
    texto: String,
    autor_nome: String,
    autor_json: String,
}

fn coletar_ancestrais_no(
    nos: &HashMap<String, NoCausalTexto>,
    inicio: &str,
) -> HashSet<String> {
    let mut visitados: HashSet<String> = HashSet::new();
    let mut fila: VecDeque<String> = VecDeque::new();
    visitados.insert(inicio.to_string());
    fila.push_back(inicio.to_string());

    while let Some(atual) = fila.pop_front() {
        let Some(no) = nos.get(&atual) else {
            continue;
        };
        if let Some(ref ant) = no.hlc_anterior {
            if visitados.insert(ant.clone()) {
                fila.push_back(ant.clone());
            }
        }
        // Um único dispositivo sempre escreve em ordem linear: qualquer op anterior do mesmo device é ancestral.
        if !no.device_id.is_empty() {
            for (h_outro, outro) in nos {
                if outro.device_id == no.device_id
                    && comparar_lww(&no.hlc, &no.device_id, &outro.hlc, &outro.device_id)
                        == Ordering::Greater
                    && visitados.insert(h_outro.clone())
                {
                    fila.push_back(h_outro.clone());
                }
            }
        }
    }
    visitados
}

fn caminhar_origem_texto<'a>(
    nos: &'a HashMap<String, NoCausalTexto>,
    inicio: &'a NoCausalTexto,
) -> &'a NoCausalTexto {
    let mut atual = inicio;
    let mut vistos: HashSet<&str> = HashSet::new();
    vistos.insert(&atual.hlc);

    while let Some(ref ant_hlc) = atual.hlc_anterior {
        if !vistos.insert(ant_hlc.as_str()) {
            break;
        }
        let Some(pai) = nos.get(ant_hlc) else {
            break;
        };
        if pai.texto == atual.texto {
            atual = pai;
        } else {
            break;
        }
    }
    atual
}

/// Reconcilia deterministicamente as versões de conflito (`conflito = 1`) de um item ou nota
/// como função pura do DAG causal de `upsert`s em `sync_ops` (§5.2).
///
/// - Converge para o mesmo conjunto exato de versões de conflito em qualquer ordem de entrega.
/// - Retrata automaticamente falsos conflitos temporários quando um elo intermediário chega atrasado.
/// - Ignora edições exclusivamente de metadados/propriedades que não alteraram o texto.
/// - Retorna `true` se ao menos uma nova versão de conflito foi inserida nesta chamada.
#[allow(clippy::too_many_arguments)]
fn reconciliar_versoes_conflito(
    conn: &Connection,
    tabela: &str,
    alvo: &str,
    alvo_id: i64,
    entidade_uuid: &str,
    hlc_local: &str,
    texto_local: &str,
    autor_local_nome: &str,
    autor_local_json: &str,
    op_atual: &SyncOp,
    texto_op: &str,
    autor_op_nome: &str,
    autor_op_json: &str,
) -> Res<bool> {
    let campo_texto = if tabela == "itens" { "corpo" } else { "texto" };
    let mut nos: HashMap<String, NoCausalTexto> = HashMap::new();

    // 1. Carrega todos os upserts conhecidos da entidade a partir de sync_ops
    let mut st = conn.prepare(
        "SELECT device_id, hlc, contexto_causal, payload, autor_json FROM sync_ops \
         WHERE tabela = ?1 AND entidade_uuid = ?2 AND tipo_op = 'upsert'",
    )?;
    let linhas = st.query_map(params![tabela, entidade_uuid], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;

    for linha in linhas {
        let (dev, hlc, ctx_str, pay_str, op_autor_str) = linha?;
        if hlc.trim().is_empty() {
            continue;
        }
        let ctx: Value = serde_json::from_str(&ctx_str).unwrap_or_else(|_| json!({}));
        let pay: Value = serde_json::from_str(&pay_str).unwrap_or_else(|_| json!({}));
        let hlc_anterior = ctx
            .get("hlc_anterior")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from);
        let texto = campo_str_ou(&pay, campo_texto, "");
        let autor_json = match pay.get("autor_json") {
            Some(v) if v.is_object() && !v.as_object().unwrap().is_empty() => v.to_string(),
            Some(Value::String(s)) if !s.trim().is_empty() && s.trim() != "{}" => s.clone(),
            _ => op_autor_str,
        };
        let dev_efetivo = if dev.trim().is_empty() {
            device_de_hlc(&hlc).to_string()
        } else {
            dev
        };
        let autor_nome = if tabela == "notas" {
            campo_str(&pay, "autor")
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
                .unwrap_or_else(|| extrair_handle_autor(&autor_json, &dev_efetivo))
        } else {
            extrair_handle_autor(&autor_json, &dev_efetivo)
        };
        nos.insert(
            hlc.clone(),
            NoCausalTexto {
                hlc,
                device_id: dev_efetivo,
                hlc_anterior,
                texto,
                autor_nome,
                autor_json,
            },
        );
    }

    // 2. Inclui o estado local atual se ainda não constar em sync_ops (ex.: registro semeado diretamente em teste)
    if !hlc_local.trim().is_empty() && !nos.contains_key(hlc_local) {
        let dev_local = device_de_hlc(hlc_local).to_string();
        nos.insert(
            hlc_local.to_string(),
            NoCausalTexto {
                hlc: hlc_local.to_string(),
                device_id: dev_local,
                hlc_anterior: None,
                texto: texto_local.to_string(),
                autor_nome: autor_local_nome.to_string(),
                autor_json: autor_local_json.to_string(),
            },
        );
    }

    // 3. Inclui a operação atual sendo aplicada (que só é gravada em sync_ops após aplicar_upsert)
    let op_hlc_anterior = op_atual
        .contexto_causal
        .get("hlc_anterior")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(String::from);
    nos.insert(
        op_atual.hlc.clone(),
        NoCausalTexto {
            hlc: op_atual.hlc.clone(),
            device_id: op_atual.device_id.clone(),
            hlc_anterior: op_hlc_anterior,
            texto: texto_op.to_string(),
            autor_nome: autor_op_nome.to_string(),
            autor_json: autor_op_json.to_string(),
        },
    );

    if nos.len() < 2 {
        conn.execute(
            "DELETE FROM versoes WHERE alvo = ?1 AND alvo_id = ?2 AND conflito = 1",
            params![alvo, alvo_id],
        )?;
        return Ok(false);
    }

    // 4. Vencedor LWW global
    let vencedor = nos
        .values()
        .max_by(|a, b| comparar_lww(&a.hlc, &a.device_id, &b.hlc, &b.device_id))
        .unwrap();

    // 5. Pré-calcula ancestrais de cada nó para achar cabeças causais (elementos maximais do DAG)
    let mut ancestrais_por_no: HashMap<&str, HashSet<String>> = HashMap::with_capacity(nos.len());
    for hlc in nos.keys() {
        ancestrais_por_no.insert(hlc.as_str(), coletar_ancestrais_no(&nos, hlc));
    }

    let mut cabecas: Vec<&NoCausalTexto> = Vec::new();
    for no in nos.values() {
        let superado = nos.values().any(|outro| {
            outro.hlc != no.hlc
                && ancestrais_por_no
                    .get(outro.hlc.as_str())
                    .is_some_and(|anc| anc.contains(&no.hlc))
        });
        if !superado {
            cabecas.push(no);
        }
    }

    // Cadeia direta de hlc_anterior a partir do vencedor (para escolher ponto de bifurcação estável)
    let mut cadeia_vencedor: Vec<&NoCausalTexto> = Vec::new();
    {
        let mut cursor = Some(vencedor);
        let mut vistos_cad: HashSet<&str> = HashSet::new();
        while let Some(c) = cursor {
            if !vistos_cad.insert(&c.hlc) {
                break;
            }
            cadeia_vencedor.push(c);
            cursor = c.hlc_anterior.as_deref().and_then(|ant| nos.get(ant));
        }
    }

    let ancestrais_w = &ancestrais_por_no[vencedor.hlc.as_str()];
    let mut esperados: HashMap<String, &NoCausalTexto> = HashMap::new();

    for cab in cabecas {
        if cab.hlc == vencedor.hlc {
            continue;
        }
        let origem = caminhar_origem_texto(&nos, cab);
        if origem.texto == vencedor.texto {
            continue;
        }
        if ancestrais_w.contains(&origem.hlc) {
            continue;
        }

        let anc_origem = &ancestrais_por_no[origem.hlc.as_str()];
        // Escolhe o nó mais antigo na cadeia do vencedor que supera `origem` e não é ancestral de `origem`
        let ref_vencedor = cadeia_vencedor
            .iter()
            .rev()
            .copied()
            .find(|c| {
                !anc_origem.contains(&c.hlc)
                    && comparar_lww(&c.hlc, &c.device_id, &origem.hlc, &origem.device_id)
                        == Ordering::Greater
            })
            .unwrap_or(vencedor);

        let uuid_conf = uuid_versao_conflito(tabela, entidade_uuid, &ref_vencedor.hlc, &origem.hlc);
        esperados.insert(uuid_conf, origem);
    }

    // 6. Sincroniza tabela `versoes` (somente linhas `conflito = 1` deste alvo)
    let existentes: Vec<String> = conn
        .prepare(
            "SELECT COALESCE(uuid, '') FROM versoes \
             WHERE alvo = ?1 AND alvo_id = ?2 AND conflito = 1",
        )?
        .query_map(params![alvo, alvo_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let existentes_set: HashSet<String> = existentes.iter().cloned().collect();

    for u_ex in &existentes {
        if !esperados.contains_key(u_ex) {
            conn.execute(
                "DELETE FROM versoes WHERE alvo = ?1 AND alvo_id = ?2 AND conflito = 1 AND uuid = ?3",
                params![alvo, alvo_id, u_ex],
            )?;
        }
    }

    let mut inseriu_novo = false;
    for (uuid_conf, origem) in esperados {
        if !existentes_set.contains(&uuid_conf) {
            let criado_em = iso_de_hlc(&origem.hlc);
            let inseridas = conn.execute(
                "INSERT INTO versoes \
                 (uuid, alvo, alvo_id, conteudo, autor, autor_json, conflito, conflito_origem, criado_em, hlc) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9) \
                 ON CONFLICT(uuid) WHERE uuid IS NOT NULL DO NOTHING",
                params![
                    uuid_conf,
                    alvo,
                    alvo_id,
                    origem.texto,
                    origem.autor_nome,
                    origem.autor_json,
                    origem.device_id,
                    criado_em,
                    origem.hlc,
                ],
            )?;
            if inseridas > 0 {
                inseriu_novo = true;
            }
        }
    }

    Ok(inseriu_novo)
}

// ---------- resolução determinística de colisões UNIQUE (§5.5) ----------

fn retirar_sufixo_numerico(nome: &str) -> &str {
    if let Some(sem_fecha) = nome.strip_suffix(')') {
        if let Some((base, num)) = sem_fecha.rsplit_once(" (") {
            if !base.is_empty() && !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                return base;
            }
        }
    }
    nome
}

/// Resolve determinísticamente colisão de `UNIQUE` em `tipos.nome`, `propriedades.nome` ou `consultas.nome`,
/// garantindo ordem LWW estrita mesmo sob colisões simultâneas de 3 ou mais réplicas (§5.5).
/// Retorna o nome final que a entidade sendo aplicada (`entidade_uuid`) deve usar.
fn resolver_colisao_nome(
    conn: &Connection,
    tabela: &str,
    nocase: bool,
    entidade_uuid: &str,
    nome_desejado: &str,
    op_hlc: &str,
    op_dev: &str,
) -> Res<String> {
    let sql_busca = if nocase {
        format!(
            "SELECT id, COALESCE(uuid, ''), nome, hlc FROM {tabela} \
             WHERE nome = ?1 COLLATE NOCASE AND COALESCE(uuid, '') != ?2 LIMIT 1"
        )
    } else {
        format!(
            "SELECT id, COALESCE(uuid, ''), nome, hlc FROM {tabela} \
             WHERE nome = ?1 AND COALESCE(uuid, '') != ?2 LIMIT 1"
        )
    };

    let mut candidato = nome_desejado.to_string();
    let mut sufixo = 2u64;

    loop {
        let colidido: Option<(i64, String, String, String)> = conn
            .query_row(&sql_busca, params![candidato, entidade_uuid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;

        let Some((outro_id, outro_uuid, outro_nome, outro_hlc)) = colidido else {
            return Ok(candidato);
        };

        let cmp = comparar_lww(op_hlc, op_dev, &outro_hlc, device_de_hlc(&outro_hlc))
            .then_with(|| entidade_uuid.cmp(&outro_uuid));

        if cmp == Ordering::Greater {
            // Entidade recebida vence este slot: desloca a existente perdedora para o próximo slot em ordem LWW
            let base_outro = retirar_sufixo_numerico(&outro_nome).to_string();
            let temp_nome = format!("__sync_tmp_{outro_id}_{outro_uuid}");
            let sql_upd = format!("UPDATE {tabela} SET nome = ?1 WHERE id = ?2");
            conn.execute(&sql_upd, params![temp_nome, outro_id])?;

            let novo_outro = deslocar_nome_perdedor(
                conn,
                tabela,
                nocase,
                outro_id,
                &outro_uuid,
                &base_outro,
                &outro_hlc,
                device_de_hlc(&outro_hlc),
                sufixo,
            )?;
            conn.execute(&sql_upd, params![novo_outro, outro_id])?;
            return Ok(candidato);
        } else {
            // Existente vence este slot: entidade recebida tenta o próximo sufixo
            candidato = format!("{nome_desejado} ({sufixo})");
            sufixo += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn deslocar_nome_perdedor(
    conn: &Connection,
    tabela: &str,
    nocase: bool,
    atual_id: i64,
    atual_uuid: &str,
    nome_base: &str,
    atual_hlc: &str,
    atual_dev: &str,
    sufixo_inicial: u64,
) -> Res<String> {
    let sql_busca = if nocase {
        format!(
            "SELECT id, COALESCE(uuid, ''), nome, hlc FROM {tabela} \
             WHERE nome = ?1 COLLATE NOCASE AND id != ?2 LIMIT 1"
        )
    } else {
        format!(
            "SELECT id, COALESCE(uuid, ''), nome, hlc FROM {tabela} \
             WHERE nome = ?1 AND id != ?2 LIMIT 1"
        )
    };
    let sql_upd = format!("UPDATE {tabela} SET nome = ?1 WHERE id = ?2");

    let mut sufixo = sufixo_inicial;
    loop {
        let candidato = format!("{nome_base} ({sufixo})");
        let colidido: Option<(i64, String, String, String)> = conn
            .query_row(&sql_busca, params![candidato, atual_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;

        let Some((outro_id, outro_uuid, outro_nome, outro_hlc)) = colidido else {
            return Ok(candidato);
        };

        let cmp = comparar_lww(atual_hlc, atual_dev, &outro_hlc, device_de_hlc(&outro_hlc))
            .then_with(|| atual_uuid.cmp(&outro_uuid));

        if cmp == Ordering::Greater {
            let base_outro = retirar_sufixo_numerico(&outro_nome).to_string();
            let temp_nome = format!("__sync_tmp_{outro_id}_{outro_uuid}");
            conn.execute(&sql_upd, params![temp_nome, outro_id])?;
            let novo_outro = deslocar_nome_perdedor(
                conn,
                tabela,
                nocase,
                outro_id,
                &outro_uuid,
                &base_outro,
                &outro_hlc,
                device_de_hlc(&outro_hlc),
                sufixo + 1,
            )?;
            conn.execute(&sql_upd, params![novo_outro, outro_id])?;
            return Ok(candidato);
        } else {
            sufixo += 1;
        }
    }
}

fn gerar_codigo_colisao(
    conn: &Connection,
    uuid_perdedor: &str,
    codigo_colidido: &str,
) -> Res<String> {
    for nonce in 0u64.. {
        let entrada = if nonce == 0 {
            format!("colisao-codigo\0{uuid_perdedor}\0{codigo_colidido}")
        } else {
            format!("colisao-codigo\0{uuid_perdedor}\0{codigo_colidido}\0{nonce}")
        };
        let hex = blake3::hash(entrada.as_bytes()).to_hex();
        let candidato = hex[..7].to_string();
        if candidato == codigo_colidido {
            continue;
        }
        let ocupado: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM itens WHERE codigo = ?1 AND COALESCE(uuid, '') != ?2)",
            params![candidato, uuid_perdedor],
            |r| r.get(0),
        )?;
        if !ocupado {
            return Ok(candidato);
        }
    }
    Err(Erro::Invalido(
        "não consegui derivar código alternativo livre após colisão".into(),
    ))
}

/// Atualiza referências ao `codigo_antigo` em propriedades de espécie `relacao` de `itens.props`
/// e reindexa `mencoes` nos itens alterados.
fn atualizar_relacoes_e_mencoes_codigo(
    conn: &Connection,
    codigo_antigo: &str,
    codigo_novo: &str,
) -> Res<()> {
    let props_relacao: Vec<String> = conn
        .prepare("SELECT CAST(id AS TEXT) FROM propriedades WHERE especie = 'relacao'")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;

    if !props_relacao.is_empty() {
        let rel_set: HashSet<&str> = props_relacao.iter().map(String::as_str).collect();
        let itens_candidatos: Vec<(i64, String)> = conn
            .prepare("SELECT id, props FROM itens WHERE props LIKE ?1")?
            .query_map([format!("%{codigo_antigo}%")], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;

        let mut upd = conn.prepare("UPDATE itens SET props = ?1 WHERE id = ?2")?;
        for (iid, props_str) in itens_candidatos {
            let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&props_str) else {
                continue;
            };
            let mut mudou = false;
            for (k, v) in obj.iter_mut() {
                if !rel_set.contains(k.as_str()) {
                    continue;
                }
                match v {
                    Value::Array(arr) => {
                        for elem in arr.iter_mut() {
                            if elem.as_str().is_some_and(|s| s.eq_ignore_ascii_case(codigo_antigo))
                            {
                                *elem = Value::String(codigo_novo.to_string());
                                mudou = true;
                            }
                        }
                    }
                    Value::String(s) if s.eq_ignore_ascii_case(codigo_antigo) => {
                        *s = codigo_novo.to_string();
                        mudou = true;
                    }
                    _ => {}
                }
            }
            if mudou {
                upd.execute(params![Value::Object(obj).to_string(), iid])?;
                db::indexar_mencoes(conn, iid)?;
            }
        }
    }

    // Reindexa menções de quaisquer itens que citavam o código antigo
    let mencionadores: Vec<i64> = conn
        .prepare("SELECT DISTINCT item_id FROM mencoes WHERE codigo = ?1")?
        .query_map([codigo_antigo.to_lowercase()], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for iid in mencionadores {
        db::indexar_mencoes(conn, iid)?;
    }

    Ok(())
}

/// Resolve deterministicamente colisão de `UNIQUE` em `itens.codigo` de forma **imutável**
/// por `(criado_em ASC, uuid ASC)` (M8): o item criado primeiro mantém o código e nunca perde
/// após edições futuras. Retorna o código final para o item sendo aplicado (`entidade_uuid`).
fn resolver_colisao_codigo_item(
    conn: &Connection,
    entidade_uuid: &str,
    codigo_desejado: Option<&str>,
    criado_em_recebido: &str,
) -> Res<Option<String>> {
    let Some(cod) = codigo_desejado.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };

    let colidido: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, COALESCE(uuid, ''), criado_em FROM itens \
             WHERE codigo = ?1 AND COALESCE(uuid, '') != ?2 LIMIT 1",
            params![cod, entidade_uuid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;

    let Some((outro_id, outro_uuid, outro_criado_em)) = colidido else {
        return Ok(Some(cod.to_string()));
    };

    // Quem tem `(criado_em, uuid)` MENOR foi criado primeiro e mantém o código original.
    let recebido_vence = (criado_em_recebido, entidade_uuid)
        .cmp(&(outro_criado_em.as_str(), outro_uuid.as_str()))
        == Ordering::Less;

    if recebido_vence {
        // Item recebido foi criado primeiro: item existente perdedor recebe novo código determinístico
        let novo_cod = gerar_codigo_colisao(conn, &outro_uuid, cod)?;
        conn.execute(
            "UPDATE itens SET codigo = ?1 WHERE id = ?2",
            params![novo_cod, outro_id],
        )?;
        atualizar_relacoes_e_mencoes_codigo(conn, cod, &novo_cod)?;
        db::indexar_mencoes(conn, outro_id)?;
        Ok(Some(cod.to_string()))
    } else {
        // Item existente foi criado primeiro: item recebido recebe novo código determinístico
        let novo_cod = gerar_codigo_colisao(conn, entidade_uuid, cod)?;
        Ok(Some(novo_cod))
    }
}

/// Garante que haja no máximo um modelo com `padrao = 1` por `tipo_id`, desempatando por `(HLC DESC, device_id DESC)`.
fn desempatar_modelo_padrao(
    conn: &Connection,
    tipo_id: i64,
    modelo_id: i64,
    modelo_uuid: &str,
    modelo_hlc: &str,
    modelo_dev: &str,
) -> Res<()> {
    let outros: Vec<(i64, String, String)> = conn
        .prepare(
            "SELECT id, COALESCE(uuid, ''), hlc FROM modelos \
             WHERE tipo_id = ?1 AND padrao = 1 AND id != ?2 AND apagado_em IS NULL",
        )?
        .query_map(params![tipo_id, modelo_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;

    let mut atual_perdeu = false;
    for (outro_id, outro_uuid, outro_hlc) in outros {
        let cmp = comparar_lww(
            modelo_hlc,
            modelo_dev,
            &outro_hlc,
            device_de_hlc(&outro_hlc),
        )
        .then_with(|| modelo_uuid.cmp(&outro_uuid));

        if cmp == Ordering::Greater {
            conn.execute("UPDATE modelos SET padrao = 0 WHERE id = ?1", [outro_id])?;
        } else {
            atual_perdeu = true;
        }
    }

    if atual_perdeu {
        conn.execute("UPDATE modelos SET padrao = 0 WHERE id = ?1", [modelo_id])?;
    }

    Ok(())
}

// ---------- merge por propriedade em itens.props (§5.2) ----------

/// Indica se um valor de propriedade em `itens.props` está efetivamente vazio (`None`, `null` ou `[]`).
fn prop_valor_vazio(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

/// Desempate comutativo, associativo e idempotente para valores de uma propriedade quando
/// `props_hlc` empata (`Ordering::Equal`):
/// - nunca deixa `null`/`[]` vencer um valor não vazio;
/// - se ambos são arrays não vazios, faz união determinística ordenada;
/// - caso contrário, desempate determinístico por representação JSON.
fn desempatar_valor_prop_igual(local: Option<&Value>, remoto: Option<&Value>) -> Option<Value> {
    match (local, remoto) {
        (None, None) => None,
        (Some(vl), None) => Some(vl.clone()),
        (None, Some(vr)) => Some(vr.clone()),
        (Some(vl), Some(vr)) => {
            let l_vazio = prop_valor_vazio(Some(vl));
            let r_vazio = prop_valor_vazio(Some(vr));
            if l_vazio && !r_vazio {
                return Some(vr.clone());
            }
            if !l_vazio && r_vazio {
                return Some(vl.clone());
            }
            if let (Value::Array(al), Value::Array(ar)) = (vl, vr) {
                if !al.is_empty() && !ar.is_empty() {
                    if al == ar {
                        return Some(Value::Array(al.clone()));
                    }
                    let mut uniao = std::collections::BTreeMap::new();
                    for item in al.iter().chain(ar.iter()) {
                        uniao.insert(item.to_string(), item.clone());
                    }
                    return Some(Value::Array(uniao.into_values().collect()));
                }
            }
            if vr.to_string() > vl.to_string() {
                Some(vr.clone())
            } else {
                Some(vl.clone())
            }
        }
    }
}

/// Mescla `props` e `props_hlc` chave por chave comparando o HLC de cada propriedade via LWW.
/// Suporta adição, edição e remoção concorrentes com convergência independente da ordem de entrega.
fn mesclar_props_e_hlc(
    props_local: &Map<String, Value>,
    phlc_local: &Map<String, Value>,
    hlc_linha_local: &str,
    props_remoto: &Map<String, Value>,
    phlc_remoto: &Map<String, Value>,
    hlc_linha_remoto: &str,
    dev_remoto: &str,
) -> (Map<String, Value>, Map<String, Value>) {
    let mut todas_chaves: HashSet<String> = HashSet::new();
    for k in props_local
        .keys()
        .chain(phlc_local.keys())
        .chain(props_remoto.keys())
        .chain(phlc_remoto.keys())
    {
        todas_chaves.insert(k.clone());
    }

    let mut props_out = Map::new();
    let mut phlc_out = Map::new();

    for k in todas_chaves {
        let h_local = phlc_local
            .get(&k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if props_local.contains_key(&k) {
                    hlc_linha_local
                } else {
                    ""
                }
            });
        let h_remoto = phlc_remoto
            .get(&k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if props_remoto.contains_key(&k) {
                    hlc_linha_remoto
                } else {
                    ""
                }
            });

        let d_local = device_de_hlc(h_local);
        let d_remoto = if h_remoto.is_empty() {
            ""
        } else {
            device_de_hlc_ou(h_remoto, dev_remoto)
        };

        let cmp = comparar_lww(h_remoto, d_remoto, h_local, d_local);
        match cmp {
            Ordering::Greater => {
                if !h_remoto.is_empty() {
                    phlc_out.insert(k.clone(), Value::String(h_remoto.to_string()));
                }
                if let Some(v) = props_remoto.get(&k) {
                    props_out.insert(k, v.clone());
                }
            }
            Ordering::Less => {
                if !h_local.is_empty() {
                    phlc_out.insert(k.clone(), Value::String(h_local.to_string()));
                }
                if let Some(v) = props_local.get(&k) {
                    props_out.insert(k, v.clone());
                }
            }
            Ordering::Equal => {
                if !h_local.is_empty() {
                    phlc_out.insert(k.clone(), Value::String(h_local.to_string()));
                } else if !h_remoto.is_empty() {
                    phlc_out.insert(k.clone(), Value::String(h_remoto.to_string()));
                }
                if let Some(v) = desempatar_valor_prop_igual(props_local.get(&k), props_remoto.get(&k))
                {
                    props_out.insert(k, v);
                }
            }
        }
    }

    (props_out, phlc_out)
}

// ---------- despacho de upsert para as 12 tabelas de domínio ----------

fn aplicar_upsert(
    conn: &Connection,
    op: &SyncOp,
    workspace_dir: Option<&Path>,
    opcoes: &OpcoesAplicacao,
    acoes_disco: Option<&mut Vec<AcaoDiscoArquivoPendente>>,
) -> ResTrad<DesfechoUnico> {
    // A2: Valida política de `Companion` em `sync_arquivos` antes de qualquer outra checagem.
    if op.tabela == "sync_arquivos" && opcoes.restringir_arquivos_somente_itens {
        let caminho_novo = campo_str(&op.payload, "caminho_relativo").unwrap_or("");
        if !caminho_estritamente_sob_itens(caminho_novo) {
            return Err(ErroTraducao::Invalido(format!(
                "{PREFIXO_NAO_AUTORIZADO}companion só pode sincronizar 'sync_arquivos' sob 'itens/': '{caminho_novo}'"
            )));
        }
        let caminho_existente: Option<String> = conn
            .query_row(
                "SELECT caminho_relativo FROM sync_arquivos WHERE arquivo_uuid = ?1",
                [&op.entidade_uuid],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(cam_ant) = caminho_existente
            && !caminho_estritamente_sob_itens(&cam_ant)
        {
            return Err(ErroTraducao::Invalido(format!(
                "{PREFIXO_NAO_AUTORIZADO}companion não pode alterar arquivo pré-existente fora de 'itens/': '{cam_ant}'"
            )));
        }
    }

    if bloqueado_por_anti_ressurreicao(conn, op)? {
        return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
    }

    match op.tabela.as_str() {
        "tipos" => aplicar_upsert_tipos(conn, op),
        "propriedades" => aplicar_upsert_propriedades(conn, op),
        "tipo_propriedades" => aplicar_upsert_tipo_propriedades(conn, op),
        "modelos" => aplicar_upsert_modelos(conn, op),
        "itens" => aplicar_upsert_itens(conn, op, workspace_dir),
        "notas" => aplicar_upsert_notas(conn, op),
        "visoes" => aplicar_upsert_visoes(conn, op),
        "versoes" => aplicar_upsert_versoes(conn, op),
        "consultas" => aplicar_upsert_consultas(conn, op),
        "conversas" => aplicar_upsert_conversas(conn, op),
        "conversa_eventos" => aplicar_upsert_conversa_eventos(conn, op, workspace_dir),
        "conversa_tarefas" => aplicar_upsert_conversa_tarefas(conn, op, workspace_dir),
        "sync_arquivos" => aplicar_upsert_sync_arquivos(conn, op, workspace_dir, opcoes, acoes_disco),
        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE => aplicar_upsert_bancadas(conn, op),
        outra => Err(ErroTraducao::Invalido(format!(
            "tabela não suportada: {outra}"
        ))),
    }
}

// 1. tipos
fn aplicar_upsert_tipos(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let nome_raw = campo_str_ou(p, "nome", "");
    let icone = campo_str_ou(p, "icone", "📄");
    let cor = campo_str_opt(p, "cor");
    let ordem = campo_i64_ou(p, "ordem", 0);
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());
    let apagado_em = campo_str_opt(p, "apagado_em");

    let existente: Option<(i64, String)> = conn
        .query_row("SELECT id, hlc FROM tipos WHERE uuid = ?1", [uuid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;

    if let Some((id, hlc_local)) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        let nome = resolver_colisao_nome(
            conn,
            "tipos",
            true,
            uuid,
            &nome_raw,
            &op.hlc,
            &op.device_id,
        )?;
        conn.execute(
            "UPDATE tipos SET nome = ?1, icone = ?2, cor = ?3, ordem = ?4, \
             criado_em = ?5, hlc = ?6, apagado_em = ?7 WHERE id = ?8",
            params![nome, icone, cor, ordem, criado_em, op.hlc, apagado_em, id],
        )?;
    } else {
        let nome = resolver_colisao_nome(
            conn,
            "tipos",
            true,
            uuid,
            &nome_raw,
            &op.hlc,
            &op.device_id,
        )?;
        conn.execute(
            "INSERT INTO tipos (uuid, nome, icone, cor, ordem, criado_em, hlc, apagado_em) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![uuid, nome, icone, cor, ordem, criado_em, op.hlc, apagado_em],
        )?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 2. propriedades
fn aplicar_upsert_propriedades(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let nome_raw = campo_str_ou(p, "nome", "");
    let especie = campo_str_ou(p, "especie", "texto");
    let opcoes = p.get("opcoes").cloned().unwrap_or_else(|| json!([]));
    let config_raw = p.get("config").cloned().unwrap_or_else(|| json!({}));
    let config_local = prop_config_para_local_tolerante(conn, &config_raw, Some(&op.hlc))?;
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());
    let apagado_em = campo_str_opt(p, "apagado_em");

    let existente: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, hlc FROM propriedades WHERE uuid = ?1",
            [uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    if let Some((id, hlc_local)) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        let nome = resolver_colisao_nome(
            conn,
            "propriedades",
            true,
            uuid,
            &nome_raw,
            &op.hlc,
            &op.device_id,
        )?;
        conn.execute(
            "UPDATE propriedades SET nome = ?1, especie = ?2, opcoes = ?3, config = ?4, \
             criado_em = ?5, hlc = ?6, apagado_em = ?7 WHERE id = ?8",
            params![
                nome,
                especie,
                opcoes.to_string(),
                config_local.to_string(),
                criado_em,
                op.hlc,
                apagado_em,
                id
            ],
        )?;
    } else {
        let nome = resolver_colisao_nome(
            conn,
            "propriedades",
            true,
            uuid,
            &nome_raw,
            &op.hlc,
            &op.device_id,
        )?;
        conn.execute(
            "INSERT INTO propriedades (uuid, nome, especie, opcoes, config, criado_em, hlc, apagado_em) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                uuid,
                nome,
                especie,
                opcoes.to_string(),
                config_local.to_string(),
                criado_em,
                op.hlc,
                apagado_em
            ],
        )?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 3. tipo_propriedades
fn aplicar_upsert_tipo_propriedades(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let (tipo_id, prop_id) = match (campo_str(p, "tipo_uuid"), campo_str(p, "propriedade_uuid")) {
        (Some(tu), Some(pu)) if !tu.is_empty() && !pu.is_empty() => (
            exigir_id_de_uuid(conn, "tipos", tu)?,
            exigir_id_de_uuid(conn, "propriedades", pu)?,
        ),
        _ => tipo_prop_chave_para_local(conn, &op.entidade_uuid)?,
    };

    let ordem = campo_i64_ou(p, "ordem", 0);
    let opcoes: Option<String> = match p.get("opcoes") {
        Some(Value::Null) | None => None,
        Some(v) => Some(v.to_string()),
    };
    let apagado_em = campo_str_opt(p, "apagado_em");

    let existente: Option<String> = conn
        .query_row(
            "SELECT hlc FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2",
            params![tipo_id, prop_id],
            |r| r.get(0),
        )
        .optional()?;

    if let Some(hlc_local) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
    }

    conn.execute(
        "INSERT INTO tipo_propriedades (tipo_id, propriedade_id, ordem, opcoes, hlc, apagado_em) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(tipo_id, propriedade_id) DO UPDATE SET \
             ordem = excluded.ordem, \
             opcoes = excluded.opcoes, \
             hlc = excluded.hlc, \
             apagado_em = excluded.apagado_em",
        params![tipo_id, prop_id, ordem, opcoes, op.hlc, apagado_em],
    )?;

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 4. modelos
fn aplicar_upsert_modelos(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let tipo_uuid = campo_str(p, "tipo_uuid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroTraducao::Invalido("modelos sem tipo_uuid".into()))?;
    let tipo_id = exigir_id_de_uuid(conn, "tipos", tipo_uuid)?;
    let nome = campo_str_ou(p, "nome", "");
    let titulo = campo_str_ou(p, "titulo", "");
    let corpo = campo_str_ou(p, "corpo", "");
    let props_raw = p.get("props").cloned().unwrap_or_else(|| json!({}));
    let (props_local, _) = props_para_local_completo(conn, &props_raw, Some(&op.hlc))?;
    let padrao = campo_bool_i64(p, "padrao", false);
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());
    let apagado_em = campo_str_opt(p, "apagado_em");

    let existente: Option<(i64, String)> = conn
        .query_row("SELECT id, hlc FROM modelos WHERE uuid = ?1", [uuid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;

    let modelo_id = if let Some((id, hlc_local)) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        conn.execute(
            "UPDATE modelos SET tipo_id = ?1, nome = ?2, titulo = ?3, corpo = ?4, \
             props = ?5, padrao = ?6, criado_em = ?7, hlc = ?8, apagado_em = ?9 WHERE id = ?10",
            params![
                tipo_id,
                nome,
                titulo,
                corpo,
                props_local.to_string(),
                padrao,
                criado_em,
                op.hlc,
                apagado_em,
                id
            ],
        )?;
        id
    } else {
        conn.execute(
            "INSERT INTO modelos (uuid, tipo_id, nome, titulo, corpo, props, padrao, criado_em, hlc, apagado_em) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                uuid,
                tipo_id,
                nome,
                titulo,
                corpo,
                props_local.to_string(),
                padrao,
                criado_em,
                op.hlc,
                apagado_em
            ],
        )?;
        conn.last_insert_rowid()
    };

    if padrao != 0 && apagado_em.is_none() {
        desempatar_modelo_padrao(conn, tipo_id, modelo_id, uuid, &op.hlc, &op.device_id)?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 5. itens (props_hlc merge, conflito causal de corpo, colisão de codigo, FTS5/ligacoes/mencoes)
fn aplicar_upsert_itens(
    conn: &Connection,
    op: &SyncOp,
    workspace_dir: Option<&Path>,
) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let codigo_raw = campo_str_opt(p, "codigo");
    let titulo = campo_str_ou(p, "titulo", "");
    let tipo_id = match campo_str(p, "tipo_uuid").filter(|s| !s.is_empty()) {
        Some(tu) => resolver_id_tolerante(conn, "tipos", tu, Some(&op.hlc))?,
        None => None,
    };
    let corpo = campo_str_ou(p, "corpo", "");
    let pasta = match campo_str_opt(p, "pasta") {
        Some(s) if !s.is_empty() => {
            let loc = relativo_para_local(&s, workspace_dir)?;
            if loc.is_empty() { None } else { Some(loc) }
        }
        Some(_) => None,
        None => None,
    };
    let props_raw = p.get("props").cloned().unwrap_or_else(|| json!({}));
    let (props_remoto_val, relacoes_pendentes) =
        props_para_local_completo(conn, &props_raw, Some(&op.hlc))?;
    let props_hlc_raw = p.get("props_hlc").cloned().unwrap_or_else(|| json!({}));
    let props_hlc_remoto_val =
        props_hlc_para_local_tolerante(conn, &props_hlc_raw, Some(&op.hlc))?;
    let favorito = campo_bool_i64(p, "favorito", false);
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());
    let atualizado_em = campo_str_ou(p, "atualizado_em", &criado_em);
    let apagado_em = campo_str_opt(p, "apagado_em");
    let autor_json_remoto = serializar_autor_payload(p, &op.autor)?;

    let existente = conn
        .query_row(
            "SELECT id, codigo, corpo, props, props_hlc, hlc, autor_json \
             FROM itens WHERE uuid = ?1",
            [uuid],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            },
        )
        .optional()?;

    let Some((id, codigo_local, corpo_local, props_local_str, phlc_local_str, hlc_local, autor_local_json)) =
        existente
    else {
        // Inserção de novo item (nunca bloqueia em relações pendentes — C3)
        let codigo_final =
            resolver_colisao_codigo_item(conn, uuid, codigo_raw.as_deref(), &criado_em)?;
        conn.execute(
            "INSERT INTO itens \
             (uuid, codigo, titulo, tipo_id, corpo, pasta, props, props_hlc, favorito, \
              criado_em, atualizado_em, apagado_em, hlc, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                uuid,
                codigo_final,
                titulo,
                tipo_id,
                corpo,
                pasta,
                props_remoto_val.to_string(),
                props_hlc_remoto_val.to_string(),
                favorito,
                criado_em,
                atualizado_em,
                apagado_em,
                op.hlc,
                autor_json_remoto,
            ],
        )?;
        let novo_id = conn.last_insert_rowid();
        db::indexar_mencoes(conn, novo_id)?;

        // Registra hidratações pendentes em sync_inbox para alvos relacionais que ainda não chegaram
        for pend in &relacoes_pendentes {
            let prop_hlc = props_hlc_raw
                .get(&pend.prop_uuid)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&op.hlc);
            let prop_dev = device_de_hlc_ou(prop_hlc, &op.device_id);
            enfileirar_hidratacao_relacao(conn, op, uuid, pend, prop_hlc, prop_dev)?;
        }

        return Ok(DesfechoUnico::Aplicada {
            conflito_salvo: false,
            ramo_conflito_uuid: None,
        });
    };

    // Item já existe: faz merge chave-a-chave de props + props_hlc independentemente da ordem
    let props_local_map = parse_obj(&props_local_str);
    let phlc_local_map = parse_obj(&phlc_local_str);
    let props_remoto_map = props_remoto_val.as_object().cloned().unwrap_or_default();
    let phlc_remoto_map = props_hlc_remoto_val.as_object().cloned().unwrap_or_default();

    let (props_merged, phlc_merged) = mesclar_props_e_hlc(
        &props_local_map,
        &phlc_local_map,
        &hlc_local,
        &props_remoto_map,
        &phlc_remoto_map,
        &op.hlc,
        &op.device_id,
    );
    let props_mudou = props_merged != props_local_map || phlc_merged != phlc_local_map;

    let cmp_linha = comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local));
    let remoto_vence = cmp_linha == Ordering::Greater;

    // Reconciliação determinística de conflitos em itens.corpo baseada no DAG causal de sync_ops
    let dev_local = device_de_hlc(&hlc_local);
    let autor_local_nome = extrair_handle_autor(&autor_local_json, dev_local);
    let autor_remoto_nome = extrair_handle_autor(&autor_json_remoto, &op.device_id);
    let conflito_salvo = reconciliar_versoes_conflito(
        conn,
        "itens",
        "item",
        id,
        uuid,
        &hlc_local,
        &corpo_local,
        &autor_local_nome,
        &autor_local_json,
        op,
        &corpo,
        &autor_remoto_nome,
        &autor_json_remoto,
    )?;

    // Enfileira hidratação relacional para quaisquer relações pendentes cuja prop venceu (ou empatou) o merge
    let mut enfileirou_rel = false;
    for pend in &relacoes_pendentes {
        let Some(pid) = id_de_uuid(conn, "propriedades", &pend.prop_uuid)? else {
            continue;
        };
        let pid_str = pid.to_string();
        let prop_hlc = props_hlc_raw
            .get(&pend.prop_uuid)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&op.hlc);
        let prop_dev = device_de_hlc_ou(prop_hlc, &op.device_id);
        let h_merged = phlc_merged
            .get(&pid_str)
            .and_then(Value::as_str)
            .unwrap_or("");
        if h_merged.is_empty()
            || comparar_lww(prop_hlc, prop_dev, h_merged, device_de_hlc(h_merged))
                != Ordering::Less
        {
            enfileirar_hidratacao_relacao(conn, op, uuid, pend, prop_hlc, prop_dev)?;
            enfileirou_rel = true;
        }
    }

    if remoto_vence {
        let codigo_final = if codigo_raw != codigo_local && codigo_raw.is_some() {
            resolver_colisao_codigo_item(conn, uuid, codigo_raw.as_deref(), &criado_em)?
        } else {
            codigo_raw.or(codigo_local.clone())
        };
        conn.execute(
            "UPDATE itens SET codigo = ?1, titulo = ?2, tipo_id = ?3, corpo = ?4, \
             pasta = CASE WHEN ?5 IS NULL OR ?5 = '' THEN pasta ELSE ?5 END, \
             props = ?6, props_hlc = ?7, favorito = ?8, criado_em = ?9, atualizado_em = ?10, \
             apagado_em = ?11, hlc = ?12, autor_json = ?13 WHERE id = ?14",
            params![
                codigo_final,
                titulo,
                tipo_id,
                corpo,
                pasta,
                Value::Object(props_merged).to_string(),
                Value::Object(phlc_merged).to_string(),
                favorito,
                criado_em,
                atualizado_em,
                apagado_em,
                op.hlc,
                autor_json_remoto,
                id,
            ],
        )?;
        // M8: se o código do item mudou por upsert remoto, atualiza relações e menções locais
        if let (Some(cod_ant), Some(cod_novo)) = (&codigo_local, &codigo_final) {
            if !cod_ant.eq_ignore_ascii_case(cod_novo) {
                atualizar_relacoes_e_mencoes_codigo(conn, cod_ant, cod_novo)?;
            }
        }
        db::indexar_mencoes(conn, id)?;
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo,
            ramo_conflito_uuid: None,
        })
    } else if props_mudou || conflito_salvo || enfileirou_rel {
        if props_mudou {
            conn.execute(
                "UPDATE itens SET props = ?1, props_hlc = ?2 WHERE id = ?3",
                params![
                    Value::Object(props_merged).to_string(),
                    Value::Object(phlc_merged).to_string(),
                    id
                ],
            )?;
        }
        db::indexar_mencoes(conn, id)?;
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo,
            ramo_conflito_uuid: None,
        })
    } else {
        Ok(DesfechoUnico::IgnoradaAntigaOuTombstone)
    }
}

fn extrair_handle_autor(autor_json: &str, fallback: &str) -> String {
    serde_json::from_str::<Autor>(autor_json)
        .ok()
        .map(|a| a.handle)
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

// 6. notas (conflito causal de texto, FTS5, mencoes)
fn aplicar_upsert_notas(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let item_uuid = campo_str(p, "item_uuid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroTraducao::Invalido("notas sem item_uuid".into()))?;
    let item_id = exigir_id_de_uuid(conn, "itens", item_uuid)?;
    let texto = campo_str_ou(p, "texto", "");
    let autor = campo_str_ou(p, "autor", &op.autor.handle);
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());
    let editado_em = campo_str_opt(p, "editado_em");
    let apagado_em = campo_str_opt(p, "apagado_em");
    let autor_json_remoto = serializar_autor_payload(p, &op.autor)?;

    let existente = conn
        .query_row(
            "SELECT id, item_id, texto, autor, hlc, autor_json FROM notas WHERE uuid = ?1",
            [uuid],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?;

    let Some((id, item_id_local, texto_local, autor_local, hlc_local, autor_local_json)) =
        existente
    else {
        conn.execute(
            "INSERT INTO notas (uuid, item_id, texto, autor, criado_em, editado_em, apagado_em, hlc, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                uuid,
                item_id,
                texto,
                autor,
                criado_em,
                editado_em,
                apagado_em,
                op.hlc,
                autor_json_remoto,
            ],
        )?;
        db::indexar_mencoes(conn, item_id)?;
        return Ok(DesfechoUnico::Aplicada {
            conflito_salvo: false,
            ramo_conflito_uuid: None,
        });
    };

    let remoto_vence = comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
        == Ordering::Greater;

    let dev_local = device_de_hlc(&hlc_local);
    let autor_local_nome = if autor_local.trim().is_empty() {
        extrair_handle_autor(&autor_local_json, dev_local)
    } else {
        autor_local.clone()
    };
    let conflito_salvo = reconciliar_versoes_conflito(
        conn,
        "notas",
        "nota",
        id,
        uuid,
        &hlc_local,
        &texto_local,
        &autor_local_nome,
        &autor_local_json,
        op,
        &texto,
        &autor,
        &autor_json_remoto,
    )?;

    if remoto_vence {
        conn.execute(
            "UPDATE notas SET item_id = ?1, texto = ?2, autor = ?3, criado_em = ?4, \
             editado_em = ?5, apagado_em = ?6, hlc = ?7, autor_json = ?8 WHERE id = ?9",
            params![
                item_id,
                texto,
                autor,
                criado_em,
                editado_em,
                apagado_em,
                op.hlc,
                autor_json_remoto,
                id,
            ],
        )?;
        db::indexar_mencoes(conn, item_id)?;
        if item_id_local != item_id {
            db::indexar_mencoes(conn, item_id_local)?;
        }
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo,
            ramo_conflito_uuid: None,
        })
    } else if conflito_salvo {
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo: true,
            ramo_conflito_uuid: None,
        })
    } else {
        Ok(DesfechoUnico::IgnoradaAntigaOuTombstone)
    }
}

// 7. visoes
fn aplicar_upsert_visoes(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let nome = campo_str_ou(p, "nome", "");
    let grupo = campo_str_opt(p, "grupo");
    let fixa = campo_bool_i64(p, "fixa", false);
    let icone = campo_str_ou(p, "icone", "◇");
    let ordem = campo_i64_ou(p, "ordem", 0);
    let layout = campo_str_ou(p, "layout", "tabela");
    let filtro_local = visao_filtro_para_local_tolerante(
        conn,
        &p.get("filtro").cloned().unwrap_or_else(|| json!({})),
        Some(&op.hlc),
    )?;
    let config_local = visao_config_para_local_tolerante(
        conn,
        &p.get("config").cloned().unwrap_or_else(|| json!({})),
        Some(&op.hlc),
    )?;
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());
    let apagado_em = campo_str_opt(p, "apagado_em");

    let existente: Option<(i64, String)> = conn
        .query_row("SELECT id, hlc FROM visoes WHERE uuid = ?1", [uuid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;

    if let Some((id, hlc_local)) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        conn.execute(
            "UPDATE visoes SET nome = ?1, grupo = ?2, fixa = ?3, icone = ?4, ordem = ?5, \
             layout = ?6, filtro = ?7, config = ?8, criado_em = ?9, hlc = ?10, apagado_em = ?11 \
             WHERE id = ?12",
            params![
                nome,
                grupo,
                fixa,
                icone,
                ordem,
                layout,
                filtro_local.to_string(),
                config_local.to_string(),
                criado_em,
                op.hlc,
                apagado_em,
                id,
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO visoes (uuid, nome, grupo, fixa, icone, ordem, layout, filtro, config, criado_em, hlc, apagado_em) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                uuid,
                nome,
                grupo,
                fixa,
                icone,
                ordem,
                layout,
                filtro_local.to_string(),
                config_local.to_string(),
                criado_em,
                op.hlc,
                apagado_em,
            ],
        )?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 8. versoes
fn aplicar_upsert_versoes(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let alvo = campo_str_ou(p, "alvo", "");
    let alvo_uuid = campo_str(p, "alvo_uuid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroTraducao::Invalido("versoes sem alvo_uuid".into()))?;
    let alvo_id = versao_alvo_para_local(conn, &alvo, alvo_uuid)?;
    let conteudo = campo_str_ou(p, "conteudo", "");
    let autor = campo_str_ou(p, "autor", &op.autor.handle);
    let autor_json = serializar_autor_payload(p, &op.autor)?;
    let conflito = campo_bool_i64(p, "conflito", false);
    let conflito_origem = campo_str_opt(p, "conflito_origem");
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());

    let existente: Option<(i64, String)> = conn
        .query_row("SELECT id, hlc FROM versoes WHERE uuid = ?1", [uuid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;

    if let Some((id, hlc_local)) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        conn.execute(
            "UPDATE versoes SET alvo = ?1, alvo_id = ?2, conteudo = ?3, autor = ?4, \
             autor_json = ?5, conflito = ?6, conflito_origem = ?7, criado_em = ?8, hlc = ?9 \
             WHERE id = ?10",
            params![
                alvo,
                alvo_id,
                conteudo,
                autor,
                autor_json,
                conflito,
                conflito_origem,
                criado_em,
                op.hlc,
                id,
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO versoes (uuid, alvo, alvo_id, conteudo, autor, autor_json, conflito, conflito_origem, criado_em, hlc) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                uuid,
                alvo,
                alvo_id,
                conteudo,
                autor,
                autor_json,
                conflito,
                conflito_origem,
                criado_em,
                op.hlc,
            ],
        )?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 9. consultas
fn aplicar_upsert_consultas(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let nome_raw = campo_str_ou(p, "nome", "");
    let sql = campo_str_ou(p, "sql", "");
    let criado_em = campo_str_ou(p, "criado_em", &db::agora());
    let atualizado_em = campo_str_ou(p, "atualizado_em", &criado_em);
    let apagado_em = campo_str_opt(p, "apagado_em");

    let existente: Option<(i64, String)> = conn
        .query_row("SELECT id, hlc FROM consultas WHERE uuid = ?1", [uuid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;

    if let Some((id, hlc_local)) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        let nome = resolver_colisao_nome(
            conn,
            "consultas",
            false,
            uuid,
            &nome_raw,
            &op.hlc,
            &op.device_id,
        )?;
        conn.execute(
            "UPDATE consultas SET nome = ?1, sql = ?2, criado_em = ?3, atualizado_em = ?4, \
             hlc = ?5, apagado_em = ?6 WHERE id = ?7",
            params![nome, sql, criado_em, atualizado_em, op.hlc, apagado_em, id],
        )?;
    } else {
        let nome = resolver_colisao_nome(
            conn,
            "consultas",
            false,
            uuid,
            &nome_raw,
            &op.hlc,
            &op.device_id,
        )?;
        conn.execute(
            "INSERT INTO consultas (uuid, nome, sql, criado_em, atualizado_em, hlc, apagado_em) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![uuid, nome, sql, criado_em, atualizado_em, op.hlc, apagado_em],
        )?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 10. conversas (NUNCA sobrescreve sessao, sessao_agente, cwd, yolo locais!)
fn aplicar_upsert_conversas(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let item_id = match campo_str(p, "item_uuid").filter(|s| !s.is_empty()) {
        Some(iu) => Some(exigir_id_de_uuid(conn, "itens", iu)?),
        None => None,
    };
    let pai_id = match campo_str(p, "pai_uuid").filter(|s| !s.is_empty()) {
        Some(pu) => Some(exigir_id_de_uuid(conn, "conversas", pu)?),
        None => None,
    };
    let titulo = campo_str_ou(p, "titulo", "");
    let titulo_manual = campo_bool_i64(p, "titulo_manual", false);
    let agente = campo_str_ou(p, "agente", "claude");
    let estado_local = conversa_estado_para_local(
        conn,
        &p.get("estado").cloned().unwrap_or_else(|| json!({})),
    )?;
    let criada_em = campo_str_ou(p, "criada_em", &db::agora());
    let atualizada_em = campo_str_ou(p, "atualizada_em", &criada_em);
    let arquivada = campo_bool_i64(p, "arquivada", false);
    let apagado_em = campo_str_opt(p, "apagado_em");
    let autor_json = serializar_autor_payload(p, &op.autor)?;
    let mand_dev = campo_str_ou(p, "mandatario_device_id", &op.device_id);
    let mand_gen = campo_i64_ou(p, "mandatario_geracao", 0);
    let mand_turno_ativo = campo_str_ou(p, "mandatario_turno_ativo", "ocioso");
    let mand_turno_id = campo_str_opt(p, "mandatario_turno_id");
    let ultimo_os = campo_str_ou(p, "ultimo_os", "");
    let aposentadoria: crate::sync::log::CamposAposentadoriaConversa =
        serde_json::from_value(p.clone()).unwrap_or_default();
    let aposentada_em = aposentadoria
        .aposentada_em
        .filter(|s| !s.trim().is_empty());
    let aposentada_zip = aposentadoria
        .aposentada_zip
        .filter(|s| !s.trim().is_empty());
    let tem_cols_aposentadoria = crate::sync::log::conversas_tem_colunas_aposentadoria(conn);

    let existente = conn
        .query_row(
            "SELECT id, hlc, mandatario_geracao FROM conversas WHERE uuid = ?1",
            [uuid],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
        )
        .optional()?;

    if let Some((id, hlc_local, gen_local)) = existente {
        let remoto_vence_hlc =
            comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
                == Ordering::Greater;
        let remoto_vence_bastao = mand_gen
            .cmp(&gen_local)
            .then_with(|| comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local)))
            == Ordering::Greater;

        if !remoto_vence_hlc && !remoto_vence_bastao {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }

        if remoto_vence_hlc {
            // Preserva sessao, sessao_agente, cwd e yolo locais intactos!
            if remoto_vence_bastao {
                conn.execute(
                    "UPDATE conversas SET item_id = ?1, pai_id = ?2, titulo = ?3, titulo_manual = ?4, \
                     agente = ?5, estado = ?6, criada_em = ?7, atualizada_em = ?8, arquivada = ?9, \
                     hlc = ?10, apagado_em = ?11, autor_json = ?12, mandatario_device_id = ?13, \
                     mandatario_geracao = ?14, mandatario_turno_ativo = ?15, mandatario_turno_id = ?16, \
                     ultimo_os = ?17 WHERE id = ?18",
                    params![
                        item_id,
                        pai_id,
                        titulo,
                        titulo_manual,
                        agente,
                        estado_local.to_string(),
                        criada_em,
                        atualizada_em,
                        arquivada,
                        op.hlc,
                        apagado_em,
                        autor_json,
                        mand_dev,
                        mand_gen,
                        mand_turno_ativo,
                        mand_turno_id,
                        ultimo_os,
                        id,
                    ],
                )?;
            } else {
                conn.execute(
                    "UPDATE conversas SET item_id = ?1, pai_id = ?2, titulo = ?3, titulo_manual = ?4, \
                     agente = ?5, estado = ?6, criada_em = ?7, atualizada_em = ?8, arquivada = ?9, \
                     hlc = ?10, apagado_em = ?11, autor_json = ?12 WHERE id = ?13",
                    params![
                        item_id,
                        pai_id,
                        titulo,
                        titulo_manual,
                        agente,
                        estado_local.to_string(),
                        criada_em,
                        atualizada_em,
                        arquivada,
                        op.hlc,
                        apagado_em,
                        autor_json,
                        id,
                    ],
                )?;
            }
            if tem_cols_aposentadoria {
                conn.execute(
                    "UPDATE conversas SET aposentada_em = ?1, aposentada_zip = ?2 WHERE id = ?3",
                    params![aposentada_em, aposentada_zip, id],
                )?;
            }
            // Quando um upsert remoto vencedor marca a conversa como aposentada, enxuga localmente
            // os eventos SEM gravar tombstones em sync_tombstones (para não bloquear restauração futura).
            if aposentada_em.is_some() {
                conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ?1", [id])?;
            }
        } else {
            // Apenas o Bastão remoto venceu (geração maior)
            conn.execute(
                "UPDATE conversas SET mandatario_device_id = ?1, mandatario_geracao = ?2, \
                 mandatario_turno_ativo = ?3, mandatario_turno_id = ?4, ultimo_os = ?5 WHERE id = ?6",
                params![
                    mand_dev,
                    mand_gen,
                    mand_turno_ativo,
                    mand_turno_id,
                    ultimo_os,
                    id,
                ],
            )?;
        }
    } else {
        // Nova conversa remota nasce SEMPRE com defaults seguros locais:
        // sessao = NULL, sessao_agente = NULL, cwd = NULL, yolo = 0
        conn.execute(
            "INSERT INTO conversas \
             (uuid, item_id, pai_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, \
              estado, criada_em, atualizada_em, arquivada, hlc, apagado_em, autor_json, \
              mandatario_device_id, mandatario_geracao, mandatario_turno_ativo, mandatario_turno_id, ultimo_os) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, NULL, 0, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                uuid,
                item_id,
                pai_id,
                titulo,
                titulo_manual,
                agente,
                estado_local.to_string(),
                criada_em,
                atualizada_em,
                arquivada,
                op.hlc,
                apagado_em,
                autor_json,
                mand_dev,
                mand_gen,
                mand_turno_ativo,
                mand_turno_id,
                ultimo_os,
            ],
        )?;
        let id = conn.last_insert_rowid();
        if tem_cols_aposentadoria && (aposentada_em.is_some() || aposentada_zip.is_some()) {
            conn.execute(
                "UPDATE conversas SET aposentada_em = ?1, aposentada_zip = ?2 WHERE id = ?3",
                params![aposentada_em, aposentada_zip, id],
            )?;
        }
        if aposentada_em.is_some() {
            conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ?1", [id])?;
        }
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 11. conversa_eventos (com resolução determinística de split-brain via ramo)
fn garantir_ramo_conflito(
    conn: &Connection,
    conversa_id: i64,
    conversa_uuid: &str,
    gen_perdedora: i64,
    dev_perdedor: &str,
    hlc_perdedor: &str,
    autor_perdedor_json: &str,
) -> Res<(i64, String)> {
    let ramo_uuid = uuid_ramo_conflito(conversa_uuid, gen_perdedora, dev_perdedor);
    if let Some(id_existente) = id_de_uuid(conn, "conversas", &ramo_uuid)? {
        // Mantém `hlc` e `autor_json` convergentes (maior LWW entre os eventos que caíram neste ramo)
        let hlc_atual: String = conn
            .query_row("SELECT hlc FROM conversas WHERE id = ?1", [id_existente], |r| r.get(0))
            .unwrap_or_default();
        if comparar_lww(hlc_perdedor, dev_perdedor, &hlc_atual, device_de_hlc(&hlc_atual))
            == Ordering::Greater
        {
            conn.execute(
                "UPDATE conversas SET hlc = ?1, autor_json = ?2 WHERE id = ?3",
                params![hlc_perdedor, autor_perdedor_json, id_existente],
            )?;
        }
        return Ok((id_existente, ramo_uuid));
    }

    let (item_id, pai_id, titulo_orig, agente, criada_em): (
        Option<i64>,
        Option<i64>,
        String,
        String,
        String,
    ) = conn.query_row(
        "SELECT item_id, pai_id, titulo, agente, criada_em FROM conversas WHERE id = ?1",
        [conversa_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;

    let titulo_base = if titulo_orig.trim().is_empty() {
        "Conversa"
    } else {
        titulo_orig.trim()
    };
    let titulo_ramo = format!("{titulo_base} (conflito offline — {dev_perdedor})");
    let estado_ramo = json!({
        "conflito_offline_de": conversa_uuid,
        "mandatario_geracao": gen_perdedora,
        "dispositivo": dev_perdedor,
    })
    .to_string();

    conn.execute(
        "INSERT INTO conversas \
         (uuid, item_id, pai_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, \
          estado, criada_em, atualizada_em, arquivada, hlc, apagado_em, autor_json, \
          mandatario_device_id, mandatario_geracao, mandatario_turno_ativo, mandatario_turno_id, ultimo_os) \
         VALUES (?1, ?2, ?3, ?4, 1, ?5, NULL, NULL, NULL, 0, ?6, ?7, ?7, 0, ?8, NULL, ?9, ?10, ?11, 'ocioso', NULL, '')",
        params![
            ramo_uuid,
            item_id,
            pai_id,
            titulo_ramo,
            agente,
            estado_ramo,
            criada_em,
            hlc_perdedor,
            autor_perdedor_json,
            dev_perdedor,
            gen_perdedora,
        ],
    )?;

    Ok((conn.last_insert_rowid(), ramo_uuid))
}

fn seq_livre_no_ramo(conn: &Connection, ramo_id: i64, seq_preferido: i64) -> Res<i64> {
    let ocupado: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2)",
        params![ramo_id, seq_preferido],
        |r| r.get(0),
    )?;
    if !ocupado {
        return Ok(seq_preferido);
    }
    let max_seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM conversa_eventos WHERE conversa_id = ?1",
        [ramo_id],
        |r| r.get(0),
    )?;
    Ok(max_seq + 1)
}

fn aplicar_upsert_conversa_eventos(
    conn: &Connection,
    op: &SyncOp,
    workspace_dir: Option<&Path>,
) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let evento_uuid = campo_str(p, "evento_uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let conversa_uuid = campo_str(p, "conversa_uuid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroTraducao::Invalido("conversa_eventos sem conversa_uuid".into()))?;
    let conversa_id = exigir_id_de_uuid(conn, "conversas", conversa_uuid)?;
    let seq = p
        .get("seq")
        .and_then(Value::as_i64)
        .ok_or_else(|| ErroTraducao::Invalido("conversa_eventos sem seq".into()))?;
    let tipo = campo_str_ou(p, "tipo", "");
    let dados_raw = p.get("dados").cloned().unwrap_or_else(|| json!({}));
    let dados_local =
        evento_dados_para_local_tolerante(conn, &tipo, &dados_raw, workspace_dir, Some(&op.hlc))?;
    let hora = campo_str_ou(p, "hora", &db::agora());
    let mand_gen = campo_i64_ou(p, "mandatario_geracao", 0);
    let revisao = campo_i64_ou(p, "revisao", 1);
    let apagado_em = campo_str_opt(p, "apagado_em");
    let autor_json = serializar_autor_payload(p, &op.autor)?;

    // 0. Verifica se uma operação `cortar` já recebida (mesmo fora de ordem) eliminou este evento
    if evento_cortado_por_log(conn, conversa_uuid, seq, mand_gen, &op.hlc)? {
        return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
    }

    // 1. Verifica se o mesmo evento_uuid já existe (na principal ou já movido para um ramo)
    let mesmo_uuid: Option<(i64, i64, i64, String)> = conn
        .query_row(
            "SELECT conversa_id, seq, revisao, hlc FROM conversa_eventos WHERE evento_uuid = ?1",
            [evento_uuid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;

    if let Some((_cid_atual, _seq_atual, rev_atual, hlc_atual)) = mesmo_uuid {
        let cmp = revisao.cmp(&rev_atual).then_with(|| {
            comparar_lww(&op.hlc, &op.device_id, &hlc_atual, device_de_hlc(&hlc_atual))
        });
        if cmp != Ordering::Greater {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        conn.execute(
            "UPDATE conversa_eventos \
             SET tipo = ?1, dados = ?2, hora = ?3, mandatario_geracao = ?4, \
                 revisao = ?5, hlc = ?6, apagado_em = ?7, autor_json = ?8 \
             WHERE evento_uuid = ?9",
            params![
                tipo,
                dados_local.to_string(),
                hora,
                mand_gen,
                revisao,
                op.hlc,
                apagado_em,
                autor_json,
                evento_uuid,
            ],
        )?;
        return Ok(DesfechoUnico::Aplicada {
            conflito_salvo: false,
            ramo_conflito_uuid: None,
        });
    }

    // 2. Verifica se (conversa_id, seq) já está ocupado por OUTRO evento_uuid (split-brain offline!)
    let ocupante: Option<(String, i64, String, String)> = conn
        .query_row(
            "SELECT COALESCE(evento_uuid, ''), mandatario_geracao, hlc, autor_json \
             FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
            params![conversa_id, seq],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;

    let Some((ex_uuid, ex_gen, ex_hlc, ex_autor_json)) = ocupante else {
        // Slot (conversa_id, seq) livre: insere normalmente
        conn.execute(
            "INSERT INTO conversa_eventos \
             (conversa_id, seq, tipo, dados, hora, evento_uuid, mandatario_geracao, revisao, hlc, apagado_em, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
             ON CONFLICT(evento_uuid) WHERE evento_uuid IS NOT NULL DO UPDATE SET \
                 tipo = excluded.tipo, \
                 dados = excluded.dados, \
                 hora = excluded.hora, \
                 mandatario_geracao = excluded.mandatario_geracao, \
                 revisao = excluded.revisao, \
                 hlc = excluded.hlc, \
                 apagado_em = excluded.apagado_em, \
                 autor_json = excluded.autor_json",
            params![
                conversa_id,
                seq,
                tipo,
                dados_local.to_string(),
                hora,
                evento_uuid,
                mand_gen,
                revisao,
                op.hlc,
                apagado_em,
                autor_json,
            ],
        )?;
        return Ok(DesfechoUnico::Aplicada {
            conflito_salvo: false,
            ramo_conflito_uuid: None,
        });
    };

    // Split-brain detectado: desempata Bastão por (mandatario_geracao DESC, HLC DESC, device_id DESC)
    let cmp_bastao = mand_gen
        .cmp(&ex_gen)
        .then_with(|| comparar_lww(&op.hlc, &op.device_id, &ex_hlc, device_de_hlc(&ex_hlc)))
        .then_with(|| evento_uuid.cmp(&ex_uuid));

    if cmp_bastao == Ordering::Greater {
        // Evento remoto vence: move o evento local perdedor para o ramo determinístico
        let dev_perdedor = device_de_hlc_ou(&ex_hlc, "local");
        let (ramo_id, ramo_uuid) = garantir_ramo_conflito(
            conn,
            conversa_id,
            conversa_uuid,
            ex_gen,
            dev_perdedor,
            &ex_hlc,
            &ex_autor_json,
        )?;
        let seq_ramo = seq_livre_no_ramo(conn, ramo_id, seq)?;
        conn.execute(
            "UPDATE conversa_eventos SET conversa_id = ?1, seq = ?2 \
             WHERE conversa_id = ?3 AND seq = ?4",
            params![ramo_id, seq_ramo, conversa_id, seq],
        )?;
        // Insere o evento remoto vencedor na conversa principal
        conn.execute(
            "INSERT INTO conversa_eventos \
             (conversa_id, seq, tipo, dados, hora, evento_uuid, mandatario_geracao, revisao, hlc, apagado_em, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
             ON CONFLICT(evento_uuid) WHERE evento_uuid IS NOT NULL DO UPDATE SET \
                 tipo = excluded.tipo, \
                 dados = excluded.dados, \
                 hora = excluded.hora, \
                 mandatario_geracao = excluded.mandatario_geracao, \
                 revisao = excluded.revisao, \
                 hlc = excluded.hlc, \
                 apagado_em = excluded.apagado_em, \
                 autor_json = excluded.autor_json",
            params![
                conversa_id,
                seq,
                tipo,
                dados_local.to_string(),
                hora,
                evento_uuid,
                mand_gen,
                revisao,
                op.hlc,
                apagado_em,
                autor_json,
            ],
        )?;
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo: false,
            ramo_conflito_uuid: Some(ramo_uuid),
        })
    } else {
        // Evento local vence: insere o evento remoto perdedor no ramo determinístico
        let dev_perdedor = if op.device_id.trim().is_empty() {
            device_de_hlc_ou(&op.hlc, "remoto")
        } else {
            &op.device_id
        };
        let (ramo_id, ramo_uuid) = garantir_ramo_conflito(
            conn,
            conversa_id,
            conversa_uuid,
            mand_gen,
            dev_perdedor,
            &op.hlc,
            &autor_json,
        )?;
        let seq_ramo = seq_livre_no_ramo(conn, ramo_id, seq)?;
        conn.execute(
            "INSERT INTO conversa_eventos \
             (conversa_id, seq, tipo, dados, hora, evento_uuid, mandatario_geracao, revisao, hlc, apagado_em, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
             ON CONFLICT(evento_uuid) WHERE evento_uuid IS NOT NULL DO UPDATE SET \
                 tipo = excluded.tipo, \
                 dados = excluded.dados, \
                 hora = excluded.hora, \
                 mandatario_geracao = excluded.mandatario_geracao, \
                 revisao = excluded.revisao, \
                 hlc = excluded.hlc, \
                 apagado_em = excluded.apagado_em, \
                 autor_json = excluded.autor_json",
            params![
                ramo_id,
                seq_ramo,
                tipo,
                dados_local.to_string(),
                hora,
                evento_uuid,
                mand_gen,
                revisao,
                op.hlc,
                apagado_em,
                autor_json,
            ],
        )?;
        Ok(DesfechoUnico::Aplicada {
            conflito_salvo: false,
            ramo_conflito_uuid: Some(ramo_uuid),
        })
    }
}

fn evento_cortado_por_log(
    conn: &Connection,
    conversa_uuid: &str,
    seq: i64,
    mand_gen: i64,
    ev_hlc: &str,
) -> Res<bool> {
    let mut st = conn.prepare(
        "SELECT hlc, payload FROM sync_ops \
         WHERE tabela = 'conversa_eventos' AND entidade_uuid = ?1 AND tipo_op = 'cortar'",
    )?;
    let cortes = st.query_map([conversa_uuid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for linha in cortes {
        let (corte_hlc, pay_str) = linha?;
        if let Ok(pay) = serde_json::from_str::<Value>(&pay_str) {
            let desde_seq = pay.get("desde_seq").and_then(Value::as_i64).unwrap_or(i64::MAX);
            let corte_gen = campo_i64_ou(&pay, "mandatario_geracao", 0);
            if seq >= desde_seq
                && (mand_gen < corte_gen || (mand_gen == corte_gen && ev_hlc <= corte_hlc.as_str()))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

// 11b. conversa.cortar (§6.2)
fn aplicar_cortar(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let conversa_uuid = campo_str(p, "conversa_uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    if conversa_uuid.trim().is_empty() {
        return Err(ErroTraducao::Invalido(
            "operação cortar sem conversa_uuid".into(),
        ));
    }

    let conversa_id = exigir_id_de_uuid(conn, "conversas", conversa_uuid)?;
    let desde_seq = p
        .get("desde_seq")
        .and_then(Value::as_i64)
        .ok_or_else(|| ErroTraducao::Invalido("operação cortar sem desde_seq".into()))?;
    let corte_gen = campo_i64_ou(p, "mandatario_geracao", 0);

    conn.execute(
        "DELETE FROM conversa_eventos \
         WHERE conversa_id = ?1 \
           AND seq >= ?2 \
           AND (mandatario_geracao < ?3 OR (mandatario_geracao = ?3 AND hlc <= ?4))",
        params![conversa_id, desde_seq, corte_gen, op.hlc],
    )?;

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 12. conversa_tarefas (NUNCA usa caminho absoluto externo em pasta!)
fn aplicar_upsert_conversa_tarefas(
    conn: &Connection,
    op: &SyncOp,
    workspace_dir: Option<&Path>,
) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    let pai_uuid = campo_str(p, "pai_uuid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroTraducao::Invalido("conversa_tarefas sem pai_uuid".into()))?;
    let conversa_uuid = campo_str(p, "conversa_uuid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroTraducao::Invalido("conversa_tarefas sem conversa_uuid".into()))?;
    let pai_id = exigir_id_de_uuid(conn, "conversas", pai_uuid)?;
    let conversa_id = exigir_id_de_uuid(conn, "conversas", conversa_uuid)?;

    let evento = campo_i64_ou(p, "evento", 0);
    let titulo = campo_str_ou(p, "titulo", "");
    let titulos = p.get("titulos").cloned().unwrap_or_else(|| json!([]));
    let pedido = campo_str_ou(p, "pedido", "");
    let agente = campo_str_ou(p, "agente", "claude");
    let modelo = campo_str_ou(p, "modelo", "");
    let esforco = campo_str_ou(p, "esforco", "");
    let esforco_aplicado = campo_str_ou(p, "esforco_aplicado", "");
    let esforco_erro = campo_str_ou(p, "esforco_erro", "");
    let motivo = campo_str_ou(p, "motivo", "");

    // Regra dura anti-RCE: só resolve pasta_rel se começar com @bancada/ (ou @bancada);
    // caminhos externos absolutos jamais entram em `pasta`.
    let pasta_rel_raw = campo_str_ou(p, "pasta_rel", "");
    let pasta_rel_trim = pasta_rel_raw.trim();
    let (pasta_local, pasta_rel_segura) = if pasta_rel_trim == PREFIXO_PORTATIL
        || resto_portatil_barra(pasta_rel_trim).is_some()
        || resto_portatil(pasta_rel_trim).is_some()
    {
        let resolvido = relativo_para_local(pasta_rel_trim, workspace_dir)?;
        let norm_rel = if pasta_rel_trim == PREFIXO_PORTATIL {
            PREFIXO_PORTATIL.to_string()
        } else {
            pasta_rel_trim.replace('\\', "/")
        };
        (resolvido, norm_rel)
    } else {
        (String::new(), String::new())
    };

    let escreve = campo_bool_i64(p, "escreve", true);
    let estado = campo_str_ou(p, "estado", "fila");
    let vez = campo_i64_ou(p, "vez", 1);
    let agora = campo_str_ou(p, "agora", "");
    let mudou = campo_i64_ou(p, "mudou", 0);
    let espera: Option<String> = match p.get("espera") {
        Some(Value::Null) | None => None,
        Some(v) => Some(v.to_string()),
    };
    let resultado = campo_str_opt(p, "resultado");
    let criada_em = campo_str_ou(p, "criada_em", &db::agora());
    let comecou_em = campo_str_opt(p, "comecou_em");
    let terminou_em = campo_str_opt(p, "terminou_em");
    let apagado_em = campo_str_opt(p, "apagado_em");
    let executor_device_id = campo_str(p, "executor_device_id")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.device_id)
        .to_string();

    let existente: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, hlc FROM conversa_tarefas WHERE uuid = ?1",
            [uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    if let Some((id, hlc_local)) = existente {
        if comparar_lww(&op.hlc, &op.device_id, &hlc_local, device_de_hlc(&hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        conn.execute(
            "UPDATE conversa_tarefas SET pai_id = ?1, conversa_id = ?2, evento = ?3, titulo = ?4, \
             titulos = ?5, pedido = ?6, agente = ?7, modelo = ?8, esforco = ?9, esforco_aplicado = ?10, \
             esforco_erro = ?11, motivo = ?12, \
             pasta = CASE WHEN ?14 = '' THEN pasta ELSE ?13 END, pasta_rel = ?14, \
             escreve = ?15, estado = ?16, \
             vez = ?17, agora = ?18, mudou = ?19, espera = ?20, resultado = ?21, criada_em = ?22, \
             comecou_em = ?23, terminou_em = ?24, hlc = ?25, apagado_em = ?26, executor_device_id = ?27 \
             WHERE id = ?28",
            params![
                pai_id,
                conversa_id,
                evento,
                titulo,
                titulos.to_string(),
                pedido,
                agente,
                modelo,
                esforco,
                esforco_aplicado,
                esforco_erro,
                motivo,
                pasta_local,
                pasta_rel_segura,
                escreve,
                estado,
                vez,
                agora,
                mudou,
                espera,
                resultado,
                criada_em,
                comecou_em,
                terminou_em,
                op.hlc,
                apagado_em,
                executor_device_id,
                id,
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO conversa_tarefas \
             (uuid, pai_id, conversa_id, evento, titulo, titulos, pedido, agente, modelo, esforco, \
              esforco_aplicado, esforco_erro, motivo, pasta, pasta_rel, escreve, estado, vez, agora, \
              mudou, espera, resultado, criada_em, comecou_em, terminou_em, hlc, apagado_em, executor_device_id) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)",
            params![
                uuid,
                pai_id,
                conversa_id,
                evento,
                titulo,
                titulos.to_string(),
                pedido,
                agente,
                modelo,
                esforco,
                esforco_aplicado,
                esforco_erro,
                motivo,
                pasta_local,
                pasta_rel_segura,
                escreve,
                estado,
                vez,
                agora,
                mudou,
                espera,
                resultado,
                criada_em,
                comecou_em,
                terminou_em,
                op.hlc,
                apagado_em,
                executor_device_id,
            ],
        )?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

// 13. sync_arquivos (manifesto de arquivos P1)
fn aplicar_upsert_sync_arquivos(
    conn: &Connection,
    op: &SyncOp,
    workspace_dir: Option<&Path>,
    opcoes: &OpcoesAplicacao,
    acoes_disco: Option<&mut Vec<AcaoDiscoArquivoPendente>>,
) -> ResTrad<DesfechoUnico> {
    use crate::sync::arquivos::{
        self, ChunkInfo, caminho_no_escopo_manifesto, comparar_vencedor_arquivo,
        eh_excluido_embutido, validar_caminho_relativo_arquivo, validar_chunks_e_hashes,
    };

    let p = &op.payload;
    let uuid = campo_str(p, "arquivo_uuid")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    if uuid.trim().is_empty() {
        return Err(ErroTraducao::Invalido("sync_arquivos sem arquivo_uuid".into()));
    }
    if uuid != op.entidade_uuid {
        return Err(ErroTraducao::Invalido(format!(
            "sync_arquivos arquivo_uuid ('{uuid}') diverge de entidade_uuid ('{}')",
            op.entidade_uuid
        )));
    }

    let caminho_rel = campo_str(p, "caminho_relativo")
        .ok_or_else(|| ErroTraducao::Invalido("sync_arquivos sem caminho_relativo".into()))?;
    validar_caminho_relativo_arquivo(caminho_rel).map_err(ErroTraducao::Invalido)?;
    if !caminho_no_escopo_manifesto(caminho_rel) {
        return Err(ErroTraducao::Invalido(format!(
            "sync_arquivos caminho fora do escopo permitido: '{caminho_rel}'"
        )));
    }
    if eh_excluido_embutido(caminho_rel) {
        return Err(ErroTraducao::Invalido(format!(
            "sync_arquivos caminho bloqueado por exclusão obrigatória: '{caminho_rel}'"
        )));
    }
    if opcoes.restringir_arquivos_somente_itens && !caminho_estritamente_sob_itens(caminho_rel) {
        return Err(ErroTraducao::Invalido(format!(
            "{PREFIXO_NAO_AUTORIZADO}companion só pode sincronizar 'sync_arquivos' sob 'itens/': '{caminho_rel}'"
        )));
    }

    let tamanho_i64 = p
        .get("tamanho_bytes")
        .and_then(Value::as_i64)
        .ok_or_else(|| ErroTraducao::Invalido("sync_arquivos sem tamanho_bytes válido".into()))?;
    if tamanho_i64 < 0 {
        return Err(ErroTraducao::Invalido(format!(
            "sync_arquivos tamanho_bytes negativo: {tamanho_i64}"
        )));
    }
    let tamanho_bytes = tamanho_i64 as u64;

    let sha256_total = campo_str(p, "sha256_total")
        .ok_or_else(|| ErroTraducao::Invalido("sync_arquivos sem sha256_total".into()))?;
    let chunks_val = p
        .get("chunks")
        .ok_or_else(|| ErroTraducao::Invalido("sync_arquivos sem chunks".into()))?;
    let chunks: Vec<ChunkInfo> = serde_json::from_value(chunks_val.clone()).map_err(|e| {
        ErroTraducao::Invalido(format!("sync_arquivos chunks malformado: {e}"))
    })?;
    validar_chunks_e_hashes(tamanho_bytes, sha256_total, &chunks)
        .map_err(ErroTraducao::Invalido)?;

    let chunks_json = serde_json::to_string(&chunks)
        .map_err(|e| ErroTraducao::Invalido(format!("erro serializando chunks: {e}")))?;
    let executavel = campo_bool_i64(p, "executavel", false);
    let modificado_em = campo_str_opt(p, "modificado_em");
    let apagado_em = campo_str_opt(p, "apagado_em");
    let device_id_op = campo_str(p, "device_id")
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.device_id);

    // 1. Checa registro existente para este arquivo_uuid (LWW + A2 + C1)
    type LinhaExistente = (
        String,
        Option<String>,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
        bool,
    );
    let existente: Option<LinhaExistente> = conn
        .query_row(
            "SELECT caminho_relativo, caminho_local_efetivo, sha256_total, hlc, device_id, \
                    apagado_em, ultimo_sha256_sincronizado, estado_local, conflito_local_pendente \
             FROM sync_arquivos WHERE arquivo_uuid = ?1",
            [uuid],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get::<_, i64>(8)? != 0,
                ))
            },
        )
        .optional()?;

    if let Some((ref cam_ant, _, _, ref hlc_l, ref dev_l, _, _, _, _)) = existente {
        if opcoes.restringir_arquivos_somente_itens && !caminho_estritamente_sob_itens(cam_ant) {
            return Err(ErroTraducao::Invalido(format!(
                "{PREFIXO_NAO_AUTORIZADO}companion não pode alterar arquivo pré-existente fora de 'itens/': '{cam_ant}'"
            )));
        }
        if comparar_lww(
            hlc_l,
            device_de_hlc_ou(hlc_l, dev_l),
            &op.hlc,
            &op.device_id,
        ) != Ordering::Less
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
    }

    // 2. Trata conflito determinístico no índice único parcial `sync_arquivos_caminho_ativo`
    let mut conflito_caminho_local_rebaixado = false;
    if apagado_em.is_none() {
        let conflitante: Option<(String, String, String, String, String)> = conn
            .query_row(
                "SELECT arquivo_uuid, hlc, device_id, estado_local, sha256_total FROM sync_arquivos \
                 WHERE caminho_relativo = ?1 AND apagado_em IS NULL AND arquivo_uuid != ?2",
                params![caminho_rel, uuid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        if let Some((outro_uuid, outro_hlc, outro_dev, outro_estado, outro_sha)) = conflitante {
            let cmp = comparar_vencedor_arquivo(
                &op.hlc,
                &op.device_id,
                uuid,
                &outro_hlc,
                device_de_hlc_ou(&outro_hlc, &outro_dev),
                &outro_uuid,
            );
            if cmp == Ordering::Greater {
                if outro_estado == "local" && !outro_sha.eq_ignore_ascii_case(sha256_total) {
                    conflito_caminho_local_rebaixado = true;
                }
                let ts_rebaixado = iso_de_hlc(&op.hlc);
                conn.execute(
                    "UPDATE sync_arquivos \
                     SET apagado_em = COALESCE(apagado_em, ?1), estado_local = 'remoto', \
                         staging_baixados = 0, conflito_local_pendente = 0 \
                     WHERE arquivo_uuid = ?2",
                    params![ts_rebaixado, outro_uuid],
                )?;
            } else {
                return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
            }
        }
    }

    // 3. C1: Detecta concorrência causal, preserva `ultimo_sha256_sincronizado` e define
    //    `estado_local`, `caminho_local_efetivo` e `conflito_local_pendente`.
    let (
        caminho_anterior,
        caminho_local_anterior,
        ultimo_sync_novo,
        novo_estado_local,
        novo_caminho_local_efetivo,
        conflito_causal,
        novo_conflito_local_pendente,
    ) = match existente {
        Some((
            cam_ant,
            cam_local_ant,
            sha_ant,
            hlc_l,
            dev_l,
            apag_ant,
            ult_sync,
            est_ant,
            conflito_pend_ant,
        )) => {
            let ativo_local = apag_ant.is_none() && est_ant == "local";
            let descende = !ativo_local || op_descende_de_local(op, &hlc_l, &dev_l);
            let mesmo_sha = sha_ant.eq_ignore_ascii_case(sha256_total);
            let mesmo_caminho = cam_ant == caminho_rel;
            let mesmo_local = apagado_em.is_none() && ativo_local && mesmo_caminho && mesmo_sha;

            let conflito_c = (ativo_local
                && !descende
                && (!mesmo_sha || apagado_em.is_some()))
                || conflito_caminho_local_rebaixado;

            // Se a op remota descende explicitamente da versão local ativa, a base sincronizada
            // segura para sobrescrita/deleção limpa é `sha_ant` (evita falso positivo quando o
            // arquivo original foi criado localmente e editado sequencialmente por outro par).
            let ult_sync_final = if ativo_local && descende {
                Some(sha_ant)
            } else {
                ult_sync
            };

            let estado = if mesmo_local { "local" } else { "remoto" };
            let cam_loc_novo = if mesmo_caminho {
                cam_local_ant.clone()
            } else {
                None
            };
            let conflito_pend_final = if apagado_em.is_some() || mesmo_local {
                false
            } else {
                conflito_c || conflito_pend_ant
            };

            (
                Some(cam_ant),
                cam_local_ant,
                ult_sync_final,
                estado,
                cam_loc_novo,
                conflito_c || conflito_pend_ant,
                conflito_pend_final,
            )
        }
        None => (
            None,
            None,
            None,
            "remoto",
            None,
            conflito_caminho_local_rebaixado,
            conflito_caminho_local_rebaixado && apagado_em.is_none(),
        ),
    };

    // 3b. Quarentena de terceiros (Fatia 4A): a procedência vem da autoria autenticada da op
    //     (`op.autor`), nunca confiando em campo vazio do payload para limpar procedência.
    //     Se `op.autor.tipo` não for `"humano"` (ex.: `"agente"`), mas trouxer uma identidade de
    //     dono/autor diferente de `dono_local` ou `origem_dono_id` de terceiro (ou o arquivo já
    //     tiver origem de terceiro registrada), não deixamos escapar como `None`.
    //     Só nome/bit são avaliáveis aqui; a inspeção de conteúdo acontece na finalização do download.
    let dono_local = crate::sync::quarentena::ler_dono_local(conn)?;
    let origem_op = crate::sync::quarentena::origem_dono_de_autor(&op.autor).or_else(|| {
        let payload_terceiro = campo_str(&op.payload, "origem_dono_id")
            .map(str::trim)
            .filter(|s| !s.is_empty() && dono_local.as_deref().is_none_or(|l| l.trim() != *s))
            .map(str::to_string);
        let autor_id = {
            let id = op.autor.id.trim();
            if !id.is_empty() {
                Some(id.to_string())
            } else {
                None
            }
        };
        payload_terceiro.or(autor_id)
    });
    let eh_humano_proprio = op.autor.tipo.trim().eq_ignore_ascii_case("humano")
        && origem_op
            .as_deref()
            .is_some_and(|o| dono_local.as_deref().is_some_and(|l| l.trim() == o.trim()));
    let origem_efetiva = if eh_humano_proprio
        || crate::sync::quarentena::eh_de_terceiro(origem_op.as_deref(), dono_local.as_deref())
    {
        origem_op.clone()
    } else {
        crate::sync::quarentena::ler_origem_arquivo(conn, uuid)?.or(origem_op.clone())
    };
    let terceiro = crate::sync::quarentena::eh_de_terceiro(
        origem_efetiva.as_deref(),
        dono_local.as_deref(),
    );
    let novo_estado_local = if apagado_em.is_none()
        && terceiro
        && novo_estado_local != "local"
        && crate::sync::quarentena::classificar_arquivo_terceiro(caminho_rel, executavel != 0, None)
            .is_some()
    {
        arquivos::ESTADO_QUARENTENA
    } else {
        novo_estado_local
    };

    conn.execute(
        "INSERT INTO sync_arquivos \
         (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
          hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, \
          staging_baixados, caminho_local_efetivo, conflito_local_pendente) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0, ?13, ?14) \
         ON CONFLICT(arquivo_uuid) DO UPDATE SET \
             caminho_relativo = excluded.caminho_relativo, \
             tamanho_bytes = excluded.tamanho_bytes, \
             sha256_total = excluded.sha256_total, \
             chunks_json = excluded.chunks_json, \
             executavel = excluded.executavel, \
             hlc = excluded.hlc, \
             device_id = excluded.device_id, \
             modificado_em = excluded.modificado_em, \
             apagado_em = excluded.apagado_em, \
             ultimo_sha256_sincronizado = excluded.ultimo_sha256_sincronizado, \
             estado_local = excluded.estado_local, \
             staging_baixados = 0, \
             caminho_local_efetivo = excluded.caminho_local_efetivo, \
             conflito_local_pendente = excluded.conflito_local_pendente",
        params![
            uuid,
            caminho_rel,
            tamanho_i64,
            sha256_total,
            chunks_json,
            executavel,
            op.hlc,
            device_id_op,
            modificado_em,
            apagado_em,
            ultimo_sync_novo,
            novo_estado_local,
            novo_caminho_local_efetivo,
            i64::from(novo_conflito_local_pendente),
        ],
    )?;

    // Procedência persistida em `sync_meta` (sem migração): origem de outro dono fica registrada para a
    // finalização do download; apenas uma versão humana autenticada do próprio dono limpa a marca.
    if apagado_em.is_none() {
        let a_registrar = if eh_humano_proprio {
            None
        } else {
            origem_efetiva
                .as_deref()
                .filter(|o| dono_local.as_deref().is_none_or(|l| l.trim() != o.trim()))
        };
        crate::sync::quarentena::registrar_origem_arquivo(conn, uuid, a_registrar)?;
    }

    let mut conflito_salvo = false;
    let acao = AcaoDiscoArquivoPendente {
        arquivo_uuid: uuid.to_string(),
        caminho_relativo: caminho_rel.to_string(),
        caminho_anterior,
        caminho_local_anterior,
        sha256_total: sha256_total.to_string(),
        ultimo_sha256_sincronizado: ultimo_sync_novo,
        foi_apagado: apagado_em.is_some(),
        conflito_causal,
        device_id_op: op.device_id.clone(),
    };

    if opcoes.adiar_efeitos_disco_arquivos {
        if let Some(lista) = acoes_disco {
            lista.push(acao);
        }
    } else if let Some(dir) = workspace_dir {
        let backup = arquivos::executar_acao_disco_arquivo_pos_commit(conn, dir, &acao)?;
        if backup.is_some() {
            conflito_salvo = true;
        }
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo,
        ramo_conflito_uuid: None,
    })
}

// 14. Bancadas sincronizáveis do workspace
fn aplicar_upsert_bancadas(conn: &Connection, op: &SyncOp) -> ResTrad<DesfechoUnico> {
    let p = &op.payload;
    let uuid = campo_str(p, "uuid")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&op.entidade_uuid);
    if uuid.trim().is_empty() {
        return Err(ErroTraducao::Invalido("workspaces sem uuid".into()));
    }
    if uuid != op.entidade_uuid {
        return Err(ErroTraducao::Invalido(format!(
            "workspaces uuid ('{uuid}') diverge de entidade_uuid ('{}')",
            op.entidade_uuid
        )));
    }
    let chave = campo_str(p, "chave")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ErroTraducao::Invalido("workspaces sem chave".into()))?;
    let nome = campo_str_opt(p, "nome")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !crate::contratos_v1::eh_sentinela_bancada_geral(chave, s));
    let usado_em = campo_i64_ou(p, "usado_em", 0);
    let arquivado_em = if chave == "geral" {
        None
    } else {
        p.get("arquivado_em").and_then(Value::as_i64)
    };
    let apagado_em = campo_str_opt(p, "apagado_em");

    let existente: Option<String> = conn
        .query_row("SELECT hlc FROM workspaces WHERE uuid = ?1", [uuid], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(ref hlc_local) = existente {
        if comparar_lww(&op.hlc, &op.device_id, hlc_local, device_de_hlc(hlc_local))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
    }

    // Defesa contra colisão UNIQUE(chave) com outro uuid (LWW)
    let colisao: Option<(String, String)> = conn
        .query_row(
            "SELECT uuid, hlc FROM workspaces WHERE chave = ?1 AND uuid != ?2",
            params![chave, uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((outro_uuid, outro_hlc)) = colisao {
        if comparar_lww(&op.hlc, &op.device_id, &outro_hlc, device_de_hlc(&outro_hlc))
            != Ordering::Greater
        {
            return Ok(DesfechoUnico::IgnoradaAntigaOuTombstone);
        }
        conn.execute("DELETE FROM workspaces WHERE uuid = ?1", [&outro_uuid])?;
    }

    if existente.is_some() {
        conn.execute(
            "UPDATE workspaces \
             SET chave = ?1, nome = ?2, usado_em = ?3, arquivado_em = ?4, hlc = ?5, apagado_em = ?6 \
             WHERE uuid = ?7",
            params![chave, nome, usado_em, arquivado_em, op.hlc, apagado_em, uuid],
        )?;
    } else {
        conn.execute(
            "INSERT INTO workspaces (uuid, chave, nome, usado_em, arquivado_em, hlc, apagado_em) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![uuid, chave, nome, usado_em, arquivado_em, op.hlc, apagado_em],
        )?;
    }

    Ok(DesfechoUnico::Aplicada {
        conflito_salvo: false,
        ramo_conflito_uuid: None,
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn kat_v075_sentinelas_da_mesa_geral_vindas_da_rede_viram_none() {
        use crate::db::{EntradaBancadaLocal, listar_bancadas, upsert_bancada};
        use crate::sync::identidade::agora_ms;
        use crate::sync::log::ler_ops_desde;

        let bid = "22222222-3333-4444-8555-777777777777";
        let com_bid = |c: &Connection| {
            c.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [bid],
            )
            .unwrap();
        };
        let dev_a = DeviceLocal::para_teste("dev-sent-a", "linux");
        let ca = abrir_em_memoria_com_device(&dev_a).unwrap();
        com_bid(&ca);
        upsert_bancada(
            &ca,
            &EntradaBancadaLocal { chave: "geral".into(), nome: Some("Minha Mesa".into()), usado_em: 1000, arquivado_em: None },
        )
        .unwrap();
        let op = ler_ops_desde(&ca, 0, 100)
            .unwrap()
            .into_iter()
            .rev()
            .find(|o| o.tabela == crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE)
            .expect("op de workspaces");

        for (nome, esperado) in [
            ("Bancada", None),
            ("Workspace", None),
            ("Geral", None),
            ("Minha Mesa", Some("Minha Mesa")),
        ] {
            let dev_b = DeviceLocal::para_teste("dev-sent-b", "windows");
            let cb = abrir_em_memoria_com_device(&dev_b).unwrap();
            com_bid(&cb);
            let mut op_b = op.clone();
            op_b.payload["nome"] = json!(nome);
            aplicar_op_remota(&cb, &op_b, &dev_b, agora_ms(), None).unwrap();
            let g = listar_bancadas(&cb).unwrap().into_iter().find(|w| w.chave == "geral").unwrap();
            assert_eq!(g.nome.as_deref(), esperado, "nome {nome:?}");
        }
    }
    use crate::db::abrir_em_memoria_com_device;
    use crate::sync::identidade::{Hlc, TETO_DERIVA_FUTURA_MS};
    use crate::sync::log::podar_tombstones;

    const BASE_MS: u64 = 1_750_000_000_000;

    fn hlc(wall_ms: u64, logical: u16, dev: &str) -> String {
        Hlc {
            wall_ms,
            logical,
            device_id: dev.to_string(),
        }
        .to_string()
    }

    fn op_remota(
        op_id: &str,
        dev: &str,
        hlc_str: &str,
        tabela: &str,
        entidade_uuid: &str,
        tipo_op: &str,
        hlc_anterior: Option<&str>,
        payload: Value,
    ) -> SyncOp {
        let d = DeviceLocal::para_teste(dev, "linux");
        let autor = Autor::humano_local(&d);
        SyncOp {
            seq: 0,
            op_id: op_id.to_string(),
            device_id: dev.to_string(),
            hlc: hlc_str.to_string(),
            tabela: tabela.to_string(),
            entidade_uuid: entidade_uuid.to_string(),
            objeto_tag: vec![],
            tipo_op: tipo_op.to_string(),
            contexto_causal: json!({
                "hlc_anterior": hlc_anterior,
                "device_anterior": hlc_anterior.map(device_de_hlc),
            }),
            payload,
            autor,
            assinatura: None,
            origem: "remoto".to_string(),
            criado_em: "2026-06-01T10:00:00Z".to_string(),
        }
    }

    fn nova_replica(dev_id: &str) -> (Connection, DeviceLocal) {
        let dev = DeviceLocal::para_teste(dev_id, "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();
        (conn, dev)
    }

    #[test]
    fn idempotencia_e_rejeicao_deriva_futura_hlc() {
        let (conn, dev) = nova_replica("dev-local");
        let h_ok = hlc(BASE_MS, 1, "dev-remoto");
        let op = op_remota(
            "op-1",
            "dev-remoto",
            &h_ok,
            "tipos",
            "uuid-tipo-novo",
            "upsert",
            None,
            json!({
                "uuid": "uuid-tipo-novo",
                "nome": "Epico",
                "icone": "🚀",
                "cor": "blue",
                "ordem": 9,
                "criado_em": "2026-06-01T10:00:00Z"
            }),
        );

        let r1 = aplicar_op_remota(&conn, &op, &dev, BASE_MS, None).unwrap();
        assert_eq!(
            r1,
            ResultadoAplicacao::Aplicada {
                conflito_salvo: false,
                ramo_conflito_uuid: None,
                drenadas_inbox: 0,
            }
        );

        // Segunda aplicação do mesmo op_id deve ser ignorada como duplicata
        let r2 = aplicar_op_remota(&conn, &op, &dev, BASE_MS, None).unwrap();
        assert_eq!(r2, ResultadoAplicacao::IgnoradaDuplicata);

        // HLC > +5 min no futuro deve ser rejeitado com erro
        let h_futuro = hlc(BASE_MS + TETO_DERIVA_FUTURA_MS + 1, 0, "dev-maluco");
        let op_fut = op_remota(
            "op-futuro",
            "dev-maluco",
            &h_futuro,
            "tipos",
            "uuid-tipo-fut",
            "upsert",
            None,
            json!({ "uuid": "uuid-tipo-fut", "nome": "Futuro" }),
        );
        let err = aplicar_op_remota(&conn, &op_fut, &dev, BASE_MS, None).unwrap_err();
        assert!(matches!(err, Erro::Invalido(_)), "esperado Erro::Invalido, veio {err:?}");
    }

    #[test]
    fn caixa_de_entrada_causal_nota_antes_do_item_e_evento_antes_da_conversa() {
        let (conn, dev) = nova_replica("dev-local");

        // 1. Nota chega antes do item (e versão chega antes da nota!)
        let op_versao = op_remota(
            "op-ver-1",
            "dev-a",
            &hlc(BASE_MS + 3, 0, "dev-a"),
            "versoes",
            "uuid-ver-1",
            "upsert",
            None,
            json!({
                "uuid": "uuid-ver-1",
                "alvo": "nota",
                "alvo_uuid": "uuid-nota-1",
                "conteudo": "rascunho",
                "autor": "Paulo",
                "criado_em": "2026-06-01T10:00:00Z"
            }),
        );
        let r_ver = aplicar_op_remota(&conn, &op_versao, &dev, BASE_MS + 10, None).unwrap();
        assert_eq!(
            r_ver,
            ResultadoAplicacao::EnfileiradaInbox {
                dep_tabela: "notas".into(),
                dep_uuid: "uuid-nota-1".into(),
            }
        );

        let op_nota = op_remota(
            "op-nota-1",
            "dev-a",
            &hlc(BASE_MS + 2, 0, "dev-a"),
            "notas",
            "uuid-nota-1",
            "upsert",
            None,
            json!({
                "uuid": "uuid-nota-1",
                "item_uuid": "uuid-item-1",
                "texto": "Nota citando #deadbee",
                "autor": "Paulo",
                "criado_em": "2026-06-01T10:00:00Z"
            }),
        );
        let r_nota = aplicar_op_remota(&conn, &op_nota, &dev, BASE_MS + 10, None).unwrap();
        assert_eq!(
            r_nota,
            ResultadoAplicacao::EnfileiradaInbox {
                dep_tabela: "itens".into(),
                dep_uuid: "uuid-item-1".into(),
            }
        );

        // Chega o item pai: deve drenar a nota E transitivamente a versão!
        let op_item = op_remota(
            "op-item-1",
            "dev-a",
            &hlc(BASE_MS + 1, 0, "dev-a"),
            "itens",
            "uuid-item-1",
            "upsert",
            None,
            json!({
                "uuid": "uuid-item-1",
                "codigo": "abc1234",
                "titulo": "Doc Pai",
                "corpo": "Corpo",
                "props": {},
                "props_hlc": {},
                "criado_em": "2026-06-01T10:00:00Z",
                "atualizado_em": "2026-06-01T10:00:00Z"
            }),
        );
        let r_item = aplicar_op_remota(&conn, &op_item, &dev, BASE_MS + 10, None).unwrap();
        assert_eq!(
            r_item,
            ResultadoAplicacao::Aplicada {
                conflito_salvo: false,
                ramo_conflito_uuid: None,
                drenadas_inbox: 2,
            }
        );

        let nota_existe: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM notas WHERE uuid = 'uuid-nota-1')", [], |r| r.get(0))
            .unwrap();
        let ver_existe: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM versoes WHERE uuid = 'uuid-ver-1')", [], |r| r.get(0))
            .unwrap();
        assert!(nota_existe && ver_existe);

        // Verifica que menção da nota drenada foi indexada no item
        let tem_mencao: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM mencoes WHERE codigo = 'deadbee')", [], |r| r.get(0))
            .unwrap();
        assert!(tem_mencao);

        // 2. Evento chega antes da conversa
        let op_ev = op_remota(
            "op-ev-1",
            "dev-a",
            &hlc(BASE_MS + 5, 0, "dev-a"),
            "conversa_eventos",
            "uuid-ev-1",
            "upsert",
            None,
            json!({
                "evento_uuid": "uuid-ev-1",
                "conversa_uuid": "uuid-conv-1",
                "seq": 1,
                "tipo": "usuario",
                "dados": { "texto": "oi" },
                "hora": "2026-06-01T10:00:00Z",
                "mandatario_geracao": 1,
                "revisao": 1
            }),
        );
        let r_ev = aplicar_op_remota(&conn, &op_ev, &dev, BASE_MS + 10, None).unwrap();
        assert_eq!(
            r_ev,
            ResultadoAplicacao::EnfileiradaInbox {
                dep_tabela: "conversas".into(),
                dep_uuid: "uuid-conv-1".into(),
            }
        );

        let op_conv = op_remota(
            "op-conv-1",
            "dev-a",
            &hlc(BASE_MS + 4, 0, "dev-a"),
            "conversas",
            "uuid-conv-1",
            "upsert",
            None,
            json!({
                "uuid": "uuid-conv-1",
                "item_uuid": "uuid-item-1",
                "titulo": "Conversa 1",
                "agente": "claude",
                "estado": {},
                "criada_em": "2026-06-01T10:00:00Z",
                "atualizada_em": "2026-06-01T10:00:00Z",
                "mandatario_device_id": "dev-a",
                "mandatario_geracao": 1,
                "ultimo_os": "linux"
            }),
        );
        let r_conv = aplicar_op_remota(&conn, &op_conv, &dev, BASE_MS + 10, None).unwrap();
        assert_eq!(
            r_conv,
            ResultadoAplicacao::Aplicada {
                conflito_salvo: false,
                ramo_conflito_uuid: None,
                drenadas_inbox: 1,
            }
        );

        let inbox_restante: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(inbox_restante, 0);
    }

    #[test]
    fn merge_concorrente_props_hlc_converge_nas_duas_ordens() {
        let aplicar_sequencia = |ordem_ab: bool| -> (Value, Value) {
            let (conn, dev) = nova_replica("dev-c");

            // Cria 2 propriedades compartilhadas com UUIDs fixos
            let op_p1 = op_remota(
                "op-p1",
                "dev-a",
                &hlc(BASE_MS, 1, "dev-a"),
                "propriedades",
                "uuid-prop-status",
                "upsert",
                None,
                json!({ "uuid": "uuid-prop-status", "nome": "EstadoSync", "especie": "status" }),
            );
            let op_p2 = op_remota(
                "op-p2",
                "dev-a",
                &hlc(BASE_MS, 2, "dev-a"),
                "propriedades",
                "uuid-prop-prio",
                "upsert",
                None,
                json!({ "uuid": "uuid-prop-prio", "nome": "PrioSync", "especie": "selecao" }),
            );
            aplicar_op_remota(&conn, &op_p1, &dev, BASE_MS + 100, None).unwrap();
            aplicar_op_remota(&conn, &op_p2, &dev, BASE_MS + 100, None).unwrap();

            let h0 = hlc(BASE_MS + 1, 0, "dev-a");
            let op_base = op_remota(
                "op-base",
                "dev-a",
                &h0,
                "itens",
                "uuid-doc-1",
                "upsert",
                None,
                json!({
                    "uuid": "uuid-doc-1",
                    "codigo": "111aaaa",
                    "titulo": "Doc",
                    "corpo": "Base",
                    "props": { "uuid-prop-status": "A fazer", "uuid-prop-prio": "Média" },
                    "props_hlc": { "uuid-prop-status": h0, "uuid-prop-prio": h0 },
                    "criado_em": "2026-06-01T10:00:00Z",
                    "atualizado_em": "2026-06-01T10:00:00Z"
                }),
            );
            aplicar_op_remota(&conn, &op_base, &dev, BASE_MS + 100, None).unwrap();

            // Edição concorrente de A (muda status em T=10) e B (muda prioridade em T=8)
            let h_a = hlc(BASE_MS + 10, 0, "dev-a");
            let op_a = op_remota(
                "op-a",
                "dev-a",
                &h_a,
                "itens",
                "uuid-doc-1",
                "upsert",
                Some(&h0),
                json!({
                    "uuid": "uuid-doc-1",
                    "codigo": "111aaaa",
                    "titulo": "Doc",
                    "corpo": "Base",
                    "props": { "uuid-prop-status": "Feita", "uuid-prop-prio": "Média" },
                    "props_hlc": { "uuid-prop-status": h_a, "uuid-prop-prio": h0 },
                    "criado_em": "2026-06-01T10:00:00Z",
                    "atualizado_em": "2026-06-01T10:00:10Z"
                }),
            );
            let h_b = hlc(BASE_MS + 8, 0, "dev-b");
            let op_b = op_remota(
                "op-b",
                "dev-b",
                &h_b,
                "itens",
                "uuid-doc-1",
                "upsert",
                Some(&h0),
                json!({
                    "uuid": "uuid-doc-1",
                    "codigo": "111aaaa",
                    "titulo": "Doc",
                    "corpo": "Base",
                    "props": { "uuid-prop-status": "A fazer", "uuid-prop-prio": "Alta" },
                    "props_hlc": { "uuid-prop-status": h0, "uuid-prop-prio": h_b },
                    "criado_em": "2026-06-01T10:00:00Z",
                    "atualizado_em": "2026-06-01T10:00:08Z"
                }),
            );

            if ordem_ab {
                aplicar_op_remota(&conn, &op_a, &dev, BASE_MS + 100, None).unwrap();
                aplicar_op_remota(&conn, &op_b, &dev, BASE_MS + 100, None).unwrap();
            } else {
                aplicar_op_remota(&conn, &op_b, &dev, BASE_MS + 100, None).unwrap();
                aplicar_op_remota(&conn, &op_a, &dev, BASE_MS + 100, None).unwrap();
            }

            let p1_id = id_de_uuid(&conn, "propriedades", "uuid-prop-status").unwrap().unwrap();
            let p2_id = id_de_uuid(&conn, "propriedades", "uuid-prop-prio").unwrap().unwrap();
            let (props_s, phlc_s): (String, String) = conn
                .query_row(
                    "SELECT props, props_hlc FROM itens WHERE uuid = 'uuid-doc-1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let props: Value = serde_json::from_str(&props_s).unwrap();
            let phlc: Value = serde_json::from_str(&phlc_s).unwrap();
            assert_eq!(props[p1_id.to_string()], json!("Feita"));
            assert_eq!(props[p2_id.to_string()], json!("Alta"));
            (props, phlc)
        };

        let ab = aplicar_sequencia(true);
        let ba = aplicar_sequencia(false);
        assert_eq!(ab, ba, "merge de props_hlc deve convergir nas duas ordens");
    }

    #[test]
    fn conflito_real_em_corpo_e_nota_gera_versao_deterministica_e_linear_nao_gera_falso_conflito() {
        let rodar_conflito = |ordem_ab: bool| -> (String, String, String, String) {
            let (conn, dev) = nova_replica("dev-c");
            let h0 = hlc(BASE_MS + 1, 0, "dev-a");

            // Item base + Nota base
            let op_item0 = op_remota(
                "item-0",
                "dev-a",
                &h0,
                "itens",
                "uuid-it-c",
                "upsert",
                None,
                json!({ "uuid": "uuid-it-c", "codigo": "c0nf101", "titulo": "T", "corpo": "Base", "props": {}, "props_hlc": {} }),
            );
            let op_nota0 = op_remota(
                "nota-0",
                "dev-a",
                &hlc(BASE_MS + 1, 1, "dev-a"),
                "notas",
                "uuid-nt-c",
                "upsert",
                None,
                json!({ "uuid": "uuid-nt-c", "item_uuid": "uuid-it-c", "texto": "Nota base", "autor": "Paulo" }),
            );
            aplicar_op_remota(&conn, &op_item0, &dev, BASE_MS + 100, None).unwrap();
            aplicar_op_remota(&conn, &op_nota0, &dev, BASE_MS + 100, None).unwrap();

            let h_a = hlc(BASE_MS + 10, 0, "dev-a");
            let h_b = hlc(BASE_MS + 20, 0, "dev-b"); // B vence
            let op_item_a = op_remota(
                "item-a",
                "dev-a",
                &h_a,
                "itens",
                "uuid-it-c",
                "upsert",
                Some(&h0),
                json!({ "uuid": "uuid-it-c", "codigo": "c0nf101", "titulo": "T", "corpo": "Versao A", "props": {}, "props_hlc": {} }),
            );
            let op_item_b = op_remota(
                "item-b",
                "dev-b",
                &h_b,
                "itens",
                "uuid-it-c",
                "upsert",
                Some(&h0),
                json!({ "uuid": "uuid-it-c", "codigo": "c0nf101", "titulo": "T", "corpo": "Versao B", "props": {}, "props_hlc": {} }),
            );

            let h_n0 = hlc(BASE_MS + 1, 1, "dev-a");
            let h_na = hlc(BASE_MS + 11, 0, "dev-a");
            let h_nb = hlc(BASE_MS + 21, 0, "dev-b");
            let op_nota_a = op_remota(
                "nota-a",
                "dev-a",
                &h_na,
                "notas",
                "uuid-nt-c",
                "upsert",
                Some(&h_n0),
                json!({ "uuid": "uuid-nt-c", "item_uuid": "uuid-it-c", "texto": "Nota A", "autor": "Paulo" }),
            );
            let op_nota_b = op_remota(
                "nota-b",
                "dev-b",
                &h_nb,
                "notas",
                "uuid-nt-c",
                "upsert",
                Some(&h_n0),
                json!({ "uuid": "uuid-nt-c", "item_uuid": "uuid-it-c", "texto": "Nota B", "autor": "Paulo" }),
            );

            let (r_i2, r_n2) = if ordem_ab {
                aplicar_op_remota(&conn, &op_item_a, &dev, BASE_MS + 100, None).unwrap();
                let ri = aplicar_op_remota(&conn, &op_item_b, &dev, BASE_MS + 100, None).unwrap();
                aplicar_op_remota(&conn, &op_nota_a, &dev, BASE_MS + 100, None).unwrap();
                let rn = aplicar_op_remota(&conn, &op_nota_b, &dev, BASE_MS + 100, None).unwrap();
                (ri, rn)
            } else {
                aplicar_op_remota(&conn, &op_item_b, &dev, BASE_MS + 100, None).unwrap();
                let ri = aplicar_op_remota(&conn, &op_item_a, &dev, BASE_MS + 100, None).unwrap();
                aplicar_op_remota(&conn, &op_nota_b, &dev, BASE_MS + 100, None).unwrap();
                let rn = aplicar_op_remota(&conn, &op_nota_a, &dev, BASE_MS + 100, None).unwrap();
                (ri, rn)
            };

            assert!(matches!(r_i2, ResultadoAplicacao::Aplicada { conflito_salvo: true, .. }));
            assert!(matches!(r_n2, ResultadoAplicacao::Aplicada { conflito_salvo: true, .. }));

            let corpo: String = conn
                .query_row("SELECT corpo FROM itens WHERE uuid = 'uuid-it-c'", [], |r| r.get(0))
                .unwrap();
            let (ver_i_uuid, ver_i_txt, ver_i_orig): (String, String, String) = conn
                .query_row(
                    "SELECT uuid, conteudo, conflito_origem FROM versoes WHERE alvo = 'item' AND conflito = 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(corpo, "Versao B");
            assert_eq!(ver_i_txt, "Versao A");
            assert_eq!(ver_i_orig, "dev-a");

            let texto_n: String = conn
                .query_row("SELECT texto FROM notas WHERE uuid = 'uuid-nt-c'", [], |r| r.get(0))
                .unwrap();
            let (ver_n_uuid, ver_n_txt): (String, String) = conn
                .query_row(
                    "SELECT uuid, conteudo FROM versoes WHERE alvo = 'nota' AND conflito = 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(texto_n, "Nota B");
            assert_eq!(ver_n_txt, "Nota A");

            (corpo, ver_i_uuid, texto_n, ver_n_uuid)
        };

        let ab = rodar_conflito(true);
        let ba = rodar_conflito(false);
        assert_eq!(ab, ba, "versões de conflito devem ter o mesmo uuid determinístico nas duas ordens");

        // Entrega fora de ordem de cadeia linear (v2 chega antes de v1, e v3 chega depois) NÃO gera conflito!
        let (conn, dev) = nova_replica("dev-lin");
        let h1 = hlc(BASE_MS + 1, 0, "dev-a");
        let h2 = hlc(BASE_MS + 2, 0, "dev-b");
        let h3 = hlc(BASE_MS + 3, 0, "dev-a");

        let op_v1 = op_remota(
            "lin-1",
            "dev-a",
            &h1,
            "itens",
            "uuid-lin",
            "upsert",
            None,
            json!({ "uuid": "uuid-lin", "codigo": "1112223", "titulo": "L", "corpo": "v1", "props": {}, "props_hlc": {} }),
        );
        let op_v2 = op_remota(
            "lin-2",
            "dev-b",
            &h2,
            "itens",
            "uuid-lin",
            "upsert",
            Some(&h1),
            json!({ "uuid": "uuid-lin", "codigo": "1112223", "titulo": "L", "corpo": "v2", "props": {}, "props_hlc": {} }),
        );
        let op_v3 = op_remota(
            "lin-3",
            "dev-a",
            &h3,
            "itens",
            "uuid-lin",
            "upsert",
            Some(&h2),
            json!({ "uuid": "uuid-lin", "codigo": "1112223", "titulo": "L", "corpo": "v3", "props": {}, "props_hlc": {} }),
        );

        // v2 chega primeiro, depois v1 (fora de ordem!), depois v3
        let r2 = aplicar_op_remota(&conn, &op_v2, &dev, BASE_MS + 50, None).unwrap();
        assert_eq!(r2, ResultadoAplicacao::Aplicada { conflito_salvo: false, ramo_conflito_uuid: None, drenadas_inbox: 0 });
        let r1 = aplicar_op_remota(&conn, &op_v1, &dev, BASE_MS + 50, None).unwrap();
        assert_eq!(r1, ResultadoAplicacao::IgnoradaAntigaOuTombstone);
        let r3 = aplicar_op_remota(&conn, &op_v3, &dev, BASE_MS + 50, None).unwrap();
        assert_eq!(r3, ResultadoAplicacao::Aplicada { conflito_salvo: false, ramo_conflito_uuid: None, drenadas_inbox: 0 });

        let qtd_conflitos: i64 = conn
            .query_row("SELECT COUNT(*) FROM versoes WHERE conflito = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(qtd_conflitos, 0, "cadeia linear fora de ordem não deve gerar falso conflito");
    }

    #[test]
    fn colisoes_unique_convergem_deterministicamente_nas_duas_ordens() {
        let rodar = |ordem_ab: bool| -> (
            (String, String),
            (String, String),
            (String, String),
            (String, String),
            (bool, bool),
        ) {
            let (conn, dev) = nova_replica("dev-u");
            let h_a = hlc(BASE_MS + 10, 0, "dev-a");
            let h_b = hlc(BASE_MS + 20, 0, "dev-b"); // B vence em todas

            let op_tipo_a = op_remota("ta", "dev-a", &h_a, "tipos", "uuid-ta", "upsert", None, json!({ "uuid": "uuid-ta", "nome": "Projeto" }));
            let op_tipo_b = op_remota("tb", "dev-b", &h_b, "tipos", "uuid-tb", "upsert", None, json!({ "uuid": "uuid-tb", "nome": "projeto" }));

            let op_prop_a = op_remota("pa", "dev-a", &h_a, "propriedades", "uuid-pa", "upsert", None, json!({ "uuid": "uuid-pa", "nome": "Cliente", "especie": "texto" }));
            let op_prop_b = op_remota("pb", "dev-b", &h_b, "propriedades", "uuid-pb", "upsert", None, json!({ "uuid": "uuid-pb", "nome": "CLIENTE", "especie": "texto" }));

            let op_cons_a = op_remota("ca", "dev-a", &h_a, "consultas", "uuid-ca", "upsert", None, json!({ "uuid": "uuid-ca", "nome": "Relatorio", "sql": "SELECT 1" }));
            let op_cons_b = op_remota("cb", "dev-b", &h_b, "consultas", "uuid-cb", "upsert", None, json!({ "uuid": "uuid-cb", "nome": "Relatorio", "sql": "SELECT 2" }));

            let op_item_a = op_remota("ia", "dev-a", &h_a, "itens", "uuid-ia", "upsert", None, json!({ "uuid": "uuid-ia", "codigo": "dead123", "titulo": "A", "corpo": "", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:01Z" }));
            let op_item_b = op_remota("ib", "dev-b", &h_b, "itens", "uuid-ib", "upsert", None, json!({ "uuid": "uuid-ib", "codigo": "dead123", "titulo": "B", "corpo": "", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:05Z" }));

            let op_mod_a = op_remota("ma", "dev-a", &h_a, "modelos", "uuid-ma", "upsert", None, json!({ "uuid": "uuid-ma", "tipo_uuid": "uuid-tb", "nome": "M1", "padrao": true, "props": {} }));
            let op_mod_b = op_remota("mb", "dev-b", &h_b, "modelos", "uuid-mb", "upsert", None, json!({ "uuid": "uuid-mb", "tipo_uuid": "uuid-tb", "nome": "M2", "padrao": true, "props": {} }));

            let pares = [
                (op_tipo_a, op_tipo_b),
                (op_prop_a, op_prop_b),
                (op_cons_a, op_cons_b),
                (op_item_a, op_item_b),
                (op_mod_a, op_mod_b),
            ];
            for (a, b) in pares {
                if ordem_ab {
                    aplicar_op_remota(&conn, &a, &dev, BASE_MS + 100, None).unwrap();
                    aplicar_op_remota(&conn, &b, &dev, BASE_MS + 100, None).unwrap();
                } else {
                    aplicar_op_remota(&conn, &b, &dev, BASE_MS + 100, None).unwrap();
                    aplicar_op_remota(&conn, &a, &dev, BASE_MS + 100, None).unwrap();
                }
            }

            let ta: String = conn.query_row("SELECT nome FROM tipos WHERE uuid = 'uuid-ta'", [], |r| r.get(0)).unwrap();
            let tb: String = conn.query_row("SELECT nome FROM tipos WHERE uuid = 'uuid-tb'", [], |r| r.get(0)).unwrap();
            let pa: String = conn.query_row("SELECT nome FROM propriedades WHERE uuid = 'uuid-pa'", [], |r| r.get(0)).unwrap();
            let pb: String = conn.query_row("SELECT nome FROM propriedades WHERE uuid = 'uuid-pb'", [], |r| r.get(0)).unwrap();
            let ca: String = conn.query_row("SELECT nome FROM consultas WHERE uuid = 'uuid-ca'", [], |r| r.get(0)).unwrap();
            let cb: String = conn.query_row("SELECT nome FROM consultas WHERE uuid = 'uuid-cb'", [], |r| r.get(0)).unwrap();
            let ia: String = conn.query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-ia'", [], |r| r.get(0)).unwrap();
            let ib: String = conn.query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-ib'", [], |r| r.get(0)).unwrap();
            let ma: bool = conn.query_row("SELECT padrao != 0 FROM modelos WHERE uuid = 'uuid-ma'", [], |r| r.get(0)).unwrap();
            let mb: bool = conn.query_row("SELECT padrao != 0 FROM modelos WHERE uuid = 'uuid-mb'", [], |r| r.get(0)).unwrap();

            assert_eq!(tb, "projeto");
            assert_eq!(ta, "Projeto (2)");
            assert_eq!(pb, "CLIENTE");
            assert_eq!(pa, "Cliente (2)");
            assert_eq!(cb, "Relatorio");
            assert_eq!(ca, "Relatorio (2)");
            // M8: item criado primeiro (uuid-ia) mantém o código de forma imutável
            assert_eq!(ia, "dead123");
            assert_ne!(ib, "dead123");
            assert_eq!(ib.len(), 7);
            assert!(!ma && mb);

            ((ta, tb), (pa, pb), (ca, cb), (ia, ib), (ma, mb))
        };

        assert_eq!(rodar(true), rodar(false), "todas as colisões UNIQUE devem convergir nas duas ordens");
    }

    #[test]
    fn anti_ressurreicao_tombstone_e_poda_cutoff() {
        let (conn, dev) = nova_replica("dev-anti");

        // 1. Tombstone vence upsert antigo e remove linha existente
        let h1 = hlc(BASE_MS + 1, 0, "dev-a");
        let h2 = hlc(BASE_MS + 2, 0, "dev-b");
        let op_ins = op_remota(
            "anti-1",
            "dev-a",
            &h1,
            "itens",
            "uuid-morto",
            "upsert",
            None,
            json!({ "uuid": "uuid-morto", "codigo": "999aaaa", "titulo": "Vivo", "corpo": "", "props": {}, "props_hlc": {} }),
        );
        aplicar_op_remota(&conn, &op_ins, &dev, BASE_MS + 100, None).unwrap();

        let op_tomb = op_remota(
            "anti-2",
            "dev-b",
            &h2,
            "itens",
            "uuid-morto",
            "tombstone",
            Some(&h1),
            json!({ "apagado_em": "2026-06-01T10:05:00Z", "epoca": 1 }),
        );
        let rt = aplicar_op_remota(&conn, &op_tomb, &dev, BASE_MS + 100, None).unwrap();
        assert!(matches!(rt, ResultadoAplicacao::Aplicada { .. }));
        assert!(id_de_uuid(&conn, "itens", "uuid-morto").unwrap().is_none());

        // Chega outro upsert antigo (HLC < tombstone): nunca ressuscita!
        let op_zumbi = op_remota(
            "anti-3",
            "dev-a",
            &hlc(BASE_MS + 1, 5, "dev-a"),
            "itens",
            "uuid-morto",
            "upsert",
            None,
            json!({ "uuid": "uuid-morto", "codigo": "999aaaa", "titulo": "Zumbi", "corpo": "", "props": {}, "props_hlc": {} }),
        );
        let rz = aplicar_op_remota(&conn, &op_zumbi, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(rz, ResultadoAplicacao::IgnoradaAntigaOuTombstone);
        assert!(id_de_uuid(&conn, "itens", "uuid-morto").unwrap().is_none());

        // 2. Poda de tombstones + cutoff: mesmo sem linha em sync_tombstones, upsert <= cutoff nunca recria!
        let cutoff = hlc(BASE_MS + 50, 0, "dev-anti");
        podar_tombstones(&conn, &cutoff).unwrap();
        let qtd_tombs: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_tombstones", [], |r| r.get(0))
            .unwrap();
        assert_eq!(qtd_tombs, 0);

        let op_pos_poda = op_remota(
            "anti-4",
            "dev-a",
            &hlc(BASE_MS + 40, 0, "dev-a"),
            "itens",
            "uuid-antigo-podado",
            "upsert",
            None,
            json!({ "uuid": "uuid-antigo-podado", "codigo": "888bbbb", "titulo": "Fantasma", "corpo": "", "props": {}, "props_hlc": {} }),
        );
        let rp = aplicar_op_remota(&conn, &op_pos_poda, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(rp, ResultadoAplicacao::IgnoradaAntigaOuTombstone);
        assert!(id_de_uuid(&conn, "itens", "uuid-antigo-podado").unwrap().is_none());
    }

    #[test]
    fn split_brain_conversa_eventos_e_conversa_cortar() {
        let rodar_split = |ordem_ab: bool| -> (String, String, String, String) {
            let (conn, dev) = nova_replica("dev-sb");
            let op_conv = op_remota(
                "sb-conv",
                "dev-a",
                &hlc(BASE_MS + 1, 0, "dev-a"),
                "conversas",
                "uuid-conv-sb",
                "upsert",
                None,
                json!({
                    "uuid": "uuid-conv-sb",
                    "titulo": "Discussao Arquitetura",
                    "agente": "claude",
                    "estado": {},
                    "mandatario_device_id": "dev-a",
                    "mandatario_geracao": 1
                }),
            );
            aplicar_op_remota(&conn, &op_conv, &dev, BASE_MS + 100, None).unwrap();

            // Dois eventos diferentes no mesmo (conversa, seq=1): gen=2 (dev-a) vs gen=3 (dev-b, vence!)
            let op_ea = op_remota(
                "sb-ea",
                "dev-a",
                &hlc(BASE_MS + 10, 0, "dev-a"),
                "conversa_eventos",
                "uuid-ev-a",
                "upsert",
                None,
                json!({
                    "evento_uuid": "uuid-ev-a",
                    "conversa_uuid": "uuid-conv-sb",
                    "seq": 1,
                    "tipo": "usuario",
                    "dados": { "texto": "Caminho A" },
                    "hora": "2026-06-01T10:01:00Z",
                    "mandatario_geracao": 2,
                    "revisao": 1
                }),
            );
            let op_eb = op_remota(
                "sb-eb",
                "dev-b",
                &hlc(BASE_MS + 11, 0, "dev-b"),
                "conversa_eventos",
                "uuid-ev-b",
                "upsert",
                None,
                json!({
                    "evento_uuid": "uuid-ev-b",
                    "conversa_uuid": "uuid-conv-sb",
                    "seq": 1,
                    "tipo": "usuario",
                    "dados": { "texto": "Caminho B" },
                    "hora": "2026-06-01T10:02:00Z",
                    "mandatario_geracao": 3,
                    "revisao": 1
                }),
            );

            let res2 = if ordem_ab {
                aplicar_op_remota(&conn, &op_ea, &dev, BASE_MS + 100, None).unwrap();
                aplicar_op_remota(&conn, &op_eb, &dev, BASE_MS + 100, None).unwrap()
            } else {
                aplicar_op_remota(&conn, &op_eb, &dev, BASE_MS + 100, None).unwrap();
                aplicar_op_remota(&conn, &op_ea, &dev, BASE_MS + 100, None).unwrap()
            };

            let ramo_uuid = match res2 {
                ResultadoAplicacao::Aplicada { ramo_conflito_uuid: Some(u), .. } => u,
                outro => panic!("esperava ramo_conflito_uuid, veio {outro:?}"),
            };

            let conv_id = id_de_uuid(&conn, "conversas", "uuid-conv-sb").unwrap().unwrap();
            let ramo_id = id_de_uuid(&conn, "conversas", &ramo_uuid).unwrap().unwrap();
            let principal_ev: String = conn
                .query_row(
                    "SELECT evento_uuid FROM conversa_eventos WHERE conversa_id = ?1 AND seq = 1",
                    [conv_id],
                    |r| r.get(0),
                )
                .unwrap();
            let ramo_ev: String = conn
                .query_row(
                    "SELECT evento_uuid FROM conversa_eventos WHERE conversa_id = ?1 AND seq = 1",
                    [ramo_id],
                    |r| r.get(0),
                )
                .unwrap();
            let ramo_titulo: String = conn
                .query_row("SELECT titulo FROM conversas WHERE id = ?1", [ramo_id], |r| r.get(0))
                .unwrap();

            assert_eq!(principal_ev, "uuid-ev-b");
            assert_eq!(ramo_ev, "uuid-ev-a");
            assert_eq!(ramo_titulo, "Discussao Arquitetura (conflito offline — dev-a)");
            (ramo_uuid, ramo_titulo, principal_ev, ramo_ev)
        };

        assert_eq!(rodar_split(true), rodar_split(false));

        // Testa conversa.cortar (incluindo enfileiramento quando conversa ainda não existe)
        let (conn, dev) = nova_replica("dev-cut");
        let op_cortar = op_remota(
            "cut-1",
            "dev-a",
            &hlc(BASE_MS + 20, 0, "dev-a"),
            "conversa_eventos",
            "uuid-conv-cut",
            "cortar",
            None,
            json!({
                "conversa_uuid": "uuid-conv-cut",
                "desde_seq": 2,
                "mandatario_geracao": 2
            }),
        );
        // Chega antes da conversa: vai para sync_inbox!
        let rc_inbox = aplicar_op_remota(&conn, &op_cortar, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(
            rc_inbox,
            ResultadoAplicacao::EnfileiradaInbox {
                dep_tabela: "conversas".into(),
                dep_uuid: "uuid-conv-cut".into(),
            }
        );

        // Cria a conversa, drena cortar, insere eventos e testa um novo cortar com eventos presentes
        let op_conv = op_remota(
            "cut-conv",
            "dev-a",
            &hlc(BASE_MS + 1, 0, "dev-a"),
            "conversas",
            "uuid-conv-cut",
            "upsert",
            None,
            json!({ "uuid": "uuid-conv-cut", "titulo": "Corte", "agente": "claude", "estado": {} }),
        );
        let r_conv = aplicar_op_remota(&conn, &op_conv, &dev, BASE_MS + 100, None).unwrap();
        assert!(matches!(r_conv, ResultadoAplicacao::Aplicada { drenadas_inbox: 1, .. }));

        for (seq, geracao, ts) in [(1, 2, BASE_MS + 2), (2, 2, BASE_MS + 3), (3, 5, BASE_MS + 40)] {
            let op_e = op_remota(
                &format!("ev-{seq}"),
                "dev-a",
                &hlc(ts, 0, "dev-a"),
                "conversa_eventos",
                &format!("uuid-ev-cut-{seq}"),
                "upsert",
                None,
                json!({
                    "evento_uuid": format!("uuid-ev-cut-{seq}"),
                    "conversa_uuid": "uuid-conv-cut",
                    "seq": seq,
                    "tipo": "usuario",
                    "dados": { "texto": format!("msg {seq}") },
                    "mandatario_geracao": geracao,
                    "revisao": 1
                }),
            );
            aplicar_op_remota(&conn, &op_e, &dev, BASE_MS + 100, None).unwrap();
        }

        // Corta a partir de seq 2 com gen=2 e hlc=BASE_MS+25: remove seq 2 (gen 2 <= 2), mantém seq 1 (<2) e seq 3 (gen 5 > 2 e hlc > cut)
        let op_cortar_2 = op_remota(
            "cut-2",
            "dev-a",
            &hlc(BASE_MS + 25, 0, "dev-a"),
            "conversa_eventos",
            "uuid-conv-cut",
            "cortar",
            None,
            json!({
                "conversa_uuid": "uuid-conv-cut",
                "desde_seq": 2,
                "mandatario_geracao": 2
            }),
        );
        aplicar_op_remota(&conn, &op_cortar_2, &dev, BASE_MS + 100, None).unwrap();

        let cid = id_de_uuid(&conn, "conversas", "uuid-conv-cut").unwrap().unwrap();
        let seqs: Vec<i64> = conn
            .prepare("SELECT seq FROM conversa_eventos WHERE conversa_id = ?1 ORDER BY seq")
            .unwrap()
            .query_map([cid], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(seqs, vec![1, 3]);
    }

    #[test]
    fn conversas_preserva_campos_locais_tarefas_bloqueia_pasta_externa_e_fts5_nao_duplica() {
        let (conn, dev) = nova_replica("dev-seg");
        let workspace = Path::new("/tmp/bancada-teste-seg");

        // 1. Conversa existente com campos estritamente locais preenchidos
        conn.execute(
            "INSERT INTO conversas \
             (uuid, titulo, agente, sessao, sessao_agente, cwd, yolo, estado, criada_em, atualizada_em, hlc, autor_json, mandatario_device_id, mandatario_geracao) \
             VALUES ('uuid-conv-loc', 'Original', 'claude', 'sess-secreta', 'ag-secreto', '/home/paulo/privado', 1, '{}', '2026-01-01', '2026-01-01', ?1, '{}', 'dev-seg', 1)",
            [hlc(BASE_MS + 1, 0, "dev-seg")],
        )
        .unwrap();

        // Upsert remoto tentando atualizar conversa (mesmo incluindo campos locais maliciosos no payload)
        let op_conv_upd = op_remota(
            "conv-upd",
            "dev-remoto",
            &hlc(BASE_MS + 10, 0, "dev-remoto"),
            "conversas",
            "uuid-conv-loc",
            "upsert",
            None,
            json!({
                "uuid": "uuid-conv-loc",
                "titulo": "Titulo Remoto",
                "agente": "codex",
                "sessao": "HACKED",
                "sessao_agente": "HACKED",
                "cwd": "/etc/passwd",
                "yolo": true,
                "estado": {},
                "mandatario_device_id": "dev-remoto",
                "mandatario_geracao": 2
            }),
        );
        aplicar_op_remota(&conn, &op_conv_upd, &dev, BASE_MS + 100, Some(workspace)).unwrap();

        let (titulo, sessao, sessao_ag, cwd, yolo): (String, Option<String>, Option<String>, Option<String>, i64) = conn
            .query_row(
                "SELECT titulo, sessao, sessao_agente, cwd, yolo FROM conversas WHERE uuid = 'uuid-conv-loc'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(titulo, "Titulo Remoto");
        assert_eq!(sessao.as_deref(), Some("sess-secreta"));
        assert_eq!(sessao_ag.as_deref(), Some("ag-secreto"));
        assert_eq!(cwd.as_deref(), Some("/home/paulo/privado"));
        assert_eq!(yolo, 1);

        // Nova conversa remota nasce com sessao/sessao_agente/cwd = NULL e yolo = 0
        let op_conv_nova = op_remota(
            "conv-nova",
            "dev-remoto",
            &hlc(BASE_MS + 11, 0, "dev-remoto"),
            "conversas",
            "uuid-conv-nova",
            "upsert",
            None,
            json!({
                "uuid": "uuid-conv-nova",
                "titulo": "Nova Remota",
                "agente": "claude",
                "sessao": "nao-pode",
                "cwd": "/root",
                "yolo": true,
                "estado": {}
            }),
        );
        aplicar_op_remota(&conn, &op_conv_nova, &dev, BASE_MS + 100, Some(workspace)).unwrap();
        let (s2, sa2, cwd2, yolo2): (Option<String>, Option<String>, Option<String>, i64) = conn
            .query_row(
                "SELECT sessao, sessao_agente, cwd, yolo FROM conversas WHERE uuid = 'uuid-conv-nova'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert!(s2.is_none() && sa2.is_none() && cwd2.is_none() && yolo2 == 0);

        // 2. Tarefas: caminho externo absoluto vira ""; @bancada/... resolve sob bancada_dir
        let op_t_ext = op_remota(
            "t-ext",
            "dev-remoto",
            &hlc(BASE_MS + 12, 0, "dev-remoto"),
            "conversa_tarefas",
            "uuid-t-ext",
            "upsert",
            None,
            json!({
                "uuid": "uuid-t-ext",
                "pai_uuid": "uuid-conv-loc",
                "conversa_uuid": "uuid-conv-nova",
                "titulo": "T Ext",
                "pedido": "ok",
                "agente": "codex",
                "modelo": "o3",
                "pasta": "/etc/shadow",
                "pasta_rel": "/etc/shadow"
            }),
        );
        aplicar_op_remota(&conn, &op_t_ext, &dev, BASE_MS + 100, Some(workspace)).unwrap();
        let (p_ext, pr_ext): (String, String) = conn
            .query_row("SELECT pasta, pasta_rel FROM conversa_tarefas WHERE uuid = 'uuid-t-ext'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(p_ext, "");
        assert_eq!(pr_ext, "");

        let op_t_int = op_remota(
            "t-int",
            "dev-remoto",
            &hlc(BASE_MS + 13, 0, "dev-remoto"),
            "conversa_tarefas",
            "uuid-t-int",
            "upsert",
            None,
            json!({
                "uuid": "uuid-t-int",
                "pai_uuid": "uuid-conv-loc",
                "conversa_uuid": "uuid-conv-nova",
                "titulo": "T Int",
                "pedido": "ok",
                "agente": "codex",
                "modelo": "o3",
                "pasta_rel": "@bancada/itens/abc1234"
            }),
        );
        aplicar_op_remota(&conn, &op_t_int, &dev, BASE_MS + 100, Some(workspace)).unwrap();
        let p_int: String = conn
            .query_row("SELECT pasta FROM conversa_tarefas WHERE uuid = 'uuid-t-int'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p_int, workspace.join("itens/abc1234").to_string_lossy().as_ref());

        // 3. FTS5 e menções em itens e notas: atualizações múltiplas não duplicam entradas em busca nem mencoes
        let h1 = hlc(BASE_MS + 14, 0, "dev-remoto");
        let h2 = hlc(BASE_MS + 15, 0, "dev-remoto");
        let op_i1 = op_remota(
            "fts-1",
            "dev-remoto",
            &h1,
            "itens",
            "uuid-fts",
            "upsert",
            None,
            json!({ "uuid": "uuid-fts", "codigo": "aa11bb2", "titulo": "Alfa", "corpo": "Cita #1234567", "props": {}, "props_hlc": {} }),
        );
        let op_i2 = op_remota(
            "fts-2",
            "dev-remoto",
            &h2,
            "itens",
            "uuid-fts",
            "upsert",
            Some(&h1),
            json!({ "uuid": "uuid-fts", "codigo": "aa11bb2", "titulo": "Beta", "corpo": "Cita #abcdef0", "props": {}, "props_hlc": {} }),
        );
        aplicar_op_remota(&conn, &op_i1, &dev, BASE_MS + 100, None).unwrap();
        aplicar_op_remota(&conn, &op_i2, &dev, BASE_MS + 100, None).unwrap();

        let item_id = id_de_uuid(&conn, "itens", "uuid-fts").unwrap().unwrap();
        let fts_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM busca WHERE origem = 'i' AND ref = ?1", [item_id], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_count, 1, "FTS5 não pode duplicar entradas após update");
        let fts_match_beta: i64 = conn
            .query_row("SELECT COUNT(*) FROM busca WHERE busca MATCH 'Beta' AND ref = ?1", [item_id], |r| r.get(0))
            .unwrap();
        let fts_match_alfa: i64 = conn
            .query_row("SELECT COUNT(*) FROM busca WHERE busca MATCH 'Alfa' AND ref = ?1", [item_id], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_match_beta, 1);
        assert_eq!(fts_match_alfa, 0);

        let mencoes: Vec<String> = conn
            .prepare("SELECT codigo FROM mencoes WHERE item_id = ?1")
            .unwrap()
            .query_map([item_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(mencoes, vec!["abcdef0".to_string()]);
    }

    #[test]
    fn funciona_dentro_de_transacao_externa_e_cobre_todas_as_12_tabelas() {
        let (mut conn, dev) = nova_replica("dev-12");

        // Abre transação externa para provar que SavepointGuard funciona aninhado
        let tx = conn.transaction().unwrap();
        let workspace = Path::new("/tmp/bancada-12-ap");

        let ops = vec![
            op_remota("o1", "dev-r", &hlc(BASE_MS + 1, 0, "dev-r"), "tipos", "u-tipo", "upsert", None, json!({ "uuid": "u-tipo", "nome": "Tipo12" })),
            op_remota("o2", "dev-r", &hlc(BASE_MS + 2, 0, "dev-r"), "propriedades", "u-prop", "upsert", None, json!({ "uuid": "u-prop", "nome": "Prop12", "especie": "texto", "opcoes": [], "config": {} })),
            op_remota("o3", "dev-r", &hlc(BASE_MS + 3, 0, "dev-r"), "tipo_propriedades", "u-tipo:u-prop", "upsert", None, json!({ "tipo_uuid": "u-tipo", "propriedade_uuid": "u-prop", "ordem": 1, "opcoes": null })),
            op_remota("o4", "dev-r", &hlc(BASE_MS + 4, 0, "dev-r"), "modelos", "u-mod", "upsert", None, json!({ "uuid": "u-mod", "tipo_uuid": "u-tipo", "nome": "Mod12", "padrao": true, "props": { "u-prop": "v" } })),
            op_remota("o5", "dev-r", &hlc(BASE_MS + 5, 0, "dev-r"), "itens", "u-item", "upsert", None, json!({ "uuid": "u-item", "codigo": "121212a", "titulo": "Item12", "tipo_uuid": "u-tipo", "corpo": "ok", "props": { "u-prop": "val" }, "props_hlc": { "u-prop": hlc(BASE_MS + 5, 0, "dev-r") } })),
            op_remota("o6", "dev-r", &hlc(BASE_MS + 6, 0, "dev-r"), "notas", "u-nota", "upsert", None, json!({ "uuid": "u-nota", "item_uuid": "u-item", "texto": "Nota12", "autor": "Paulo" })),
            op_remota("o7", "dev-r", &hlc(BASE_MS + 7, 0, "dev-r"), "visoes", "u-visao", "upsert", None, json!({ "uuid": "u-visao", "nome": "Visao12", "layout": "tabela", "filtro": { "tipos": ["u-tipo"] }, "config": { "colunas": ["u-prop"] } })),
            op_remota("o8", "dev-r", &hlc(BASE_MS + 8, 0, "dev-r"), "versoes", "u-ver", "upsert", None, json!({ "uuid": "u-ver", "alvo": "item", "alvo_uuid": "u-item", "conteudo": "v0", "autor": "Paulo" })),
            op_remota("o9", "dev-r", &hlc(BASE_MS + 9, 0, "dev-r"), "consultas", "u-cons", "upsert", None, json!({ "uuid": "u-cons", "nome": "Cons12", "sql": "SELECT 1" })),
            op_remota("o10", "dev-r", &hlc(BASE_MS + 10, 0, "dev-r"), "conversas", "u-conv", "upsert", None, json!({ "uuid": "u-conv", "item_uuid": "u-item", "titulo": "Conv12", "agente": "claude", "estado": {} })),
            op_remota("o11", "dev-r", &hlc(BASE_MS + 11, 0, "dev-r"), "conversa_eventos", "u-ev", "upsert", None, json!({ "evento_uuid": "u-ev", "conversa_uuid": "u-conv", "seq": 1, "tipo": "usuario", "dados": { "texto": "oi" } })),
            op_remota("o12", "dev-r", &hlc(BASE_MS + 12, 0, "dev-r"), "conversa_tarefas", "u-tar", "upsert", None, json!({ "uuid": "u-tar", "pai_uuid": "u-conv", "conversa_uuid": "u-conv", "titulo": "Tar12", "pedido": "p", "agente": "codex", "modelo": "o3", "pasta_rel": "@bancada/itens/121212a" })),
        ];

        for op in &ops {
            let r = aplicar_op_remota(&tx, op, &dev, BASE_MS + 100, Some(workspace)).unwrap();
            assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }), "falha em {}: {r:?}", op.tabela);
        }
        tx.commit().unwrap();

        assert!(id_de_uuid(&conn, "tipos", "u-tipo").unwrap().is_some());
        assert!(id_de_uuid(&conn, "propriedades", "u-prop").unwrap().is_some());
        assert!(id_de_uuid(&conn, "modelos", "u-mod").unwrap().is_some());
        assert!(id_de_uuid(&conn, "itens", "u-item").unwrap().is_some());
        assert!(id_de_uuid(&conn, "notas", "u-nota").unwrap().is_some());
        assert!(id_de_uuid(&conn, "visoes", "u-visao").unwrap().is_some());
        assert!(id_de_uuid(&conn, "versoes", "u-ver").unwrap().is_some());
        assert!(id_de_uuid(&conn, "consultas", "u-cons").unwrap().is_some());
        assert!(id_de_uuid(&conn, "conversas", "u-conv").unwrap().is_some());
        assert!(id_de_uuid(&conn, "conversa_tarefas", "u-tar").unwrap().is_some());
    }

    #[test]
    fn colisao_codigo_atualiza_relacao_e_ligacoes_e_remocao_concorrente_props_hlc() {
        let (conn, dev) = nova_replica("dev-rel");

        // Cria propriedade de relação
        let op_pr = op_remota(
            "rel-p",
            "dev-a",
            &hlc(BASE_MS + 1, 0, "dev-a"),
            "propriedades",
            "uuid-prop-rel",
            "upsert",
            None,
            json!({ "uuid": "uuid-prop-rel", "nome": "BloqueiaSync", "especie": "relacao", "config": {} }),
        );
        aplicar_op_remota(&conn, &op_pr, &dev, BASE_MS + 100, None).unwrap();

        // Item A (criado depois, vai perder a colisão de código) e Item X que aponta para A via relação
        let op_a = op_remota(
            "rel-ia",
            "dev-a",
            &hlc(BASE_MS + 2, 0, "dev-a"),
            "itens",
            "uuid-item-a",
            "upsert",
            None,
            json!({ "uuid": "uuid-item-a", "codigo": "cafe123", "titulo": "A", "corpo": "", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:05Z" }),
        );
        let op_x = op_remota(
            "rel-ix",
            "dev-a",
            &hlc(BASE_MS + 3, 0, "dev-a"),
            "itens",
            "uuid-item-x",
            "upsert",
            None,
            json!({
                "uuid": "uuid-item-x",
                "codigo": "beef456",
                "titulo": "X",
                "corpo": "",
                "props": { "uuid-prop-rel": ["cafe123"] },
                "props_hlc": { "uuid-prop-rel": hlc(BASE_MS + 3, 0, "dev-a") }
            }),
        );
        aplicar_op_remota(&conn, &op_a, &dev, BASE_MS + 100, None).unwrap();
        aplicar_op_remota(&conn, &op_x, &dev, BASE_MS + 100, None).unwrap();

        // Chega Item B com mesmo código "cafe123" e criado_em ANTERIOR (vence de forma imutável!)
        let op_b = op_remota(
            "rel-ib",
            "dev-b",
            &hlc(BASE_MS + 10, 0, "dev-b"),
            "itens",
            "uuid-item-b",
            "upsert",
            None,
            json!({ "uuid": "uuid-item-b", "codigo": "cafe123", "titulo": "B", "corpo": "", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:01Z" }),
        );
        aplicar_op_remota(&conn, &op_b, &dev, BASE_MS + 100, None).unwrap();

        let novo_cod_a: String = conn
            .query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-item-a'", [], |r| r.get(0))
            .unwrap();
        let cod_b: String = conn
            .query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-item-b'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cod_b, "cafe123");
        assert_ne!(novo_cod_a, "cafe123");

        // Item X deve ter atualizado sua relação e tabela ligacoes para o novo código de A
        let ix_id = id_de_uuid(&conn, "itens", "uuid-item-x").unwrap().unwrap();
        let alvos_lig: Vec<String> = conn
            .prepare("SELECT alvo FROM ligacoes WHERE item_id = ?1")
            .unwrap()
            .query_map([ix_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(alvos_lig, vec![novo_cod_a]);

        // Remoção concorrente em props_hlc: remover prop vence valor antigo nas duas ordens
        let h_rem = hlc(BASE_MS + 20, 0, "dev-b");
        let op_x_rem = op_remota(
            "rel-ix-rem",
            "dev-b",
            &h_rem,
            "itens",
            "uuid-item-x",
            "upsert",
            Some(&hlc(BASE_MS + 3, 0, "dev-a")),
            json!({
                "uuid": "uuid-item-x",
                "codigo": "beef456",
                "titulo": "X",
                "corpo": "",
                "props": {},
                "props_hlc": { "uuid-prop-rel": h_rem }
            }),
        );
        aplicar_op_remota(&conn, &op_x_rem, &dev, BASE_MS + 100, None).unwrap();
        let props_pos_rem: String = conn
            .query_row("SELECT props FROM itens WHERE uuid = 'uuid-item-x'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&props_pos_rem).unwrap(), json!({}));
    }

    #[test]
    fn tombstone_antigo_nao_apaga_linha_local_mais_nova_e_revisao_evento_e_fts5_notas() {
        let (conn, dev) = nova_replica("dev-edge");

        // 1. Linha local mais nova vence tombstone antigo
        let op_ins = op_remota(
            "ed-1",
            "dev-a",
            &hlc(BASE_MS + 20, 0, "dev-a"),
            "itens",
            "uuid-vivo",
            "upsert",
            None,
            json!({ "uuid": "uuid-vivo", "codigo": "aa22bb3", "titulo": "Vivo", "corpo": "Texto", "props": {}, "props_hlc": {} }),
        );
        aplicar_op_remota(&conn, &op_ins, &dev, BASE_MS + 100, None).unwrap();

        let op_tomb_antigo = op_remota(
            "ed-2",
            "dev-b",
            &hlc(BASE_MS + 10, 0, "dev-b"),
            "itens",
            "uuid-vivo",
            "tombstone",
            None,
            json!({ "apagado_em": "2026-06-01T09:00:00Z", "epoca": 1 }),
        );
        let rt = aplicar_op_remota(&conn, &op_tomb_antigo, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(rt, ResultadoAplicacao::IgnoradaAntigaOuTombstone);
        assert!(id_de_uuid(&conn, "itens", "uuid-vivo").unwrap().is_some());

        // 2. Notas: múltiplas atualizações mantêm 1 entrada FTS5 e reindexam menções
        let h_n1 = hlc(BASE_MS + 21, 0, "dev-a");
        let h_n2 = hlc(BASE_MS + 22, 0, "dev-a");
        let op_n1 = op_remota(
            "ed-n1",
            "dev-a",
            &h_n1,
            "notas",
            "uuid-n-fts",
            "upsert",
            None,
            json!({ "uuid": "uuid-n-fts", "item_uuid": "uuid-vivo", "texto": "Primeira #1111111", "autor": "Paulo" }),
        );
        let op_n2 = op_remota(
            "ed-n2",
            "dev-a",
            &h_n2,
            "notas",
            "uuid-n-fts",
            "upsert",
            Some(&h_n1),
            json!({ "uuid": "uuid-n-fts", "item_uuid": "uuid-vivo", "texto": "Segunda #2222222", "autor": "Paulo" }),
        );
        aplicar_op_remota(&conn, &op_n1, &dev, BASE_MS + 100, None).unwrap();
        aplicar_op_remota(&conn, &op_n2, &dev, BASE_MS + 100, None).unwrap();

        let nota_id = id_de_uuid(&conn, "notas", "uuid-n-fts").unwrap().unwrap();
        let item_id = id_de_uuid(&conn, "itens", "uuid-vivo").unwrap().unwrap();
        let fts_n: i64 = conn
            .query_row("SELECT COUNT(*) FROM busca WHERE origem = 'n' AND ref = ?1", [nota_id], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_n, 1);
        let mencoes: Vec<String> = conn
            .prepare("SELECT codigo FROM mencoes WHERE item_id = ?1")
            .unwrap()
            .query_map([item_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(mencoes, vec!["2222222".to_string()]);

        // 3. conversa_eventos: atualização do mesmo evento_uuid por revisao maior vs menor
        let op_c = op_remota(
            "ed-c",
            "dev-a",
            &hlc(BASE_MS + 1, 0, "dev-a"),
            "conversas",
            "uuid-c-rev",
            "upsert",
            None,
            json!({ "uuid": "uuid-c-rev", "titulo": "Rev", "agente": "claude", "estado": {} }),
        );
        aplicar_op_remota(&conn, &op_c, &dev, BASE_MS + 100, None).unwrap();

        let op_e1 = op_remota(
            "ed-e1",
            "dev-a",
            &hlc(BASE_MS + 2, 0, "dev-a"),
            "conversa_eventos",
            "uuid-ev-rev",
            "upsert",
            None,
            json!({ "evento_uuid": "uuid-ev-rev", "conversa_uuid": "uuid-c-rev", "seq": 1, "tipo": "agente", "dados": { "texto": "v1" }, "revisao": 1 }),
        );
        let op_e2 = op_remota(
            "ed-e2",
            "dev-a",
            &hlc(BASE_MS + 3, 0, "dev-a"),
            "conversa_eventos",
            "uuid-ev-rev",
            "upsert",
            None,
            json!({ "evento_uuid": "uuid-ev-rev", "conversa_uuid": "uuid-c-rev", "seq": 1, "tipo": "agente", "dados": { "texto": "v2" }, "revisao": 2 }),
        );
        let op_e_old = op_remota(
            "ed-e-old",
            "dev-a",
            &hlc(BASE_MS + 2, 5, "dev-a"),
            "conversa_eventos",
            "uuid-ev-rev",
            "upsert",
            None,
            json!({ "evento_uuid": "uuid-ev-rev", "conversa_uuid": "uuid-c-rev", "seq": 1, "tipo": "agente", "dados": { "texto": "velho" }, "revisao": 1 }),
        );
        aplicar_op_remota(&conn, &op_e1, &dev, BASE_MS + 100, None).unwrap();
        let r_e2 = aplicar_op_remota(&conn, &op_e2, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(r_e2, ResultadoAplicacao::Aplicada { conflito_salvo: false, ramo_conflito_uuid: None, drenadas_inbox: 0 });
        let r_old = aplicar_op_remota(&conn, &op_e_old, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(r_old, ResultadoAplicacao::IgnoradaAntigaOuTombstone);

        let dados_ev: String = conn
            .query_row("SELECT dados FROM conversa_eventos WHERE evento_uuid = 'uuid-ev-rev'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&dados_ev).unwrap()["texto"], json!("v2"));
    }

    #[test]
    fn c2_tombstone_propriedade_e_tipo_concorrente_com_edicao_nao_trava() {
        let (conn, dev) = nova_replica("dev-c2");

        // Ordem A: tombstone de propriedade chega ANTES da edição concorrente do item/visão/modelo
        let op_tomb_p = op_remota(
            "c2-tomb-p",
            "dev-b",
            &hlc(BASE_MS + 10, 0, "dev-b"),
            "propriedades",
            "uuid-prop-apagada",
            "tombstone",
            None,
            json!({ "epoca": 1, "apagado_em": "2026-06-01T10:00:10Z" }),
        );
        aplicar_op_remota(&conn, &op_tomb_p, &dev, BASE_MS + 100, None).unwrap();

        let op_item = op_remota(
            "c2-item-1",
            "dev-a",
            &hlc(BASE_MS + 20, 0, "dev-a"), // HLC maior que o tombstone da prop!
            "itens",
            "uuid-item-c2",
            "upsert",
            None,
            json!({
                "uuid": "uuid-item-c2",
                "codigo": "c200001",
                "titulo": "Título preservado",
                "corpo": "Corpo preservado",
                "props": { "uuid-prop-apagada": "valor antigo" },
                "props_hlc": { "uuid-prop-apagada": hlc(BASE_MS + 20, 0, "dev-a") }
            }),
        );
        let r = aplicar_op_remota(&conn, &op_item, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(
            r,
            ResultadoAplicacao::Aplicada {
                conflito_salvo: false,
                ramo_conflito_uuid: None,
                drenadas_inbox: 0,
            }
        );
        let (tit, props_str): (String, String) = conn
            .query_row(
                "SELECT titulo, props FROM itens WHERE uuid = 'uuid-item-c2'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(tit, "Título preservado");
        assert_eq!(props_str, "{}");

        // Propriedade desconhecida SEM tombstone continua enfileirando em sync_inbox
        let op_item_espera = op_remota(
            "c2-item-2",
            "dev-a",
            &hlc(BASE_MS + 25, 0, "dev-a"),
            "itens",
            "uuid-item-c2-esp",
            "upsert",
            None,
            json!({
                "uuid": "uuid-item-c2-esp",
                "codigo": "c200002",
                "titulo": "Aguardando prop",
                "corpo": "",
                "props": { "uuid-prop-futura": "ok" },
                "props_hlc": { "uuid-prop-futura": hlc(BASE_MS + 25, 0, "dev-a") }
            }),
        );
        let r2 = aplicar_op_remota(&conn, &op_item_espera, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(
            r2,
            ResultadoAplicacao::EnfileiradaInbox {
                dep_tabela: "propriedades".into(),
                dep_uuid: "uuid-prop-futura".into(),
            }
        );

        // Ordem B: se em vez de upsert chegar tombstone da prop futura, drena e aplica o item sem a prop!
        let op_tomb_futura = op_remota(
            "c2-tomb-futura",
            "dev-b",
            &hlc(BASE_MS + 30, 0, "dev-b"),
            "propriedades",
            "uuid-prop-futura",
            "tombstone",
            None,
            json!({ "epoca": 1, "apagado_em": "2026-06-01T10:00:30Z" }),
        );
        let r3 = aplicar_op_remota(&conn, &op_tomb_futura, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(
            r3,
            ResultadoAplicacao::Aplicada {
                conflito_salvo: false,
                ramo_conflito_uuid: None,
                drenadas_inbox: 1,
            }
        );
        let tit2: String = conn
            .query_row("SELECT titulo FROM itens WHERE uuid = 'uuid-item-c2-esp'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tit2, "Aguardando prop");

        // Tombstone de propriedade existente limpa referências locais em itens, modelos, visões e propriedades.config
        let op_p_viva = op_remota(
            "c2-p-viva",
            "dev-a",
            &hlc(BASE_MS + 31, 0, "dev-a"),
            "propriedades",
            "uuid-prop-viva",
            "upsert",
            None,
            json!({ "uuid": "uuid-prop-viva", "nome": "TempC2", "especie": "texto", "config": {} }),
        );
        aplicar_op_remota(&conn, &op_p_viva, &dev, BASE_MS + 100, None).unwrap();
        let op_v = op_remota(
            "c2-visao",
            "dev-a",
            &hlc(BASE_MS + 32, 0, "dev-a"),
            "visoes",
            "uuid-visao-c2",
            "upsert",
            None,
            json!({
                "uuid": "uuid-visao-c2",
                "nome": "Visao C2",
                "filtro": { "props": { "uuid-prop-viva": ["a"] }, "livres": ["uuid-prop-viva"] },
                "config": { "agrupar_por": "uuid-prop-viva", "colunas": ["uuid-prop-viva"] }
            }),
        );
        aplicar_op_remota(&conn, &op_v, &dev, BASE_MS + 100, None).unwrap();
        let op_tomb_viva = op_remota(
            "c2-tomb-viva",
            "dev-b",
            &hlc(BASE_MS + 40, 0, "dev-b"),
            "propriedades",
            "uuid-prop-viva",
            "tombstone",
            None,
            json!({ "epoca": 1, "apagado_em": "2026-06-01T10:00:40Z" }),
        );
        aplicar_op_remota(&conn, &op_tomb_viva, &dev, BASE_MS + 100, None).unwrap();
        let (vf, vc): (String, String) = conn
            .query_row("SELECT filtro, config FROM visoes WHERE uuid = 'uuid-visao-c2'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&vf).unwrap()["props"], json!({}));
        assert_eq!(serde_json::from_str::<Value>(&vf).unwrap()["livres"], json!([]));
        assert!(serde_json::from_str::<Value>(&vc).unwrap().get("agrupar_por").is_none());
        assert_eq!(serde_json::from_str::<Value>(&vc).unwrap()["colunas"], json!([]));
    }

    #[test]
    fn c3_relacoes_ciclicas_com_compactacao_convergem_sem_deadlock() {
        use crate::sync::log::{compactar_sync_ops, ler_ops_desde};

        let (conn_a, _dev_a) = nova_replica("dev-a");

        // Na réplica A, cria propriedade de relação e dois itens em ciclo X <-> Y usando db::*
        let prop_id = db::criar_propriedade(
            &conn_a,
            &json!({ "nome": "RelCiclo", "especie": "relacao", "config": { "inverso": "RelCiclo" } }),
        )
        .unwrap();
        let ix = db::criar_item(&conn_a, &json!({ "titulo": "Item X" })).unwrap();
        let iy = db::criar_item(&conn_a, &json!({ "titulo": "Item Y" })).unwrap();
        let iz = db::criar_item(&conn_a, &json!({ "titulo": "Item Z" })).unwrap();
        let (cod_x, _) = db::resumo_item(&conn_a, ix).unwrap();
        let (cod_y, _) = db::resumo_item(&conn_a, iy).unwrap();
        let (cod_z, _) = db::resumo_item(&conn_a, iz).unwrap();

        // X -> [Y, Z] e Y -> [X] (ciclo X <-> Y)
        db::atualizar_item(&conn_a, ix, &json!({ "props": { prop_id.to_string(): [cod_y, cod_z] } })).unwrap();
        db::atualizar_item(&conn_a, iy, &json!({ "props": { prop_id.to_string(): [cod_x] } })).unwrap();

        // Compacta sync_ops em A: agora só existe a op final de X (apontando para Y e Z) e a op final de Y (apontando para X)!
        compactar_sync_ops(&conn_a).unwrap();
        let ops_compactadas = ler_ops_desde(&conn_a, 0, 1000).unwrap();

        // Aplica em B na ordem normal e em C na ordem reversa (garantindo que itens chegam em ordens opostas!)
        let (conn_b, dev_b) = nova_replica("dev-b");
        let (conn_c, dev_c) = nova_replica("dev-c");
        let agora = crate::sync::identidade::agora_ms() + 10_000;

        for op in &ops_compactadas {
            aplicar_op_remota(&conn_b, op, &dev_b, agora, None).unwrap();
        }
        for op in ops_compactadas.iter().rev() {
            aplicar_op_remota(&conn_c, op, &dev_c, agora, None).unwrap();
        }

        for (nome, conn) in [("B", &conn_b), ("C", &conn_c)] {
            let inbox: i64 = conn
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            assert_eq!(inbox, 0, "sync_inbox deve esvaziar sem deadlock na réplica {nome}");

            let p_loc: i64 = conn
                .query_row("SELECT id FROM propriedades WHERE nome = 'RelCiclo'", [], |r| r.get(0))
                .unwrap();
            let props_x: Value = serde_json::from_str(
                &conn
                    .query_row::<String, _, _>(
                        "SELECT props FROM itens WHERE titulo = 'Item X'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap(),
            )
            .unwrap();
            let props_y: Value = serde_json::from_str(
                &conn
                    .query_row::<String, _, _>(
                        "SELECT props FROM itens WHERE titulo = 'Item Y'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap(),
            )
            .unwrap();

            assert_eq!(
                props_x[p_loc.to_string()],
                json!([cod_y, cod_z]),
                "ordem e valores das relações de X devem convergir em {nome}"
            );
            assert_eq!(
                props_y[p_loc.to_string()],
                json!([cod_x]),
                "relação de Y -> X deve hidratar em {nome}"
            );

            let ligs: i64 = conn
                .query_row("SELECT COUNT(*) FROM ligacoes WHERE prop_id = ?1", [p_loc], |r| r.get(0))
                .unwrap();
            assert_eq!(ligs, 3, "tabela ligacoes deve ter X->Y, X->Z e Y->X em {nome}");
        }
    }

    #[test]
    fn m4_conversa_tarefas_preserva_pasta_local_e_executor_nao_vazio() {
        let (conn, dev) = nova_replica("dev-m4");

        let op_c1 = op_remota(
            "m4-c1",
            "dev-a",
            &hlc(BASE_MS + 1, 0, "dev-a"),
            "conversas",
            "uuid-c-pai-m4",
            "upsert",
            None,
            json!({ "uuid": "uuid-c-pai-m4", "titulo": "Pai", "agente": "claude", "estado": {} }),
        );
        let op_c2 = op_remota(
            "m4-c2",
            "dev-a",
            &hlc(BASE_MS + 2, 0, "dev-a"),
            "conversas",
            "uuid-c-filha-m4",
            "upsert",
            None,
            json!({ "uuid": "uuid-c-filha-m4", "pai_uuid": "uuid-c-pai-m4", "titulo": "Filha", "agente": "codex", "estado": {} }),
        );
        aplicar_op_remota(&conn, &op_c1, &dev, BASE_MS + 100, None).unwrap();
        aplicar_op_remota(&conn, &op_c2, &dev, BASE_MS + 100, None).unwrap();

        let pai_id = id_de_uuid(&conn, "conversas", "uuid-c-pai-m4").unwrap().unwrap();
        let filha_id = id_de_uuid(&conn, "conversas", "uuid-c-filha-m4").unwrap().unwrap();
        // Tarefa criada localmente apontando para pasta externa fora da bancada
        conn.execute(
            "INSERT INTO conversa_tarefas \
             (uuid, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, pasta_rel, estado, criada_em, hlc, executor_device_id) \
             VALUES ('uuid-tar-m4', ?1, ?2, 'T', 'P', 'codex', 'o3', '/home/paulo/repo-externo', '', 'fila', '2026-06-01', ?3, 'dev-m4')",
            params![pai_id, filha_id, hlc(BASE_MS + 3, 0, "dev-m4")],
        )
        .unwrap();

        // Update remoto vem com pasta_rel = "" e executor_device_id = ""
        let op_upd = op_remota(
            "m4-t-upd",
            "dev-remoto",
            &hlc(BASE_MS + 10, 0, "dev-remoto"),
            "conversa_tarefas",
            "uuid-tar-m4",
            "upsert",
            None,
            json!({
                "uuid": "uuid-tar-m4",
                "pai_uuid": "uuid-c-pai-m4",
                "conversa_uuid": "uuid-c-filha-m4",
                "titulo": "T atualizado",
                "pedido": "P",
                "agente": "codex",
                "modelo": "o3",
                "pasta_rel": "",
                "estado": "pronta",
                "executor_device_id": ""
            }),
        );
        aplicar_op_remota(&conn, &op_upd, &dev, BASE_MS + 100, None).unwrap();

        let (pasta, exec_dev, estado): (String, String, String) = conn
            .query_row(
                "SELECT pasta, executor_device_id, estado FROM conversa_tarefas WHERE uuid = 'uuid-tar-m4'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(pasta, "/home/paulo/repo-externo", "pasta local externa nunca deve ser apagada quando pasta_rel vem vazio");
        assert_eq!(exec_dev, "dev-remoto", "executor_device_id vazio deve cair para op.device_id");
        assert_eq!(estado, "pronta");
    }

    #[test]
    fn m8_colisao_codigo_imutavel_apos_edicoes_e_atualizacao_codigo_remoto() {
        let (conn, dev) = nova_replica("dev-m8");

        let op_pr = op_remota(
            "m8-pr",
            "dev-a",
            &hlc(BASE_MS + 1, 0, "dev-a"),
            "propriedades",
            "uuid-pr-m8",
            "upsert",
            None,
            json!({ "uuid": "uuid-pr-m8", "nome": "RelM8", "especie": "relacao", "config": {} }),
        );
        aplicar_op_remota(&conn, &op_pr, &dev, BASE_MS + 100, None).unwrap();

        // A criado primeiro, B criado depois com o mesmo código "aa11bb2"
        let op_a = op_remota(
            "m8-a1",
            "dev-a",
            &hlc(BASE_MS + 2, 0, "dev-a"),
            "itens",
            "uuid-m8-a",
            "upsert",
            None,
            json!({ "uuid": "uuid-m8-a", "codigo": "aa11bb2", "titulo": "A", "corpo": "", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:01Z" }),
        );
        let op_b1 = op_remota(
            "m8-b1",
            "dev-b",
            &hlc(BASE_MS + 5, 0, "dev-b"),
            "itens",
            "uuid-m8-b",
            "upsert",
            None,
            json!({ "uuid": "uuid-m8-b", "codigo": "aa11bb2", "titulo": "B", "corpo": "", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:09Z" }),
        );
        aplicar_op_remota(&conn, &op_a, &dev, BASE_MS + 100, None).unwrap();
        aplicar_op_remota(&conn, &op_b1, &dev, BASE_MS + 100, None).unwrap();

        let cod_a1: String = conn.query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-m8-a'", [], |r| r.get(0)).unwrap();
        let cod_b1: String = conn.query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-m8-b'", [], |r| r.get(0)).unwrap();
        assert_eq!(cod_a1, "aa11bb2");
        assert_ne!(cod_b1, "aa11bb2");

        // Edição futura de B com HLC muito maior NÃO pode roubar "aa11bb2" de A nem mudar o código de B!
        let op_b2 = op_remota(
            "m8-b2",
            "dev-b",
            &hlc(BASE_MS + 50, 0, "dev-b"),
            "itens",
            "uuid-m8-b",
            "upsert",
            Some(&hlc(BASE_MS + 5, 0, "dev-b")),
            json!({ "uuid": "uuid-m8-b", "codigo": "aa11bb2", "titulo": "B editado", "corpo": "novo", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:09Z" }),
        );
        aplicar_op_remota(&conn, &op_b2, &dev, BASE_MS + 100, None).unwrap();

        let cod_a2: String = conn.query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-m8-a'", [], |r| r.get(0)).unwrap();
        let cod_b2: String = conn.query_row("SELECT codigo FROM itens WHERE uuid = 'uuid-m8-b'", [], |r| r.get(0)).unwrap();
        assert_eq!(cod_a2, "aa11bb2", "A deve manter o código original de forma imutável");
        assert_eq!(cod_b2, cod_b1, "B deve manter o mesmo código alternativo após edições futuras");

        // Item X aponta para B; depois um upsert remoto muda o código de B (sem colisão) -> X atualiza relação e ligacoes!
        let op_x = op_remota(
            "m8-x",
            "dev-a",
            &hlc(BASE_MS + 55, 0, "dev-a"),
            "itens",
            "uuid-m8-x",
            "upsert",
            None,
            json!({
                "uuid": "uuid-m8-x",
                "codigo": "cc33dd4",
                "titulo": "X",
                "corpo": format!("Ref #{cod_b2}"),
                "props": { "uuid-pr-m8": ["uuid-m8-b"] },
                "props_hlc": { "uuid-pr-m8": hlc(BASE_MS + 55, 0, "dev-a") }
            }),
        );
        aplicar_op_remota(&conn, &op_x, &dev, BASE_MS + 100, None).unwrap();

        let op_b3 = op_remota(
            "m8-b3",
            "dev-b",
            &hlc(BASE_MS + 60, 0, "dev-b"),
            "itens",
            "uuid-m8-b",
            "upsert",
            Some(&hlc(BASE_MS + 50, 0, "dev-b")),
            json!({ "uuid": "uuid-m8-b", "codigo": "ee55ff6", "titulo": "B renomeado", "corpo": "novo", "props": {}, "props_hlc": {}, "criado_em": "2026-06-01T10:00:09Z" }),
        );
        aplicar_op_remota(&conn, &op_b3, &dev, BASE_MS + 100, None).unwrap();

        let ix_id = id_de_uuid(&conn, "itens", "uuid-m8-x").unwrap().unwrap();
        let alvos: Vec<String> = conn
            .prepare("SELECT alvo FROM ligacoes WHERE item_id = ?1")
            .unwrap()
            .query_map([ix_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(alvos, vec!["ee55ff6".to_string()], "relações locais devem acompanhar mudança remota de código");
    }

    #[test]
    fn drenar_inbox_isolado_por_savepoint_nao_reverte_pai() {
        let (conn, dev) = nova_replica("dev-sp");

        // Injeta uma entrada corrompida no sync_inbox esperando uuid-item-pai
        conn.execute(
            "INSERT INTO sync_inbox (op_id, dep_tabela, dep_uuid, hlc, op_json, recebido_em) \
             VALUES ('op-corrompida', 'itens', 'uuid-item-pai', ?1, '{json invalido', '2026-06-01')",
            [hlc(BASE_MS + 2, 0, "dev-a")],
        )
        .unwrap();

        // E uma nota válida esperando o mesmo pai
        let op_nota = op_remota(
            "sp-nota",
            "dev-a",
            &hlc(BASE_MS + 3, 0, "dev-a"),
            "notas",
            "uuid-nota-sp",
            "upsert",
            None,
            json!({ "uuid": "uuid-nota-sp", "item_uuid": "uuid-item-pai", "texto": "Nota boa", "autor": "Paulo" }),
        );
        aplicar_op_remota(&conn, &op_nota, &dev, BASE_MS + 100, None).unwrap();

        // Ao aplicar o pai, o erro na entrada corrompida NÃO pode dar rollback no pai nem impedir a nota boa!
        let op_pai = op_remota(
            "sp-pai",
            "dev-a",
            &hlc(BASE_MS + 1, 0, "dev-a"),
            "itens",
            "uuid-item-pai",
            "upsert",
            None,
            json!({ "uuid": "uuid-item-pai", "codigo": "sp12345", "titulo": "Pai salvo", "corpo": "", "props": {}, "props_hlc": {} }),
        );
        let res = aplicar_op_remota(&conn, &op_pai, &dev, BASE_MS + 100, None).unwrap();
        assert_eq!(
            res,
            ResultadoAplicacao::Aplicada {
                conflito_salvo: false,
                ramo_conflito_uuid: None,
                drenadas_inbox: 1,
            }
        );
        assert!(id_de_uuid(&conn, "itens", "uuid-item-pai").unwrap().is_some());
        assert!(id_de_uuid(&conn, "notas", "uuid-nota-sp").unwrap().is_some());
    }

    #[test]
    fn sync_arquivos_upsert_validacao_conflito_unique_tombstone_e_dedup() {
        use crate::sync::arquivos::{self, PASTA_VERSOES_CONFLITO};

        let (conn, dev) = nova_replica("dev-arq-ap");
        let dir = std::env::temp_dir().join(format!("atelier-ap-arq-{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("itens/p")).unwrap();

        let conteudo_v1 = b"conteudo versao 1";
        let sha_v1 = {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            h.update(conteudo_v1);
            h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        let b3_v1 = blake3::hash(conteudo_v1).to_hex().to_string();

        // 1. Rejeita traversal, excluído embutido e chunks inconsistentes
        let op_trav = op_remota(
            "arq-trav",
            "dev-rem",
            &hlc(BASE_MS + 1, 0, "dev-rem"),
            "sync_arquivos",
            "u-bad-1",
            "upsert",
            None,
            json!({
                "arquivo_uuid": "u-bad-1",
                "caminho_relativo": "itens/../segredo.txt",
                "tamanho_bytes": conteudo_v1.len(),
                "sha256_total": sha_v1,
                "chunks": [{"indice": 0, "blake3": b3_v1, "tamanho": conteudo_v1.len()}],
                "executavel": false
            }),
        );
        assert!(aplicar_op_remota(&conn, &op_trav, &dev, BASE_MS + 100, Some(&dir)).is_err());

        let op_git = op_remota(
            "arq-git",
            "dev-rem",
            &hlc(BASE_MS + 2, 0, "dev-rem"),
            "sync_arquivos",
            "u-bad-2",
            "upsert",
            None,
            json!({
                "arquivo_uuid": "u-bad-2",
                "caminho_relativo": "itens/p/.git/config",
                "tamanho_bytes": conteudo_v1.len(),
                "sha256_total": sha_v1,
                "chunks": [{"indice": 0, "blake3": b3_v1, "tamanho": conteudo_v1.len()}],
                "executavel": false
            }),
        );
        assert!(aplicar_op_remota(&conn, &op_git, &dev, BASE_MS + 100, Some(&dir)).is_err());

        let op_chunk_bad = op_remota(
            "arq-chunk-bad",
            "dev-rem",
            &hlc(BASE_MS + 3, 0, "dev-rem"),
            "sync_arquivos",
            "u-bad-3",
            "upsert",
            None,
            json!({
                "arquivo_uuid": "u-bad-3",
                "caminho_relativo": "itens/p/a.md",
                "tamanho_bytes": 999,
                "sha256_total": sha_v1,
                "chunks": [{"indice": 0, "blake3": b3_v1, "tamanho": conteudo_v1.len()}],
                "executavel": false
            }),
        );
        assert!(aplicar_op_remota(&conn, &op_chunk_bad, &dev, BASE_MS + 100, Some(&dir)).is_err());

        // 2. Dedup: arquivo já existe no disco com mesmo SHA-256 → vira 'local'
        std::fs::write(dir.join("itens/p/nota.md"), conteudo_v1).unwrap();
        let op_v1 = op_remota(
            "arq-v1",
            "dev-rem",
            &hlc(BASE_MS + 10, 0, "dev-rem"),
            "sync_arquivos",
            "u-arq-1",
            "upsert",
            None,
            json!({
                "arquivo_uuid": "u-arq-1",
                "caminho_relativo": "itens/p/nota.md",
                "tamanho_bytes": conteudo_v1.len(),
                "sha256_total": sha_v1,
                "chunks": [{"indice": 0, "blake3": b3_v1, "tamanho": conteudo_v1.len()}],
                "executavel": false,
                "modificado_em": "2026-06-01T10:00:00Z",
                "device_id": "dev-rem"
            }),
        );
        let r1 = aplicar_op_remota(&conn, &op_v1, &dev, BASE_MS + 100, Some(&dir)).unwrap();
        assert!(matches!(r1, ResultadoAplicacao::Aplicada { conflito_salvo: false, .. }));
        let reg1 = arquivos::buscar_por_uuid(&conn, "u-arq-1").unwrap().unwrap();
        assert_eq!(reg1.estado_local, "local");
        assert_eq!(reg1.ultimo_sha256_sincronizado.as_deref(), Some(sha_v1.as_str()));

        // 3. Conflito no índice único parcial com outro arquivo_uuid no mesmo caminho:
        //    perdedor é ignorado sem erro UNIQUE; vencedor rebaixa o antigo
        let op_perdedor = op_remota(
            "arq-perd",
            "dev-old",
            &hlc(BASE_MS + 5, 0, "dev-old"),
            "sync_arquivos",
            "u-arq-old",
            "upsert",
            None,
            json!({
                "arquivo_uuid": "u-arq-old",
                "caminho_relativo": "itens/p/nota.md",
                "tamanho_bytes": conteudo_v1.len(),
                "sha256_total": sha_v1,
                "chunks": [{"indice": 0, "blake3": b3_v1, "tamanho": conteudo_v1.len()}],
                "executavel": false,
                "device_id": "dev-old"
            }),
        );
        assert_eq!(
            aplicar_op_remota(&conn, &op_perdedor, &dev, BASE_MS + 100, Some(&dir)).unwrap(),
            ResultadoAplicacao::IgnoradaAntigaOuTombstone
        );

        let op_vencedor = op_remota(
            "arq-venc",
            "dev-new",
            &hlc(BASE_MS + 20, 0, "dev-new"),
            "sync_arquivos",
            "u-arq-2",
            "upsert",
            None,
            json!({
                "arquivo_uuid": "u-arq-2",
                "caminho_relativo": "itens/p/nota.md",
                "tamanho_bytes": conteudo_v1.len(),
                "sha256_total": sha_v1,
                "chunks": [{"indice": 0, "blake3": b3_v1, "tamanho": conteudo_v1.len()}],
                "executavel": true,
                "device_id": "dev-new"
            }),
        );
        assert!(matches!(
            aplicar_op_remota(&conn, &op_vencedor, &dev, BASE_MS + 100, Some(&dir)).unwrap(),
            ResultadoAplicacao::Aplicada { .. }
        ));
        assert!(arquivos::buscar_por_uuid(&conn, "u-arq-1").unwrap().unwrap().apagado_em.is_some());
        assert_eq!(
            arquivos::buscar_ativo_por_caminho(&conn, "itens/p/nota.md")
                .unwrap()
                .unwrap()
                .arquivo_uuid,
            "u-arq-2"
        );

        // 4. DELETE vs. EDIT: edita o arquivo localmente e recebe tombstone remoto → preserva em .atelier-versoes
        std::fs::write(dir.join("itens/p/nota.md"), b"edicao local preciosa").unwrap();
        let op_tomb = op_remota(
            "arq-tomb-2",
            "dev-new",
            &hlc(BASE_MS + 30, 0, "dev-new"),
            "sync_arquivos",
            "u-arq-2",
            "tombstone",
            None,
            json!({ "apagado_em": "2026-06-01T12:00:00Z", "epoca": 1 }),
        );
        let rt = aplicar_op_remota(&conn, &op_tomb, &dev, BASE_MS + 100, Some(&dir)).unwrap();
        assert!(matches!(rt, ResultadoAplicacao::Aplicada { conflito_salvo: true, .. }));
        assert!(!dir.join("itens/p/nota.md").exists());
        assert!(dir.join(PASTA_VERSOES_CONFLITO).join("itens/p").exists());

        // Anti-ressurreição: upsert antigo para u-arq-2 é bloqueado
        let op_ress = op_remota(
            "arq-ress",
            "dev-new",
            &hlc(BASE_MS + 25, 0, "dev-new"),
            "sync_arquivos",
            "u-arq-2",
            "upsert",
            None,
            json!({
                "arquivo_uuid": "u-arq-2",
                "caminho_relativo": "itens/p/nota.md",
                "tamanho_bytes": conteudo_v1.len(),
                "sha256_total": sha_v1,
                "chunks": [{"indice": 0, "blake3": b3_v1, "tamanho": conteudo_v1.len()}],
                "executavel": false
            }),
        );
        assert_eq!(
            aplicar_op_remota(&conn, &op_ress, &dev, BASE_MS + 100, Some(&dir)).unwrap(),
            ResultadoAplicacao::IgnoradaAntigaOuTombstone
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bancadas_roundtrip_p1_lww_e_reabertura_apos_tombstone() {
        use crate::db::{
            EntradaBancadaLocal, criar_item, criar_tipo, esquecer_bancada, listar_bancadas,
            upsert_bancada,
        };
        use crate::sync::identidade::agora_ms;
        use crate::sync::log::ler_ops_desde;

        let dev_a = DeviceLocal::para_teste("dev-ws-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-ws-b", "windows");
        let ca = abrir_em_memoria_com_device(&dev_a).unwrap();
        let cb = abrir_em_memoria_com_device(&dev_b).unwrap();
        let bid = "22222222-3333-4444-8555-666666666666";
        for conn in [&ca, &cb] {
            conn.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [bid],
            )
            .unwrap();
        }

        // Cria tipo + item em A e replica para B
        let tipo_a = criar_tipo(&ca, &json!({ "nome": "Frente WS", "icone": "🧭" })).unwrap();
        let id_a = criar_item(
            &ca,
            &json!({ "titulo": "Projeto WS", "tipo_id": tipo_a, "modelo_id": null }),
        )
        .unwrap();
        let mut seq_a = 0i64;
        let ops_item = ler_ops_desde(&ca, seq_a, 100).unwrap();
        seq_a = ops_item.last().unwrap().seq;
        for op in &ops_item {
            aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
        }
        let id_b: i64 = cb
            .query_row("SELECT id FROM itens WHERE titulo = 'Projeto WS'", [], |r| r.get(0))
            .unwrap();

        // 1. Criar, renomear, arquivar, desarquivar e propagar A -> B
        upsert_bancada(
            &ca,
            &EntradaBancadaLocal {
                chave: format!("item:{id_a}"),
                nome: Some("Nome 1".into()),
                usado_em: 1000,
                arquivado_em: None,
            },
        )
        .unwrap();
        upsert_bancada(
            &ca,
            &EntradaBancadaLocal {
                chave: format!("item:{id_a}"),
                nome: Some("Nome 2".into()),
                usado_em: 1100,
                arquivado_em: Some(1100),
            },
        )
        .unwrap();
        let ops_ws = ler_ops_desde(&ca, seq_a, 100).unwrap();
        seq_a = ops_ws.last().unwrap().seq;
        for op in &ops_ws {
            let r = aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
            assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }));
        }
        let lista_b = listar_bancadas(&cb).unwrap();
        assert_eq!(lista_b.len(), 1);
        assert_eq!(lista_b[0].chave, format!("item:{id_b}"));
        assert_eq!(lista_b[0].nome.as_deref(), Some("Nome 2"));
        assert_eq!(lista_b[0].arquivado_em, Some(1100));

        // Desarquivar em A e propagar
        upsert_bancada(
            &ca,
            &EntradaBancadaLocal {
                chave: format!("item:{id_a}"),
                nome: Some("Nome 2".into()),
                usado_em: 1200,
                arquivado_em: None,
            },
        )
        .unwrap();
        let ops_desarq = ler_ops_desde(&ca, seq_a, 100).unwrap();
        seq_a = ops_desarq.last().unwrap().seq;
        for op in &ops_desarq {
            aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
        }
        assert!(listar_bancadas(&cb).unwrap()[0].arquivado_em.is_none());

        // 2. LWW concorrente (incluindo colisão UNIQUE(chave) com outro uuid)
        let ws_uuid = lista_b[0].uuid.clone();
        let item_uuid = lista_b[0].item_uuid.clone().unwrap();
        let op_antiga = op_remota(
            "ws-old",
            "dev-old",
            &hlc(1000, 0, "dev-old"),
            "workspaces",
            &ws_uuid,
            "upsert",
            None,
            json!({
                "uuid": ws_uuid,
                "chave": item_uuid,
                "nome": "Stale",
                "usado_em": 500,
                "arquivado_em": null
            }),
        );
        assert_eq!(
            aplicar_op_remota(&cb, &op_antiga, &dev_b, agora_ms(), None).unwrap(),
            ResultadoAplicacao::IgnoradaAntigaOuTombstone
        );
        assert_eq!(listar_bancadas(&cb).unwrap()[0].nome.as_deref(), Some("Nome 2"));

        // Colisão UNIQUE(chave) com outro UUID antigo perde; novo vence
        let op_colisao_antiga = op_remota(
            "ws-col-old",
            "dev-old",
            &hlc(1000, 1, "dev-old"),
            "workspaces",
            "outro-uuid-antigo",
            "upsert",
            None,
            json!({
                "uuid": "outro-uuid-antigo",
                "chave": item_uuid,
                "nome": "Perdedor",
                "usado_em": 100,
                "arquivado_em": null
            }),
        );
        assert_eq!(
            aplicar_op_remota(&cb, &op_colisao_antiga, &dev_b, agora_ms(), None).unwrap(),
            ResultadoAplicacao::IgnoradaAntigaOuTombstone
        );

        // 3. Esquecer (tombstone) propaga para B e remove da listagem
        assert!(esquecer_bancada(&ca, &format!("item:{id_a}")).unwrap());
        let ops_tomb = ler_ops_desde(&ca, seq_a, 100).unwrap();
        seq_a = ops_tomb.last().unwrap().seq;
        for op in &ops_tomb {
            let r = aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
            assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }));
        }
        assert!(listar_bancadas(&cb).unwrap().is_empty());

        // Reabertura após tombstone com HLC mais novo recria o workspace em ambos
        upsert_bancada(
            &ca,
            &EntradaBancadaLocal {
                chave: format!("item:{id_a}"),
                nome: Some("Reaberto".into()),
                usado_em: 5000,
                arquivado_em: None,
            },
        )
        .unwrap();
        let ops_reabrir = ler_ops_desde(&ca, seq_a, 100).unwrap();
        for op in &ops_reabrir {
            let r = aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
            assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }));
        }
        let lista_b_final = listar_bancadas(&cb).unwrap();
        assert_eq!(lista_b_final.len(), 1);
        assert_eq!(lista_b_final[0].nome.as_deref(), Some("Reaberto"));
    }

    #[test]
    fn bancadas_chegada_fora_de_ordem_antes_do_item() {
        use crate::db::{
            EntradaBancadaLocal, criar_item, criar_tipo, listar_bancadas, upsert_bancada,
        };
        use crate::sync::identidade::agora_ms;
        use crate::sync::log::ler_ops_desde;

        let dev_a = DeviceLocal::para_teste("dev-ooo-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-ooo-b", "windows");
        let ca = abrir_em_memoria_com_device(&dev_a).unwrap();
        let cb = abrir_em_memoria_com_device(&dev_b).unwrap();
        let bid = "33333333-4444-4555-8666-777777777777";
        for conn in [&ca, &cb] {
            conn.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [bid],
            )
            .unwrap();
        }

        let tipo_a = criar_tipo(&ca, &json!({ "nome": "Entrega OOO", "icone": "📦" })).unwrap();
        let id_a = criar_item(
            &ca,
            &json!({ "titulo": "Chega Depois", "tipo_id": tipo_a, "modelo_id": null }),
        )
        .unwrap();
        let ops_item = ler_ops_desde(&ca, 0, 100).unwrap();
        let seq_pos_item = ops_item.last().unwrap().seq;

        upsert_bancada(
            &ca,
            &EntradaBancadaLocal {
                chave: format!("item:{id_a}"),
                nome: Some("WS Antecipado".into()),
                usado_em: 7777,
                arquivado_em: None,
            },
        )
        .unwrap();
        let ops_ws = ler_ops_desde(&ca, seq_pos_item, 100).unwrap();
        assert_eq!(ops_ws.len(), 1);

        // 1. Aplica a op de workspaces em B ANTES do item chegar
        let r_ws = aplicar_op_remota(&cb, &ops_ws[0], &dev_b, agora_ms(), None).unwrap();
        assert!(matches!(r_ws, ResultadoAplicacao::Aplicada { .. }));
        let inbox_qtd: i64 = cb
            .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(inbox_qtd, 0, "op de workspaces não pode travar sync_inbox");

        // Fica oculta em listar_workspaces, mas permanece gravada no banco
        assert!(listar_bancadas(&cb).unwrap().is_empty());
        let gravados: i64 = cb
            .query_row("SELECT COUNT(*) FROM workspaces", [], |r| r.get(0))
            .unwrap();
        assert_eq!(gravados, 1);

        // 2. Assim que a op do item chega, o workspace aparece automaticamente com item_id local
        for op in &ops_item {
            aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
        }
        let lista = listar_bancadas(&cb).unwrap();
        assert_eq!(lista.len(), 1);
        assert_eq!(lista[0].nome.as_deref(), Some("WS Antecipado"));
        assert_eq!(lista[0].doc_titulo.as_deref(), Some("Chega Depois"));
        assert_eq!(lista[0].doc_icone.as_deref(), Some("📦"));
        assert!(lista[0].item_id.is_some());
    }

    #[test]
    fn sync_aposentar_conversa_enxuga_eventos_sem_tombstones_e_permite_restaurar() {
        use crate::sync::identidade::agora_ms;
        let dev_a = DeviceLocal::para_teste("dev-apos-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-apos-b", "windows");
        let autor_a = Autor::humano_local(&dev_a);
        let ca = abrir_em_memoria_com_device(&dev_a).unwrap();
        let cb = abrir_em_memoria_com_device(&dev_b).unwrap();
        let bid = "44444444-5555-4666-8777-888888888888";
        for conn in [&ca, &cb] {
            conn.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [bid],
            )
            .unwrap();
            crate::sync::log::garantir_colunas_aposentadoria(conn);
        }

        // 1. Cria conversa + 2 eventos em A e sincroniza para B
        ca.execute(
            "INSERT INTO conversas (id, titulo, agente, criada_em, atualizada_em, uuid, mandatario_device_id) \
             VALUES (10, 'Conversa Antiga', 'claude', '2026-01-01', '2026-01-01', 'uuid-conv-apos-10', 'dev-apos-a')",
            [],
        )
        .unwrap();
        let op_conv = crate::sync::log::registrar_upsert(&ca, "conversas", 10.into(), None, None, &dev_a, &autor_a, None).unwrap();
        ca.execute(
            "INSERT INTO conversa_eventos (conversa_id, seq, tipo, dados, hora, evento_uuid) \
             VALUES (10, 0, 'usuario', '{\"tipo\":\"usuario\",\"texto\":\"oi\"}', 'h0', 'ev-apos-0'), \
                    (10, 1, 'texto', '{\"tipo\":\"texto\",\"texto\":\"olá\"}', 'h1', 'ev-apos-1')",
            [],
        )
        .unwrap();
        let op_ev0 = crate::sync::log::registrar_upsert(&ca, "conversa_eventos", (10, 0).into(), None, None, &dev_a, &autor_a, None).unwrap();
        let op_ev1 = crate::sync::log::registrar_upsert(&ca, "conversa_eventos", (10, 1).into(), None, None, &dev_a, &autor_a, None).unwrap();

        for op in [&op_conv, &op_ev0, &op_ev1] {
            let r = aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
            assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }));
        }
        let id_b: i64 = cb
            .query_row("SELECT id FROM conversas WHERE uuid = 'uuid-conv-apos-10'", [], |r| r.get(0))
            .unwrap();
        let evs_b_antes: i64 = cb
            .query_row("SELECT COUNT(*) FROM conversa_eventos WHERE conversa_id = ?1", [id_b], |r| r.get(0))
            .unwrap();
        assert_eq!(evs_b_antes, 2);

        // 2. Aposenta em A (UPDATE aposentada_em/aposentada_zip + DELETE sem tombstones) e sincroniza para B
        ca.execute(
            "UPDATE conversas SET aposentada_em = '2026-12-25T12:00:00Z', \
             aposentada_zip = 'aposentados/conversa-uuidconv-conversa-antiga.zip' WHERE id = 10",
            [],
        )
        .unwrap();
        ca.execute("DELETE FROM conversa_eventos WHERE conversa_id = 10", []).unwrap();
        let op_apos = crate::sync::log::registrar_upsert(
            &ca,
            "conversas",
            10.into(),
            Some(&op_conv.hlc),
            Some(&dev_a.device_id),
            &dev_a,
            &autor_a,
            None,
        )
        .unwrap();

        let r_apos = aplicar_op_remota(&cb, &op_apos, &dev_b, agora_ms(), None).unwrap();
        assert!(matches!(r_apos, ResultadoAplicacao::Aplicada { .. }));

        // B deve ter aposentada_em/zip aplicados, 0 eventos e 0 tombstones!
        let (ap_em_b, ap_zip_b): (Option<String>, Option<String>) = cb
            .query_row(
                "SELECT aposentada_em, aposentada_zip FROM conversas WHERE id = ?1",
                [id_b],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(ap_em_b.as_deref(), Some("2026-12-25T12:00:00Z"));
        assert_eq!(ap_zip_b.as_deref(), Some("aposentados/conversa-uuidconv-conversa-antiga.zip"));

        let evs_b_apos: i64 = cb
            .query_row("SELECT COUNT(*) FROM conversa_eventos WHERE conversa_id = ?1", [id_b], |r| r.get(0))
            .unwrap();
        assert_eq!(evs_b_apos, 0, "B deve enxugar conversa_eventos ao receber aposentada_em");

        let tombs_b: i64 = cb
            .query_row("SELECT COUNT(*) FROM sync_tombstones", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tombs_b, 0, "enxugamento por aposentadoria NUNCA pode gravar tombstones");

        // 3. Restaura em A (limpa aposentada_em/zip) e sincroniza para B
        ca.execute(
            "UPDATE conversas SET aposentada_em = NULL, aposentada_zip = NULL WHERE id = 10",
            [],
        )
        .unwrap();
        let op_rest = crate::sync::log::registrar_upsert(
            &ca,
            "conversas",
            10.into(),
            Some(&op_apos.hlc),
            Some(&dev_a.device_id),
            &dev_a,
            &autor_a,
            None,
        )
        .unwrap();
        let r_rest = aplicar_op_remota(&cb, &op_rest, &dev_b, agora_ms(), None).unwrap();
        assert!(matches!(r_rest, ResultadoAplicacao::Aplicada { .. }));

        let (ap_em_b2, ap_zip_b2): (Option<String>, Option<String>) = cb
            .query_row(
                "SELECT aposentada_em, aposentada_zip FROM conversas WHERE id = ?1",
                [id_b],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(ap_em_b2.is_none());
        assert!(ap_zip_b2.is_none());
    }
}
