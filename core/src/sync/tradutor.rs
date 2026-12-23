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

/// Verifica se `(tabela, uuid)` já foi definitivamente apagada (em `sync_tombstones`)
/// ou é anterior/igual a `poda_cutoff_hlc` (quando `op_hlc` é informado).
pub(crate) fn entidade_apagada_ou_podada(
    conn: &Connection,
    tabela: &str,
    uuid: &str,
    op_hlc: Option<&str>,
) -> Res<bool> {
    let tomb: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_tombstones WHERE tabela = ?1 AND entidade_uuid = ?2)",
        rusqlite::params![tabela, uuid],
        |r| r.get(0),
    )?;
    if tomb {
        return Ok(true);
    }
    if let Some(hlc) = op_hlc.map(str::trim).filter(|s| !s.is_empty()) {
        let cutoff: Option<String> = conn
            .query_row(
                "SELECT valor FROM sync_meta WHERE chave = 'poda_cutoff_hlc'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(c) = cutoff.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            if hlc <= c.as_str() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Resolve `uuid → id` local de forma tolerante a entidades já apagadas:
/// - `Ok(Some(id))` se existe localmente;
/// - `Ok(None)` se não existe localmente mas está em `sync_tombstones` ou `<= poda_cutoff_hlc`;
/// - `Err(DependenciaAusente)` se ainda não chegou (fora de ordem).
pub(crate) fn resolver_id_tolerante(
    conn: &Connection,
    tabela: &'static str,
    uuid: &str,
    op_hlc: Option<&str>,
) -> ResTrad<Option<i64>> {
    let tab = validar_tabela_id_uuid(tabela)?;
    if let Some(id) = id_de_uuid(conn, tab, uuid)? {
        return Ok(Some(id));
    }
    if entidade_apagada_ou_podada(conn, tab, uuid, op_hlc)? {
        return Ok(None);
    }
    Err(ErroTraducao::DependenciaAusente {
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

/// Prefixo congelado dos caminhos portáteis (`@bancada`), ver [`crate::contratos_v1`].
pub(crate) const PREFIXO_PORTATIL: &str = crate::contratos_v1::PREFIXO_CAMINHO_PORTATIL_WORKSPACE;

/// Resto depois de `@bancada/` ou `@bancada\` (o separador do Windows também é aceito).
pub(crate) fn resto_portatil(s: &str) -> Option<&str> {
    s.strip_prefix(PREFIXO_PORTATIL)
        .and_then(|r| r.strip_prefix('/').or_else(|| r.strip_prefix('\\')))
}

/// Resto depois de `@bancada/` (só com a barra normal, já normalizado).
pub(crate) fn resto_portatil_barra(s: &str) -> Option<&str> {
    s.strip_prefix(PREFIXO_PORTATIL).and_then(|r| r.strip_prefix('/'))
}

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

fn eh_caminho_absoluto_externo(s: &str) -> bool {
    let t = s.trim();
    t.starts_with('/') || t.starts_with('\\') || tem_letra_drive(t)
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
pub fn caminho_para_relativo(caminho: &str, workspace_dir: Option<&Path>) -> String {
    let bruto = caminho.trim();
    if bruto.is_empty() {
        return String::new();
    }

    if bruto == PREFIXO_PORTATIL {
        return PREFIXO_PORTATIL.to_string();
    }
    if let Some(resto) = resto_portatil(bruto) {
        let norm = resto.replace('\\', "/");
        let limpo = norm.trim_start_matches('/');
        if limpo.is_empty() {
            return PREFIXO_PORTATIL.to_string();
        }
        return format!("{PREFIXO_PORTATIL}/{limpo}");
    }

    let caminho_norm = limpar_prefixo_windows_e_barras(bruto);

    if let Some(dir) = workspace_dir {
        let dir_str = dir.to_string_lossy();
        let dir_norm = limpar_prefixo_windows_e_barras(&dir_str);
        if !dir_norm.is_empty() {
            if let Some(rel) = comparar_prefixo_caminho(&caminho_norm, &dir_norm) {
                if rel.is_empty() {
                    return PREFIXO_PORTATIL.to_string();
                }
                if let Ok(segs) = validar_segmentos_relativos(rel) {
                    if segs.is_empty() {
                        return PREFIXO_PORTATIL.to_string();
                    }
                    return format!("{PREFIXO_PORTATIL}/{}", segs.join("/"));
                }
            }
        }
    }

    // Caminhos relativos internos já sem raiz de bancada (ex.: "conversas/<uuid>/anexos/...").
    if !caminho_norm.starts_with('/') && !tem_letra_drive(&caminho_norm) {
        if caminho_norm.starts_with("conversas/") {
            if let Ok(segs) = validar_segmentos_relativos(&caminho_norm) {
                if !segs.is_empty() {
                    return format!("{PREFIXO_PORTATIL}/{}", segs.join("/"));
                }
            }
        }
    }

    // Caminhos absolutos externos à bancada (Unix `/...`, Windows `C:\...` ou UNC `\\...`)
    // ou caminhos relativos com path traversal (`..`), byte nulo ou `:` fora de `@bancada/`
    // nunca devem vazar para payloads de rede.
    if eh_caminho_absoluto_externo(bruto) || validar_segmentos_relativos(&caminho_norm).is_err() {
        return String::new();
    }

    caminho.to_string()
}

/// Resolve um caminho `@bancada/...` sobre `bancada_dir`, rejeitando *path traversal*,
/// letras de drive, caminhos absolutos escondidos e Alternate Data Streams (`:`).
/// Se `bancada_dir` for `None`, valida e mantém o formato normalizado `@bancada/...`.
/// Caminhos absolutos externos fora de `@bancada/...` nunca são aceitos (retornam `""`).
pub fn relativo_para_local(caminho: &str, workspace_dir: Option<&Path>) -> ResTrad<String> {
    let bruto = caminho.trim();
    if bruto.is_empty() {
        return Ok(String::new());
    }
    if bruto == PREFIXO_PORTATIL {
        return Ok(match workspace_dir {
            Some(dir) => dir.to_string_lossy().into_owned(),
            None => PREFIXO_PORTATIL.to_string(),
        });
    }

    let Some(resto) = resto_portatil(bruto) else {
        if eh_caminho_absoluto_externo(bruto) || validar_segmentos_relativos(bruto).is_err() {
            return Ok(String::new());
        }
        return Ok(caminho.to_string());
    };

    let segmentos = validar_segmentos_relativos(resto)?;
    match workspace_dir {
        Some(dir) => {
            let mut pb = PathBuf::from(dir);
            for seg in segmentos {
                pb.push(seg);
            }
            Ok(pb.to_string_lossy().into_owned())
        }
        None => {
            if segmentos.is_empty() {
                Ok(PREFIXO_PORTATIL.to_string())
            } else {
                Ok(format!("{PREFIXO_PORTATIL}/{}", segmentos.join("/")))
            }
        }
    }
}

// ---------- itens.props, itens.props_hlc, modelos.props ----------

fn eh_codigo_item_7hex(s: &str) -> bool {
    s.len() == 7 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn prop_especie_por_id(conn: &Connection, id: i64) -> Res<Option<String>> {
    Ok(conn
        .query_row("SELECT especie FROM propriedades WHERE id = ?1", [id], |r| r.get(0))
        .optional()?)
}

fn prop_especie_por_uuid(conn: &Connection, uuid: &str) -> Res<Option<String>> {
    Ok(conn
        .query_row("SELECT especie FROM propriedades WHERE uuid = ?1", [uuid], |r| r.get(0))
        .optional()?)
}

fn relacao_valor_para_uuid(conn: &Connection, val: &Value) -> ResTrad<Value> {
    let traduzir_um = |s: &str| -> ResTrad<String> {
        let limpo = s.trim().trim_start_matches('#');
        if eh_codigo_item_7hex(limpo) {
            let uuid: Option<Option<String>> = conn
                .query_row(
                    "SELECT uuid FROM itens WHERE lower(codigo) = lower(?1)",
                    [limpo],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(u) = uuid.flatten().filter(|u| !u.trim().is_empty()) {
                return Ok(u);
            }
        }
        Ok(s.to_string())
    };

    match val {
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for elem in arr {
                if let Some(s) = elem.as_str() {
                    out.push(Value::String(traduzir_um(s)?));
                } else {
                    out.push(elem.clone());
                }
            }
            Ok(Value::Array(out))
        }
        Value::String(s) if !s.trim().is_empty() => Ok(Value::String(traduzir_um(s)?)),
        outro => Ok(outro.clone()),
    }
}

/// Relação de propriedade `especie = 'relacao'` cujo item alvo ainda não chegou localmente.
#[derive(Debug, Clone, PartialEq)]
pub struct RelacaoPendente {
    pub prop_uuid: String,
    pub alvo_uuid: String,
    pub valor_original: Value,
}

fn relacao_valor_para_local_tolerante(
    conn: &Connection,
    val: &Value,
    op_hlc: Option<&str>,
) -> ResTrad<(Value, Vec<String>)> {
    let mut pendentes = Vec::new();
    let mut traduzir_um = |s: &str| -> ResTrad<Option<String>> {
        let limpo = s.trim();
        if limpo.is_empty() || eh_codigo_item_7hex(limpo) {
            return Ok(Some(s.to_string()));
        }
        let cod: Option<Option<String>> = conn
            .query_row("SELECT codigo FROM itens WHERE uuid = ?1", [limpo], |r| r.get(0))
            .optional()?;
        match cod {
            Some(Some(c)) if !c.trim().is_empty() => Ok(Some(c)),
            Some(_) => Ok(None),
            None => {
                if entidade_apagada_ou_podada(conn, "itens", limpo, op_hlc)? {
                    Ok(None)
                } else {
                    if !pendentes.iter().any(|u| u == limpo) {
                        pendentes.push(limpo.to_string());
                    }
                    Ok(None)
                }
            }
        }
    };

    let traduzido = match val {
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for elem in arr {
                if let Some(s) = elem.as_str() {
                    if let Some(cod) = traduzir_um(s)? {
                        out.push(Value::String(cod));
                    }
                } else {
                    out.push(elem.clone());
                }
            }
            Value::Array(out)
        }
        Value::String(s) if !s.trim().is_empty() => match traduzir_um(s)? {
            Some(cod) => Value::String(cod),
            None => Value::Null,
        },
        outro => outro.clone(),
    };

    Ok((traduzido, pendentes))
}

/// Retraduz o valor original (em UUIDs) de uma propriedade `relacao` para códigos locais já disponíveis,
/// preservando a ordem da operação original e respeitando `um_so`.
pub(crate) fn retraduzir_relacao_para_local(
    conn: &Connection,
    valor_original: &Value,
    um_so: bool,
    op_hlc: Option<&str>,
) -> ResTrad<Value> {
    let (mut val, _) = relacao_valor_para_local_tolerante(conn, valor_original, op_hlc)?;
    if um_so {
        if let Value::Array(ref mut arr) = val {
            if arr.len() > 1 {
                let ultimo = arr.pop().unwrap();
                *arr = vec![ultimo];
            }
        }
    }
    Ok(val)
}

fn mapa_chaves_prop_para_uuid(conn: &Connection, val: &Value) -> ResTrad<Value> {
    let Some(obj) = val.as_object() else {
        return Ok(val.clone());
    };
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let nova_chave = if let Ok(id) = k.parse::<i64>() {
            match uuid_de_id(conn, "propriedades", id)? {
                Some(u) => u,
                None => continue, // descarta silenciosamente referência órfã (C1)
            }
        } else {
            k.clone()
        };
        out.insert(nova_chave, v.clone());
    }
    Ok(Value::Object(out))
}

fn mapa_chaves_prop_para_local_tolerante(
    conn: &Connection,
    val: &Value,
    op_hlc: Option<&str>,
) -> ResTrad<Value> {
    let Some(obj) = val.as_object() else {
        return Ok(val.clone());
    };
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let Some(id) = resolver_id_tolerante(conn, "propriedades", k, op_hlc)? else {
            continue; // descarta propriedade já tombstoned/podada (C2)
        };
        out.insert(id.to_string(), v.clone());
    }
    Ok(Value::Object(out))
}

/// Traduz chaves `"<prop_id>"` → `"<prop_uuid>"` e valores relacionais (`codigo` → `item_uuid`)
/// em `itens.props` e `modelos.props` (§5.4). Descarta silenciosamente chaves órfãs (C1).
pub fn props_para_uuid(conn: &Connection, props: &Value) -> ResTrad<Value> {
    let Some(obj) = props.as_object() else {
        return Ok(props.clone());
    };
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let (nova_chave, especie) = if let Ok(id) = k.parse::<i64>() {
            let Some(uuid) = uuid_de_id(conn, "propriedades", id)? else {
                continue; // descarta silenciosamente propriedade apagada (C1)
            };
            let esp = prop_especie_por_id(conn, id)?;
            (uuid, esp)
        } else {
            let esp = prop_especie_por_uuid(conn, k)?;
            (k.clone(), esp)
        };
        let novo_valor = if especie.as_deref() == Some("relacao") {
            relacao_valor_para_uuid(conn, v)?
        } else {
            v.clone()
        };
        out.insert(nova_chave, novo_valor);
    }
    Ok(Value::Object(out))
}

/// Traduz chaves `"<prop_uuid>"` → `"<prop_id>"` e valores relacionais (`item_uuid` → `codigo` local)
/// de forma tolerante: descarta `prop_uuid` tombstoned/podada (C2) e retorna `RelacaoPendente`
/// para alvos relacionais ainda ausentes em vez de bloquear em `sync_inbox` (C3).
pub fn props_para_local_completo(
    conn: &Connection,
    props: &Value,
    op_hlc: Option<&str>,
) -> ResTrad<(Value, Vec<RelacaoPendente>)> {
    let Some(obj) = props.as_object() else {
        return Ok((props.clone(), Vec::new()));
    };
    let mut out = Map::with_capacity(obj.len());
    let mut relacoes_pendentes = Vec::new();
    for (k, v) in obj {
        let Some(id) = resolver_id_tolerante(conn, "propriedades", k, op_hlc)? else {
            continue;
        };
        let especie = prop_especie_por_id(conn, id)?;
        let novo_valor = if especie.as_deref() == Some("relacao") {
            let (val_local, alvos_pend) = relacao_valor_para_local_tolerante(conn, v, op_hlc)?;
            for alvo_uuid in alvos_pend {
                relacoes_pendentes.push(RelacaoPendente {
                    prop_uuid: k.clone(),
                    alvo_uuid,
                    valor_original: v.clone(),
                });
            }
            val_local
        } else {
            v.clone()
        };
        out.insert(id.to_string(), novo_valor);
    }
    Ok((Value::Object(out), relacoes_pendentes))
}

/// Traduz chaves `"<prop_uuid>"` → `"<prop_id>"` e valores relacionais (`item_uuid` → `codigo` local)
/// em `itens.props` e `modelos.props` (§5.4).
pub fn props_para_local(conn: &Connection, props: &Value) -> ResTrad<Value> {
    let (v, _) = props_para_local_completo(conn, props, None)?;
    Ok(v)
}

/// Traduz chaves `"<prop_id>"` → `"<prop_uuid>"` em `itens.props_hlc`.
pub fn props_hlc_para_uuid(conn: &Connection, props_hlc: &Value) -> ResTrad<Value> {
    mapa_chaves_prop_para_uuid(conn, props_hlc)
}

/// Traduz chaves `"<prop_uuid>"` → `"<prop_id>"` em `itens.props_hlc`, descartando tombstoned/podadas.
pub(crate) fn props_hlc_para_local_tolerante(
    conn: &Connection,
    props_hlc: &Value,
    op_hlc: Option<&str>,
) -> ResTrad<Value> {
    mapa_chaves_prop_para_local_tolerante(conn, props_hlc, op_hlc)
}

/// Traduz chaves `"<prop_uuid>"` → `"<prop_id>"` em `itens.props_hlc`.
pub fn props_hlc_para_local(conn: &Connection, props_hlc: &Value) -> ResTrad<Value> {
    props_hlc_para_local_tolerante(conn, props_hlc, None)
}

// ---------- propriedades.config ----------

/// Traduz `propriedades.config` (`tipos`, `relacao`, `ordenar` numérico) de IDs locais para UUIDs.
/// Descarta silenciosamente referências órfãs (C1).
pub fn prop_config_para_uuid(conn: &Connection, config: &Value) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_uuid = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(id) = v.as_i64() {
                if let Some(u) = uuid_de_id(conn, "tipos", id)? {
                    tipos_uuid.push(Value::String(u));
                }
            } else {
                tipos_uuid.push(v.clone());
            }
        }
        out.insert("tipos".into(), Value::Array(tipos_uuid));
    }

    if let Some(rel) = obj.get("relacao") {
        if let Some(id) = rel.as_i64() {
            match uuid_de_id(conn, "propriedades", id)? {
                Some(u) => {
                    out.insert("relacao".into(), Value::String(u));
                }
                None => {
                    out.remove("relacao");
                }
            }
        }
    }

    if let Some(ord) = obj.get("ordenar") {
        if let Some(id) = ord.as_i64() {
            match uuid_de_id(conn, "propriedades", id)? {
                Some(u) => {
                    out.insert("ordenar".into(), Value::String(u));
                }
                None => {
                    out.remove("ordenar");
                }
            }
        }
    }

    Ok(Value::Object(out))
}

