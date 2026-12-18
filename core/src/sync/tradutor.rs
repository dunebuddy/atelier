//! Tradutor completo `id_local ↔ uuid` e normalização segura de caminhos `@bancada/...`
//! para a borda de serialização e aplicação do Row-State Log (§5.4).

use crate::db::{Erro, Res};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};
use std::fmt;
use std::path::{Path, PathBuf};

/// Campos estritamente locais de `conversas` que nunca devem entrar no payload de rede (§6.1).
pub const CAMPOS_LOCAIS_CONVERSA: &[&str] = &["sessao", "sessao_agente", "cwd", "yolo"];

/// Colunas fixas da tabela/ordenação em `visoes.config` que não são IDs de propriedade.
const COLUNAS_FIXAS_VISAO: &[&str] = &["titulo", "tipo", "atualizado", "criado_em", "codigo"];

/// Valores fixos de `propriedades.config.ordenar` que não são IDs de propriedade.
const ORDENAR_FIXO_PROP: &[&str] = &["titulo", "criado_em"];

/// Erro de tradução na borda `id ↔ uuid` ou na validação de caminhos `@bancada/...`.
#[derive(Debug)]
pub enum ErroTraducao {
    /// Uma entidade referenciada por UUID ainda não existe localmente (alimenta `sync_inbox`).
    DependenciaAusente { tabela: &'static str, uuid: String },
    /// Erro vindo do banco de dados SQLite.
    Banco(Erro),
    /// Formato ou caminho inválido (incluindo tentativas de *path traversal*).
    Invalido(String),
}

impl fmt::Display for ErroTraducao {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErroTraducao::DependenciaAusente { tabela, uuid } => {
                write!(f, "dependência ausente: {tabela} ({uuid})")
            }
            ErroTraducao::Banco(e) => write!(f, "{e}"),
            ErroTraducao::Invalido(s) => write!(f, "tradução inválida: {s}"),
        }
    }
}

impl std::error::Error for ErroTraducao {}

impl From<Erro> for ErroTraducao {
    fn from(e: Erro) -> Self {
        ErroTraducao::Banco(e)
    }
}

impl From<rusqlite::Error> for ErroTraducao {
    fn from(e: rusqlite::Error) -> Self {
        ErroTraducao::Banco(Erro::Banco(e))
    }
}

impl From<ErroTraducao> for Erro {
    fn from(e: ErroTraducao) -> Self {
        match e {
            ErroTraducao::DependenciaAusente { tabela, uuid } => {
                Erro::NaoEncontrado(format!("{tabela} ({uuid})"))
            }
            ErroTraducao::Banco(err) => err,
            ErroTraducao::Invalido(msg) => Erro::Invalido(msg),
        }
    }
}

pub type ResTrad<T> = Result<T, ErroTraducao>;

// ---------- lookup id ↔ uuid ----------

fn validar_tabela_id_uuid(tabela: &str) -> Res<&'static str> {
    match tabela {
        "tipos" => Ok("tipos"),
        "propriedades" => Ok("propriedades"),
        "modelos" => Ok("modelos"),
        "itens" => Ok("itens"),
        "notas" => Ok("notas"),
        "visoes" => Ok("visoes"),
        "versoes" => Ok("versoes"),
        "consultas" => Ok("consultas"),
        "conversas" => Ok("conversas"),
        "conversa_tarefas" => Ok("conversa_tarefas"),
        _ => Err(Erro::Invalido(format!("tabela sem mapeamento id/uuid: {tabela}"))),
    }
}

/// Busca o `uuid` de uma entidade pelo seu `id` inteiro local.
pub fn uuid_de_id(conn: &Connection, tabela: &'static str, id: i64) -> Res<Option<String>> {
    let tab = validar_tabela_id_uuid(tabela)?;
    let sql = format!("SELECT uuid FROM {tab} WHERE id = ?1");
    let val: Option<Option<String>> = conn.query_row(&sql, [id], |r| r.get(0)).optional()?;
    Ok(val.flatten().filter(|s| !s.trim().is_empty()))
}

/// Busca o `id` inteiro local de uma entidade pelo seu `uuid`.
pub fn id_de_uuid(conn: &Connection, tabela: &'static str, uuid: &str) -> Res<Option<i64>> {
    let tab = validar_tabela_id_uuid(tabela)?;
    if uuid.trim().is_empty() {
        return Ok(None);
    }
    let sql = format!("SELECT id FROM {tab} WHERE uuid = ?1");
    let val: Option<i64> = conn.query_row(&sql, [uuid], |r| r.get(0)).optional()?;
    Ok(val)
}

/// Exige o `uuid` correspondente a `id` local em `tabela`.
pub fn exigir_uuid_de_id(conn: &Connection, tabela: &'static str, id: i64) -> ResTrad<String> {
    uuid_de_id(conn, tabela, id)?
        .ok_or_else(|| ErroTraducao::Banco(Erro::NaoEncontrado(format!("{tabela} id={id}"))))
}

/// Exige o `id` local correspondente a `uuid` em `tabela`, retornando `DependenciaAusente` se faltar.
pub fn exigir_id_de_uuid(conn: &Connection, tabela: &'static str, uuid: &str) -> ResTrad<i64> {
    let tab = validar_tabela_id_uuid(tabela)?;
    id_de_uuid(conn, tab, uuid)?.ok_or_else(|| ErroTraducao::DependenciaAusente {
        tabela: tab,
        uuid: uuid.to_string(),
    })
}

/// Busca o `evento_uuid` de um registro de `conversa_eventos` por `(conversa_id, seq)`.
pub fn evento_uuid_de_chave(conn: &Connection, conversa_id: i64, seq: i64) -> Res<Option<String>> {
    let val: Option<Option<String>> = conn
        .query_row(
            "SELECT evento_uuid FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
            rusqlite::params![conversa_id, seq],
            |r| r.get(0),
        )
        .optional()?;
    Ok(val.flatten().filter(|s| !s.trim().is_empty()))
}

