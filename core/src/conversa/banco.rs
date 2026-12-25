//! As conversas no banco da bancada: a linha de cada conversa e os eventos normalizados dela.

use crate::db::{self, Erro, Res};
use crate::sync::identidade::{Autor, DeviceLocal, device_de_hlc as device_de_hlc_str};
use crate::sync::log::{self as sync_log, ChaveLocal};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Guard RAII de transação SQLite: usa `BEGIN IMMEDIATE` quando fora de transação (respeitando
/// `busy_timeout` sem deadlock de promoção SHARED→RESERVED) e `SAVEPOINT` quando já existe transação aberta.
pub(crate) struct SavepointGuard<'a> {
    conn: &'a Connection,
    nome: Option<String>,
    ativo: bool,
}

impl<'a> SavepointGuard<'a> {
    pub(crate) fn iniciar(conn: &'a Connection) -> Res<Self> {
        if conn.is_autocommit() {
            conn.execute_batch("BEGIN IMMEDIATE;")?;
            Ok(Self { conn, nome: None, ativo: true })
        } else {
            static CONTADOR: AtomicU64 = AtomicU64::new(1);
            let id = CONTADOR.fetch_add(1, Ordering::Relaxed);
            let nome = format!("sp_conv_{id}");
            conn.execute_batch(&format!("SAVEPOINT {nome};"))?;
            Ok(Self { conn, nome: Some(nome), ativo: true })
        }
    }

    pub(crate) fn commit(mut self) -> Res<()> {
        match &self.nome {
            None => self.conn.execute_batch("COMMIT;")?,
            Some(nome) => self.conn.execute_batch(&format!("RELEASE SAVEPOINT {nome};"))?,
        }
        self.ativo = false;
        Ok(())
    }
}

impl Drop for SavepointGuard<'_> {
    fn drop(&mut self) {
        if self.ativo {
            match &self.nome {
                None => {
                    let _ = self.conn.execute_batch("ROLLBACK;");
                }
                Some(nome) => {
                    let _ = self.conn.execute_batch(&format!(
                        "ROLLBACK TO SAVEPOINT {nome}; RELEASE SAVEPOINT {nome};"
                    ));
                }
            }
        }
    }
}

fn device_de_hlc_opt(hlc: &str) -> Option<&str> {
    let d = device_de_hlc_str(hlc);
    (!d.is_empty()).then_some(d)
}

/// Remove as chaves transitórias/locais `"importar"` e `"companion_permitido"` de `conversas.estado`
/// para comparar apenas o estado sincronizável.
fn estado_sincronizavel(v: &Value) -> Value {
    let Some(obj) = v.as_object() else {
        return v.clone();
    };
    let mut limpo = obj.clone();
    limpo.remove("importar");
    limpo.remove("companion_permitido");
    Value::Object(limpo)
}

/// Retorna `true` somente se a conversa está sob custódia deste dispositivo
/// (`mandatario_device_id` vazio ou igual a `local_device_id`).
pub fn eh_mandatario_local(linha: &Linha, local_device_id: &str) -> bool {
    let m = linha.mandatario_device_id.trim();
    m.is_empty() || m == local_device_id.trim()
}

/// Devolve o `uuid` persistido da conversa `id` (gerando e salvando um se ainda estiver vazio).
pub fn uuid_da_conversa(conn: &Connection, id: i64) -> Res<String> {
    let atual: Option<Option<String>> = conn
        .query_row("SELECT uuid FROM conversas WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    match atual {
        None => Err(Erro::NaoEncontrado(format!("conversa {id}"))),
        Some(Some(u)) if !u.trim().is_empty() => Ok(u),
        Some(_) => {
            let novo = Uuid::new_v4().to_string();
            conn.execute("UPDATE conversas SET uuid = ?1 WHERE id = ?2", params![novo, id])?;
            Ok(novo)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Linha {
    pub id: i64,
    pub uuid: String,
    pub item_id: Option<i64>,
    pub titulo: String,
    pub titulo_manual: bool,
    pub agente: String,
    pub sessao: Option<String>,
    pub sessao_agente: Option<String>,
    pub cwd: Option<String>,
    pub yolo: bool,
    pub estado: Value,
    pub criada_em: String,
    pub atualizada_em: String,
    pub arquivada: bool,
    /// a conversa que passou este trabalho (orquestra.rs); com ele, fica fora da lista e da busca
    pub pai_id: Option<i64>,
    pub mandatario_device_id: String,
    pub mandatario_geracao: i64,
    pub mandatario_turno_ativo: String,
    pub mandatario_turno_id: Option<String>,
    pub ultimo_os: String,
    pub aposentada_em: Option<String>,
    pub aposentada_zip: Option<String>,
}

impl Linha {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id, "uuid": self.uuid, "item_id": self.item_id, "titulo": self.titulo, "agente": self.agente, "cwd": self.cwd,
            "yolo": self.yolo, "criada_em": self.criada_em, "atualizada_em": self.atualizada_em, "arquivada": self.arquivada,
            "importada": self.estado.get("importada"),
            "mandatario_device_id": self.mandatario_device_id,
            "mandatario_geracao": self.mandatario_geracao,
            "mandatario_turno_ativo": self.mandatario_turno_ativo,
            "mandatario_turno_id": self.mandatario_turno_id,
            "ultimo_os": self.ultimo_os,
            "aposentada_em": self.aposentada_em,
            "aposentada_zip": self.aposentada_zip,
        })
    }
}

const COLUNAS: &str = "id, item_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, estado, criada_em, atualizada_em, arquivada, pai_id, uuid, mandatario_device_id, mandatario_geracao, mandatario_turno_ativo, mandatario_turno_id, ultimo_os, aposentada_em, aposentada_zip";

fn da_linha(r: &rusqlite::Row) -> rusqlite::Result<Linha> {
    let mut estado = serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or(json!({}));
    sanitizar_estado_plano(&mut estado);
    Ok(Linha {
        id: r.get(0)?,
        item_id: r.get(1)?,
        titulo: r.get(2)?,
        titulo_manual: r.get::<_, i64>(3)? != 0,
        agente: r.get(4)?,
        sessao: r.get(5)?,
        sessao_agente: r.get(6)?,
        cwd: r.get(7)?,
        yolo: r.get::<_, i64>(8)? != 0,
        estado,
        criada_em: r.get(10)?,
        atualizada_em: r.get(11)?,
        arquivada: r.get::<_, i64>(12)? != 0,
        pai_id: r.get(13)?,
        uuid: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
        mandatario_device_id: r.get::<_, Option<String>>(15)?.unwrap_or_default(),
        mandatario_geracao: r.get::<_, Option<i64>>(16)?.unwrap_or(0),
        mandatario_turno_ativo: r
            .get::<_, Option<String>>(17)?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ocioso".into()),
        mandatario_turno_id: r.get(18)?,
        ultimo_os: r.get::<_, Option<String>>(19)?.unwrap_or_default(),
        aposentada_em: r.get::<_, Option<String>>(20)?.filter(|s| !s.trim().is_empty()),
        aposentada_zip: r.get::<_, Option<String>>(21)?.filter(|s| !s.trim().is_empty()),
    })
}

/// Garante que o item referenciado por `item_id` possua `uuid` antes de serializar a conversa em `sync_ops`.
fn garantir_uuid_item(conn: &Connection, item_id: Option<i64>) -> Res<()> {
    if let Some(iid) = item_id {
        let novo = Uuid::new_v4().to_string();
        conn.execute(
            "UPDATE itens SET uuid = ?1 WHERE id = ?2 AND (uuid IS NULL OR uuid = '')",
            params![novo, iid],
        )?;
    }
    Ok(())
}

pub fn estado_do_plano(s: &str) -> &'static str {
    match s {
        "in_progress" | "fazendo" => "fazendo",
        "completed" | "feito" => "feito",
        "cancelled" | "cancelado" => "cancelado",
        _ => "pendente",
    }
}

/// Extrai o texto de um item de plano (string ou objeto com `texto`, `content`, `titulo`, `title`, `descricao` ou `description`).
/// Devolve `None` se ausente, nulo, não-string ou vazio.
pub fn texto_do_item_plano(x: &Value) -> Option<String> {
    match x {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Object(o) => ["texto", "content", "titulo", "title", "descricao", "description"]
            .into_iter()
            .find_map(|k| o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from)),
        _ => None,
    }
}

/// Normaliza um item de plano garantindo `texto` string não vazio e `estado` válido.
pub fn normalizar_item_plano(x: &Value) -> Option<Value> {
    let texto = texto_do_item_plano(x)?;
    let estado = match x {
        Value::String(_) => "pendente",
        _ => estado_do_plano(x["estado"].as_str().or_else(|| x["status"].as_str()).unwrap_or("")),
    };
    let mut item = json!({ "texto": texto, "estado": estado });
    if let Some(quem) = x.get("quem").filter(|q| q.is_object()) {
        item["quem"] = quem.clone();
    }
    Some(item)
}

pub fn normalizar_itens_plano(itens: &[Value]) -> Vec<Value> {
    itens.iter().filter_map(normalizar_item_plano).collect()
}

/// Limpa dados legados ou malformados em `estado["plano"]` e `estado["tarefas_antes"]`.
pub fn sanitizar_estado_plano(estado: &mut Value) {
    let Some(obj) = estado.as_object_mut() else { return };
    if let Some(plano) = obj.get_mut("plano") {
        let remover = match plano.as_object_mut() {
            Some(p) => {
                let itens = p.get("itens").and_then(Value::as_array).map(|a| normalizar_itens_plano(a)).unwrap_or_default();
                if let Some(antes) = p.get_mut("antes").and_then(Value::as_array_mut) {
                    antes.retain(|a| a.as_str().is_some_and(|s| !s.trim().is_empty()));
                }
                let antes_vazio = p.get("antes").and_then(Value::as_array).is_none_or(Vec::is_empty);
                if itens.is_empty() && antes_vazio {
                    true
                } else {
                    p.insert("itens".into(), json!(itens));
                    false
                }
            }
            None => true,
        };
        if remover {
            obj.remove("plano");
        }
    }
    if let Some(antes) = obj.get_mut("tarefas_antes").and_then(Value::as_array_mut) {
        antes.retain_mut(|lote| {
            let Some(o) = lote.as_object_mut() else { return false };
            let itens = o.get("itens").and_then(Value::as_array).map(|a| normalizar_itens_plano(a)).unwrap_or_default();
            if itens.is_empty() {
                return false;
            }
            o.insert("itens".into(), json!(itens));
            true
        });
    }
}

