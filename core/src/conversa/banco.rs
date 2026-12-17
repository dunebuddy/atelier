//! As conversas no banco da bancada: a linha de cada conversa e os eventos normalizados dela.

use crate::db::{self, Erro, Res};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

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
        estado: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or(json!({})),
        criada_em: r.get(10)?,
        atualizada_em: r.get(11)?,
        arquivada: r.get::<_, i64>(12)? != 0,
        pai_id: r.get(13)?,
    })
}

pub fn criar(conn: &Connection, item_id: Option<i64>, agente: &str, cwd: Option<&str>, titulo: &str, estado: &Value) -> Res<i64> {
    let agora = db::agora();
    conn.execute(
        "INSERT INTO conversas (item_id, titulo, agente, cwd, estado, criada_em, atualizada_em) VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![item_id, titulo, agente, cwd, estado.to_string(), agora, agora],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn ler(conn: &Connection, id: i64) -> Res<Linha> {
    conn.query_row(&format!("SELECT {COLUNAS} FROM conversas WHERE id = ?"), [id], da_linha)
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("conversa {id}")))
}

pub fn gravar(conn: &Connection, l: &Linha) -> Res<()> {
    conn.execute(
        "UPDATE conversas SET item_id = ?, titulo = ?, titulo_manual = ?, agente = ?, sessao = ?, sessao_agente = ?, cwd = ?, yolo = ?, \
         estado = ?, atualizada_em = ?, arquivada = ? WHERE id = ?",
        params![
            l.item_id, l.titulo, l.titulo_manual as i64, l.agente, l.sessao, l.sessao_agente, l.cwd, l.yolo as i64,
            l.estado.to_string(), l.atualizada_em, l.arquivada as i64, l.id
        ],
    )?;
    Ok(())
}

/// Apaga a conversa e os trabalhos que ela passou.
pub fn apagar(conn: &Connection, id: i64) -> Res<()> {
    let filhas: Vec<i64> = conn.prepare("SELECT id FROM conversas WHERE pai_id = ?")?.query_map([id], |r| r.get(0))?.filter_map(|x| x.ok()).collect();
    for f in filhas {
        apagar(conn, f)?;
    }
    conn.execute("DELETE FROM conversa_tarefas WHERE pai_id = ?1 OR conversa_id = ?1", [id])?;
    conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ?", [id])?;
    conn.execute("DELETE FROM conversas WHERE id = ?", [id])?;
    Ok(())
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

/// Tira da conversa os eventos de `desde` em diante (voltar a um ponto, editar uma mensagem).
pub fn cortar(conn: &Connection, id: i64, desde: usize) -> Res<()> {
    conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ? AND seq >= ?", params![id, desde as i64])?;
    Ok(())
}

pub fn gravar_evento(conn: &Connection, id: i64, seq: usize, ev: &Value) -> Res<()> {
    conn.execute(
        "INSERT OR REPLACE INTO conversa_eventos (conversa_id, seq, tipo, dados, hora) VALUES (?, ?, ?, ?, ?)",
        params![id, seq as i64, ev["tipo"].as_str().unwrap_or(""), ev.to_string(), ev["hora"].as_str().unwrap_or("")],
    )?;
    Ok(())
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