/// Busca `(conversa_id, seq)` de um registro de `conversa_eventos` pelo `evento_uuid`.
pub fn chave_de_evento_uuid(conn: &Connection, evento_uuid: &str) -> Res<Option<(i64, i64)>> {
    if evento_uuid.trim().is_empty() {
        return Ok(None);
    }
    let val: Option<(i64, i64)> = conn
        .query_row(
            "SELECT conversa_id, seq FROM conversa_eventos WHERE evento_uuid = ?1",
            [evento_uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(val)
}

/// Exige `(conversa_id, seq)` a partir de `evento_uuid`, retornando `DependenciaAusente` se faltar.
pub fn exigir_chave_de_evento_uuid(conn: &Connection, evento_uuid: &str) -> ResTrad<(i64, i64)> {
    chave_de_evento_uuid(conn, evento_uuid)?.ok_or_else(|| ErroTraducao::DependenciaAusente {
        tabela: "conversa_eventos",
        uuid: evento_uuid.to_string(),
    })
}

// ---------- normalização segura de caminhos (@bancada/...) ----------

fn limpar_prefixo_windows_e_barras(s: &str) -> String {
    let sem_pref = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}")
    } else if let Some(ext) = s.strip_prefix(r"\\?\") {
        ext.to_string()
    } else {
        s.to_string()
    };
    let com_barra = sem_pref.replace('\\', "/");
    // Compacta barras repetidas preservando "//" inicial de UNC se existir.
    let eh_unc = com_barra.starts_with("//");
    let mut out = String::with_capacity(com_barra.len());
    if eh_unc {
        out.push_str("//");
    }
    let mut ant_barra = eh_unc;
    let inicio = if eh_unc { 2 } else { 0 };
    for ch in com_barra[inicio..].chars() {
        if ch == '/' {
            if !ant_barra {
                out.push('/');
                ant_barra = true;
            }
        } else {
            ant_barra = false;
            out.push(ch);
        }
    }
    if out.len() > 1 && !out.ends_with(":/") {
        while out.ends_with('/') && out.len() > 1 {
            out.pop();
        }
    }
    out
}

fn comparar_prefixo_caminho<'a>(caminho_norm: &'a str, dir_norm: &str) -> Option<&'a str> {
    if caminho_norm.len() < dir_norm.len() {
        return None;
    }
    let prefixo = &caminho_norm[..dir_norm.len()];
    let mesmo = if tem_letra_drive(dir_norm) {
        // No Windows, a letra do drive pode variar entre 'c:' e 'C:'.
        prefixo.eq_ignore_ascii_case(dir_norm)
    } else {
        prefixo == dir_norm
    };
    if !mesmo {
        return None;
    }
    let resto = &caminho_norm[dir_norm.len()..];
    if resto.is_empty() {
        Some("")
    } else if let Some(sem_barra) = resto.strip_prefix('/') {
        Some(sem_barra)
    } else {
        None
    }
}

fn tem_letra_drive(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn validar_segmentos_relativos(resto: &str) -> ResTrad<Vec<String>> {
    if resto.contains('\0') {
        return Err(ErroTraducao::Invalido("caminho contém byte nulo".into()));
    }
    if resto.starts_with('/') || resto.starts_with('\\') {
        return Err(ErroTraducao::Invalido(format!(
            "caminho absoluto escondido após @bancada/: {resto}"
        )));
    }
    let mut segmentos = Vec::new();
    for seg in resto.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(ErroTraducao::Invalido(format!(
                "path traversal proibido em caminho @bancada: {resto}"
            )));
        }
        if seg.contains(':') {
            return Err(ErroTraducao::Invalido(format!(
                "caractere ':' proibido em caminho @bancada (drive/ADS): {resto}"
            )));
        }
        segmentos.push(seg.to_string());
    }
    Ok(segmentos)
}

/// Converte caminhos internos à bancada (Unix `/` ou Windows `\`, com ou sem `\\?\`)
/// em `@bancada/<relativo_com_barra>`. Preserva `@bancada/...`.
/// Caminhos externos à bancada permanecem inalterados (fora do prefixo `@bancada/`).
pub fn caminho_para_relativo(caminho: &str, bancada_dir: Option<&Path>) -> String {
    let bruto = caminho.trim();
    if bruto.is_empty() {
        return String::new();
    }

    if bruto == "@bancada" {
        return "@bancada".to_string();
    }
    if let Some(resto) = bruto.strip_prefix("@bancada/").or_else(|| bruto.strip_prefix("@bancada\\")) {
        let norm = resto.replace('\\', "/");
        let limpo = norm.trim_start_matches('/');
        if limpo.is_empty() {
            return "@bancada".to_string();
        }
        return format!("@bancada/{limpo}");
    }

    let caminho_norm = limpar_prefixo_windows_e_barras(bruto);

    if let Some(dir) = bancada_dir {
        let dir_str = dir.to_string_lossy();
        let dir_norm = limpar_prefixo_windows_e_barras(&dir_str);
        if !dir_norm.is_empty() {
            if let Some(rel) = comparar_prefixo_caminho(&caminho_norm, &dir_norm) {
                if rel.is_empty() {
                    return "@bancada".to_string();
                }
                if let Ok(segs) = validar_segmentos_relativos(rel) {
                    if segs.is_empty() {
                        return "@bancada".to_string();
                    }
                    return format!("@bancada/{}", segs.join("/"));
                }
            }
        }
    }

    // Caminhos relativos internos já sem raiz de bancada (ex.: "conversas/<uuid>/anexos/...").
    if !caminho_norm.starts_with('/') && !tem_letra_drive(&caminho_norm) {
        if caminho_norm.starts_with("conversas/") {
            if let Ok(segs) = validar_segmentos_relativos(&caminho_norm) {
                if !segs.is_empty() {
                    return format!("@bancada/{}", segs.join("/"));
                }
            }
        }
    }

    caminho.to_string()
}