pub fn criar(conn: &Connection, item_id: Option<i64>, agente: &str, cwd: Option<&str>, titulo: &str, estado: &Value) -> Res<i64> {
    let (device, workspace_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let autor_json = serde_json::to_string(&autor)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
    let uuid = Uuid::new_v4().to_string();
    let agora = db::agora();
    // Guarda a pista somente-leitura `estado["cwd_origem"]` (sem jamais expor a coluna local
    // executável `conversas.cwd` no sync):
    // - para pasta externa à bancada: grava `cwd_raw` para o fluxo explícito de mapeamento cross-OS;
    // - para subpasta interna `<bancada>/<rel>`: grava `@bancada/<rel>` (M5) para que o outro PC
    //   abra o agente na subpasta correta do item/workspace em vez da raiz da bancada;
    // - para a raiz exata da bancada (`@bancada` ou `bancada_dir`): omite (padrão já é a raiz).
    let mut estado_gravar = estado.clone();
    if let Some(cwd_raw) = cwd.map(str::trim).filter(|s| !s.is_empty())
        && let Some(obj) = estado_gravar.as_object_mut()
        && !obj.contains_key("cwd_origem")
    {
        match workspace_dir.as_deref() {
            Some(dir) => match super::cross_os::resolver_cwd_para_local(
                cwd_raw,
                dir,
                &std::collections::BTreeMap::new(),
            ) {
                super::cross_os::ResolucaoCwd::InternoWorkspace(p_interno) => {
                    if let Ok(rel) = p_interno.strip_prefix(dir) {
                        let rel_norm: Vec<String> = rel
                            .components()
                            .filter_map(|c| match c {
                                std::path::Component::Normal(s) => s.to_str().map(String::from),
                                _ => None,
                            })
                            .collect();
                        if !rel_norm.is_empty() {
                            obj.insert(
                                "cwd_origem".into(),
                                json!(format!("{}{}", crate::contratos_v1::prefixo_caminho_portatil_com_barra(), rel_norm.join("/"))),
                            );
                        }
                    }
                }
                _ => {
                    obj.insert("cwd_origem".into(), json!(cwd_raw));
                }
            },
            None => {
                if cwd_raw == "@bancada" {
                    // raiz exata
                } else if cwd_raw.starts_with("@bancada/") || cwd_raw.starts_with("@bancada\\") {
                    let norm = crate::sync::tradutor::caminho_para_relativo(cwd_raw, None);
                    if norm.starts_with("@bancada/") {
                        obj.insert("cwd_origem".into(), json!(norm));
                    }
                } else {
                    obj.insert("cwd_origem".into(), json!(cwd_raw));
                }
            }
        }
    }
    let sp = SavepointGuard::iniciar(conn)?;
    garantir_uuid_item(conn, item_id)?;
    conn.execute(
        "INSERT INTO conversas \
         (item_id, titulo, agente, cwd, estado, criada_em, atualizada_em, uuid, autor_json, mandatario_device_id, ultimo_os) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            item_id,
            titulo,
            agente,
            cwd,
            estado_gravar.to_string(),
            agora,
            agora,
            uuid,
            autor_json,
            device.device_id,
            device.os,
        ],
    )?;
    let id = conn.last_insert_rowid();
    sync_log::registrar_upsert(
        conn,
        "conversas",
        ChaveLocal::Id(id),
        None,
        None,
        &device,
        &autor,
        workspace_dir.as_deref(),
    )?;
    sp.commit()?;
    super::avisar_sync_opt(workspace_dir.as_deref());
    Ok(id)
}

pub fn ler(conn: &Connection, id: i64) -> Res<Linha> {
    conn.query_row(&format!("SELECT {COLUNAS} FROM conversas WHERE id = ?"), [id], da_linha)
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("conversa {id}")))
}