/// Traduz `propriedades.config` de UUIDs para IDs locais, descartando referências tombstoned/podadas (C2).
pub(crate) fn prop_config_para_local_tolerante(
    conn: &Connection,
    config: &Value,
    op_hlc: Option<&str>,
) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_id = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                if let Some(id) = resolver_id_tolerante(conn, "tipos", u, op_hlc)? {
                    tipos_id.push(json!(id));
                }
            } else {
                tipos_id.push(v.clone());
            }
        }
        out.insert("tipos".into(), Value::Array(tipos_id));
    }

    if let Some(rel) = obj.get("relacao") {
        if let Some(u) = rel.as_str() {
            match resolver_id_tolerante(conn, "propriedades", u, op_hlc)? {
                Some(id) => {
                    out.insert("relacao".into(), json!(id));
                }
                None => {
                    out.remove("relacao");
                }
            }
        }
    }

    if let Some(ord) = obj.get("ordenar") {
        if let Some(s) = ord.as_str() {
            if !ORDENAR_FIXO_PROP.contains(&s) {
                match resolver_id_tolerante(conn, "propriedades", s, op_hlc)? {
                    Some(id) => {
                        out.insert("ordenar".into(), json!(id));
                    }
                    None => {
                        out.remove("ordenar");
                    }
                }
            }
        }
    }

    Ok(Value::Object(out))
}