/// Resolve um caminho `@bancada/...` sobre `bancada_dir`, rejeitando *path traversal*,
/// letras de drive, caminhos absolutos escondidos e Alternate Data Streams (`:`).
/// Se `bancada_dir` for `None`, valida e mantém o formato normalizado `@bancada/...`.
/// Caminhos que não começam com `@bancada` são devolvidos sem modificação.
pub fn relativo_para_local(caminho: &str, bancada_dir: Option<&Path>) -> ResTrad<String> {
    let bruto = caminho.trim();
    if bruto == "@bancada" {
        return Ok(match bancada_dir {
            Some(dir) => dir.to_string_lossy().into_owned(),
            None => "@bancada".to_string(),
        });
    }

    let Some(resto) = bruto
        .strip_prefix("@bancada/")
        .or_else(|| bruto.strip_prefix("@bancada\\"))
    else {
        return Ok(caminho.to_string());
    };

    let segmentos = validar_segmentos_relativos(resto)?;
    match bancada_dir {
        Some(dir) => {
            let mut pb = PathBuf::from(dir);
            for seg in segmentos {
                pb.push(seg);
            }
            Ok(pb.to_string_lossy().into_owned())
        }
        None => {
            if segmentos.is_empty() {
                Ok("@bancada".to_string())
            } else {
                Ok(format!("@bancada/{}", segmentos.join("/")))
            }
        }
    }
}

// ---------- itens.props, itens.props_hlc, modelos.props ----------

fn mapa_chaves_prop_para_uuid(conn: &Connection, val: &Value) -> ResTrad<Value> {
    let Some(obj) = val.as_object() else {
        return Ok(val.clone());
    };
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let nova_chave = if let Ok(id) = k.parse::<i64>() {
            exigir_uuid_de_id(conn, "propriedades", id)?
        } else {
            k.clone()
        };
        out.insert(nova_chave, v.clone());
    }
    Ok(Value::Object(out))
}

fn mapa_chaves_prop_para_local(conn: &Connection, val: &Value) -> ResTrad<Value> {
    let Some(obj) = val.as_object() else {
        return Ok(val.clone());
    };
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let id = exigir_id_de_uuid(conn, "propriedades", k)?;
        out.insert(id.to_string(), v.clone());
    }
    Ok(Value::Object(out))
}

/// Traduz chaves `"<prop_id>"` → `"<prop_uuid>"` em `itens.props` e `modelos.props`.
pub fn props_para_uuid(conn: &Connection, props: &Value) -> ResTrad<Value> {
    mapa_chaves_prop_para_uuid(conn, props)
}

/// Traduz chaves `"<prop_uuid>"` → `"<prop_id>"` em `itens.props` e `modelos.props`.
pub fn props_para_local(conn: &Connection, props: &Value) -> ResTrad<Value> {
    mapa_chaves_prop_para_local(conn, props)
}

/// Traduz chaves `"<prop_id>"` → `"<prop_uuid>"` em `itens.props_hlc`.
pub fn props_hlc_para_uuid(conn: &Connection, props_hlc: &Value) -> ResTrad<Value> {
    mapa_chaves_prop_para_uuid(conn, props_hlc)
}

/// Traduz chaves `"<prop_uuid>"` → `"<prop_id>"` em `itens.props_hlc`.
pub fn props_hlc_para_local(conn: &Connection, props_hlc: &Value) -> ResTrad<Value> {
    mapa_chaves_prop_para_local(conn, props_hlc)
}

// ---------- propriedades.config ----------

/// Traduz `propriedades.config` (`tipos`, `relacao`, `ordenar` numérico) de IDs locais para UUIDs.
pub fn prop_config_para_uuid(conn: &Connection, config: &Value) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_uuid = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(id) = v.as_i64() {
                tipos_uuid.push(Value::String(exigir_uuid_de_id(conn, "tipos", id)?));
            } else {
                tipos_uuid.push(v.clone());
            }
        }
        out.insert("tipos".into(), Value::Array(tipos_uuid));
    }

    if let Some(rel) = obj.get("relacao") {
        if let Some(id) = rel.as_i64() {
            out.insert("relacao".into(), Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
        }
    }

    if let Some(ord) = obj.get("ordenar") {
        if let Some(id) = ord.as_i64() {
            out.insert("ordenar".into(), Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
        }
    }

    Ok(Value::Object(out))
}

/// Traduz `propriedades.config` (`tipos`, `relacao`, `ordenar` de propriedade) de UUIDs para IDs locais.
pub fn prop_config_para_local(conn: &Connection, config: &Value) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_id = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                tipos_id.push(json!(exigir_id_de_uuid(conn, "tipos", u)?));
            } else {
                tipos_id.push(v.clone());
            }
        }
        out.insert("tipos".into(), Value::Array(tipos_id));
    }

    if let Some(rel) = obj.get("relacao") {
        if let Some(u) = rel.as_str() {
            out.insert("relacao".into(), json!(exigir_id_de_uuid(conn, "propriedades", u)?));
        }
    }

    if let Some(ord) = obj.get("ordenar") {
        if let Some(s) = ord.as_str() {
            if !ORDENAR_FIXO_PROP.contains(&s) {
                out.insert("ordenar".into(), json!(exigir_id_de_uuid(conn, "propriedades", s)?));
            }
        }
    }

    Ok(Value::Object(out))
}

// ---------- visoes.filtro e visoes.config ----------

/// Traduz `visoes.filtro` (`tipos`, `props`, `datas`, `livres`) de IDs locais para UUIDs.
pub fn visao_filtro_para_uuid(conn: &Connection, filtro: &Value) -> ResTrad<Value> {
    let Some(obj) = filtro.as_object() else {
        return Ok(filtro.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_uuid = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(id) = v.as_i64() {
                tipos_uuid.push(Value::String(exigir_uuid_de_id(conn, "tipos", id)?));
            } else {
                tipos_uuid.push(v.clone());
            }
        }
        out.insert("tipos".into(), Value::Array(tipos_uuid));
    }

    if let Some(props) = obj.get("props") {
        out.insert("props".into(), mapa_chaves_prop_para_uuid(conn, props)?);
    }

    if let Some(datas) = obj.get("datas") {
        out.insert("datas".into(), mapa_chaves_prop_para_uuid(conn, datas)?);
    }

    if let Some(arr) = obj.get("livres").and_then(Value::as_array) {
        let mut livres_uuid = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(id) = v.as_i64() {
                livres_uuid.push(Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
            } else {
                livres_uuid.push(v.clone());
            }
        }
        out.insert("livres".into(), Value::Array(livres_uuid));
    }

    Ok(Value::Object(out))
}

