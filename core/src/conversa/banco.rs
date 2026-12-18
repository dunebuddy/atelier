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

/// Remove a chave transitória `"importar"` de `conversas.estado` para comparar apenas o estado sincronizável.
fn estado_sincronizavel(v: &Value) -> Value {
    let Some(obj) = v.as_object() else {
        return v.clone();
    };
    let mut limpo = obj.clone();
    limpo.remove("importar");
    Value::Object(limpo)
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
}

impl Linha {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id, "item_id": self.item_id, "titulo": self.titulo, "agente": self.agente, "cwd": self.cwd,
            "yolo": self.yolo, "criada_em": self.criada_em, "atualizada_em": self.atualizada_em, "arquivada": self.arquivada,
            "importada": self.estado.get("importada"),
        })
    }
}

const COLUNAS: &str = "id, item_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, estado, criada_em, atualizada_em, arquivada, pai_id";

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
    let (device, bancada_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let autor_json = serde_json::to_string(&autor)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
    let uuid = Uuid::new_v4().to_string();
    let agora = db::agora();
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
            estado.to_string(),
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
        bancada_dir.as_deref(),
    )?;
    sp.commit()?;
    super::avisar_sync_opt(bancada_dir.as_deref());
    Ok(id)
}

pub fn ler(conn: &Connection, id: i64) -> Res<Linha> {
    conn.query_row(&format!("SELECT {COLUNAS} FROM conversas WHERE id = ?"), [id], da_linha)
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("conversa {id}")))
}

pub fn gravar(conn: &Connection, l: &Linha) -> Res<()> {
    let (device, bancada_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let sp = SavepointGuard::iniciar(conn)?;
    garantir_uuid_item(conn, l.item_id)?;
    let anterior: Option<(
        Option<i64>,
        String,
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
        String,
        String,
        i64,
        String,
    )> = conn
        .query_row(
            "SELECT item_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, \
                    estado, atualizada_em, arquivada, hlc \
             FROM conversas WHERE id = ?1",
            [l.id],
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
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                ))
            },
        )
        .optional()?;
    conn.execute(
        "UPDATE conversas SET item_id = ?, titulo = ?, titulo_manual = ?, agente = ?, sessao = ?, sessao_agente = ?, cwd = ?, yolo = ?, \
         estado = ?, atualizada_em = ?, arquivada = ? WHERE id = ?",
        params![
            l.item_id, l.titulo, l.titulo_manual as i64, l.agente, l.sessao, l.sessao_agente, l.cwd, l.yolo as i64,
            l.estado.to_string(), l.atualizada_em, l.arquivada as i64, l.id
        ],
    )?;

    // M5: não emite sync_ops quando mudaram apenas campos estritamente locais (sessao, sessao_agente, cwd, yolo)
    // ou quando nenhum campo sincronizável mudou.
    let (deve_emitir_sync, hlc_anterior) = match anterior {
        Some((
            item_ant,
            tit_ant,
            tit_man_ant,
            ag_ant,
            ses_ant,
            ses_ag_ant,
            cwd_ant,
            yolo_ant,
            est_ant_str,
            atu_ant,
            arq_ant,
            hlc_ant,
        )) => {
            let est_ant: Value = serde_json::from_str(&est_ant_str).unwrap_or_else(|_| json!({}));
            let mudou_conteudo = item_ant != l.item_id
                || tit_ant != l.titulo
                || (tit_man_ant != 0) != l.titulo_manual
                || ag_ant != l.agente
                || estado_sincronizavel(&est_ant) != estado_sincronizavel(&l.estado)
                || (arq_ant != 0) != l.arquivada;
            let mudou_local = ses_ant != l.sessao
                || ses_ag_ant != l.sessao_agente
                || cwd_ant != l.cwd
                || (yolo_ant != 0) != l.yolo;
            let mudou_atu = atu_ant != l.atualizada_em;
            let emitir = mudou_conteudo || (!mudou_local && mudou_atu);
            (emitir, Some(hlc_ant))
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
            bancada_dir.as_deref(),
        )?;
    }
    sp.commit()?;
    if deve_emitir_sync {
        super::avisar_sync_opt(bancada_dir.as_deref());
    }
    Ok(())
}