/// Traduz `propriedades.config` (`tipos`, `relacao`, `ordenar` de propriedade) de UUIDs para IDs locais.
pub fn prop_config_para_local(conn: &Connection, config: &Value) -> ResTrad<Value> {
    prop_config_para_local_tolerante(conn, config, None)
}

// ---------- visoes.filtro e visoes.config ----------

/// Traduz `visoes.filtro` (`tipos`, `props`, `datas`, `livres`) de IDs locais para UUIDs.
/// Descarta silenciosamente referências órfãs (C1).
pub fn visao_filtro_para_uuid(conn: &Connection, filtro: &Value) -> ResTrad<Value> {
    let Some(obj) = filtro.as_object() else {
        return Ok(filtro.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_uuid = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(id) = v.as_i64() {
                if let Some(u) = uuid_de_id(conn, "tipos", id)? {
                    tipos_uuid.push(Value::String(u));
                }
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
                if let Some(u) = uuid_de_id(conn, "propriedades", id)? {
                    livres_uuid.push(Value::String(u));
                }
            } else {
                livres_uuid.push(v.clone());
            }
        }
        out.insert("livres".into(), Value::Array(livres_uuid));
    }

    Ok(Value::Object(out))
}

/// Traduz `visoes.filtro` de UUIDs para IDs locais, descartando referências tombstoned/podadas (C2).
pub(crate) fn visao_filtro_para_local_tolerante(
    conn: &Connection,
    filtro: &Value,
    op_hlc: Option<&str>,
) -> ResTrad<Value> {
    let Some(obj) = filtro.as_object() else {
        return Ok(filtro.clone());
    };
    let mut out = obj.clone();

    if let Some(arr) = obj.get("tipos").and_then(Value::as_array) {
        let mut tipos_id = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                if let Some(id) = resolver_id_tolerante(conn, "tipos", u, op_hlc)? {
                    tipos_id.push(json!(id));
                }
            } else {
                tipos_id.push(v.clone());
            }
        }
        out.insert("tipos".into(), Value::Array(tipos_id));
    }

    if let Some(props) = obj.get("props") {
        out.insert(
            "props".into(),
            mapa_chaves_prop_para_local_tolerante(conn, props, op_hlc)?,
        );
    }

    if let Some(datas) = obj.get("datas") {
        out.insert(
            "datas".into(),
            mapa_chaves_prop_para_local_tolerante(conn, datas, op_hlc)?,
        );
    }

    if let Some(arr) = obj.get("livres").and_then(Value::as_array) {
        let mut livres_id = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                if let Some(id) = resolver_id_tolerante(conn, "propriedades", u, op_hlc)? {
                    livres_id.push(json!(id));
                }
            } else {
                livres_id.push(v.clone());
            }
        }
        out.insert("livres".into(), Value::Array(livres_id));
    }

    Ok(Value::Object(out))
}