/// Traduz `visoes.filtro` (`tipos`, `props`, `datas`, `livres`) de UUIDs para IDs locais.
pub fn visao_filtro_para_local(conn: &Connection, filtro: &Value) -> ResTrad<Value> {
    let Some(obj) = filtro.as_object() else {
        return Ok(filtro.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_id = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                tipos_id.push(json!(exigir_id_de_uuid(conn, "tipos", u)?));
            } else {
                tipos_id.push(v.clone());
            }
        }
        out.insert("tipos".into(), Value::Array(tipos_id));
    }

    if let Some(props) = obj.get("props") {
        out.insert("props".into(), mapa_chaves_prop_para_local(conn, props)?);
    }

    if let Some(datas) = obj.get("datas") {
        out.insert("datas".into(), mapa_chaves_prop_para_local(conn, datas)?);
    }

    if let Some(arr) = obj.get("livres").and_then(Value::as_array) {
        let mut livres_id = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                livres_id.push(json!(exigir_id_de_uuid(conn, "propriedades", u)?));
            } else {
                livres_id.push(v.clone());
            }
        }
        out.insert("livres".into(), Value::Array(livres_id));
    }

    Ok(Value::Object(out))
}

/// Traduz `visoes.config` (`agrupar_por`, `colunas`, `larguras`, `ordenar.prop`, `arvore.prop`,
/// `secoes[].filtro`) de IDs locais para UUIDs.
pub fn visao_config_para_uuid(conn: &Connection, config: &Value) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(id) = obj.get("agrupar_por").and_then(Value::as_i64) {
        out.insert("agrupar_por".into(), Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
    }

    if let Some(arr) = obj.get("colunas").and_then(Value::as_array) {
        let mut cols = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(id) = v.as_i64() {
                cols.push(Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
            } else {
                cols.push(v.clone());
            }
        }
        out.insert("colunas".into(), Value::Array(cols));
    }

    if let Some(larguras) = obj.get("larguras").and_then(Value::as_object) {
        let mut novas = Map::with_capacity(larguras.len());
        for (k, v) in larguras {
            let nova_chave = if let Ok(id) = k.parse::<i64>() {
                exigir_uuid_de_id(conn, "propriedades", id)?
            } else {
                k.clone()
            };
            novas.insert(nova_chave, v.clone());
        }
        out.insert("larguras".into(), Value::Object(novas));
    }

    if let Some(ord) = obj.get("ordenar").and_then(Value::as_object) {
        let mut nova_ord = ord.clone();
        if let Some(p) = ord.get("prop") {
            if let Some(id) = p.as_i64() {
                nova_ord.insert("prop".into(), Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
            } else if let Some(s) = p.as_str() {
                if let Ok(id) = s.parse::<i64>() {
                    nova_ord.insert("prop".into(), Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
                }
            }
        }
        out.insert("ordenar".into(), Value::Object(nova_ord));
    }

    if let Some(arvore) = obj.get("arvore").and_then(Value::as_object) {
        let mut nova_arvore = arvore.clone();
        if let Some(id) = arvore.get("prop").and_then(Value::as_i64) {
            nova_arvore.insert("prop".into(), Value::String(exigir_uuid_de_id(conn, "propriedades", id)?));
        }
        out.insert("arvore".into(), Value::Object(nova_arvore));
    }

    if let Some(secoes) = obj.get("secoes").and_then(Value::as_array) {
        let mut novas_secoes = Vec::with_capacity(secoes.len());
        for s in secoes {
            if let Some(sec_obj) = s.as_object() {
                let mut nova_sec = sec_obj.clone();
                if let Some(filtro) = sec_obj.get("filtro") {
                    nova_sec.insert("filtro".into(), visao_filtro_para_uuid(conn, filtro)?);
                }
                novas_secoes.push(Value::Object(nova_sec));
            } else {
                novas_secoes.push(s.clone());
            }
        }
        out.insert("secoes".into(), Value::Array(novas_secoes));
    }

    Ok(Value::Object(out))
}

/// Traduz `visoes.config` (`agrupar_por`, `colunas`, `larguras`, `ordenar.prop`, `arvore.prop`,
/// `secoes[].filtro`) de UUIDs para IDs locais.
pub fn visao_config_para_local(conn: &Connection, config: &Value) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(u) = obj.get("agrupar_por").and_then(Value::as_str) {
        out.insert("agrupar_por".into(), json!(exigir_id_de_uuid(conn, "propriedades", u)?));
    }

    if let Some(arr) = obj.get("colunas").and_then(Value::as_array) {
        let mut cols = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                cols.push(json!(exigir_id_de_uuid(conn, "propriedades", u)?));
            } else {
                cols.push(v.clone());
            }
        }
        out.insert("colunas".into(), Value::Array(cols));
    }

    if let Some(larguras) = obj.get("larguras").and_then(Value::as_object) {
        let mut novas = Map::with_capacity(larguras.len());
        for (k, v) in larguras {
            let nova_chave = if COLUNAS_FIXAS_VISAO.contains(&k.as_str()) {
                k.clone()
            } else {
                exigir_id_de_uuid(conn, "propriedades", k)?.to_string()
            };
            novas.insert(nova_chave, v.clone());
        }
        out.insert("larguras".into(), Value::Object(novas));
    }

    if let Some(ord) = obj.get("ordenar").and_then(Value::as_object) {
        let mut nova_ord = ord.clone();
        if let Some(s) = ord.get("prop").and_then(Value::as_str) {
            if !COLUNAS_FIXAS_VISAO.contains(&s) {
                nova_ord.insert("prop".into(), json!(exigir_id_de_uuid(conn, "propriedades", s)?));
            }
        }
        out.insert("ordenar".into(), Value::Object(nova_ord));
    }

    if let Some(arvore) = obj.get("arvore").and_then(Value::as_object) {
        let mut nova_arvore = arvore.clone();
        if let Some(u) = arvore.get("prop").and_then(Value::as_str) {
            nova_arvore.insert("prop".into(), json!(exigir_id_de_uuid(conn, "propriedades", u)?));
        }
        out.insert("arvore".into(), Value::Object(nova_arvore));
    }

    if let Some(secoes) = obj.get("secoes").and_then(Value::as_array) {
        let mut novas_secoes = Vec::with_capacity(secoes.len());
        for s in secoes {
            if let Some(sec_obj) = s.as_object() {
                let mut nova_sec = sec_obj.clone();
                if let Some(filtro) = sec_obj.get("filtro") {
                    nova_sec.insert("filtro".into(), visao_filtro_para_local(conn, filtro)?);
                }
                novas_secoes.push(Value::Object(nova_sec));
            } else {
                novas_secoes.push(s.clone());
            }
        }
        out.insert("secoes".into(), Value::Array(novas_secoes));
    }

    Ok(Value::Object(out))
}