/// Apaga a conversa e os trabalhos que ela passou, emitindo tombstones em `sync_ops` na mesma transação.
/// Devolve os IDs apagados (filhas e a própria).
pub fn apagar(conn: &Connection, id: i64) -> Res<Vec<i64>> {
    let (device, bancada_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let sp = SavepointGuard::iniciar(conn)?;
    let apagados = apagar_interno(conn, id, &device, &autor)?;
    sp.commit()?;
    if !apagados.is_empty() {
        super::avisar_sync_opt(bancada_dir.as_deref());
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
pub fn apagar_e_limpar(bancada: &str, conn: &Connection, id: i64) -> Res<()> {
    let mut chaves = vec![];
    coletar_chaves_pasta_arvore(conn, id, &mut chaves);
    let _ids = apagar(conn, id)?;
    limpar_pastas_chaves(bancada, conn, &chaves);
    Ok(())
}

/// Limpa `<bancada>/conversas/<conversa_uuid>/` (e fallback legado `<id>/`) para cada conversa em `ids`,
/// preservando arquivos ainda referenciados em documentos (`itens`, `notas`, arquivos `.md` em `<bancada>/itens/`)
/// ou em outras conversas (`conversas`, `conversa_eventos`, `conversa_tarefas`).
pub fn limpar_pastas(bancada: &str, conn: &Connection, ids: &[i64]) {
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
    limpar_pastas_chaves(bancada, conn, &chaves);
}

fn limpar_pastas_chaves(bancada: &str, conn: &Connection, chaves: &[String]) {
    let mut alvos: Vec<(String, PathBuf, Vec<(PathBuf, String)>)> = vec![];
    let mut vistas = std::collections::HashSet::new();
    for chave in chaves {
        if !vistas.insert(chave.clone()) {
            continue;
        }
        let Some(pasta) = pasta_da_conversa_segura(bancada, chave) else { continue };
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

    let referencias = coletar_referencias(bancada, conn);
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
fn pasta_da_conversa_segura(bancada: &str, chave: &str) -> Option<PathBuf> {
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
    let base = Path::new(bancada).join("conversas");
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
fn coletar_referencias(bancada: &str, conn: &Connection) -> Vec<String> {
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

    let pasta_itens = Path::new(bancada).join("itens");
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
    let (device, bancada_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let sp = SavepointGuard::iniciar(conn)?;
    let geracao: i64 = conn
        .query_row("SELECT mandatario_geracao FROM conversas WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .unwrap_or(0);
    conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ? AND seq >= ?", params![id, desde as i64])?;
    sync_log::registrar_cortar(conn, id, desde as i64, geracao, &device, &autor)?;
    sp.commit()?;
    super::avisar_sync_opt(bancada_dir.as_deref());
    Ok(())
}

/// Persiste um evento de conversa sem usar `INSERT OR REPLACE` (preservando `evento_uuid` existente).
///
/// - `emitir_sync == false`: persiste apenas no SQLite local (streaming parcial de 400ms), sem gerar `sync_ops`,
///   mantendo `evento_uuid` preenchido no SQLite.
/// - `emitir_sync == true`: incrementa `revisao` se for atualização e registra `upsert` em `sync_ops` na mesma transação.
pub fn gravar_evento_com_sync(conn: &Connection, id: i64, seq: usize, ev: &Value, emitir_sync: bool) -> Res<()> {
    let ctx = if emitir_sync {
        let (device, bancada_dir) = db::contexto_sync(conn)?;
        let autor = Autor::humano_local(&device);
        Some((device, autor, bancada_dir))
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
    let bancada_notificar = ctx.as_ref().and_then(|(_, _, dir)| dir.clone());
    if let Some((device, autor, bancada_dir)) = ctx {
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
            bancada_dir.as_deref(),
        )?;
    }
    sp.commit()?;
    if emitir_sync {
        super::avisar_sync_opt(bancada_notificar.as_deref());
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
    let (device, bancada_dir) = db::contexto_sync(conn)?;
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
            bancada_dir.as_deref(),
        )?;
    }
    sp.commit()?;
    super::avisar_sync_opt(bancada_dir.as_deref());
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
    let arq = if arquivadas { " AND c.pai_id IS NULL" } else { " AND c.pai_id IS NULL AND c.arquivada = 0" };
    // o que estava pela metade vira "venceu" quando a conversa carrega, e conta
    let login = super::pendencias::LOGIN_ESPERA.iter().chain(&["conferindo"]).map(|e| format!("'{e}'")).collect::<Vec<_>>().join(",");
    let mut st = conn.prepare(&format!(
        "SELECT {}, i.codigo, i.titulo, (SELECT COUNT(*) FROM conversa_eventos e WHERE e.conversa_id = c.id AND e.tipo = 'usuario'), \
         (SELECT COUNT(*) FROM conversa_eventos e WHERE e.conversa_id = c.id AND e.tipo IN ('pergunta', 'mcp_login') \
         AND json_extract(e.dados, '$.ignorada') IS NOT 1 AND CASE e.tipo \
         WHEN 'pergunta' THEN json_extract(e.dados, '$.resposta') IS NULL \
         ELSE json_extract(e.dados, '$.estado') IN ({login}) AND NOT EXISTS (SELECT 1 FROM conversa_eventos d \
           WHERE d.conversa_id = c.id AND d.seq > e.seq AND d.tipo = 'mcp_login' \
           AND json_extract(d.dados, '$.servidor') = json_extract(e.dados, '$.servidor')) END) \
         FROM conversas c LEFT JOIN itens i ON i.id = c.item_id {filtro}{arq} ORDER BY c.atualizada_em DESC LIMIT 300",
        COLUNAS.split(", ").map(|c| format!("c.{c}")).collect::<Vec<_>>().join(", ")
    ))?;
    let v = st
        .query_map([], |r| {
            let l = da_linha(r)?;
            let mut j = l.json();
            j["documento"] = json!({ "id": l.item_id, "codigo": r.get::<_, Option<String>>(14)?, "titulo": r.get::<_, Option<String>>(15)? });
            j["mensagens"] = json!(r.get::<_, i64>(16)?);
            // fora da memória só as perguntas esperam; a conversa viva conta o resto (mod.rs, `listar`)
            j["pendencias"] = json!(r.get::<_, i64>(17)?);
            Ok(j)
        })?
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
}