/// Traduz `visoes.filtro` (`tipos`, `props`, `datas`, `livres`) de UUIDs para IDs locais.
pub fn visao_filtro_para_local(conn: &Connection, filtro: &Value) -> ResTrad<Value> {
    visao_filtro_para_local_tolerante(conn, filtro, None)
}

/// Traduz `visoes.config` (`agrupar_por`, `colunas`, `larguras`, `ordenar.prop`, `arvore.prop`,
/// `secoes[].filtro`) de IDs locais para UUIDs. Descarta silenciosamente referências órfãs (C1).
pub fn visao_config_para_uuid(conn: &Connection, config: &Value) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(id) = obj.get("agrupar_por").and_then(Value::as_i64) {
        match uuid_de_id(conn, "propriedades", id)? {
            Some(u) => {
                out.insert("agrupar_por".into(), Value::String(u));
            }
            None => {
                out.remove("agrupar_por");
            }
        }
    }

    if let Some(arr) = obj.get("colunas").and_then(Value::as_array) {
        let mut cols = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(id) = v.as_i64() {
                if let Some(u) = uuid_de_id(conn, "propriedades", id)? {
                    cols.push(Value::String(u));
                }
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
                match uuid_de_id(conn, "propriedades", id)? {
                    Some(u) => u,
                    None => continue,
                }
            } else {
                k.clone()
            };
            novas.insert(nova_chave, v.clone());
        }
        out.insert("larguras".into(), Value::Object(novas));
    }

    if let Some(ord) = obj.get("ordenar").and_then(Value::as_object) {
        let mut nova_ord = ord.clone();
        let mut remover_ordenar = false;
        if let Some(p) = ord.get("prop") {
            let prop_id = p
                .as_i64()
                .or_else(|| p.as_str().and_then(|s| s.parse::<i64>().ok()));
            if let Some(id) = prop_id {
                match uuid_de_id(conn, "propriedades", id)? {
                    Some(u) => {
                        nova_ord.insert("prop".into(), Value::String(u));
                    }
                    None => {
                        remover_ordenar = true;
                    }
                }
            }
        }
        if remover_ordenar {
            out.remove("ordenar");
        } else {
            out.insert("ordenar".into(), Value::Object(nova_ord));
        }
    }

    if let Some(arvore) = obj.get("arvore").and_then(Value::as_object) {
        let mut nova_arvore = arvore.clone();
        let mut remover_arvore = false;
        if let Some(id) = arvore.get("prop").and_then(Value::as_i64) {
            match uuid_de_id(conn, "propriedades", id)? {
                Some(u) => {
                    nova_arvore.insert("prop".into(), Value::String(u));
                }
                None => {
                    remover_arvore = true;
                }
            }
        }
        if remover_arvore {
            out.remove("arvore");
        } else {
            out.insert("arvore".into(), Value::Object(nova_arvore));
        }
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

/// Traduz `visoes.config` de UUIDs para IDs locais, descartando referências tombstoned/podadas (C2).
pub(crate) fn visao_config_para_local_tolerante(
    conn: &Connection,
    config: &Value,
    op_hlc: Option<&str>,
) -> ResTrad<Value> {
    let Some(obj) = config.as_object() else {
        return Ok(config.clone());
    };
    let mut out = obj.clone();

    if let Some(u) = obj.get("agrupar_por").and_then(Value::as_str) {
        match resolver_id_tolerante(conn, "propriedades", u, op_hlc)? {
            Some(id) => {
                out.insert("agrupar_por".into(), json!(id));
            }
            None => {
                out.remove("agrupar_por");
            }
        }
    }

    if let Some(arr) = obj.get("colunas").and_then(Value::as_array) {
        let mut cols = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(u) = v.as_str() {
                if let Some(id) = resolver_id_tolerante(conn, "propriedades", u, op_hlc)? {
                    cols.push(json!(id));
                }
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
                match resolver_id_tolerante(conn, "propriedades", k, op_hlc)? {
                    Some(id) => id.to_string(),
                    None => continue,
                }
            };
            novas.insert(nova_chave, v.clone());
        }
        out.insert("larguras".into(), Value::Object(novas));
    }

    if let Some(ord) = obj.get("ordenar").and_then(Value::as_object) {
        let mut nova_ord = ord.clone();
        let mut remover_ordenar = false;
        if let Some(s) = ord.get("prop").and_then(Value::as_str) {
            if !COLUNAS_FIXAS_VISAO.contains(&s) {
                match resolver_id_tolerante(conn, "propriedades", s, op_hlc)? {
                    Some(id) => {
                        nova_ord.insert("prop".into(), json!(id));
                    }
                    None => {
                        remover_ordenar = true;
                    }
                }
            }
        }
        if remover_ordenar {
            out.remove("ordenar");
        } else {
            out.insert("ordenar".into(), Value::Object(nova_ord));
        }
    }

    if let Some(arvore) = obj.get("arvore").and_then(Value::as_object) {
        let mut nova_arvore = arvore.clone();
        let mut remover_arvore = false;
        if let Some(u) = arvore.get("prop").and_then(Value::as_str) {
            match resolver_id_tolerante(conn, "propriedades", u, op_hlc)? {
                Some(id) => {
                    nova_arvore.insert("prop".into(), json!(id));
                }
                None => {
                    remover_arvore = true;
                }
            }
        }
        if remover_arvore {
            out.remove("arvore");
        } else {
            out.insert("arvore".into(), Value::Object(nova_arvore));
        }
    }

    if let Some(secoes) = obj.get("secoes").and_then(Value::as_array) {
        let mut novas_secoes = Vec::with_capacity(secoes.len());
        for s in secoes {
            if let Some(sec_obj) = s.as_object() {
                let mut nova_sec = sec_obj.clone();
                if let Some(filtro) = sec_obj.get("filtro") {
                    nova_sec.insert(
                        "filtro".into(),
                        visao_filtro_para_local_tolerante(conn, filtro, op_hlc)?,
                    );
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
    visao_config_para_local_tolerante(conn, config, None)
}

// ---------- helpers puros de sanitização de referências locais (C1 / C2) ----------

/// Remove chaves numéricas de propriedade de um objeto JSON (`itens.props`, `itens.props_hlc`, `modelos.props`).
/// Retorna `true` se o objeto foi modificado.
pub(crate) fn limpar_props_json(val: &mut Value, rem_prop: &impl Fn(i64) -> bool) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let antes = obj.len();
    obj.retain(|k, _| match k.parse::<i64>() {
        Ok(id) => !rem_prop(id),
        Err(_) => true,
    });
    obj.len() != antes
}

/// Remove referências a `tipo_id` e `prop_id` em `propriedades.config`.
/// Retorna `true` se o JSON foi modificado.
pub(crate) fn limpar_refs_prop_config(
    val: &mut Value,
    rem_tipo: &impl Fn(i64) -> bool,
    rem_prop: &impl Fn(i64) -> bool,
) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut mudou = false;

    if let Some(arr) = obj.get_mut("tipos").and_then(Value::as_array_mut) {
        let antes = arr.len();
        arr.retain(|v| v.as_i64().is_none_or(|id| !rem_tipo(id)));
        if arr.len() != antes {
            mudou = true;
        }
    }

    if obj
        .get("relacao")
        .and_then(Value::as_i64)
        .is_some_and(rem_prop)
    {
        obj.remove("relacao");
        mudou = true;
    }

    if obj
        .get("ordenar")
        .and_then(Value::as_i64)
        .is_some_and(rem_prop)
    {
        obj.remove("ordenar");
        mudou = true;
    }

    mudou
}

/// Remove referências a `tipo_id` e `prop_id` em `visoes.filtro`.
/// Retorna `true` se o JSON foi modificado.
pub(crate) fn limpar_refs_visao_filtro(
    val: &mut Value,
    rem_tipo: &impl Fn(i64) -> bool,
    rem_prop: &impl Fn(i64) -> bool,
) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut mudou = false;

    if let Some(arr) = obj.get_mut("tipos").and_then(Value::as_array_mut) {
        let antes = arr.len();
        arr.retain(|v| v.as_i64().is_none_or(|id| !rem_tipo(id)));
        if arr.len() != antes {
            mudou = true;
        }
    }

    if let Some(props) = obj.get_mut("props") {
        if limpar_props_json(props, rem_prop) {
            mudou = true;
        }
    }

    if let Some(datas) = obj.get_mut("datas") {
        if limpar_props_json(datas, rem_prop) {
            mudou = true;
        }
    }

    if let Some(arr) = obj.get_mut("livres").and_then(Value::as_array_mut) {
        let antes = arr.len();
        arr.retain(|v| v.as_i64().is_none_or(|id| !rem_prop(id)));
        if arr.len() != antes {
            mudou = true;
        }
    }

    mudou
}

/// Remove referências a `tipo_id` e `prop_id` em `visoes.config` (incluindo `secoes[].filtro`).
/// Retorna `true` se o JSON foi modificado.
pub(crate) fn limpar_refs_visao_config(
    val: &mut Value,
    rem_tipo: &impl Fn(i64) -> bool,
    rem_prop: &impl Fn(i64) -> bool,
) -> bool {
    let Some(obj) = val.as_object_mut() else {
        return false;
    };
    let mut mudou = false;

    if obj
        .get("agrupar_por")
        .and_then(Value::as_i64)
        .is_some_and(rem_prop)
    {
        obj.remove("agrupar_por");
        mudou = true;
    }

    if let Some(arr) = obj.get_mut("colunas").and_then(Value::as_array_mut) {
        let antes = arr.len();
        arr.retain(|v| v.as_i64().is_none_or(|id| !rem_prop(id)));
        if arr.len() != antes {
            mudou = true;
        }
    }

    if let Some(larguras) = obj.get_mut("larguras") {
        if limpar_props_json(larguras, rem_prop) {
            mudou = true;
        }
    }

    let remover_ordenar = obj
        .get("ordenar")
        .and_then(Value::as_object)
        .and_then(|ord| ord.get("prop"))
        .and_then(|p| {
            p.as_i64()
                .or_else(|| p.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .is_some_and(rem_prop);
    if remover_ordenar {
        obj.remove("ordenar");
        mudou = true;
    }

    let remover_arvore = obj
        .get("arvore")
        .and_then(Value::as_object)
        .and_then(|arv| arv.get("prop"))
        .and_then(Value::as_i64)
        .is_some_and(rem_prop);
    if remover_arvore {
        obj.remove("arvore");
        mudou = true;
    }

    if let Some(secoes) = obj.get_mut("secoes").and_then(Value::as_array_mut) {
        for s in secoes.iter_mut() {
            if let Some(filtro) = s.as_object_mut().and_then(|sec| sec.get_mut("filtro")) {
                if limpar_refs_visao_filtro(filtro, rem_tipo, rem_prop) {
                    mudou = true;
                }
            }
        }
    }

    mudou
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
/// - remove as chaves transitórias/locais `"importar"` e `"companion_permitido"`;
/// - traduz `equipe_ignorada` (`"<tarefa_id>:<seq>"` → `"<tarefa_uuid>:<seq>"`).
pub fn conversa_estado_para_uuid(conn: &Connection, estado: &Value) -> ResTrad<Value> {
    let Some(obj) = estado.as_object() else {
        return Ok(estado.clone());
    };
    let mut out = obj.clone();
    out.remove("importar");
    out.remove("companion_permitido");

    if let Some(arr) = obj.get("equipe_ignorada").and_then(Value::as_array) {
        let mut traduzidas = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(s) = v.as_str() {
                if let Some((id_str, seq_str)) = s.rsplit_once(':') {
                    if let Ok(id) = id_str.parse::<i64>() {
                        if let Some(uuid) = uuid_de_id(conn, "conversa_tarefas", id)? {
                            traduzidas.push(Value::String(format!("{uuid}:{seq_str}")));
                        }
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

/// Traduz `conversas.estado` recebido da rede para IDs locais (`equipe_ignorada`),
/// descartando chaves estritamente locais como `"companion_permitido"`.
/// Nunca bloqueia a conversa pai em `sync_inbox` esperando `conversa_tarefas` (evita ciclo
/// pai ↔ tarefa e entradas órfãs de tarefas apagadas): tarefas ausentes são descartadas.
pub fn conversa_estado_para_local(conn: &Connection, estado: &Value) -> ResTrad<Value> {
    let Some(obj) = estado.as_object() else {
        return Ok(estado.clone());
    };
    let mut out = obj.clone();
    out.remove("companion_permitido");

    if let Some(arr) = obj.get("equipe_ignorada").and_then(Value::as_array) {
        let mut traduzidas = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(s) = v.as_str() {
                if let Some((uuid_str, seq_str)) = s.rsplit_once(':') {
                    if let Some(id) = id_de_uuid(conn, "conversa_tarefas", uuid_str)? {
                        traduzidas.push(Value::String(format!("{id}:{seq_str}")));
                    }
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
pub fn tarefa_pasta_para_rel(pasta_rel: &str, pasta_local: &str, workspace_dir: Option<&Path>) -> String {
    let candidato = if !pasta_rel.trim().is_empty() {
        caminho_para_relativo(pasta_rel, workspace_dir)
    } else if !pasta_local.trim().is_empty() {
        caminho_para_relativo(pasta_local, workspace_dir)
    } else {
        String::new()
    };
    if candidato == PREFIXO_PORTATIL || resto_portatil_barra(&candidato).is_some() {
        candidato
    } else {
        String::new()
    }
}

// ---------- conversa_eventos.dados ----------

const CAMPOS_CAMINHO_EVENTO: &[&str] = &["entrada_arquivo", "saida_arquivo", "caminho"];
const LISTAS_CAMINHO_EVENTO: &[&str] = &["anexos", "referencias"];

fn traduzir_caminhos_em_lista<F>(
    obj: &serde_json::Map<String, Value>,
    out: &mut serde_json::Map<String, Value>,
    campo: &str,
    mut f: F,
) -> ResTrad<()>
where
    F: FnMut(&str) -> ResTrad<String>,
{
    let Some(arr) = obj.get(campo).and_then(Value::as_array) else {
        return Ok(());
    };
    let mut novos = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(item_obj) = item.as_object() {
            let mut novo_obj = item_obj.clone();
            if let Some(s) = item_obj.get("caminho").and_then(Value::as_str) {
                novo_obj.insert("caminho".into(), Value::String(f(s)?));
            }
            novos.push(Value::Object(novo_obj));
        } else if let Some(s) = item.as_str() {
            novos.push(Value::String(f(s)?));
        } else {
            novos.push(item.clone());
        }
    }
    out.insert(campo.into(), Value::Array(novos));
    Ok(())
}

/// Traduz `conversa_eventos.dados` para formato de rede:
/// - `tarefas[].id` (`conversa_tarefas.id` → `uuid`) em eventos `retorno` (ou que contenham `tarefas`);
/// - campos de caminho (`entrada_arquivo`, `saida_arquivo`, `caminho`, `anexos[].caminho`, `referencias[].caminho`, `imagens[]`)
///   para `@bancada/...` quando internos à bancada.
pub fn evento_dados_para_uuid(
    conn: &Connection,
    tipo: &str,
    dados: &Value,
    workspace_dir: Option<&Path>,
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
                        if let Some(uuid) = uuid_de_id(conn, "conversa_tarefas", id)? {
                            novo_t.insert("id".into(), Value::String(uuid));
                        } else {
                            novo_t.remove("id");
                        }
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
            out.insert(campo.into(), Value::String(caminho_para_relativo(s, workspace_dir)));
        }
    }

    for &campo in LISTAS_CAMINHO_EVENTO {
        traduzir_caminhos_em_lista(obj, &mut out, campo, |s| Ok(caminho_para_relativo(s, workspace_dir)))?;
    }

    if let Some(imagens) = obj.get("imagens").and_then(Value::as_array) {
        let mut novas = Vec::with_capacity(imagens.len());
        for img in imagens {
            if let Some(s) = img.as_str() {
                novas.push(Value::String(caminho_para_relativo(s, workspace_dir)));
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
    workspace_dir: Option<&Path>,
) -> ResTrad<Value> {
    evento_dados_para_local_tolerante(conn, tipo, dados, workspace_dir, None)
}

/// Traduz `conversa_eventos.dados` recebido da rede para IDs e caminhos locais de forma
/// tolerante a tarefas já apagadas/podadas (`sync_tombstones` / `poda_cutoff_hlc`), removendo
/// `tarefas[].id` órfão em vez de prender o evento em `sync_inbox` (N2).
pub(crate) fn evento_dados_para_local_tolerante(
    conn: &Connection,
    tipo: &str,
    dados: &Value,
    workspace_dir: Option<&Path>,
    op_hlc: Option<&str>,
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
                        match resolver_id_tolerante(conn, "conversa_tarefas", u, op_hlc)? {
                            Some(id) => {
                                novo_t.insert("id".into(), json!(id));
                            }
                            None => {
                                novo_t.remove("id");
                            }
                        }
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
            out.insert(campo.into(), Value::String(relativo_para_local(s, workspace_dir)?));
        }
    }

    for &campo in LISTAS_CAMINHO_EVENTO {
        traduzir_caminhos_em_lista(obj, &mut out, campo, |s| relativo_para_local(s, workspace_dir))?;
    }

    if let Some(imagens) = obj.get("imagens").and_then(Value::as_array) {
        let mut novas = Vec::with_capacity(imagens.len());
        for img in imagens {
            if let Some(s) = img.as_str() {
                novas.push(Value::String(relativo_para_local(s, workspace_dir)?));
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
        let workspace = Path::new("/home/paulo/atelier/trabalho");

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
            tarefa_pasta_para_rel("", "/home/paulo/atelier/trabalho/itens/abc", Some(workspace)),
            "@bancada/itens/abc"
        );
        assert_eq!(
            tarefa_pasta_para_rel("", "/home/paulo/outro-repo", Some(workspace)),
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
        let dados_rede = evento_dados_para_uuid(&conn, "retorno", &dados, Some(workspace)).unwrap();
        assert_eq!(dados_rede["tarefas"][0]["id"], json!("uuid-tarefa-40"));
        assert_eq!(dados_rede["entrada_arquivo"], json!("@bancada/conversas/uuid-conv-30/in.txt"));
        assert_eq!(dados_rede["saida_arquivo"], json!("@bancada/conversas/uuid-conv-30/out.txt"));
        assert_eq!(dados_rede["caminho"], json!(""));
        assert_eq!(
            dados_rede["anexos"][0]["caminho"],
            json!("@bancada/conversas/uuid-conv-30/anexos/anexo-1234.png")
        );
        assert_eq!(
            dados_rede["imagens"][0],
            json!("@bancada/conversas/uuid-conv-30/anexos/img.png")
        );

        let dados_local = evento_dados_para_local(&conn, "retorno", &dados_rede, Some(workspace)).unwrap();
        assert_eq!(dados_local["tarefas"][0]["id"], json!(40));
        assert_eq!(
            dados_local["entrada_arquivo"],
            json!(workspace.join("conversas/uuid-conv-30/in.txt").to_string_lossy().as_ref())
        );
        assert_eq!(dados_local["caminho"], json!(""));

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

        let workspace = Path::new("/home/paulo/atelier/trabalho");
        for malicioso in [
            "@bancada/../../etc/passwd",
            "@bancada/conversas/../../../etc/shadow",
            "@bancada/C:/Windows/System32",
            "@bancada//etc/passwd",
            "@bancada/arquivo.txt:stream",
            "@bancada\\..\\segredo",
        ] {
            let r = relativo_para_local(malicioso, Some(workspace));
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
            ""
        );
        assert_eq!(
            caminho_para_relativo("/etc/passwd", Some(workspace)),
            ""
        );
        assert_eq!(
            caminho_para_relativo(r"\\servidor\share\segredo.txt", Some(win_dir)),
            ""
        );
        assert_eq!(
            relativo_para_local("/etc/passwd", Some(workspace)).unwrap(),
            ""
        );
        assert_eq!(
            relativo_para_local(r"C:\Users\outro\doc.md", Some(workspace)).unwrap(),
            ""
        );
    }

    #[test]
    fn c1_saida_descarta_referencias_orfas_sem_falhar() {
        let conn = banco_teste();
        let p1 = exigir_uuid_de_id(&conn, "propriedades", 1).unwrap();
        let t1 = exigir_uuid_de_id(&conn, "tipos", 1).unwrap();

        // props e props_hlc com propriedade 999 inexistente
        let props_rede = props_para_uuid(&conn, &json!({ "1": "A fazer", "999": "orfao" })).unwrap();
        assert_eq!(props_rede, json!({ p1.clone(): "A fazer" }));

        let phlc_rede = props_hlc_para_uuid(&conn, &json!({ "1": "h1", "999": "h2" })).unwrap();
        assert_eq!(phlc_rede, json!({ p1.clone(): "h1" }));

        // prop_config com tipo 888 e props 998/999 inexistentes
        let cfg_rede = prop_config_para_uuid(
            &conn,
            &json!({ "tipos": [1, 888], "relacao": 998, "ordenar": 999, "inverso": "Filhos" }),
        )
        .unwrap();
        assert_eq!(cfg_rede["tipos"], json!([t1.clone()]));
        assert!(cfg_rede.get("relacao").is_none());
        assert!(cfg_rede.get("ordenar").is_none());
        assert_eq!(cfg_rede["inverso"], json!("Filhos"));

        // visao_filtro e visao_config com refs órfãs
        let f_rede = visao_filtro_para_uuid(
            &conn,
            &json!({
                "tipos": [1, 888],
                "props": { "1": ["A fazer"], "999": ["X"] },
                "datas": { "999": { "modo": "hoje" } },
                "livres": [1, 999]
            }),
        )
        .unwrap();
        assert_eq!(f_rede["tipos"], json!([t1]));
        assert_eq!(f_rede["props"], json!({ p1.clone(): ["A fazer"] }));
        assert_eq!(f_rede["datas"], json!({}));
        assert_eq!(f_rede["livres"], json!([p1.clone()]));

        let vc_rede = visao_config_para_uuid(
            &conn,
            &json!({
                "agrupar_por": 999,
                "colunas": [1, 999],
                "larguras": { "titulo": 200, "1": 120, "999": 80 },
                "ordenar": { "prop": 999, "asc": true },
                "arvore": { "prop": 999, "sentido": "aponta" },
                "secoes": [{ "titulo": "S", "filtro": { "tipos": [888], "props": { "999": ["Z"] } } }]
            }),
        )
        .unwrap();
        assert!(vc_rede.get("agrupar_por").is_none());
        assert_eq!(vc_rede["colunas"], json!([p1.clone()]));
        assert_eq!(vc_rede["larguras"], json!({ "titulo": 200, p1: 120 }));
        assert!(vc_rede.get("ordenar").is_none());
        assert!(vc_rede.get("arvore").is_none());
        assert_eq!(vc_rede["secoes"][0]["filtro"]["tipos"], json!([]));
        assert_eq!(vc_rede["secoes"][0]["filtro"]["props"], json!({}));
    }

    #[test]
    fn path_traversal_fora_de_workspace_e_sanitizado_e_n2_orfaos_nao_falham() {
        let conn = banco_teste();
        let workspace = Path::new("/home/paulo/atelier/trabalho");

        // Path traversal fora de @bancada/ vira "" na saída e na entrada
        for malicioso in ["../x", "a/../../b", "..\\segredo", "sub/..", "C:foo"] {
            assert_eq!(caminho_para_relativo(malicioso, Some(workspace)), "", "saida: {malicioso}");
            assert_eq!(relativo_para_local(malicioso, Some(workspace)).unwrap(), "", "entrada: {malicioso}");
        }
        // Caminho relativo benigno continua passando
        assert_eq!(caminho_para_relativo("sub/arquivo.txt", Some(workspace)), "sub/arquivo.txt");
        assert_eq!(relativo_para_local("sub/arquivo.txt", Some(workspace)).unwrap(), "sub/arquivo.txt");

        // N2 saída: equipe_ignorada e retorno.tarefas[].id com tarefa órfã (999) não falham
        let est_rede = conversa_estado_para_uuid(
            &conn,
            &json!({ "equipe_ignorada": ["40:1", "999:2"] }),
        )
        .unwrap();
        assert_eq!(est_rede["equipe_ignorada"], json!(["uuid-tarefa-40:1"]));

        let ev_rede = evento_dados_para_uuid(
            &conn,
            "retorno",
            &json!({ "tarefas": [{ "id": 40, "titulo": "Viva" }, { "id": 999, "titulo": "Orfa" }] }),
            Some(workspace),
        )
        .unwrap();
        assert_eq!(ev_rede["tarefas"][0]["id"], json!("uuid-tarefa-40"));
        assert!(ev_rede["tarefas"][1].get("id").is_none());
        assert_eq!(ev_rede["tarefas"][1]["titulo"], json!("Orfa"));

        // N2 entrada: tarefa ausente em equipe_ignorada é descartada sem bloquear (evita ciclo pai <-> tarefa)
        let est_loc = conversa_estado_para_local(
            &conn,
            &json!({ "equipe_ignorada": ["uuid-tarefa-40:1", "uuid-tarefa-ausente:3"] }),
        )
        .unwrap();
        assert_eq!(est_loc["equipe_ignorada"], json!(["40:1"]));

        // N2 entrada: tarefa tombstoned em retorno.tarefas[].id remove id sem bloquear
        conn.execute(
            "INSERT INTO sync_tombstones (tabela, entidade_uuid, hlc, device_id, apagado_em) \
             VALUES ('conversa_tarefas', 'uuid-tarefa-morta', '0002-0000-dev', 'dev', '2026-01-01')",
            [],
        )
        .unwrap();
        let ev_loc = evento_dados_para_local_tolerante(
            &conn,
            "retorno",
            &json!({ "tarefas": [{ "id": "uuid-tarefa-40", "titulo": "Viva" }, { "id": "uuid-tarefa-morta", "titulo": "Morta" }] }),
            Some(workspace),
            Some("0002-0000-dev"),
        )
        .unwrap();
        assert_eq!(ev_loc["tarefas"][0]["id"], json!(40));
        assert!(ev_loc["tarefas"][1].get("id").is_none());
        assert_eq!(ev_loc["tarefas"][1]["titulo"], json!("Morta"));
    }

    #[test]
    fn evento_referencias_caminho_roundtrip_e_bloqueio_traversal() {
        let conn = banco_teste();
        let workspace = Path::new("/home/paulo/atelier/trabalho");

        let dados = json!({
            "tipo": "usuario",
            "texto": "Veja essa imagem",
            "referencias": [
                {
                    "tipo": "imagem",
                    "evento": 1,
                    "autor": "claude",
                    "caminho": "/home/paulo/atelier/trabalho/conversas/uuid-conv-30/imagem-abc.png",
                    "nome": "imagem-abc.png"
                },
                {
                    "tipo": "imagem",
                    "caminho": "/etc/passwd"
                },
                {
                    "tipo": "trecho",
                    "texto": "trecho sem caminho"
                }
            ]
        });

        let rede = evento_dados_para_uuid(&conn, "usuario", &dados, Some(workspace)).unwrap();
        assert_eq!(
            rede["referencias"][0]["caminho"],
            json!("@bancada/conversas/uuid-conv-30/imagem-abc.png")
        );
        assert_eq!(rede["referencias"][1]["caminho"], json!(""));
        assert!(rede["referencias"][2].get("caminho").is_none());

        let local = evento_dados_para_local(&conn, "usuario", &rede, Some(workspace)).unwrap();
        assert_eq!(
            local["referencias"][0]["caminho"],
            json!(workspace
                .join("conversas/uuid-conv-30/imagem-abc.png")
                .to_string_lossy()
                .as_ref())
        );
        assert_eq!(local["referencias"][1]["caminho"], json!(""));
        assert_eq!(local["referencias"][2]["texto"], json!("trecho sem caminho"));

        let local_tol =
            evento_dados_para_local_tolerante(&conn, "usuario", &rede, Some(workspace), None)
                .unwrap();
        assert_eq!(local_tol, local);

        // Bloqueia path traversal dentro de @bancada/ na entrada e sanitiza caminho externo
        for malicioso in ["@bancada/../../etc/passwd", "@bancada\\..\\segredo"] {
            let payload_malicioso = json!({
                "tipo": "usuario",
                "referencias": [{ "tipo": "imagem", "caminho": malicioso }]
            });
            let err = evento_dados_para_local(&conn, "usuario", &payload_malicioso, Some(workspace))
                .unwrap_err();
            assert!(
                matches!(err, ErroTraducao::Invalido(_)),
                "deveria rejeitar {malicioso}: {err:?}"
            );
        }

        let payload_externo = json!({
            "tipo": "usuario",
            "referencias": [{ "tipo": "imagem", "caminho": "/etc/shadow" }]
        });
        let loc_externo =
            evento_dados_para_local(&conn, "usuario", &payload_externo, Some(workspace)).unwrap();
        assert_eq!(loc_externo["referencias"][0]["caminho"], json!(""));
    }

    #[test]
    fn conversa_estado_remove_companion_permitido_na_ida_e_na_volta() {
        let conn = crate::db::abrir_em_memoria();
        let estado = json!({
            "companion_permitido": true,
            "importar": true,
            "orquestrar": true
        });
        let rede = conversa_estado_para_uuid(&conn, &estado).unwrap();
        assert!(rede.get("companion_permitido").is_none());
        assert!(rede.get("importar").is_none());
        assert_eq!(rede["orquestrar"], json!(true));

        let local = conversa_estado_para_local(&conn, &estado).unwrap();
        assert!(local.get("companion_permitido").is_none());
        assert_eq!(local["orquestrar"], json!(true));
    }
}