// ---------- versoes.alvo_id ----------

/// Traduz `versoes.alvo_id` para UUID de `itens` (quando `alvo == "item"`) ou `notas` (`"nota"`).
pub fn versao_alvo_para_uuid(conn: &Connection, alvo: &str, alvo_id: i64) -> ResTrad<String> {
    match alvo {
        "item" => exigir_uuid_de_id(conn, "itens", alvo_id),
        "nota" => exigir_uuid_de_id(conn, "notas", alvo_id),
        outro => Err(ErroTraducao::Invalido(format!("alvo de versão desconhecido: {outro}"))),
    }
}

/// Traduz `alvo_uuid` de uma versão para `alvo_id` local.
pub fn versao_alvo_para_local(conn: &Connection, alvo: &str, alvo_uuid: &str) -> ResTrad<i64> {
    match alvo {
        "item" => exigir_id_de_uuid(conn, "itens", alvo_uuid),
        "nota" => exigir_id_de_uuid(conn, "notas", alvo_uuid),
        outro => Err(ErroTraducao::Invalido(format!("alvo de versão desconhecido: {outro}"))),
    }
}

// ---------- conversas.estado ----------

/// Traduz `conversas.estado` para formato de rede:
/// - remove a chave transitória `"importar"`;
/// - traduz `equipe_ignorada` (`"<tarefa_id>:<seq>"` → `"<tarefa_uuid>:<seq>"`).
pub fn conversa_estado_para_uuid(conn: &Connection, estado: &Value) -> ResTrad<Value> {
    let Some(obj) = estado.as_object() else {
        return Ok(estado.clone());
    };
    let mut out = obj.clone();
    out.remove("importar");

    if let Some(arr) = obj.get("equipe_ignorada").and_then(Value::as_array) {
        let mut traduzidas = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(s) = v.as_str() {
                if let Some((id_str, seq_str)) = s.rsplit_once(':') {
                    if let Ok(id) = id_str.parse::<i64>() {
                        let uuid = exigir_uuid_de_id(conn, "conversa_tarefas", id)?;
                        traduzidas.push(Value::String(format!("{uuid}:{seq_str}")));
                        continue;
                    }
                }
            }
            traduzidas.push(v.clone());
        }
        out.insert("equipe_ignorada".into(), Value::Array(traduzidas));
    }

    Ok(Value::Object(out))
}

/// Traduz `conversas.estado` recebido da rede para IDs locais (`equipe_ignorada`).
pub fn conversa_estado_para_local(conn: &Connection, estado: &Value) -> ResTrad<Value> {
    let Some(obj) = estado.as_object() else {
        return Ok(estado.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("equipe_ignorada").and_then(Value::as_array) {
        let mut traduzidas = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(s) = v.as_str() {
                if let Some((uuid_str, seq_str)) = s.rsplit_once(':') {
                    let id = exigir_id_de_uuid(conn, "conversa_tarefas", uuid_str)?;
                    traduzidas.push(Value::String(format!("{id}:{seq_str}")));
                    continue;
                }
            }
            traduzidas.push(v.clone());
        }
        out.insert("equipe_ignorada".into(), Value::Array(traduzidas));
    }

    Ok(Value::Object(out))
}

// ---------- conversa_tarefas.pasta_rel ----------

/// Normaliza a pasta de uma tarefa para `pasta_rel` de rede (`@bancada/...`).
/// Caminhos externos fora da bancada nunca são exportados (retorna string vazia).
pub fn tarefa_pasta_para_rel(pasta_rel: &str, pasta_local: &str, bancada_dir: Option<&Path>) -> String {
    let candidato = if !pasta_rel.trim().is_empty() {
        caminho_para_relativo(pasta_rel, bancada_dir)
    } else if !pasta_local.trim().is_empty() {
        caminho_para_relativo(pasta_local, bancada_dir)
    } else {
        String::new()
    };
    if candidato == "@bancada" || candidato.starts_with("@bancada/") {
        candidato
    } else {
        String::new()
    }
}

// ---------- conversa_eventos.dados ----------

const CAMPOS_CAMINHO_EVENTO: &[&str] = &["entrada_arquivo", "saida_arquivo", "caminho"];

/// Traduz `conversa_eventos.dados` para formato de rede:
/// - `tarefas[].id` (`conversa_tarefas.id` → `uuid`) em eventos `retorno` (ou que contenham `tarefas`);
/// - campos de caminho (`entrada_arquivo`, `saida_arquivo`, `caminho`, `anexos[].caminho`, `imagens[]`)
///   para `@bancada/...` quando internos à bancada.
pub fn evento_dados_para_uuid(
    conn: &Connection,
    tipo: &str,
    dados: &Value,
    bancada_dir: Option<&Path>,
) -> ResTrad<Value> {
    let Some(obj) = dados.as_object() else {
        return Ok(dados.clone());
    };
    let mut out = obj.clone();

    if tipo == "retorno" || obj.get("tarefas").is_some_and(Value::is_array) {
        if let Some(arr) = obj.get("tarefas").and_then(Value::as_array) {
            let mut novas = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(t_obj) = item.as_object() {
                    let mut novo_t = t_obj.clone();
                    if let Some(id) = t_obj.get("id").and_then(Value::as_i64) {
                        let uuid = exigir_uuid_de_id(conn, "conversa_tarefas", id)?;
                        novo_t.insert("id".into(), Value::String(uuid));
                    }
                    novas.push(Value::Object(novo_t));
                } else {
                    novas.push(item.clone());
                }
            }
            out.insert("tarefas".into(), Value::Array(novas));
        }
    }

    for &campo in CAMPOS_CAMINHO_EVENTO {
        if let Some(s) = obj.get(campo).and_then(Value::as_str) {
            out.insert(campo.into(), Value::String(caminho_para_relativo(s, bancada_dir)));
        }
    }

    if let Some(anexos) = obj.get("anexos").and_then(Value::as_array) {
        let mut novos = Vec::with_capacity(anexos.len());
        for a in anexos {
            if let Some(a_obj) = a.as_object() {
                let mut novo_a = a_obj.clone();
                if let Some(s) = a_obj.get("caminho").and_then(Value::as_str) {
                    novo_a.insert("caminho".into(), Value::String(caminho_para_relativo(s, bancada_dir)));
                }
                novos.push(Value::Object(novo_a));
            } else if let Some(s) = a.as_str() {
                novos.push(Value::String(caminho_para_relativo(s, bancada_dir)));
            } else {
                novos.push(a.clone());
            }
        }
        out.insert("anexos".into(), Value::Array(novos));
    }

    if let Some(imagens) = obj.get("imagens").and_then(Value::as_array) {
        let mut novas = Vec::with_capacity(imagens.len());
        for img in imagens {
            if let Some(s) = img.as_str() {
                novas.push(Value::String(caminho_para_relativo(s, bancada_dir)));
            } else {
                novas.push(img.clone());
            }
        }
        out.insert("imagens".into(), Value::Array(novas));
    }

    Ok(Value::Object(out))
}