pub fn gravar(conn: &Connection, l: &Linha) -> Res<()> {
    let (device, workspace_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let sp = SavepointGuard::iniciar(conn)?;
    garantir_uuid_item(conn, l.item_id)?;
    struct LinhaAnterior {
        item_id: Option<i64>,
        titulo: String,
        titulo_manual: bool,
        agente: String,
        sessao: Option<String>,
        sessao_agente: Option<String>,
        cwd: Option<String>,
        yolo: bool,
        estado_str: String,
        atualizada_em: String,
        arquivada: bool,
        hlc: String,
    }
    let anterior: Option<LinhaAnterior> = conn
        .query_row(
            "SELECT item_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, \
                    estado, atualizada_em, arquivada, hlc \
             FROM conversas WHERE id = ?1",
            [l.id],
            |r| {
                Ok(LinhaAnterior {
                    item_id: r.get(0)?,
                    titulo: r.get(1)?,
                    titulo_manual: r.get::<_, i64>(2)? != 0,
                    agente: r.get(3)?,
                    sessao: r.get(4)?,
                    sessao_agente: r.get(5)?,
                    cwd: r.get(6)?,
                    yolo: r.get::<_, i64>(7)? != 0,
                    estado_str: r.get(8)?,
                    atualizada_em: r.get(9)?,
                    arquivada: r.get::<_, i64>(10)? != 0,
                    hlc: r.get(11)?,
                })
            },
        )
        .optional()?;
    // A1: `banco::gravar()` NUNCA sobrescreve `mandatario_device_id`, `mandatario_geracao`,
    // `mandatario_turno_ativo`, `mandatario_turno_id` nem `ultimo_os` — somente
    // `assumir_arvore_bastao()` e `atualizar_turno_bastao()` (com guards de geração/mandatário)
    // podem alterar esses campos.
    conn.execute(
        "UPDATE conversas SET item_id = ?1, titulo = ?2, titulo_manual = ?3, agente = ?4, sessao = ?5, sessao_agente = ?6, cwd = ?7, yolo = ?8, \
         estado = ?9, atualizada_em = ?10, arquivada = ?11 WHERE id = ?12",
        params![
            l.item_id,
            l.titulo,
            l.titulo_manual as i64,
            l.agente,
            l.sessao,
            l.sessao_agente,
            l.cwd,
            l.yolo as i64,
            l.estado.to_string(),
            l.atualizada_em,
            l.arquivada as i64,
            l.id,
        ],
    )?;

    // M5: não emite sync_ops quando mudaram apenas campos estritamente locais (sessao, sessao_agente, cwd, yolo)
    // ou quando nenhum campo sincronizável mudou.
    let (deve_emitir_sync, hlc_anterior) = match anterior {
        Some(ant) => {
            let est_ant: Value = serde_json::from_str(&ant.estado_str).unwrap_or_else(|_| json!({}));
            let mudou_conteudo = ant.item_id != l.item_id
                || ant.titulo != l.titulo
                || ant.titulo_manual != l.titulo_manual
                || ant.agente != l.agente
                || estado_sincronizavel(&est_ant) != estado_sincronizavel(&l.estado)
                || ant.arquivada != l.arquivada;
            let mudou_local = ant.sessao != l.sessao
                || ant.sessao_agente != l.sessao_agente
                || ant.cwd != l.cwd
                || ant.yolo != l.yolo;
            let mudou_atu = ant.atualizada_em != l.atualizada_em;
            let emitir = mudou_conteudo || (!mudou_local && mudou_atu);
            (emitir, Some(ant.hlc))
        }
        None => (false, None),
    };

    if deve_emitir_sync {
        let hlc_ant = hlc_anterior.as_deref().filter(|s| !s.trim().is_empty());
        let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
        sync_log::registrar_upsert(
            conn,
            "conversas",
            ChaveLocal::Id(l.id),
            hlc_ant,
            dev_ant,
            &device,
            &autor,
            workspace_dir.as_deref(),
        )?;
    }
    sp.commit()?;
    if deve_emitir_sync {
        super::avisar_sync_opt(workspace_dir.as_deref());
    }
    Ok(())
}

/// Resolve o `id` local de uma conversa a partir do seu `uuid` sincronizável.
pub fn conversa_id_por_uuid(conn: &Connection, uuid: &str) -> Res<Option<i64>> {
    let u = uuid.trim();
    if u.is_empty() {
        return Ok(None);
    }
    conn.query_row("SELECT id FROM conversas WHERE uuid = ?1", [u], |r| r.get(0))
        .optional()
        .map_err(Erro::from)
}

/// Sobe `pai_id` até a conversa raiz da árvore (com proteção contra ciclos).
pub fn raiz_da_arvore(conn: &Connection, id: i64) -> Res<i64> {
    let mut atual = id;
    let mut vistos = std::collections::HashSet::new();
    loop {
        if !vistos.insert(atual) {
            return Ok(atual);
        }
        let pai: Option<Option<i64>> = conn
            .query_row("SELECT pai_id FROM conversas WHERE id = ?1", [atual], |r| r.get(0))
            .optional()?;
        match pai {
            None => return Err(Erro::NaoEncontrado(format!("conversa {atual}"))),
            Some(Some(p)) if p != atual => atual = p,
            Some(_) => return Ok(atual),
        }
    }
}

/// Retorna todos os IDs da árvore de `id` (raiz na posição 0, seguida de filhas, netas e qualquer
/// nível de sub-orquestradores) via CTE recursiva (`WITH RECURSIVE`), com proteção contra ciclos.
pub fn arvore_completa_ids(conn: &Connection, id: i64) -> Res<Vec<i64>> {
    let raiz_id = raiz_da_arvore(conn, id)?;
    let mut st = conn.prepare(
        "WITH RECURSIVE arvore(id, profundidade) AS ( \
             SELECT ?1, 0 \
             UNION \
             SELECT c.id, a.profundidade + 1 \
             FROM conversas c \
             JOIN arvore a ON c.pai_id = a.id \
             WHERE a.profundidade < 100 \
         ) \
         SELECT id FROM arvore GROUP BY id ORDER BY MIN(profundidade) ASC, id ASC",
    )?;
    let ids: Vec<i64> = st
        .query_map([raiz_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// Transfere o Bastão atomicamente para toda a árvore de `id` (raiz + todas as descendentes via
/// [`arvore_completa_ids`]) e migra as `conversa_tarefas` pendentes (`estado IN ('fila', 'interrompida')`)
/// para `novo_device_id`, emitindo `sync_ops` para cada linha alterada na mesma transação.
///
/// Quando `modo_offline == true`, também marca tarefas ainda presas em `'rodando'`/`'esperando'`
/// do executor antigo como `'interrompida'` sob `novo_device_id` (emitindo `sync_ops`), evitando
/// tarefas órfãs eternamente em `'rodando'`.
///
/// Retorna os `conversa_ids` da árvore (com a raiz na posição 0).
pub fn assumir_arvore_bastao(
    conn: &Connection,
    id: i64,
    novo_device_id: &str,
    nova_geracao: i64,
    os_atual: &str,
    modo_offline: bool,
) -> Res<Vec<i64>> {
    let (device, workspace_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let agora = db::agora();
    let sp = SavepointGuard::iniciar(conn)?;

    let arvore = arvore_completa_ids(conn, id)?;
    let mut emitiu = false;

    for &cid in &arvore {
        let hlc_anterior: Option<String> = conn
            .query_row("SELECT hlc FROM conversas WHERE id = ?1", [cid], |r| r.get(0))
            .optional()?;
        let alteradas = conn.execute(
            "UPDATE conversas \
             SET mandatario_device_id = ?1, mandatario_geracao = ?2, \
                 mandatario_turno_ativo = 'ocioso', mandatario_turno_id = NULL, \
                 ultimo_os = ?3, atualizada_em = ?4 \
             WHERE id = ?5 AND mandatario_geracao <= ?2",
            params![novo_device_id, nova_geracao, os_atual, agora, cid],
        )?;
        if alteradas > 0 {
            let hlc_ant = hlc_anterior.as_deref().filter(|s| !s.trim().is_empty());
            let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
            sync_log::registrar_upsert(
                conn,
                "conversas",
                ChaveLocal::Id(cid),
                hlc_ant,
                dev_ant,
                &device,
                &autor,
                workspace_dir.as_deref(),
            )?;
            emitiu = true;
        }
    }

    for &cid in &arvore {
        let tarefas_pendentes: Vec<(i64, String)> = conn
            .prepare(
                "SELECT id, hlc FROM conversa_tarefas \
                 WHERE pai_id = ?1 AND estado IN ('fila', 'interrompida') \
                 ORDER BY id",
            )?
            .query_map([cid], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (tid, hlc_t) in tarefas_pendentes {
            conn.execute(
                "UPDATE conversa_tarefas SET executor_device_id = ?1 WHERE id = ?2",
                params![novo_device_id, tid],
            )?;
            let hlc_ant = (!hlc_t.trim().is_empty()).then_some(hlc_t.as_str());
            let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
            sync_log::registrar_upsert(
                conn,
                "conversa_tarefas",
                ChaveLocal::Id(tid),
                hlc_ant,
                dev_ant,
                &device,
                &autor,
                workspace_dir.as_deref(),
            )?;
            emitiu = true;
        }

        if modo_offline {
            let tarefas_orfas: Vec<(i64, String)> = conn
                .prepare(
                    "SELECT id, hlc FROM conversa_tarefas \
                     WHERE pai_id = ?1 \
                       AND estado IN ('rodando', 'esperando') \
                       AND executor_device_id != ?2 \
                     ORDER BY id",
                )?
                .query_map(params![cid, novo_device_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            for (tid, hlc_t) in tarefas_orfas {
                conn.execute(
                    "UPDATE conversa_tarefas \
                     SET estado = 'interrompida', agora = '', espera = NULL, terminou_em = ?1, executor_device_id = ?2 \
                     WHERE id = ?3",
                    params![agora, novo_device_id, tid],
                )?;
                let hlc_ant = (!hlc_t.trim().is_empty()).then_some(hlc_t.as_str());
                let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
                sync_log::registrar_upsert(
                    conn,
                    "conversa_tarefas",
                    ChaveLocal::Id(tid),
                    hlc_ant,
                    dev_ant,
                    &device,
                    &autor,
                    workspace_dir.as_deref(),
                )?;
                emitiu = true;
            }
        }
    }

    sp.commit()?;
    if emitiu {
        super::avisar_sync_opt(workspace_dir.as_deref());
    }
    Ok(arvore)
}

/// Atualiza `mandatario_turno_ativo` (`"executando"` / `"ocioso"`) e `mandatario_turno_id`
/// no início e no fim de cada turno, emitindo `sync_ops` quando houver mudança efetiva.
///
/// A1: protegido por guard `WHERE id = ? AND (mandatario_device_id = '' OR mandatario_device_id = ?)`
/// para jamais sobrescrever o estado de turno após outro dispositivo assumir o Bastão.
pub fn atualizar_turno_bastao(
    conn: &Connection,
    id: i64,
    ativo: bool,
    turno_id: Option<&str>,
) -> Res<()> {
    let (device, workspace_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let novo_estado = if ativo { "executando" } else { "ocioso" };
    let sp = SavepointGuard::iniciar(conn)?;
    let atual: Option<(String, Option<String>, String)> = conn
        .query_row(
            "SELECT mandatario_turno_ativo, mandatario_turno_id, hlc FROM conversas WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((est_ant, tid_ant, hlc_ant)) = atual else {
        sp.commit()?;
        return Err(Erro::NaoEncontrado(format!("conversa {id}")));
    };
    if est_ant == novo_estado && tid_ant.as_deref() == turno_id {
        sp.commit()?;
        return Ok(());
    }
    let alteradas = conn.execute(
        "UPDATE conversas SET mandatario_turno_ativo = ?1, mandatario_turno_id = ?2, atualizada_em = ?3 \
         WHERE id = ?4 AND (mandatario_device_id = '' OR mandatario_device_id = ?5)",
        params![novo_estado, turno_id, db::agora(), id, device.device_id],
    )?;
    if alteradas == 0 {
        sp.commit()?;
        return Ok(());
    }
    let hlc_prev = (!hlc_ant.trim().is_empty()).then_some(hlc_ant.as_str());
    let dev_prev = hlc_prev.and_then(device_de_hlc_opt);
    sync_log::registrar_upsert(
        conn,
        "conversas",
        ChaveLocal::Id(id),
        hlc_prev,
        dev_prev,
        &device,
        &autor,
        workspace_dir.as_deref(),
    )?;
    sp.commit()?;
    super::avisar_sync_opt(workspace_dir.as_deref());
    Ok(())
}

/// Apaga a conversa e os trabalhos que ela passou, emitindo tombstones em `sync_ops` na mesma transação.
/// Devolve os IDs apagados (filhas e a própria).
pub fn apagar(conn: &Connection, id: i64) -> Res<Vec<i64>> {
    let (device, workspace_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let sp = SavepointGuard::iniciar(conn)?;
    let apagados = apagar_interno(conn, id, &device, &autor)?;
    sp.commit()?;
    if !apagados.is_empty() {
        super::avisar_sync_opt(workspace_dir.as_deref());
    }
    Ok(apagados)
}

fn apagar_interno(conn: &Connection, id: i64, device: &DeviceLocal, autor: &Autor) -> Res<Vec<i64>> {
    let mut apagados = vec![];
    let filhas: Vec<i64> = conn
        .prepare("SELECT id FROM conversas WHERE pai_id = ?")?
        .query_map([id], |r| r.get(0))?
        .filter_map(|x| x.ok())
        .collect();
    for f in filhas {
        apagados.extend(apagar_interno(conn, f, device, autor)?);
    }

    // Emite tombstones antes dos DELETEs na mesma transação
    let tarefas_alvo: Vec<(String, String)> = conn
        .prepare(
            "SELECT uuid, hlc FROM conversa_tarefas \
             WHERE (pai_id = ?1 OR conversa_id = ?1) AND uuid IS NOT NULL AND uuid != ''",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .filter_map(|x| x.ok())
        .collect();
    for (uuid, hlc) in tarefas_alvo {
        let hlc_ant = (!hlc.trim().is_empty()).then_some(hlc.as_str());
        let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
        sync_log::registrar_tombstone(conn, "conversa_tarefas", &uuid, hlc_ant, dev_ant, device, autor)?;
    }

    let eventos_alvo: Vec<(String, String)> = conn
        .prepare(
            "SELECT evento_uuid, hlc FROM conversa_eventos \
             WHERE conversa_id = ?1 AND evento_uuid IS NOT NULL AND evento_uuid != ''",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .filter_map(|x| x.ok())
        .collect();
    for (ev_uuid, hlc) in eventos_alvo {
        let hlc_ant = (!hlc.trim().is_empty()).then_some(hlc.as_str());
        let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
        sync_log::registrar_tombstone(conn, "conversa_eventos", &ev_uuid, hlc_ant, dev_ant, device, autor)?;
    }

    let conv_alvo: Option<(Option<String>, String)> = conn
        .query_row("SELECT uuid, hlc FROM conversas WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((Some(uuid), hlc)) = conv_alvo {
        if !uuid.trim().is_empty() {
            let hlc_ant = (!hlc.trim().is_empty()).then_some(hlc.as_str());
            let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
            sync_log::registrar_tombstone(conn, "conversas", &uuid, hlc_ant, dev_ant, device, autor)?;
        }
    }

    conn.execute("DELETE FROM conversa_tarefas WHERE pai_id = ?1 OR conversa_id = ?1", [id])?;
    conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ?", [id])?;
    conn.execute("DELETE FROM conversas WHERE id = ?", [id])?;
    apagados.push(id);
    Ok(apagados)
}

/// Coleta as chaves de pasta (`<conversa_uuid>` e fallback legado `<id>`) de uma conversa e suas filhas
/// antes que sejam removidas do banco.
fn coletar_chaves_pasta_arvore(conn: &Connection, id: i64, out: &mut Vec<String>) {
    if let Ok(mut st) = conn.prepare("SELECT id FROM conversas WHERE pai_id = ?") {
        if let Ok(rows) = st.query_map([id], |r| r.get::<_, i64>(0)) {
            let filhas: Vec<i64> = rows.filter_map(|x| x.ok()).collect();
            for f in filhas {
                coletar_chaves_pasta_arvore(conn, f, out);
            }
        }
    }
    if let Ok(Some(Some(uuid))) = conn
        .query_row("SELECT uuid FROM conversas WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0))
        .optional()
    {
        if !uuid.trim().is_empty() {
            out.push(uuid);
        }
    }
    if id > 0 {
        out.push(id.to_string());
    }
}

/// Apaga a conversa (e suas tarefas filhas) do banco e limpa as pastas `<bancada>/conversas/<conversa_uuid>/`
/// (e fallback legado `<id>/`) no disco, preservando arquivos que ainda sejam referenciados em documentos ou outras conversas.
pub fn apagar_e_limpar(workspace: &str, conn: &Connection, id: i64) -> Res<()> {
    let mut chaves = vec![];
    coletar_chaves_pasta_arvore(conn, id, &mut chaves);
    let _ids = apagar(conn, id)?;
    limpar_pastas_chaves(workspace, conn, &chaves);
    Ok(())
}

/// Limpa `<bancada>/conversas/<conversa_uuid>/` (e fallback legado `<id>/`) para cada conversa em `ids`,
/// preservando arquivos ainda referenciados em documentos (`itens`, `notas`, arquivos `.md` em `<bancada>/itens/`)
/// ou em outras conversas (`conversas`, `conversa_eventos`, `conversa_tarefas`).
pub fn limpar_pastas(workspace: &str, conn: &Connection, ids: &[i64]) {
    let mut chaves = vec![];
    for &id in ids {
        if let Ok(Some(Some(uuid))) = conn
            .query_row("SELECT uuid FROM conversas WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0))
            .optional()
        {
            if !uuid.trim().is_empty() {
                chaves.push(uuid);
            }
        }
        if id > 0 {
            chaves.push(id.to_string());
        }
    }
    limpar_pastas_chaves(workspace, conn, &chaves);
}

fn limpar_pastas_chaves(workspace: &str, conn: &Connection, chaves: &[String]) {
    let mut alvos: Vec<(String, PathBuf, Vec<(PathBuf, String)>)> = vec![];
    let mut vistas = std::collections::HashSet::new();
    for chave in chaves {
        if !vistas.insert(chave.clone()) {
            continue;
        }
        let Some(pasta) = pasta_da_conversa_segura(workspace, chave) else { continue };
        let arquivos = coletar_arquivos(&pasta);
        if arquivos.is_empty() {
            let _ = std::fs::remove_dir_all(&pasta);
        } else {
            alvos.push((chave.clone(), pasta, arquivos));
        }
    }
    if alvos.is_empty() {
        return;
    }

    let referencias = coletar_referencias(workspace, conn);
    for (chave, pasta, arquivos) in alvos {
        let mut manter = vec![];
        let mut apagar_arqs = vec![];
        for (caminho, rel) in arquivos {
            let marcador = format!("conversas/{chave}/{rel}").to_lowercase();
            if esta_referenciado(&marcador, &referencias) {
                manter.push(caminho);
            } else {
                apagar_arqs.push(caminho);
            }
        }
        if manter.is_empty() {
            let _ = std::fs::remove_dir_all(&pasta);
        } else {
            for arq in apagar_arqs {
                let _ = std::fs::remove_file(arq);
            }
            remover_pastas_vazias(&pasta);
        }
    }
}

/// Garante que `<bancada>/conversas/<chave>` (UUID ou ID legado) existe, é um diretório real (não symlink)
/// e está estritamente dentro de `<bancada>/conversas/`.
fn pasta_da_conversa_segura(workspace: &str, chave: &str) -> Option<PathBuf> {
    let chave = chave.trim();
    if chave.is_empty()
        || chave == "."
        || chave == ".."
        || chave.contains('/')
        || chave.contains('\\')
        || chave.contains(':')
        || chave.contains('\0')
    {
        return None;
    }
    let base = Path::new(workspace).join("conversas");
    let pasta = base.join(chave);
    let meta = std::fs::symlink_metadata(&pasta).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let base_canon = base.canonicalize().ok()?;
    let pasta_canon = pasta.canonicalize().ok()?;
    if !pasta_canon.starts_with(&base_canon) || pasta_canon == base_canon {
        return None;
    }
    Some(pasta_canon)
}

/// Lista todos os arquivos (e symlinks) dentro de `raiz`, sem seguir symlinks, devolvendo
/// `(caminho_completo, caminho_relativo_com_barra)`.
fn coletar_arquivos(raiz: &Path) -> Vec<(PathBuf, String)> {
    let mut saida = vec![];
    let mut pilha = vec![raiz.to_path_buf()];
    while let Some(dir) = pilha.pop() {
        let Ok(entradas) = std::fs::read_dir(&dir) else { continue };
        for ent in entradas.filter_map(|e| e.ok()) {
            let Ok(ft) = ent.file_type() else { continue };
            let p = ent.path();
            if ft.is_dir() {
                pilha.push(p);
            } else if ft.is_file() || ft.is_symlink() {
                if let Ok(rel) = p.strip_prefix(raiz) {
                    let rel_slash = rel
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    saida.push((p, rel_slash));
                }
            }
        }
    }
    saida
}

/// Remove subpastas vazias de baixo para cima (sem seguir symlinks), incluindo `dir` se ficar vazia.
fn remover_pastas_vazias(dir: &Path) {
    if let Ok(entradas) = std::fs::read_dir(dir) {
        for ent in entradas.filter_map(|e| e.ok()) {
            if ent.file_type().is_ok_and(|ft| ft.is_dir()) {
                remover_pastas_vazias(&ent.path());
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// Textos normalizados de documentos (banco e arquivos `.md` em `<bancada>/itens/`) e de outras
/// conversas que mencionam `conversas`.
fn coletar_referencias(workspace: &str, conn: &Connection) -> Vec<String> {
    let mut textos = vec![];
    let consultas = [
        "SELECT corpo FROM itens WHERE corpo LIKE '%conversas%'",
        "SELECT props FROM itens WHERE props LIKE '%conversas%'",
        "SELECT texto FROM notas WHERE texto LIKE '%conversas%'",
        "SELECT dados FROM conversa_eventos WHERE dados LIKE '%conversas%'",
        "SELECT estado FROM conversas WHERE estado LIKE '%conversas%'",
        "SELECT pedido FROM conversa_tarefas WHERE pedido LIKE '%conversas%'",
        "SELECT resultado FROM conversa_tarefas WHERE resultado LIKE '%conversas%'",
    ];
    for sql in consultas {
        if let Ok(mut st) = conn.prepare(sql) {
            if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
                for s in rows.filter_map(|x| x.ok()) {
                    adicionar_normalizado(&s, &mut textos);
                }
            }
        }
    }

    let pasta_itens = Path::new(workspace).join("itens");
    if pasta_itens.is_dir() {
        coletar_markdowns(&pasta_itens, &mut textos);
    }
    textos
}

/// Lê arquivos `.md` e `.markdown` dentro de `<bancada>/itens/` (sem seguir symlinks) e adiciona
/// os que mencionam `conversas` à lista de referências normalizadas.
fn coletar_markdowns(raiz: &Path, saida: &mut Vec<String>) {
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let mut pilha = vec![raiz.to_path_buf()];
    while let Some(dir) = pilha.pop() {
        let Ok(entradas) = std::fs::read_dir(&dir) else { continue };
        for ent in entradas.filter_map(|e| e.ok()) {
            let Ok(ft) = ent.file_type() else { continue };
            let p = ent.path();
            if ft.is_dir() {
                let nome = ent.file_name();
                let nome = nome.to_string_lossy();
                if nome.starts_with('.') || nome == "node_modules" || nome == "target" {
                    continue;
                }
                pilha.push(p);
            } else if ft.is_file() {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if ext != "md" && ext != "markdown" {
                    continue;
                }
                if ent.metadata().is_ok_and(|m| m.len() <= MAX_BYTES) {
                    if let Ok(bytes) = std::fs::read(&p) {
                        let texto = String::from_utf8_lossy(&bytes);
                        if texto.to_ascii_lowercase().contains("conversas") {
                            adicionar_normalizado(&texto, saida);
                        }
                    }
                }
            }
        }
    }
}

fn adicionar_normalizado(s: &str, saida: &mut Vec<String>) {
    let norm = normalizar_barras(s);
    if s.contains('%') {
        let dec = normalizar_barras(&decodificar_percent(s));
        if dec != norm {
            saida.push(dec);
        }
    }
    saida.push(norm);
}

fn normalizar_barras(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut barra_anterior = false;
    for ch in s.chars() {
        let c = if ch == '\\' { '/' } else { ch };
        if c == '/' {
            if !barra_anterior {
                out.push('/');
                barra_anterior = true;
            }
        } else {
            barra_anterior = false;
            out.push(c);
        }
    }
    out.to_lowercase()
}

fn decodificar_percent(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn esta_referenciado(marcador: &str, referencias: &[String]) -> bool {
    let tem_espaco = marcador.contains(' ');
    referencias.iter().any(|texto| {
        texto.contains(marcador) || (tem_espaco && texto.contains('+') && texto.replace('+', " ").contains(marcador))
    })
}

/// Página de eventos retornada por [`eventos_janela`].
#[derive(Clone, Debug)]
pub struct PaginaEventos {
    /// Eventos em ordem crescente de `seq`.
    pub eventos: Vec<Value>,
    /// `seq` absoluto do primeiro evento em `eventos` (`0` quando vazio).
    pub primeiro_seq: i64,
    /// `true` quando há eventos mais antigos (`seq < primeiro_seq`) no SQLite.
    pub tem_mais: bool,
    /// Total de eventos gravados para a conversa no SQLite.
    pub total: i64,
}

/// Conta quantos eventos existem no SQLite para a conversa `id` (sem carregar payloads).
pub fn contar_eventos(conn: &Connection, id: i64) -> Res<i64> {
    conn.query_row("SELECT COUNT(*) FROM conversa_eventos WHERE conversa_id = ?1", [id], |r| r.get(0))
        .map_err(Erro::from)
}

/// Lê um único evento da conversa pelo seu `seq` absoluto (sem carregar os demais eventos).
pub fn ler_evento(conn: &Connection, id: i64, seq: i64) -> Res<Option<Value>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT dados FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
            params![id, seq],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
}

/// Lê uma página decrescente de `(seq, Value)` a partir de `antes_de` (exclusivo; `None` = fim da conversa),
/// respeitando `limite` e `max_bytes` (garantindo ao menos 1 evento quando houver) e devolve em ordem crescente
/// de `seq`, junto com `(tem_mais, total)`.
pub fn eventos_janela_com_seq(
    conn: &Connection,
    id: i64,
    antes_de: Option<i64>,
    limite: usize,
    max_bytes: usize,
) -> Res<(Vec<(i64, Value)>, bool, i64)> {
    let total = contar_eventos(conn, id)?;
    if total == 0 {
        return Ok((Vec::new(), false, 0));
    }
    let lim = limite.max(1);
    let busca_lim = (lim + 1) as i64;
    let mut itens: Vec<(i64, Value)> = Vec::with_capacity(lim.min(256));
    let mut bytes = 0usize;
    let mut sobrou = false;

    let mut consumir = |mut rows: rusqlite::Rows<'_>| -> rusqlite::Result<()> {
        while let Some(r) = rows.next()? {
            let seq: i64 = r.get(0)?;
            let dados: String = r.get(1)?;
            if itens.len() >= lim {
                sobrou = true;
                break;
            }
            let tam = dados.len();
            if !itens.is_empty() && max_bytes > 0 && bytes + tam > max_bytes {
                sobrou = true;
                break;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&dados) {
                bytes += tam;
                itens.push((seq, v));
            }
        }
        Ok(())
    };

    match antes_de {
        Some(cursor) => {
            if cursor <= 0 {
                return Ok((Vec::new(), false, total));
            }
            let mut st = conn.prepare(
                "SELECT seq, dados FROM conversa_eventos \
                 WHERE conversa_id = ?1 AND seq < ?2 \
                 ORDER BY seq DESC LIMIT ?3",
            )?;
            let rows = st.query(params![id, cursor, busca_lim])?;
            consumir(rows)?;
        }
        None => {
            let mut st = conn.prepare(
                "SELECT seq, dados FROM conversa_eventos \
                 WHERE conversa_id = ?1 \
                 ORDER BY seq DESC LIMIT ?2",
            )?;
            let rows = st.query(params![id, busca_lim])?;
            consumir(rows)?;
        }
    }

    itens.reverse();
    Ok((itens, sobrou, total))
}

/// Consulta paginada de eventos da conversa por `seq` (sem carregar a conversa inteira).
/// Retorna eventos em ordem crescente de `seq`, respeitando `limite` e `max_bytes` (garantindo ao menos 1 evento se houver).
pub fn eventos_janela(
    conn: &Connection,
    id: i64,
    antes_de: Option<i64>,
    limite: usize,
    max_bytes: usize,
) -> Res<PaginaEventos> {
    let (itens, tem_mais, total) = eventos_janela_com_seq(conn, id, antes_de, limite, max_bytes)?;
    let primeiro_seq = itens.first().map(|(s, _)| *s).unwrap_or(0);
    let eventos = itens.into_iter().map(|(_, v)| v).collect();
    Ok(PaginaEventos { eventos, primeiro_seq, tem_mais, total })
}

/// Perguntas ainda abertas com `seq < antes_de`, em ordem crescente de `seq` (usado na foto inicial paginada
/// do Companion fora de `VIVAS` sem carregar o histórico inteiro).
pub fn perguntas_abertas_antes_de(conn: &Connection, id: i64, antes_de: i64) -> Res<Vec<(i64, Value)>> {
    if antes_de <= 0 {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare(
        "SELECT seq, dados FROM conversa_eventos \
         WHERE conversa_id = ?1 AND seq < ?2 AND tipo = 'pergunta' \
           AND json_extract(dados, '$.resposta') IS NULL \
           AND json_extract(dados, '$.dispensada') IS NOT 1 \
           AND json_extract(dados, '$.ignorada') IS NOT 1 \
         ORDER BY seq ASC",
    )?;
    let v = st
        .query_map(params![id, antes_de], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .filter_map(|x| x.ok())
        .filter_map(|(seq, s)| serde_json::from_str(&s).ok().map(|v| (seq, v)))
        .collect();
    Ok(v)
}

pub fn eventos(conn: &Connection, id: i64) -> Res<Vec<Value>> {
    let mut st = conn.prepare("SELECT dados FROM conversa_eventos WHERE conversa_id = ? ORDER BY seq")?;
    let v = st
        .query_map([id], |r| r.get::<_, String>(0))?
        .filter_map(|x| x.ok())
        .filter_map(|s| serde_json::from_str(&s).ok())
        .collect();
    Ok(v)
}

/// Tira da conversa os eventos de `desde` em diante (voltar a um ponto, editar uma mensagem)
/// e registra a operação `cortar` em `sync_ops` na mesma transação.
pub fn cortar(conn: &Connection, id: i64, desde: usize) -> Res<()> {
    let (device, workspace_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let sp = SavepointGuard::iniciar(conn)?;
    let geracao: i64 = conn
        .query_row("SELECT mandatario_geracao FROM conversas WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .unwrap_or(0);
    conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ? AND seq >= ?", params![id, desde as i64])?;
    sync_log::registrar_cortar(conn, id, desde as i64, geracao, &device, &autor)?;
    sp.commit()?;
    super::avisar_sync_opt(workspace_dir.as_deref());
    Ok(())
}

/// Persiste um evento de conversa sem usar `INSERT OR REPLACE` (preservando `evento_uuid` existente).
///
/// - `emitir_sync == false`: persiste apenas no SQLite local (streaming parcial de 400ms), sem gerar `sync_ops`,
///   mantendo `evento_uuid` preenchido no SQLite.
/// - `emitir_sync == true`: incrementa `revisao` se for atualização e registra `upsert` em `sync_ops` na mesma transação.
pub fn gravar_evento_com_sync(conn: &Connection, id: i64, seq: usize, ev: &Value, emitir_sync: bool) -> Res<()> {
    let ctx = if emitir_sync {
        let (device, workspace_dir) = db::contexto_sync(conn)?;
        let autor = Autor::humano_local(&device);
        Some((device, autor, workspace_dir))
    } else {
        None
    };
    let sp = SavepointGuard::iniciar(conn)?;
    let hlc_anterior: Option<String> = conn
        .query_row(
            "SELECT hlc FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
            params![id, seq as i64],
            |r| r.get(0),
        )
        .optional()?;
    let geracao: i64 = conn
        .query_row("SELECT mandatario_geracao FROM conversas WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .unwrap_or(0);
    let novo_uuid = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO conversa_eventos \
         (conversa_id, seq, tipo, dados, hora, evento_uuid, mandatario_geracao, revisao) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1) \
         ON CONFLICT(conversa_id, seq) DO UPDATE SET \
             tipo = excluded.tipo, \
             dados = excluded.dados, \
             hora = excluded.hora, \
             mandatario_geracao = excluded.mandatario_geracao, \
             evento_uuid = CASE WHEN conversa_eventos.evento_uuid IS NULL OR conversa_eventos.evento_uuid = '' \
                                THEN excluded.evento_uuid ELSE conversa_eventos.evento_uuid END, \
             revisao = CASE WHEN ?8 != 0 THEN conversa_eventos.revisao + 1 ELSE conversa_eventos.revisao END",
        params![
            id,
            seq as i64,
            ev["tipo"].as_str().unwrap_or(""),
            ev.to_string(),
            ev["hora"].as_str().unwrap_or(""),
            novo_uuid,
            geracao,
            emitir_sync as i64,
        ],
    )?;
    let workspace_notificar = ctx.as_ref().and_then(|(_, _, dir)| dir.clone());
    if let Some((device, autor, workspace_dir)) = ctx {
        let hlc_ant = hlc_anterior.as_deref().filter(|s| !s.trim().is_empty());
        let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
        sync_log::registrar_upsert(
            conn,
            "conversa_eventos",
            ChaveLocal::Par(id, seq as i64),
            hlc_ant,
            dev_ant,
            &device,
            &autor,
            workspace_dir.as_deref(),
        )?;
    }
    sp.commit()?;
    if emitir_sync {
        super::avisar_sync_opt(workspace_notificar.as_deref());
    }
    Ok(())
}

/// Recuperação pós-crash (M5): fecha e emite `sync_ops` para quaisquer eventos da conversa
/// que foram gravados durante streaming (`emitir_sync = false`) e ficaram sem `hlc` após queda.
pub fn finalizar_eventos_pendentes_sync(conn: &Connection, conversa_id: i64) -> Res<usize> {
    let pendentes: Vec<i64> = conn
        .prepare(
            "SELECT seq FROM conversa_eventos \
             WHERE conversa_id = ?1 AND (hlc = '' OR hlc IS NULL) \
             ORDER BY seq",
        )?
        .query_map([conversa_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if pendentes.is_empty() {
        return Ok(0);
    }
    let (device, workspace_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let sp = SavepointGuard::iniciar(conn)?;
    for seq in &pendentes {
        sync_log::registrar_upsert(
            conn,
            "conversa_eventos",
            ChaveLocal::Par(conversa_id, *seq),
            None,
            None,
            &device,
            &autor,
            workspace_dir.as_deref(),
        )?;
    }
    sp.commit()?;
    super::avisar_sync_opt(workspace_dir.as_deref());
    Ok(pendentes.len())
}

pub fn gravar_evento(conn: &Connection, id: i64, seq: usize, ev: &Value) -> Res<()> {
    gravar_evento_com_sync(conn, id, seq, ev, true)
}

/// Os documentos da família de `item` (sobe até o de cima pelas relações de um só valor, como Pai, e desce a árvore
/// inteira): o mesmo "árvore do workspace" que os agentes podem consultar.
pub fn familia(conn: &Connection, item: i64) -> Res<Vec<i64>> {
    let raiz = db::raiz_da_familia(conn, item)?;
    let mut ids = vec![raiz];
    for c in db::codigos_descendentes(conn, raiz)? {
        if let Ok(i) = db::id_por_codigo(conn, &c) {
            ids.push(i);
        }
    }
    if !ids.contains(&item) {
        ids.push(item);
    }
    Ok(ids)
}

/// SELECT de `listar`/`listar_pagina`: as colunas da conversa, o documento, as mensagens e as pendências.
fn consulta_listagem(filtro: &str) -> String {
    // o que estava pela metade vira "venceu" quando a conversa carrega, e conta
    let login = super::pendencias::LOGIN_ESPERA.iter().chain(&["conferindo"]).map(|e| format!("'{e}'")).collect::<Vec<_>>().join(",");
    format!(
        "SELECT {}, i.codigo, i.titulo, (SELECT COUNT(*) FROM conversa_eventos e WHERE e.conversa_id = c.id AND e.tipo = 'usuario'), \
         (SELECT COUNT(*) FROM conversa_eventos e WHERE e.conversa_id = c.id AND e.tipo IN ('pergunta', 'mcp_login') \
         AND json_extract(e.dados, '$.ignorada') IS NOT 1 AND json_extract(e.dados, '$.dispensada') IS NOT 1 AND CASE e.tipo \
         WHEN 'pergunta' THEN json_extract(e.dados, '$.resposta') IS NULL \
         ELSE json_extract(e.dados, '$.estado') IN ({login}) AND NOT EXISTS (SELECT 1 FROM conversa_eventos d \
           WHERE d.conversa_id = c.id AND d.seq > e.seq AND d.tipo = 'mcp_login' \
           AND json_extract(d.dados, '$.servidor') = json_extract(e.dados, '$.servidor')) END) \
         FROM conversas c LEFT JOIN itens i ON i.id = c.item_id {filtro} ORDER BY c.atualizada_em DESC, c.id",
        COLUNAS.split(", ").map(|c| format!("c.{c}")).collect::<Vec<_>>().join(", ")
    )
}

fn json_da_listagem(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let l = da_linha(r)?;
    let mut j = l.json();
    j["documento"] = json!({ "id": l.item_id, "codigo": r.get::<_, Option<String>>(22)?, "titulo": r.get::<_, Option<String>>(23)? });
    j["mensagens"] = json!(r.get::<_, i64>(24)?);
    // fora da memória só as perguntas esperam; a conversa viva conta o resto (mod.rs, `listar`)
    j["pendencias"] = json!(r.get::<_, i64>(25)?);
    Ok(j)
}

/// Conversas de um documento (`arvore`: da família inteira), com o documento de cada uma. Mais recentes primeiro.
pub fn listar(conn: &Connection, item: Option<i64>, arvore: bool, arquivadas: bool) -> Res<Vec<Value>> {
    let ids: Option<Vec<i64>> = match item {
        Some(i) if arvore => Some(familia(conn, i)?),
        Some(i) => Some(vec![i]),
        None => None,
    };
    let filtro = match &ids {
        Some(v) => format!("WHERE c.item_id IN ({})", v.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")),
        None => "WHERE 1".into(),
    };
    let arq = if arquivadas {
        " AND c.pai_id IS NULL"
    } else {
        " AND c.pai_id IS NULL AND c.arquivada = 0 AND c.aposentada_em IS NULL"
    };
    let mut st = conn.prepare(&format!("{} LIMIT 300", consulta_listagem(&format!("{filtro}{arq}"))))?;
    let v = st.query_map([], json_da_listagem)?.filter_map(|x| x.ok()).collect();
    Ok(v)
}

/// Metadados detalhados de uma única conversa (inclui arquivadas e aposentadas), no formato da listagem + `estado`.
pub fn detalhe(conn: &Connection, id: i64) -> Res<Value> {
    let mut st = conn.prepare(&consulta_listagem("WHERE c.id = ?1"))?;
    let mut j = st
        .query_row([id], |r| {
            let l = da_linha(r)?;
            let mut j = l.json();
            j["documento"] = json!({
                "id": l.item_id,
                "codigo": r.get::<_, Option<String>>(22)?,
                "titulo": r.get::<_, Option<String>>(23)?,
            });
            j["mensagens"] = json!(r.get::<_, i64>(24)?);
            j["pendencias"] = json!(r.get::<_, i64>(25)?);
            j["estado"] = l.estado.clone();
            j["pasta"] = json!(l.cwd);
            j["criado_em"] = json!(l.criada_em);
            j["atualizado_em"] = json!(l.atualizada_em);
            if let Some(modelo) = l.estado.get("escolhas").and_then(|e| e.get("model")).cloned() {
                j["modelo"] = modelo;
            }
            Ok(j)
        })
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("conversa {id}")))?;
    if j.get("modelo").is_none() {
        j["modelo"] = Value::Null;
    }
    Ok(j)
}

/// Escapa `%`, `_` e `\` para um `LIKE ... ESCAPE '\'`.
fn escapar_like(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for c in t.chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

/// Uma página do histórico: conversas raiz não arquivadas, com `uuid`, sob o mandato de `dev_local` (mandatário
/// vazio conta como deste PC), filtradas por `busca` no título e paginadas no próprio SQL. `limite` e `deslocamento`
/// valem sobre as linhas já filtradas. O `LIKE` do SQLite ignora a caixa só em ASCII: a busca vai também nas
/// versões minúscula e maiúscula do texto, para cobrir os acentos mais comuns.
pub fn listar_pagina(
    conn: &Connection,
    dev_local: &str,
    busca: Option<&str>,
    limite: usize,
    deslocamento: usize,
) -> Res<Vec<Value>> {
    let mut filtro = String::from(
        "WHERE c.pai_id IS NULL AND c.arquivada = 0 AND c.aposentada_em IS NULL \
         AND c.uuid IS NOT NULL AND c.uuid <> '' \
         AND (trim(c.mandatario_device_id) = '' OR c.mandatario_device_id IS NULL OR trim(c.mandatario_device_id) = ?1)",
    );
    let mut parametros: Vec<String> = vec![dev_local.trim().to_string()];
    if let Some(b) = busca.map(str::trim).filter(|b| !b.is_empty()) {
        let mut variantes = vec![b.to_string(), b.to_lowercase(), b.to_uppercase()];
        variantes.sort();
        variantes.dedup();
        let clausulas: Vec<String> = variantes
            .iter()
            .map(|v| {
                parametros.push(format!("%{}%", escapar_like(v)));
                format!("c.titulo LIKE ?{} ESCAPE '\\'", parametros.len())
            })
            .collect();
        filtro.push_str(&format!(" AND ({})", clausulas.join(" OR ")));
    }
    let mut st = conn.prepare(&format!(
        "{} LIMIT {} OFFSET {}",
        consulta_listagem(&filtro),
        limite as i64,
        deslocamento as i64
    ))?;
    let v = st
        .query_map(rusqlite::params_from_iter(parametros.iter()), json_da_listagem)?
        .filter_map(|x| x.ok())
        .collect();
    Ok(v)
}

/// Busca texto nas mensagens das conversas (as da família de `item`, ou todas).
pub fn buscar(conn: &Connection, item: Option<i64>, texto: &str) -> Res<Vec<Value>> {
    let ids: Option<Vec<i64>> = match item {
        Some(i) => Some(familia(conn, i)?),
        None => None,
    };
    let filtro = match &ids {
        Some(v) => format!("AND c.item_id IN ({})", v.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")),
        None => String::new(),
    };
    let mut st = conn.prepare(&format!(
        "SELECT c.id, c.titulo, c.agente, e.seq, e.dados FROM conversa_eventos e JOIN conversas c ON c.id = e.conversa_id \
         WHERE e.tipo IN ('usuario', 'texto') AND c.pai_id IS NULL AND e.dados LIKE ?1 {filtro} ORDER BY c.atualizada_em DESC, e.seq LIMIT 60"
    ))?;
    let padrao = format!("%{}%", texto.replace('%', "\\%"));
    let v = st
        .query_map([padrao], |r| {
            let dados: Value = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
            let t = dados["texto"].as_str().unwrap_or("");
            let pos = t.to_lowercase().find(&texto.to_lowercase()).unwrap_or(0);
            let ini = t.char_indices().map(|(i, _)| i).filter(|i| *i <= pos.saturating_sub(80)).last().unwrap_or(0);
            let trecho: String = t[ini..].chars().take(240).collect();
            Ok(json!({ "conversa": r.get::<_, i64>(0)?, "titulo": r.get::<_, String>(1)?, "agente": r.get::<_, String>(2)?,
                       "evento": r.get::<_, i64>(3)?, "de": dados["tipo"], "trecho": trecho }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(v)
}

#[cfg(test)]
mod testes_sync {
    use super::*;
    use crate::sync::log as sync_log;

    fn banco_mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        db::migrar(&c).unwrap();
        c
    }

    #[test]
    fn gravar_evento_preserva_uuid_e_incrementa_revisao_sem_insert_or_replace() {
        let c = banco_mem();
        let cid = criar(&c, None, "claude", Some("/tmp/proj"), "Teste", &json!({})).unwrap();

        gravar_evento(&c, cid, 0, &json!({ "tipo": "texto", "texto": "v1", "hora": "2026-12-18T10:00:00Z" })).unwrap();
        let (uuid1, rev1): (String, i64) = c
            .query_row(
                "SELECT evento_uuid, revisao FROM conversa_eventos WHERE conversa_id = ?1 AND seq = 0",
                [cid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(!uuid1.is_empty());
        assert_eq!(rev1, 1);

        gravar_evento(&c, cid, 0, &json!({ "tipo": "texto", "texto": "v2", "hora": "2026-12-18T10:00:01Z" })).unwrap();
        let (uuid2, rev2): (String, i64) = c
            .query_row(
                "SELECT evento_uuid, revisao FROM conversa_eventos WHERE conversa_id = ?1 AND seq = 0",
                [cid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(uuid1, uuid2, "evento_uuid deve ser preservado em atualizações");
        assert_eq!(rev2, 2, "revisao deve ser incrementada sem INSERT OR REPLACE");
    }

    #[test]
    fn streaming_parcial_nao_emite_sync_ops_e_finalizacao_emite_uma_op() {
        let c = banco_mem();
        let cid = criar(&c, None, "claude", None, "Stream", &json!({})).unwrap();

        let ops_antes = sync_log::ler_ops_desde(&c, 0, 100).unwrap().len();
        // Streaming parcial de 400ms (vários ticks)
        gravar_evento_com_sync(&c, cid, 0, &json!({ "tipo": "texto", "texto": "Ol", "hora": "h1" }), false).unwrap();
        gravar_evento_com_sync(&c, cid, 0, &json!({ "tipo": "texto", "texto": "Olá mun", "hora": "h1" }), false).unwrap();

        // Persiste no SQLite local para resiliência a crash
        let evs = eventos(&c, cid).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0]["texto"], "Olá mun");
        // Mas NÃO cria linha em sync_ops
        assert_eq!(sync_log::ler_ops_desde(&c, 0, 100).unwrap().len(), ops_antes);

        let uuid_parcial: String = c
            .query_row("SELECT evento_uuid FROM conversa_eventos WHERE conversa_id = ?1 AND seq = 0", [cid], |r| r.get(0))
            .unwrap();

        // Finalização do evento/turno emite exatamente 1 op em sync_ops preservando o mesmo evento_uuid
        gravar_evento_com_sync(&c, cid, 0, &json!({ "tipo": "texto", "texto": "Olá mundo!", "hora": "h1" }), true).unwrap();
        let ops_depois = sync_log::ler_ops_desde(&c, 0, 100).unwrap();
        assert_eq!(ops_depois.len(), ops_antes + 1);
        let op = ops_depois.last().unwrap();
        assert_eq!(op.tabela, "conversa_eventos");
        assert_eq!(op.tipo_op, "upsert");
        assert_eq!(op.entidade_uuid, uuid_parcial);
        assert_eq!(op.payload["dados"]["texto"], "Olá mundo!");
    }

    #[test]
    fn cortar_emite_op_cortar_em_sync_ops() {
        let c = banco_mem();
        let cid = criar(&c, None, "claude", None, "Corte", &json!({})).unwrap();
        gravar_evento(&c, cid, 0, &json!({ "tipo": "usuario", "texto": "oi", "hora": "h0" })).unwrap();
        gravar_evento(&c, cid, 1, &json!({ "tipo": "texto", "texto": "olá", "hora": "h1" })).unwrap();
        gravar_evento(&c, cid, 2, &json!({ "tipo": "usuario", "texto": "tchau", "hora": "h2" })).unwrap();

        cortar(&c, cid, 1).unwrap();
        assert_eq!(eventos(&c, cid).unwrap().len(), 1);

        let ops = sync_log::ler_ops_desde(&c, 0, 100).unwrap();
        let op_cortar = ops.last().unwrap();
        assert_eq!(op_cortar.tabela, "conversa_eventos");
        assert_eq!(op_cortar.tipo_op, "cortar");
        assert_eq!(op_cortar.payload["desde_seq"], json!(1));
        assert_eq!(op_cortar.payload["conversa_uuid"], json!(uuid_da_conversa(&c, cid).unwrap()));
    }

    #[test]
    fn apagar_emite_tombstones_para_eventos_e_conversa() {
        let c = banco_mem();
        let cid = criar(&c, None, "claude", None, "Apagar", &json!({})).unwrap();
        let conv_uuid = uuid_da_conversa(&c, cid).unwrap();
        gravar_evento(&c, cid, 0, &json!({ "tipo": "usuario", "texto": "oi", "hora": "h0" })).unwrap();
        let ev_uuid: String = c
            .query_row("SELECT evento_uuid FROM conversa_eventos WHERE conversa_id = ?1 AND seq = 0", [cid], |r| r.get(0))
            .unwrap();

        apagar(&c, cid).unwrap();

        let ops = sync_log::ler_ops_desde(&c, 0, 100).unwrap();
        assert!(ops.iter().any(|o| o.tipo_op == "tombstone" && o.tabela == "conversa_eventos" && o.entidade_uuid == ev_uuid));
        assert!(ops.iter().any(|o| o.tipo_op == "tombstone" && o.tabela == "conversas" && o.entidade_uuid == conv_uuid));
    }

    #[test]
    fn assumir_arvore_bastao_migra_pai_filhas_e_tarefas_em_fila_emitindo_sync_ops() {
        let c = banco_mem();
        let pai = criar(&c, None, "claude", None, "Pai", &json!({})).unwrap();
        let f1 = criar(&c, None, "claude", None, "Filha 1", &json!({})).unwrap();
        let f2 = criar(&c, None, "claude", None, "Filha 2", &json!({})).unwrap();
        c.execute("UPDATE conversas SET pai_id = ?1 WHERE id IN (?2, ?3)", params![pai, f1, f2])
            .unwrap();

        c.execute(
            "INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid, executor_device_id) \
             VALUES (10, ?1, ?2, 't-fila', 'p', 'claude', 'm', '/x', 'fila', '', 'uuid-tar-10', 'dev-antigo')",
            params![pai, f1],
        )
        .unwrap();
        c.execute(
            "INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid, executor_device_id) \
             VALUES (11, ?1, ?2, 't-int', 'p', 'claude', 'm', '/x', 'interrompida', '', 'uuid-tar-11', 'dev-antigo')",
            params![pai, f2],
        )
        .unwrap();
        c.execute(
            "INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid, executor_device_id) \
             VALUES (12, ?1, ?2, 't-pronta', 'p', 'claude', 'm', '/x', 'pronta', '', 'uuid-tar-12', 'dev-antigo')",
            params![pai, f2],
        )
        .unwrap();

        // Subir da filha encontra a raiz
        assert_eq!(raiz_da_arvore(&c, f2).unwrap(), pai);

        let (dev_local, _) = db::contexto_sync(&c).unwrap();
        let ops_antes = sync_log::ler_ops_desde(&c, 0, 200).unwrap().len();
        let afetados = assumir_arvore_bastao(&c, f1, &dev_local.device_id, 4, "windows", false).unwrap();
        assert_eq!(afetados, vec![pai, f1, f2]);

        for cid in [pai, f1, f2] {
            let l = ler(&c, cid).unwrap();
            assert_eq!(l.mandatario_device_id, dev_local.device_id);
            assert_eq!(l.mandatario_geracao, 4);
            assert_eq!(l.mandatario_turno_ativo, "ocioso");
            assert_eq!(l.mandatario_turno_id, None);
            assert_eq!(l.ultimo_os, "windows");
            assert_eq!(conversa_id_por_uuid(&c, &l.uuid).unwrap(), Some(cid));
        }

        let exec_10: String = c.query_row("SELECT executor_device_id FROM conversa_tarefas WHERE id = 10", [], |r| r.get(0)).unwrap();
        let exec_11: String = c.query_row("SELECT executor_device_id FROM conversa_tarefas WHERE id = 11", [], |r| r.get(0)).unwrap();
        let exec_12: String = c.query_row("SELECT executor_device_id FROM conversa_tarefas WHERE id = 12", [], |r| r.get(0)).unwrap();
        assert_eq!(exec_10, dev_local.device_id);
        assert_eq!(exec_11, dev_local.device_id);
        assert_eq!(exec_12, "dev-antigo", "tarefa já pronta não deve ter executor migrado");

        let novas_ops = &sync_log::ler_ops_desde(&c, 0, 200).unwrap()[ops_antes..];
        let conv_ops = novas_ops.iter().filter(|o| o.tabela == "conversas" && o.tipo_op == "upsert").count();
        let tar_ops = novas_ops.iter().filter(|o| o.tabela == "conversa_tarefas" && o.tipo_op == "upsert").count();
        assert_eq!(conv_ops, 3, "deve emitir sync_ops para pai + 2 filhas");
        assert_eq!(tar_ops, 2, "deve emitir sync_ops para tarefas em fila e interrompida");

        // atualizar_turno_bastao alterna executando <-> ocioso emitindo sync_ops apenas quando muda
        let ops_turno_antes = sync_log::ler_ops_desde(&c, 0, 200).unwrap().len();
        atualizar_turno_bastao(&c, pai, true, Some("turno-1")).unwrap();
        let l_exec = ler(&c, pai).unwrap();
        assert_eq!(l_exec.mandatario_turno_ativo, "executando");
        assert_eq!(l_exec.mandatario_turno_id.as_deref(), Some("turno-1"));
        assert_eq!(sync_log::ler_ops_desde(&c, 0, 200).unwrap().len(), ops_turno_antes + 1);

        // Repetir mesmo estado é no-op em sync_ops
        atualizar_turno_bastao(&c, pai, true, Some("turno-1")).unwrap();
        assert_eq!(sync_log::ler_ops_desde(&c, 0, 200).unwrap().len(), ops_turno_antes + 1);

        atualizar_turno_bastao(&c, pai, false, None).unwrap();
        let l_fim = ler(&c, pai).unwrap();
        assert_eq!(l_fim.mandatario_turno_ativo, "ocioso");
        assert_eq!(l_fim.mandatario_turno_id, None);
        assert_eq!(sync_log::ler_ops_desde(&c, 0, 200).unwrap().len(), ops_turno_antes + 2);

        // A1: quando outro dispositivo assume o bastão (geração maior), atualizar_turno_bastao local não sobrescreve
        assumir_arvore_bastao(&c, pai, "dev-remoto", 5, "linux", false).unwrap();
        let ops_apos_remoto = sync_log::ler_ops_desde(&c, 0, 200).unwrap().len();
        atualizar_turno_bastao(&c, pai, true, Some("turno-stale")).unwrap();
        let l_apos = ler(&c, pai).unwrap();
        assert_eq!(l_apos.mandatario_device_id, "dev-remoto");
        assert_eq!(l_apos.mandatario_geracao, 5);
        assert_eq!(l_apos.mandatario_turno_ativo, "ocioso");
        assert_eq!(sync_log::ler_ops_desde(&c, 0, 200).unwrap().len(), ops_apos_remoto);
    }

    #[test]
    fn gravar_nunca_sobrescreve_campos_do_bastao() {
        let c = banco_mem();
        let id = criar(&c, None, "claude", None, "Inicial", &json!({})).unwrap();
        assumir_arvore_bastao(&c, id, "dev-a", 1, "linux", false).unwrap();

        // Snapshot velho em RAM (geração 1, dev-a)
        let mut linha_velha = ler(&c, id).unwrap();
        assert_eq!(linha_velha.mandatario_device_id, "dev-a");
        assert_eq!(linha_velha.mandatario_geracao, 1);

        // P1 sobe para dev-b, geração 2, windows no SQLite
        assumir_arvore_bastao(&c, id, "dev-b", 2, "windows", false).unwrap();

        // banco::gravar() com a Linha velha em RAM altera apenas o título, preservando o bastão de B intacto!
        linha_velha.titulo = "Titulo atualizado".into();
        gravar(&c, &linha_velha).unwrap();

        let apos = ler(&c, id).unwrap();
        assert_eq!(apos.titulo, "Titulo atualizado");
        assert_eq!(apos.mandatario_device_id, "dev-b");
        assert_eq!(apos.mandatario_geracao, 2);
        assert_eq!(apos.ultimo_os, "windows");
    }

    #[test]
    fn arvore_recursiva_com_neta_e_assuncao_offline_interrompe_tarefas_rodando() {
        let c = banco_mem();
        let raiz = criar(&c, None, "claude", None, "Raiz", &json!({})).unwrap();
        let filha = criar(&c, None, "claude", None, "Filha", &json!({})).unwrap();
        let neta = criar(&c, None, "claude", None, "Neta", &json!({})).unwrap();
        c.execute("UPDATE conversas SET pai_id = ?1 WHERE id = ?2", params![raiz, filha]).unwrap();
        c.execute("UPDATE conversas SET pai_id = ?1 WHERE id = ?2", params![filha, neta]).unwrap();

        // CTE recursiva a partir de qualquer nó retorna toda a árvore [raiz, filha, neta]
        assert_eq!(arvore_completa_ids(&c, neta).unwrap(), vec![raiz, filha, neta]);

        // Tarefa rodando na raiz e sub-tarefa rodando na filha (sub-orquestrador) sob dev-antigo
        c.execute(
            "INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid, executor_device_id) \
             VALUES (20, ?1, ?2, 't-rodando-raiz', 'p', 'claude', 'm', '/x', 'rodando', '', 'uuid-tar-20', 'dev-antigo')",
            params![raiz, filha],
        )
        .unwrap();
        c.execute(
            "INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid, executor_device_id) \
             VALUES (21, ?1, ?2, 't-rodando-filha', 'p', 'claude', 'm', '/x', 'rodando', '', 'uuid-tar-21', 'dev-antigo')",
            params![filha, neta],
        )
        .unwrap();

        let ops_antes = sync_log::ler_ops_desde(&c, 0, 200).unwrap().len();
        let afetados = assumir_arvore_bastao(&c, neta, "dev-offline-novo", 3, "linux", true).unwrap();
        assert_eq!(afetados, vec![raiz, filha, neta]);

        for cid in [raiz, filha, neta] {
            let l = ler(&c, cid).unwrap();
            assert_eq!(l.mandatario_device_id, "dev-offline-novo");
            assert_eq!(l.mandatario_geracao, 3);
        }

        // No modo offline, tarefas ainda em 'rodando' do executor antigo viram 'interrompida' sob o novo executor
        for tid in [20, 21] {
            let (est, exec): (String, String) = c
                .query_row(
                    "SELECT estado, executor_device_id FROM conversa_tarefas WHERE id = ?1",
                    [tid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(est, "interrompida", "tarefa {tid} não pode ficar presa em rodando no modo offline");
            assert_eq!(exec, "dev-offline-novo");
        }

        let novas_ops = &sync_log::ler_ops_desde(&c, 0, 200).unwrap()[ops_antes..];
        let tar_ops = novas_ops.iter().filter(|o| o.tabela == "conversa_tarefas").count();
        assert_eq!(tar_ops, 2, "tarefas interrompidas no modo offline devem emitir sync_ops");
    }

    #[test]
    fn criar_grava_cwd_origem_normalizado_para_subpasta_interna_do_workspace() {
        let dir = std::env::temp_dir().join(format!("atelier-m5-cwd-{}", Uuid::new_v4()));
        let sub = dir.join("itens").join("projeto-x");
        std::fs::create_dir_all(&sub).unwrap();
        let dev = DeviceLocal::para_teste("dev-m5", "linux");
        let conn = db::abrir_com_device(&crate::workspace::banco_da(&dir.to_string_lossy()), &dev).unwrap();

        // 1. Subpasta interna -> grava estado["cwd_origem"] = "@bancada/itens/projeto-x"
        let id_sub = criar(&conn, None, "claude", Some(&sub.to_string_lossy()), "Sub", &json!({})).unwrap();
        let l_sub = ler(&conn, id_sub).unwrap();
        assert_eq!(l_sub.estado["cwd_origem"], json!("@bancada/itens/projeto-x"));

        // 2. Raiz exata da bancada -> omite cwd_origem
        let id_raiz = criar(&conn, None, "claude", Some(&dir.to_string_lossy()), "Raiz", &json!({})).unwrap();
        let l_raiz = ler(&conn, id_raiz).unwrap();
        assert!(l_raiz.estado.get("cwd_origem").is_none());

        // 3. Pasta externa -> grava o caminho externo bruto
        let id_ext = criar(&conn, None, "claude", Some("/opt/externo/repo"), "Ext", &json!({})).unwrap();
        let l_ext = ler(&conn, id_ext).unwrap();
        assert_eq!(l_ext.estado["cwd_origem"], json!("/opt/externo/repo"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contar_ler_e_paginar_eventos_janela_por_seq_e_bytes() {
        let c = banco_mem();
        let cid = criar(&c, None, "claude", None, "Paginada", &json!({})).unwrap();

        // Conversa vazia
        assert_eq!(contar_eventos(&c, cid).unwrap(), 0);
        assert_eq!(ler_evento(&c, cid, 0).unwrap(), None);
        let vazia = eventos_janela(&c, cid, None, 10, 100_000).unwrap();
        assert!(vazia.eventos.is_empty());
        assert_eq!(vazia.primeiro_seq, 0);
        assert!(!vazia.tem_mais);
        assert_eq!(vazia.total, 0);

        // Grava 10 eventos (seq 0..9)
        for i in 0..10 {
            gravar_evento(
                &c,
                cid,
                i,
                &json!({ "tipo": "texto", "texto": format!("msg-{i}"), "hora": "h" }),
            )
            .unwrap();
        }
        assert_eq!(contar_eventos(&c, cid).unwrap(), 10);
        assert_eq!(ler_evento(&c, cid, 4).unwrap().unwrap()["texto"], json!("msg-4"));
        assert_eq!(ler_evento(&c, cid, 99).unwrap(), None);

        // 1ª página: últimos 4 (seq 6, 7, 8, 9)
        let p1 = eventos_janela(&c, cid, None, 4, 1_000_000).unwrap();
        assert_eq!(p1.total, 10);
        assert_eq!(p1.primeiro_seq, 6);
        assert!(p1.tem_mais);
        let t1: Vec<&str> = p1.eventos.iter().map(|e| e["texto"].as_str().unwrap()).collect();
        assert_eq!(t1, vec!["msg-6", "msg-7", "msg-8", "msg-9"]);

        // 2ª página: antes_de = 6, limite 4 (seq 2, 3, 4, 5)
        let p2 = eventos_janela(&c, cid, Some(p1.primeiro_seq), 4, 1_000_000).unwrap();
        assert_eq!(p2.primeiro_seq, 2);
        assert!(p2.tem_mais);
        let t2: Vec<&str> = p2.eventos.iter().map(|e| e["texto"].as_str().unwrap()).collect();
        assert_eq!(t2, vec!["msg-2", "msg-3", "msg-4", "msg-5"]);

        // 3ª página: antes_de = 2, limite 4 (seq 0, 1) -> fim
        let p3 = eventos_janela(&c, cid, Some(p2.primeiro_seq), 4, 1_000_000).unwrap();
        assert_eq!(p3.primeiro_seq, 0);
        assert!(!p3.tem_mais);
        let t3: Vec<&str> = p3.eventos.iter().map(|e| e["texto"].as_str().unwrap()).collect();
        assert_eq!(t3, vec!["msg-0", "msg-1"]);

        // Corte por max_bytes garantindo ao menos 1 evento mesmo se ele exceder max_bytes
        gravar_evento(
            &c,
            cid,
            10,
            &json!({ "tipo": "texto", "texto": "x".repeat(500), "hora": "h" }),
        )
        .unwrap();
        let p_bytes = eventos_janela(&c, cid, None, 10, 100).unwrap();
        assert_eq!(p_bytes.eventos.len(), 1);
        assert_eq!(p_bytes.primeiro_seq, 10);
        assert!(p_bytes.tem_mais);
        assert_eq!(p_bytes.total, 11);
    }
}
