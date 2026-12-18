//! As conversas no banco da bancada: a linha de cada conversa e os eventos normalizados dela.

use crate::db::{self, Erro, Res};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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

/// Apaga a conversa e os trabalhos que ela passou. Devolve os IDs apagados (filhas e a própria).
pub fn apagar(conn: &Connection, id: i64) -> Res<Vec<i64>> {
    let mut apagados = vec![];
    let filhas: Vec<i64> = conn.prepare("SELECT id FROM conversas WHERE pai_id = ?")?.query_map([id], |r| r.get(0))?.filter_map(|x| x.ok()).collect();
    for f in filhas {
        apagados.extend(apagar(conn, f)?);
    }
    conn.execute("DELETE FROM conversa_tarefas WHERE pai_id = ?1 OR conversa_id = ?1", [id])?;
    conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ?", [id])?;
    conn.execute("DELETE FROM conversas WHERE id = ?", [id])?;
    apagados.push(id);
    Ok(apagados)
}

/// Apaga a conversa (e suas tarefas filhas) do banco e limpa as pastas `<bancada>/conversas/<id>/`
/// no disco, preservando arquivos que ainda sejam referenciados em documentos ou outras conversas.
pub fn apagar_e_limpar(bancada: &str, conn: &Connection, id: i64) -> Res<()> {
    let ids = apagar(conn, id)?;
    limpar_pastas(bancada, conn, &ids);
    Ok(())
}

/// Limpa `<bancada>/conversas/<id>/` para cada conversa em `ids`, preservando arquivos ainda
/// referenciados em documentos (`itens`, `notas`, arquivos `.md` em `<bancada>/itens/`) ou em
/// outras conversas (`conversas`, `conversa_eventos`, `conversa_tarefas`).
pub fn limpar_pastas(bancada: &str, conn: &Connection, ids: &[i64]) {
    let mut alvos: Vec<(i64, PathBuf, Vec<(PathBuf, String)>)> = vec![];
    for &id in ids {
        let Some(pasta) = pasta_da_conversa_segura(bancada, id) else { continue };
        let arquivos = coletar_arquivos(&pasta);
        if arquivos.is_empty() {
            let _ = std::fs::remove_dir_all(&pasta);
        } else {
            alvos.push((id, pasta, arquivos));
        }
    }
    if alvos.is_empty() {
        return;
    }

    let referencias = coletar_referencias(bancada, conn);
    for (id, pasta, arquivos) in alvos {
        let mut manter = vec![];
        let mut apagar_arqs = vec![];
        for (caminho, rel) in arquivos {
            let marcador = format!("conversas/{id}/{rel}").to_lowercase();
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

/// Garante que `<bancada>/conversas/<id>` existe, é um diretório real (não symlink) e está
/// estritamente dentro de `<bancada>/conversas/`.
fn pasta_da_conversa_segura(bancada: &str, id: i64) -> Option<PathBuf> {
    if id <= 0 {
        return None;
    }
    let base = Path::new(bancada).join("conversas");
    let pasta = base.join(id.to_string());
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