/// Traduz `conversa_eventos.dados` recebido da rede para IDs e caminhos locais.
pub fn evento_dados_para_local(
    conn: &Connection,
    tipo: &str,
    dados: &Value,
    bancada_dir: Option<&Path>,
) -> ResTrad<Value> {
    let Some(obj) = dados.as_object() else {
        return Ok(dados.clone());
    };
    let mut out = obj.clone();

    if tipo == "retorno" || obj.get("tarefas").is_some_and(Value::is_array) {
        if let Some(arr) = obj.get("tarefas").and_then(Value::as_array) {
            let mut novas = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(t_obj) = item.as_object() {
                    let mut novo_t = t_obj.clone();
                    if let Some(u) = t_obj.get("id").and_then(Value::as_str) {
                        let id = exigir_id_de_uuid(conn, "conversa_tarefas", u)?;
                        novo_t.insert("id".into(), json!(id));
                    }
                    novas.push(Value::Object(novo_t));
                } else {
                    novas.push(item.clone());
                }
            }
            out.insert("tarefas".into(), Value::Array(novas));
        }
    }

    for &campo in CAMPOS_CAMINHO_EVENTO {
        if let Some(s) = obj.get(campo).and_then(Value::as_str) {
            out.insert(campo.into(), Value::String(relativo_para_local(s, bancada_dir)?));
        }
    }

    if let Some(anexos) = obj.get("anexos").and_then(Value::as_array) {
        let mut novos = Vec::with_capacity(anexos.len());
        for a in anexos {
            if let Some(a_obj) = a.as_object() {
                let mut novo_a = a_obj.clone();
                if let Some(s) = a_obj.get("caminho").and_then(Value::as_str) {
                    novo_a.insert("caminho".into(), Value::String(relativo_para_local(s, bancada_dir)?));
                }
                novos.push(Value::Object(novo_a));
            } else if let Some(s) = a.as_str() {
                novos.push(Value::String(relativo_para_local(s, bancada_dir)?));
            } else {
                novos.push(a.clone());
            }
        }
        out.insert("anexos".into(), Value::Array(novos));
    }

    if let Some(imagens) = obj.get("imagens").and_then(Value::as_array) {
        let mut novas = Vec::with_capacity(imagens.len());
        for img in imagens {
            if let Some(s) = img.as_str() {
                novas.push(Value::String(relativo_para_local(s, bancada_dir)?));
            } else {
                novas.push(img.clone());
            }
        }
        out.insert("imagens".into(), Value::Array(novas));
    }

    Ok(Value::Object(out))
}

// ---------- tipo_propriedades ----------

/// Gera a chave distribuída `"{tipo_uuid}:{prop_uuid}"` para `tipo_propriedades`.
pub fn tipo_prop_chave_para_uuid(conn: &Connection, tipo_id: i64, prop_id: i64) -> ResTrad<String> {
    let t_uuid = exigir_uuid_de_id(conn, "tipos", tipo_id)?;
    let p_uuid = exigir_uuid_de_id(conn, "propriedades", prop_id)?;
    Ok(format!("{t_uuid}:{p_uuid}"))
}

/// Resolve a chave distribuída `"{tipo_uuid}:{prop_uuid}"` para `(tipo_id, prop_id)` locais.
pub fn tipo_prop_chave_para_local(conn: &Connection, chave: &str) -> ResTrad<(i64, i64)> {
    let Some((t_uuid, p_uuid)) = chave.split_once(':') else {
        return Err(ErroTraducao::Invalido(format!(
            "chave de tipo_propriedades inválida: {chave}"
        )));
    };
    let tipo_id = exigir_id_de_uuid(conn, "tipos", t_uuid)?;
    let prop_id = exigir_id_de_uuid(conn, "propriedades", p_uuid)?;
    Ok((tipo_id, prop_id))
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::db::abrir_em_memoria_com_device;
    use crate::sync::DeviceLocal;

    fn banco_teste() -> Connection {
        let dev = DeviceLocal::para_teste("dev-trad-1", "linux");
        let conn = abrir_em_memoria_com_device(&dev).unwrap();
        conn.execute_batch(
            "INSERT INTO itens (id, codigo, titulo, tipo_id, corpo, props, props_hlc, criado_em, atualizado_em, uuid, hlc, autor_json)
               VALUES (10, 'abc1234', 'Doc A', 1, 'corpo', '{\"1\":\"A fazer\"}', '{\"1\":\"0001-0000-dev\"}', '2026-01-01', '2026-01-01', 'uuid-item-10', '0001-0000-dev', '{}');
             INSERT INTO notas (id, item_id, texto, autor, criado_em, uuid, hlc, autor_json)
               VALUES (20, 10, 'Nota A', 'Paulo', '2026-01-01', 'uuid-nota-20', '0001-0000-dev', '{}');
             INSERT INTO conversas (id, item_id, titulo, agente, estado, criada_em, atualizada_em, uuid, hlc, autor_json)
               VALUES (30, 10, 'Conv Pai', 'claude', '{}', '2026-01-01', '2026-01-01', 'uuid-conv-30', '0001-0000-dev', '{}'),
                      (31, 10, 'Conv Filha', 'codex', '{}', '2026-01-01', '2026-01-01', 'uuid-conv-31', '0001-0000-dev', '{}');
             INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, criada_em, uuid, hlc, executor_device_id, pasta_rel)
               VALUES (40, 30, 31, 'Tarefa 1', 'fazer algo', 'codex', 'o3', '/tmp/ext', '2026-01-01', 'uuid-tarefa-40', '0001-0000-dev', 'dev-trad-1', '');
             INSERT INTO conversa_eventos (conversa_id, seq, tipo, dados, hora, evento_uuid, hlc, autor_json)
               VALUES (30, 1, 'usuario', '{}', '2026-01-01', 'uuid-ev-30-1', '0001-0000-dev', '{}');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn roundtrip_itens_props_props_hlc_e_modelos_props() {
        let conn = banco_teste();
        let props = json!({ "1": "A fazer", "2": "Alta", "5": ["sync", "rust"] });
        let props_rede = props_para_uuid(&conn, &props).unwrap();
        let p1_uuid = exigir_uuid_de_id(&conn, "propriedades", 1).unwrap();
        let p2_uuid = exigir_uuid_de_id(&conn, "propriedades", 2).unwrap();
        assert_eq!(props_rede[&p1_uuid], json!("A fazer"));
        assert_eq!(props_rede[&p2_uuid], json!("Alta"));
        assert!(props_rede.get("1").is_none());

        let props_volta = props_para_local(&conn, &props_rede).unwrap();
        assert_eq!(props_volta, props);

        let phlc = json!({ "1": "0000018e-0000-dev", "2": "0000018f-0001-dev" });
        let phlc_rede = props_hlc_para_uuid(&conn, &phlc).unwrap();
        assert_eq!(phlc_rede[&p1_uuid], json!("0000018e-0000-dev"));
        let phlc_volta = props_hlc_para_local(&conn, &phlc_rede).unwrap();
        assert_eq!(phlc_volta, phlc);
    }

    #[test]
    fn roundtrip_propriedades_config_lista_e_ordenar() {
        let conn = banco_teste();

        let cfg_num = json!({
            "tipos": [1, 2],
            "relacao": 3,
            "ordenar": 2,
            "desc": true,
            "inverso": "Filhos"
        });
        let rede = prop_config_para_uuid(&conn, &cfg_num).unwrap();
        let t1 = exigir_uuid_de_id(&conn, "tipos", 1).unwrap();
        let t2 = exigir_uuid_de_id(&conn, "tipos", 2).unwrap();
        let p2 = exigir_uuid_de_id(&conn, "propriedades", 2).unwrap();
        let p3 = exigir_uuid_de_id(&conn, "propriedades", 3).unwrap();
        assert_eq!(rede["tipos"], json!([t1, t2]));
        assert_eq!(rede["relacao"], json!(p3));
        assert_eq!(rede["ordenar"], json!(p2));
        assert_eq!(prop_config_para_local(&conn, &rede).unwrap(), cfg_num);

        // Preserva strings fixas "titulo", "criado_em" e null em ordenar
        for ord in [json!("titulo"), json!("criado_em"), Value::Null] {
            let cfg_fixo = json!({ "tipos": [1], "ordenar": ord });
            let r = prop_config_para_uuid(&conn, &cfg_fixo).unwrap();
            assert_eq!(r["ordenar"], ord);
            assert_eq!(prop_config_para_local(&conn, &r).unwrap(), cfg_fixo);
        }
    }

    #[test]
    fn roundtrip_visoes_filtro_e_config_com_secoes_e_chaves_mistas() {
        let conn = banco_teste();

        let filtro = json!({
            "tipos": [1, 3],
            "props": { "1": ["A fazer", "Em andamento"], "2": ["Alta"] },
            "datas": { "3": { "modo": "proximos", "dias": 7, "com_vencidos": true } },
            "livres": [4, 5],
            "favoritos": true
        });
        let filtro_rede = visao_filtro_para_uuid(&conn, &filtro).unwrap();
        let p1 = exigir_uuid_de_id(&conn, "propriedades", 1).unwrap();
        let p3 = exigir_uuid_de_id(&conn, "propriedades", 3).unwrap();
        assert!(filtro_rede["props"].get(&p1).is_some());
        assert!(filtro_rede["datas"].get(&p3).is_some());
        assert_eq!(visao_filtro_para_local(&conn, &filtro_rede).unwrap(), filtro);

        let config = json!({
            "agrupar_por": 1,
            "colunas": [1, 2, 3],
            "larguras": { "titulo": 320, "tipo": 110, "atualizado": 140, "1": 150, "3": 120 },
            "ordenar": { "prop": 3, "asc": true },
            "arvore": { "prop": 4, "sentido": "aponta", "so_raizes": true },
            "secoes": [
                {
                    "titulo": "Urgentes",
                    "limite": 10,
                    "filtro": {
                        "tipos": [1],
                        "props": { "2": ["Alta"] },
                        "datas": { "3": { "modo": "vencidos" } }
                    }
                }
            ]
        });
        let cfg_rede = visao_config_para_uuid(&conn, &config).unwrap();
        assert_eq!(cfg_rede["agrupar_por"], json!(p1));
        assert_eq!(cfg_rede["larguras"]["titulo"], json!(320));
        assert_eq!(cfg_rede["larguras"]["atualizado"], json!(140));
        assert_eq!(cfg_rede["larguras"][&p1], json!(150));
        assert_eq!(cfg_rede["ordenar"]["prop"], json!(p3));
        assert_eq!(visao_config_para_local(&conn, &cfg_rede).unwrap(), config);

        // ordenar.prop com coluna fixa preservada
        let cfg_fixa = json!({ "ordenar": { "prop": "atualizado", "asc": false } });
        let cfg_fixa_rede = visao_config_para_uuid(&conn, &cfg_fixa).unwrap();
        assert_eq!(cfg_fixa_rede["ordenar"]["prop"], json!("atualizado"));
        assert_eq!(visao_config_para_local(&conn, &cfg_fixa_rede).unwrap(), cfg_fixa);
    }

    #[test]
    fn roundtrip_versoes_conversas_estado_tarefas_eventos_e_tipo_props() {
        let conn = banco_teste();
        let bancada = Path::new("/home/paulo/atelier/trabalho");

        // versoes.alvo_id
        assert_eq!(versao_alvo_para_uuid(&conn, "item", 10).unwrap(), "uuid-item-10");
        assert_eq!(versao_alvo_para_local(&conn, "item", "uuid-item-10").unwrap(), 10);
        assert_eq!(versao_alvo_para_uuid(&conn, "nota", 20).unwrap(), "uuid-nota-20");
        assert_eq!(versao_alvo_para_local(&conn, "nota", "uuid-nota-20").unwrap(), 20);

        // conversas.estado: equipe_ignorada + remoção de "importar"
        let estado = json!({
            "importar": true,
            "equipe_ignorada": ["40:7"],
            "importada": { "agente": "claude" }
        });
        let estado_rede = conversa_estado_para_uuid(&conn, &estado).unwrap();
        assert!(estado_rede.get("importar").is_none());
        assert_eq!(estado_rede["equipe_ignorada"], json!(["uuid-tarefa-40:7"]));
        let estado_local = conversa_estado_para_local(&conn, &estado_rede).unwrap();
        assert_eq!(estado_local["equipe_ignorada"], json!(["40:7"]));
        assert_eq!(estado_local["importada"], json!({ "agente": "claude" }));

        // conversa_tarefas.pasta_rel
        assert_eq!(
            tarefa_pasta_para_rel("", "/home/paulo/atelier/trabalho/itens/abc", Some(bancada)),
            "@bancada/itens/abc"
        );
        assert_eq!(
            tarefa_pasta_para_rel("", "/home/paulo/outro-repo", Some(bancada)),
            ""
        );

        // conversa_eventos.dados: retorno.tarefas[].id + caminhos internos e externos
        let dados = json!({
            "tipo": "retorno",
            "tarefas": [{ "id": 40, "titulo": "Tarefa 1", "estado": "pronta" }],
            "entrada_arquivo": "/home/paulo/atelier/trabalho/conversas/uuid-conv-30/in.txt",
            "saida_arquivo": "conversas/uuid-conv-30/out.txt",
            "caminho": "/tmp/externo/log.txt",
            "anexos": [{ "nome": "a.png", "caminho": "/home/paulo/atelier/trabalho/conversas/uuid-conv-30/anexos/anexo-1234.png" }],
            "imagens": ["/home/paulo/atelier/trabalho/conversas/uuid-conv-30/anexos/img.png"]
        });
        let dados_rede = evento_dados_para_uuid(&conn, "retorno", &dados, Some(bancada)).unwrap();
        assert_eq!(dados_rede["tarefas"][0]["id"], json!("uuid-tarefa-40"));
        assert_eq!(dados_rede["entrada_arquivo"], json!("@bancada/conversas/uuid-conv-30/in.txt"));
        assert_eq!(dados_rede["saida_arquivo"], json!("@bancada/conversas/uuid-conv-30/out.txt"));
        assert_eq!(dados_rede["caminho"], json!("/tmp/externo/log.txt"));
        assert_eq!(
            dados_rede["anexos"][0]["caminho"],
            json!("@bancada/conversas/uuid-conv-30/anexos/anexo-1234.png")
        );
        assert_eq!(
            dados_rede["imagens"][0],
            json!("@bancada/conversas/uuid-conv-30/anexos/img.png")
        );

        let dados_local = evento_dados_para_local(&conn, "retorno", &dados_rede, Some(bancada)).unwrap();
        assert_eq!(dados_local["tarefas"][0]["id"], json!(40));
        assert_eq!(
            dados_local["entrada_arquivo"],
            json!(bancada.join("conversas/uuid-conv-30/in.txt").to_string_lossy().as_ref())
        );
        assert_eq!(dados_local["caminho"], json!("/tmp/externo/log.txt"));

        // tipo_propriedades
        let tp_chave = tipo_prop_chave_para_uuid(&conn, 1, 2).unwrap();
        assert_eq!(tipo_prop_chave_para_local(&conn, &tp_chave).unwrap(), (1, 2));

        // conversa_eventos lookup por evento_uuid
        assert_eq!(evento_uuid_de_chave(&conn, 30, 1).unwrap().as_deref(), Some("uuid-ev-30-1"));
        assert_eq!(chave_de_evento_uuid(&conn, "uuid-ev-30-1").unwrap(), Some((30, 1)));
    }

    #[test]
    fn dependencia_ausente_e_protecao_path_traversal() {
        let conn = banco_teste();

        let err = exigir_id_de_uuid(&conn, "itens", "uuid-nao-existe").unwrap_err();
        assert!(matches!(
            err,
            ErroTraducao::DependenciaAusente { tabela: "itens", ref uuid } if uuid == "uuid-nao-existe"
        ));

        let err_prop = props_para_local(&conn, &json!({ "uuid-prop-fantasma": "x" })).unwrap_err();
        assert!(matches!(
            err_prop,
            ErroTraducao::DependenciaAusente { tabela: "propriedades", ref uuid } if uuid == "uuid-prop-fantasma"
        ));

        let bancada = Path::new("/home/paulo/atelier/trabalho");
        for malicioso in [
            "@bancada/../../etc/passwd",
            "@bancada/conversas/../../../etc/shadow",
            "@bancada/C:/Windows/System32",
            "@bancada//etc/passwd",
            "@bancada/arquivo.txt:stream",
            "@bancada\\..\\segredo",
        ] {
            let r = relativo_para_local(malicioso, Some(bancada));
            assert!(matches!(r, Err(ErroTraducao::Invalido(_))), "deveria rejeitar {malicioso}: {r:?}");
        }

        // Normalização Windows com \\?\ e barras invertidas
        let win_dir = Path::new(r"\\?\C:\Users\paulo\atelier\trabalho");
        let win_arq = r"\\?\C:\Users\paulo\atelier\trabalho\conversas\uuid-1\anexos\a.png";
        assert_eq!(
            caminho_para_relativo(win_arq, Some(win_dir)),
            "@bancada/conversas/uuid-1/anexos/a.png"
        );
        assert_eq!(
            caminho_para_relativo(r"C:\Projetos\externo\app.rs", Some(win_dir)),
            r"C:\Projetos\externo\app.rs"
        );
    }
}
