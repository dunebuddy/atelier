//! Row-State Log (`sync_ops`), `objeto_tag`, `props_hlc`, `contexto_causal`,
//! tombstones, poda e compactação (§§5.2, 5.3, 6.2).

use crate::db::{self, Erro, Res};
use crate::sync::identidade::{Autor, DeviceLocal, agora_ms, avancar_hlc};
use crate::sync::tradutor::{
    self, ErroTraducao, ResTrad, caminho_para_relativo, conversa_estado_para_uuid,
    evento_dados_para_uuid, exigir_uuid_de_id, prop_config_para_uuid, props_hlc_para_uuid,
    props_para_uuid, tarefa_pasta_para_rel, tipo_prop_chave_para_uuid, versao_alvo_para_uuid,
    visao_config_para_uuid, visao_filtro_para_uuid,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::Path;
use uuid::Uuid;

/// Identificador local de uma linha em uma das 13 tabelas sincronizáveis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChaveLocal {
    /// Tabelas com chave primária `id INTEGER`.
    Id(i64),
    /// Tabelas com chave primária composta: `tipo_propriedades(tipo_id, propriedade_id)`
    /// ou `conversa_eventos(conversa_id, seq)`.
    Par(i64, i64),
    /// Tabelas com chave primária textual UUID (`sync_arquivos.arquivo_uuid`).
    Uuid(String),
}

impl From<i64> for ChaveLocal {
    fn from(id: i64) -> Self {
        ChaveLocal::Id(id)
    }
}

impl From<(i64, i64)> for ChaveLocal {
    fn from((a, b): (i64, i64)) -> Self {
        ChaveLocal::Par(a, b)
    }
}

impl From<String> for ChaveLocal {
    fn from(uuid: String) -> Self {
        ChaveLocal::Uuid(uuid)
    }
}

impl From<&str> for ChaveLocal {
    fn from(uuid: &str) -> Self {
        ChaveLocal::Uuid(uuid.to_string())
    }
}

impl ChaveLocal {
    fn exigir_id(&self, tabela: &str) -> ResTrad<i64> {
        match self {
            ChaveLocal::Id(id) => Ok(*id),
            ChaveLocal::Par(..) | ChaveLocal::Uuid(_) => Err(ErroTraducao::Invalido(format!(
                "tabela {tabela} exige ChaveLocal::Id"
            ))),
        }
    }

    fn exigir_par(&self, tabela: &str) -> ResTrad<(i64, i64)> {
        match self {
            ChaveLocal::Par(a, b) => Ok((*a, *b)),
            ChaveLocal::Id(_) | ChaveLocal::Uuid(_) => Err(ErroTraducao::Invalido(format!(
                "tabela {tabela} exige ChaveLocal::Par"
            ))),
        }
    }

    fn exigir_uuid(&self, tabela: &str) -> ResTrad<&str> {
        match self {
            ChaveLocal::Uuid(u) if !u.trim().is_empty() => Ok(u.as_str()),
            ChaveLocal::Uuid(_) => Err(ErroTraducao::Invalido(format!(
                "tabela {tabela} exige ChaveLocal::Uuid não vazio"
            ))),
            ChaveLocal::Id(_) | ChaveLocal::Par(..) => Err(ErroTraducao::Invalido(format!(
                "tabela {tabela} exige ChaveLocal::Uuid"
            ))),
        }
    }
}

/// Campos aditivos opcionais de aposentadoria no registro sincronizado de `conversas`.
/// Omitidos no JSON quando `None` para preservar compatibilidade total com v0.7.5.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct CamposAposentadoriaConversa {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aposentada_em: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aposentada_zip: Option<String>,
}

/// Verifica de forma segura se a tabela `conversas` já possui as colunas `aposentada_em` e `aposentada_zip`.
pub(crate) fn conversas_tem_colunas_aposentadoria(conn: &Connection) -> bool {
    let mut tem_em = false;
    let mut tem_zip = false;
    if let Ok(mut st) = conn.prepare("PRAGMA table_info(conversas)") {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(1)) {
            for col in rows.flatten() {
                if col == "aposentada_em" {
                    tem_em = true;
                } else if col == "aposentada_zip" {
                    tem_zip = true;
                }
            }
        }
    }
    tem_em && tem_zip
}

#[cfg(test)]
pub(crate) fn garantir_colunas_aposentadoria(conn: &Connection) {
    if !conversas_tem_colunas_aposentadoria(conn) {
        let _ = conn.execute("ALTER TABLE conversas ADD COLUMN aposentada_em TEXT", []);
        let _ = conn.execute("ALTER TABLE conversas ADD COLUMN aposentada_zip TEXT", []);
    }
}

/// Operação registrada no Row-State Log (`sync_ops`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SyncOp {
    pub seq: i64,
    pub op_id: String,
    pub device_id: String,
    pub hlc: String,
    pub tabela: String,
    pub entidade_uuid: String,
    pub objeto_tag: Vec<u8>,
    pub tipo_op: String,
    pub contexto_causal: Value,
    pub payload: Value,
    pub autor: Autor,
    pub assinatura: Option<Vec<u8>>,
    pub origem: String,
    pub criado_em: String,
}

/// Calcula o identificador opaco `objeto_tag = BLAKE3_keyed(chave_escopo, "{tabela}\0{entidade_uuid}")`.
pub fn calcular_objeto_tag(
    chave_escopo: &[u8; 32],
    tabela: &str,
    entidade_uuid: &str,
) -> [u8; 32] {
    let entrada = format!("{tabela}\0{entidade_uuid}");
    *blake3::keyed_hash(chave_escopo, entrada.as_bytes()).as_bytes()
}

/// Deriva a chave local de 32 bytes para `objeto_tag` a partir de `bancada_id` em `sync_meta`
/// (na Fatia 2/3 poderá ser substituída pela chave de escopo `K_bancada_vN`).
pub fn chave_tag_local(conn: &Connection) -> Res<[u8; 32]> {
    let workspace_id: Option<String> = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = ?1", [crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL], |r| r.get(0))
        .optional()?;
    let id = workspace_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Erro::Invalido("bancada_id ausente em sync_meta".into()))?;
    Ok(*blake3::hash(id.as_bytes()).as_bytes())
}

// ---------- serialização Row-State por tabela ----------

fn parse_json(texto: &str, padrao: Value) -> Value {
    serde_json::from_str(texto).unwrap_or(padrao)
}

fn parse_json_opt(texto: Option<String>) -> Value {
    match texto {
        Some(s) if !s.trim().is_empty() => serde_json::from_str(&s).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// Funde na serialização de `itens.props` quaisquer relações pendentes de hidratação em
/// `sync_inbox` (`op_id LIKE 'rel:%'`) pertencentes a `item_uuid` cujo HLC seja `>=` ao
/// `props_hlc` atual da propriedade. Assim, editar outro campo do item antes do alvo chegar
/// nunca emite `[]`/`null` sobrescrevendo a relação pendente (N1).
fn fundir_relacoes_pendentes_na_serializacao(
    conn: &Connection,
    item_uuid: &str,
    props: &mut Value,
    props_hlc: &Value,
) -> ResTrad<()> {
    let Some(props_map) = props.as_object_mut() else {
        return Ok(());
    };
    let phlc_map = props_hlc.as_object();

    let pendentes_raw: Vec<String> = conn
        .prepare("SELECT op_json FROM sync_inbox WHERE op_id LIKE 'rel:%' ORDER BY hlc ASC, op_id ASC")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;

    for op_json in pendentes_raw {
        let Ok(hid_op) = serde_json::from_str::<SyncOp>(&op_json) else {
            continue;
        };
        if hid_op.tipo_op != "hidratar_relacao" {
            continue;
        }
        let p = &hid_op.payload;
        let alvo_item = p
            .get("item_uuid")
            .and_then(Value::as_str)
            .unwrap_or(&hid_op.entidade_uuid);
        if alvo_item != item_uuid {
            continue;
        }
        let Some(prop_uuid) = p.get("prop_uuid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(alvo_uuid) = p.get("alvo_uuid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };

        let prop_info: Option<(String, String)> = conn
            .query_row(
                "SELECT especie, config FROM propriedades WHERE uuid = ?1",
                [prop_uuid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((especie, config_str)) = prop_info else {
            continue;
        };
        if especie != "relacao" {
            continue;
        }

        let h_atual = phlc_map
            .and_then(|m| m.get(prop_uuid))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        if !h_atual.is_empty() {
            let cmp = crate::sync::identidade::comparar_lww(
                &hid_op.hlc,
                &hid_op.device_id,
                h_atual,
                crate::sync::identidade::device_de_hlc(h_atual),
            );
            if cmp == std::cmp::Ordering::Less {
                continue;
            }
        }

        let cfg: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
        let um_so = cfg.get("um_so").and_then(Value::as_bool).unwrap_or(false);

        if um_so {
            let vazio = match props_map.get(prop_uuid) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.trim().is_empty(),
                Some(Value::Array(a)) => a.is_empty(),
                _ => false,
            };
            if vazio {
                props_map.insert(prop_uuid.to_string(), Value::String(alvo_uuid.to_string()));
            }
        } else {
            let mut lista: Vec<String> = match props_map.get(prop_uuid) {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|v| {
                        v.as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .collect(),
                Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
                _ => Vec::new(),
            };
            if !lista.iter().any(|s| s == alvo_uuid) {
                lista.push(alvo_uuid.to_string());
            }
            props_map.insert(
                prop_uuid.to_string(),
                Value::Array(lista.into_iter().map(Value::String).collect()),
            );
        }
    }

    Ok(())
}

/// Serializa o estado completo (Row-State) de uma entidade em qualquer uma das 12 tabelas
/// de domínio, traduzindo todas as chaves e referências para UUIDs e caminhos `@bancada/...`.
///
/// Retorna `(entidade_uuid, payload_json)`.
pub fn serializar_entidade(
    conn: &Connection,
    tabela: &str,
    chave_local: ChaveLocal,
    workspace_dir: Option<&Path>,
) -> ResTrad<(String, Value)> {
    match tabela {
        "tipos" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, nome, icone, cor, ordem, criado_em, hlc, apagado_em \
                     FROM tipos WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, Option<String>>(7)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| ErroTraducao::Banco(Erro::NaoEncontrado(format!("tipos id={id}"))))?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("tipos id={id} sem uuid"))
            })?;
            let payload = json!({
                "uuid": uuid,
                "nome": row.1,
                "icone": row.2,
                "cor": row.3,
                "ordem": row.4,
                "criado_em": row.5,
                "hlc": row.6,
                "apagado_em": row.7,
            });
            Ok((uuid, payload))
        }

        "propriedades" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, nome, especie, opcoes, config, criado_em, hlc, apagado_em \
                     FROM propriedades WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, Option<String>>(7)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("propriedades id={id}")))
                })?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("propriedades id={id} sem uuid"))
            })?;
            let opcoes = parse_json(&row.3, json!([]));
            let config = prop_config_para_uuid(conn, &parse_json(&row.4, json!({})))?;
            let payload = json!({
                "uuid": uuid,
                "nome": row.1,
                "especie": row.2,
                "opcoes": opcoes,
                "config": config,
                "criado_em": row.5,
                "hlc": row.6,
                "apagado_em": row.7,
            });
            Ok((uuid, payload))
        }

        "tipo_propriedades" => {
            let (tipo_id, prop_id) = chave_local.exigir_par(tabela)?;
            let row = conn
                .query_row(
                    "SELECT ordem, opcoes, hlc, apagado_em \
                     FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2",
                    params![tipo_id, prop_id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!(
                        "tipo_propriedades ({tipo_id}, {prop_id})"
                    )))
                })?;
            let tipo_uuid = exigir_uuid_de_id(conn, "tipos", tipo_id)?;
            let prop_uuid = exigir_uuid_de_id(conn, "propriedades", prop_id)?;
            let chave = tipo_prop_chave_para_uuid(conn, tipo_id, prop_id)?;
            let payload = json!({
                "tipo_uuid": tipo_uuid,
                "propriedade_uuid": prop_uuid,
                "ordem": row.0,
                "opcoes": parse_json_opt(row.1),
                "hlc": row.2,
                "apagado_em": row.3,
            });
            Ok((chave, payload))
        }

        "modelos" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, tipo_id, nome, titulo, corpo, props, padrao, criado_em, hlc, apagado_em \
                     FROM modelos WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, i64>(6)? != 0,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, Option<String>>(9)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("modelos id={id}")))
                })?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("modelos id={id} sem uuid"))
            })?;
            let tipo_uuid = exigir_uuid_de_id(conn, "tipos", row.1)?;
            let props = props_para_uuid(conn, &parse_json(&row.5, json!({})))?;
            let payload = json!({
                "uuid": uuid,
                "tipo_uuid": tipo_uuid,
                "nome": row.2,
                "titulo": row.3,
                "corpo": row.4,
                "props": props,
                "padrao": row.6,
                "criado_em": row.7,
                "hlc": row.8,
                "apagado_em": row.9,
            });
            Ok((uuid, payload))
        }

        "itens" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, codigo, titulo, tipo_id, corpo, pasta, props, props_hlc, favorito, \
                            criado_em, atualizado_em, apagado_em, hlc, autor_json \
                     FROM itens WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, i64>(8)? != 0,
                            r.get::<_, String>(9)?,
                            r.get::<_, String>(10)?,
                            r.get::<_, Option<String>>(11)?,
                            r.get::<_, String>(12)?,
                            r.get::<_, String>(13)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| ErroTraducao::Banco(Erro::NaoEncontrado(format!("itens id={id}"))))?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("itens id={id} sem uuid"))
            })?;
            let tipo_uuid = match row.3 {
                Some(tid) => Some(exigir_uuid_de_id(conn, "tipos", tid)?),
                None => None,
            };
            let pasta = row
                .5
                .map(|p| caminho_para_relativo(&p, workspace_dir))
                .filter(|s| !s.is_empty());
            let mut props = props_para_uuid(conn, &parse_json(&row.6, json!({})))?;
            let props_hlc = props_hlc_para_uuid(conn, &parse_json(&row.7, json!({})))?;
            fundir_relacoes_pendentes_na_serializacao(conn, &uuid, &mut props, &props_hlc)?;
            let autor_json = parse_json(&row.13, json!({}));
            let payload = json!({
                "uuid": uuid,
                "codigo": row.1,
                "titulo": row.2,
                "tipo_uuid": tipo_uuid,
                "corpo": row.4,
                "pasta": pasta,
                "props": props,
                "props_hlc": props_hlc,
                "favorito": row.8,
                "criado_em": row.9,
                "atualizado_em": row.10,
                "apagado_em": row.11,
                "hlc": row.12,
                "autor_json": autor_json,
            });
            Ok((uuid, payload))
        }

        "notas" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, item_id, texto, autor, criado_em, editado_em, apagado_em, hlc, autor_json \
                     FROM notas WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| ErroTraducao::Banco(Erro::NaoEncontrado(format!("notas id={id}"))))?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("notas id={id} sem uuid"))
            })?;
            let item_uuid = exigir_uuid_de_id(conn, "itens", row.1)?;
            let payload = json!({
                "uuid": uuid,
                "item_uuid": item_uuid,
                "texto": row.2,
                "autor": row.3,
                "criado_em": row.4,
                "editado_em": row.5,
                "apagado_em": row.6,
                "hlc": row.7,
                "autor_json": parse_json(&row.8, json!({})),
            });
            Ok((uuid, payload))
        }

        "visoes" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, nome, grupo, fixa, icone, ordem, layout, filtro, config, criado_em, hlc, apagado_em \
                     FROM visoes WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, i64>(3)? != 0,
                            r.get::<_, String>(4)?,
                            r.get::<_, i64>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, String>(9)?,
                            r.get::<_, String>(10)?,
                            r.get::<_, Option<String>>(11)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("visoes id={id}")))
                })?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("visoes id={id} sem uuid"))
            })?;
            let filtro = visao_filtro_para_uuid(conn, &parse_json(&row.7, json!({})))?;
            let config = visao_config_para_uuid(conn, &parse_json(&row.8, json!({})))?;
            let payload = json!({
                "uuid": uuid,
                "nome": row.1,
                "grupo": row.2,
                "fixa": row.3,
                "icone": row.4,
                "ordem": row.5,
                "layout": row.6,
                "filtro": filtro,
                "config": config,
                "criado_em": row.9,
                "hlc": row.10,
                "apagado_em": row.11,
            });
            Ok((uuid, payload))
        }

        "versoes" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, alvo, alvo_id, conteudo, autor, autor_json, conflito, conflito_origem, criado_em, hlc \
                     FROM versoes WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, i64>(6)? != 0,
                            r.get::<_, Option<String>>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, String>(9)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("versoes id={id}")))
                })?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("versoes id={id} sem uuid"))
            })?;
            let alvo_uuid = versao_alvo_para_uuid(conn, &row.1, row.2)?;
            let payload = json!({
                "uuid": uuid,
                "alvo": row.1,
                "alvo_uuid": alvo_uuid,
                "conteudo": row.3,
                "autor": row.4,
                "autor_json": parse_json(&row.5, json!({})),
                "conflito": row.6,
                "conflito_origem": row.7,
                "criado_em": row.8,
                "hlc": row.9,
            });
            Ok((uuid, payload))
        }

        "consultas" => {
            let id = chave_local.exigir_id(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, nome, sql, criado_em, atualizado_em, hlc, apagado_em \
                     FROM consultas WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, Option<String>>(6)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("consultas id={id}")))
                })?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("consultas id={id} sem uuid"))
            })?;
            let payload = json!({
                "uuid": uuid,
                "nome": row.1,
                "sql": row.2,
                "criado_em": row.3,
                "atualizado_em": row.4,
                "hlc": row.5,
                "apagado_em": row.6,
            });
            Ok((uuid, payload))
        }

        "conversas" => {
            let id = chave_local.exigir_id(tabela)?;
            // Campos estritamente locais (sessao, sessao_agente, cwd, yolo) NÃO são selecionados nem exportados.
            let row = conn
                .query_row(
                    "SELECT uuid, item_id, pai_id, titulo, titulo_manual, agente, estado, \
                            criada_em, atualizada_em, arquivada, hlc, apagado_em, autor_json, \
                            mandatario_device_id, mandatario_geracao, mandatario_turno_ativo, \
                            mandatario_turno_id, ultimo_os \
                     FROM conversas WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<i64>>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)? != 0,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, i64>(9)? != 0,
                            r.get::<_, String>(10)?,
                            r.get::<_, Option<String>>(11)?,
                            r.get::<_, String>(12)?,
                            r.get::<_, String>(13)?,
                            r.get::<_, i64>(14)?,
                            r.get::<_, String>(15)?,
                            r.get::<_, Option<String>>(16)?,
                            r.get::<_, String>(17)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("conversas id={id}")))
                })?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("conversas id={id} sem uuid"))
            })?;
            let item_uuid = match row.1 {
                Some(iid) => Some(exigir_uuid_de_id(conn, "itens", iid)?),
                None => None,
            };
            let pai_uuid = match row.2 {
                Some(pid) => Some(exigir_uuid_de_id(conn, "conversas", pid)?),
                None => None,
            };
            let estado = conversa_estado_para_uuid(conn, &parse_json(&row.6, json!({})))?;
            let aposentadoria = if conversas_tem_colunas_aposentadoria(conn) {
                conn.query_row(
                    "SELECT aposentada_em, aposentada_zip FROM conversas WHERE id = ?1",
                    [id],
                    |r| {
                        Ok(CamposAposentadoriaConversa {
                            aposentada_em: r
                                .get::<_, Option<String>>(0)?
                                .filter(|s| !s.trim().is_empty()),
                            aposentada_zip: r
                                .get::<_, Option<String>>(1)?
                                .filter(|s| !s.trim().is_empty()),
                        })
                    },
                )
                .optional()?
                .unwrap_or_default()
            } else {
                CamposAposentadoriaConversa::default()
            };
            let mut payload = json!({
                "uuid": uuid,
                "item_uuid": item_uuid,
                "pai_uuid": pai_uuid,
                "titulo": row.3,
                "titulo_manual": row.4,
                "agente": row.5,
                "estado": estado,
                "criada_em": row.7,
                "atualizada_em": row.8,
                "arquivada": row.9,
                "hlc": row.10,
                "apagado_em": row.11,
                "autor_json": parse_json(&row.12, json!({})),
                "mandatario_device_id": row.13,
                "mandatario_geracao": row.14,
                "mandatario_turno_ativo": row.15,
                "mandatario_turno_id": row.16,
                "ultimo_os": row.17,
            });
            if let (Some(dst), Ok(Value::Object(extras))) =
                (payload.as_object_mut(), serde_json::to_value(&aposentadoria))
            {
                for (k, v) in extras {
                    dst.insert(k, v);
                }
            }
            Ok((uuid, payload))
        }

        "conversa_eventos" => {
            let (conversa_id, seq) = chave_local.exigir_par(tabela)?;
            let row = conn
                .query_row(
                    "SELECT evento_uuid, tipo, dados, hora, mandatario_geracao, revisao, hlc, apagado_em, autor_json \
                     FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
                    params![conversa_id, seq],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, i64>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, Option<String>>(7)?,
                            r.get::<_, String>(8)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!(
                        "conversa_eventos ({conversa_id}, {seq})"
                    )))
                })?;
            let evento_uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("conversa_eventos ({conversa_id}, {seq}) sem evento_uuid"))
            })?;
            let conversa_uuid = exigir_uuid_de_id(conn, "conversas", conversa_id)?;
            let dados = evento_dados_para_uuid(conn, &row.1, &parse_json(&row.2, json!({})), workspace_dir)?;
            let payload = json!({
                "evento_uuid": evento_uuid,
                "conversa_uuid": conversa_uuid,
                "seq": seq,
                "tipo": row.1,
                "dados": dados,
                "hora": row.3,
                "mandatario_geracao": row.4,
                "revisao": row.5,
                "hlc": row.6,
                "apagado_em": row.7,
                "autor_json": parse_json(&row.8, json!({})),
            });
            Ok((evento_uuid, payload))
        }

        "conversa_tarefas" => {
            let id = chave_local.exigir_id(tabela)?;
            // `pasta` absoluta local NUNCA vai no payload; apenas `pasta_rel` normalizada (`@bancada/...` ou "").
            let row = conn
                .query_row(
                    "SELECT uuid, pai_id, conversa_id, evento, titulo, titulos, pedido, agente, modelo, \
                            esforco, esforco_aplicado, esforco_erro, motivo, pasta, pasta_rel, escreve, \
                            estado, vez, agora, mudou, espera, resultado, criada_em, comecou_em, terminou_em, \
                            hlc, apagado_em, executor_device_id \
                     FROM conversa_tarefas WHERE id = ?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, String>(9)?,
                            r.get::<_, String>(10)?,
                            r.get::<_, String>(11)?,
                            r.get::<_, String>(12)?,
                            r.get::<_, String>(13)?,
                            r.get::<_, String>(14)?,
                            r.get::<_, i64>(15)? != 0,
                            r.get::<_, String>(16)?,
                            r.get::<_, i64>(17)?,
                            r.get::<_, String>(18)?,
                            r.get::<_, i64>(19)?,
                            r.get::<_, Option<String>>(20)?,
                            r.get::<_, Option<String>>(21)?,
                            r.get::<_, String>(22)?,
                            r.get::<_, Option<String>>(23)?,
                            r.get::<_, Option<String>>(24)?,
                            r.get::<_, String>(25)?,
                            r.get::<_, Option<String>>(26)?,
                            r.get::<_, String>(27)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("conversa_tarefas id={id}")))
                })?;
            let uuid = row.0.filter(|s| !s.is_empty()).ok_or_else(|| {
                ErroTraducao::Invalido(format!("conversa_tarefas id={id} sem uuid"))
            })?;
            let pai_uuid = exigir_uuid_de_id(conn, "conversas", row.1)?;
            let conversa_uuid = exigir_uuid_de_id(conn, "conversas", row.2)?;
            let pasta_rel = tarefa_pasta_para_rel(&row.14, &row.13, workspace_dir);
            let payload = json!({
                "uuid": uuid,
                "pai_uuid": pai_uuid,
                "conversa_uuid": conversa_uuid,
                "evento": row.3,
                "titulo": row.4,
                "titulos": parse_json(&row.5, json!([])),
                "pedido": row.6,
                "agente": row.7,
                "modelo": row.8,
                "esforco": row.9,
                "esforco_aplicado": row.10,
                "esforco_erro": row.11,
                "motivo": row.12,
                "pasta_rel": pasta_rel,
                "escreve": row.15,
                "estado": row.16,
                "vez": row.17,
                "agora": row.18,
                "mudou": row.19,
                "espera": parse_json_opt(row.20),
                "resultado": row.21,
                "criada_em": row.22,
                "comecou_em": row.23,
                "terminou_em": row.24,
                "hlc": row.25,
                "apagado_em": row.26,
                "executor_device_id": row.27,
            });
            Ok((uuid, payload))
        }

        "sync_arquivos" => {
            let uuid = chave_local.exigir_uuid(tabela)?;
            // Colunas estritamente locais (`ultimo_sha256_sincronizado`, `estado_local`, `staging_baixados`)
            // NUNCA são selecionadas nem exportadas no payload P1.
            let row = conn
                .query_row(
                    "SELECT arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, \
                            chunks_json, executavel, modificado_em, hlc, device_id, apagado_em \
                     FROM sync_arquivos WHERE arquivo_uuid = ?1",
                    [uuid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, i64>(5)? != 0,
                            r.get::<_, Option<String>>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, Option<String>>(9)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("sync_arquivos uuid={uuid}")))
                })?;
            let chunks = parse_json(&row.4, json!([]));
            let payload = json!({
                "arquivo_uuid": row.0,
                "caminho_relativo": row.1,
                "tamanho_bytes": row.2,
                "sha256_total": row.3,
                "chunks": chunks,
                "executavel": row.5,
                "modificado_em": row.6,
                "hlc": row.7,
                "device_id": row.8,
                "apagado_em": row.9,
            });
            Ok((row.0, payload))
        }

        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE => {
            let uuid = chave_local.exigir_uuid(tabela)?;
            let row = conn
                .query_row(
                    "SELECT uuid, chave, nome, usado_em, arquivado_em, hlc, apagado_em \
                     FROM workspaces WHERE uuid = ?1",
                    [uuid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, Option<String>>(6)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| {
                    ErroTraducao::Banco(Erro::NaoEncontrado(format!("workspaces uuid={uuid}")))
                })?;
            let payload = json!({
                "uuid": row.0,
                "chave": row.1,
                "nome": row.2,
                "usado_em": row.3,
                "arquivado_em": row.4,
                "hlc": row.5,
                "apagado_em": row.6,
            });
            Ok((row.0, payload))
        }

        outra => Err(ErroTraducao::Invalido(format!(
            "tabela não suportada na serialização Row-State: {outra}"
        ))),
    }
}

// ---------- props_hlc diff ----------

/// Atualiza `props_hlc` **apenas** nas chaves adicionadas, alteradas ou removidas entre
/// `props_antes` e `props_depois`, preservando intactos os HLCs das demais propriedades.
pub fn atualizar_props_hlc_diff(
    props_antes: &Value,
    props_depois: &Value,
    props_hlc_atual: &Value,
    novo_hlc: &str,
) -> Value {
    let mut resultado: Map<String, Value> = props_hlc_atual
        .as_object()
        .cloned()
        .unwrap_or_default();

    let antes_vazio = Map::new();
    let depois_vazio = Map::new();
    let antes = props_antes.as_object().unwrap_or(&antes_vazio);
    let depois = props_depois.as_object().unwrap_or(&depois_vazio);

    // Chaves adicionadas ou alteradas
    for (k, v_depois) in depois {
        if antes.get(k) != Some(v_depois) {
            resultado.insert(k.clone(), Value::String(novo_hlc.to_string()));
        }
    }

    // Chaves removidas (mantém registro de HLC para vencer valores antigos no merge por propriedade)
    for k in antes.keys() {
        if !depois.contains_key(k) {
            resultado.insert(k.clone(), Value::String(novo_hlc.to_string()));
        }
    }

    Value::Object(resultado)
}

// ---------- operações atômicas no Row-State Log ----------

fn garantir_metadados_linha(
    conn: &Connection,
    tabela: &str,
    chave_local: &ChaveLocal,
    novo_hlc: &str,
    device_id: &str,
    autor_str: &str,
) -> Res<()> {
    let tem_autor_json = matches!(
        tabela,
        "itens" | "notas" | "versoes" | "conversas" | "conversa_eventos"
    );

    match tabela {
        "tipo_propriedades" => {
            let (tid, pid) = chave_local.exigir_par(tabela).map_err(Erro::from)?;
            conn.execute(
                "UPDATE tipo_propriedades SET hlc = ?1 WHERE tipo_id = ?2 AND propriedade_id = ?3",
                params![novo_hlc, tid, pid],
            )?;
        }
        "conversa_eventos" => {
            let (cid, seq) = chave_local.exigir_par(tabela).map_err(Erro::from)?;
            let novo_uuid = Uuid::new_v4().to_string();
            conn.execute(
                "UPDATE conversa_eventos \
                 SET hlc = ?1, \
                     evento_uuid = CASE WHEN evento_uuid IS NULL OR evento_uuid = '' THEN ?2 ELSE evento_uuid END, \
                     autor_json = CASE WHEN autor_json = '' OR autor_json = '{}' THEN ?3 ELSE autor_json END \
                 WHERE conversa_id = ?4 AND seq = ?5",
                params![novo_hlc, novo_uuid, autor_str, cid, seq],
            )?;
        }
        "sync_arquivos" => {
            let uuid = chave_local.exigir_uuid(tabela).map_err(Erro::from)?;
            conn.execute(
                "UPDATE sync_arquivos SET hlc = ?1, device_id = ?2 WHERE arquivo_uuid = ?3",
                params![novo_hlc, device_id, uuid],
            )?;
        }
        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE => {
            let uuid = chave_local.exigir_uuid(tabela).map_err(Erro::from)?;
            conn.execute(
                "UPDATE workspaces SET hlc = ?1 WHERE uuid = ?2",
                params![novo_hlc, uuid],
            )?;
        }
        "tipos" | "propriedades" | "modelos" | "itens" | "notas" | "visoes" | "versoes"
        | "consultas" | "conversas" | "conversa_tarefas" => {
            let id = chave_local.exigir_id(tabela).map_err(Erro::from)?;
            let novo_uuid = Uuid::new_v4().to_string();
            if tem_autor_json {
                let sql = format!(
                    "UPDATE {tabela} \
                     SET hlc = ?1, \
                         uuid = CASE WHEN uuid IS NULL OR uuid = '' THEN ?2 ELSE uuid END, \
                         autor_json = CASE WHEN autor_json = '' OR autor_json = '{{}}' THEN ?3 ELSE autor_json END \
                     WHERE id = ?4"
                );
                conn.execute(&sql, params![novo_hlc, novo_uuid, autor_str, id])?;
            } else {
                let sql = format!(
                    "UPDATE {tabela} \
                     SET hlc = ?1, \
                         uuid = CASE WHEN uuid IS NULL OR uuid = '' THEN ?2 ELSE uuid END \
                     WHERE id = ?3"
                );
                conn.execute(&sql, params![novo_hlc, novo_uuid, id])?;
            }
        }
        outra => {
            return Err(Erro::Invalido(format!("tabela não suportada no log: {outra}")));
        }
    }
    Ok(())
}

fn inserir_sync_op(
    conn: &Connection,
    device_id: &str,
    hlc: &str,
    tabela: &str,
    entidade_uuid: &str,
    tipo_op: &str,
    contexto_causal: Value,
    payload: Value,
    autor: &Autor,
    origem: &str,
) -> Res<SyncOp> {
    let chave_tag = chave_tag_local(conn)?;
    let objeto_tag = calcular_objeto_tag(&chave_tag, tabela, entidade_uuid).to_vec();
    let op_id = Uuid::new_v4().to_string();
    let criado_em = db::agora();
    let autor_str = serde_json::to_string(autor)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;

    conn.execute(
        "INSERT INTO sync_ops \
         (op_id, device_id, hlc, tabela, entidade_uuid, objeto_tag, tipo_op, contexto_causal, payload, autor_json, assinatura, origem, criado_em) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12)",
        params![
            op_id,
            device_id,
            hlc,
            tabela,
            entidade_uuid,
            objeto_tag,
            tipo_op,
            contexto_causal.to_string(),
            payload.to_string(),
            autor_str,
            origem,
            criado_em,
        ],
    )?;

    let seq = conn.last_insert_rowid();
    Ok(SyncOp {
        seq,
        op_id,
        device_id: device_id.to_string(),
        hlc: hlc.to_string(),
        tabela: tabela.to_string(),
        entidade_uuid: entidade_uuid.to_string(),
        objeto_tag,
        tipo_op: tipo_op.to_string(),
        contexto_causal,
        payload,
        autor: autor.clone(),
        assinatura: None,
        origem: origem.to_string(),
        criado_em,
    })
}

/// Registra atomicamente um `upsert` no Row-State Log (`sync_ops`), avançando o HLC,
/// atualizando `hlc` (e `uuid`/`autor_json` se faltarem) na linha e serializando a entidade.
#[allow(clippy::too_many_arguments)]
pub fn registrar_upsert(
    conn: &Connection,
    tabela: &str,
    chave_local: ChaveLocal,
    hlc_anterior: Option<&str>,
    device_anterior: Option<&str>,
    device: &DeviceLocal,
    autor: &Autor,
    workspace_dir: Option<&Path>,
) -> Res<SyncOp> {
    let hlc = avancar_hlc(conn, &device.device_id, agora_ms())?;
    let autor_str = serde_json::to_string(autor)
        .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;

    garantir_metadados_linha(conn, tabela, &chave_local, &hlc, &device.device_id, &autor_str)?;

    let (entidade_uuid, payload) =
        serializar_entidade(conn, tabela, chave_local, workspace_dir).map_err(Erro::from)?;

    let contexto_causal = json!({
        "hlc_anterior": hlc_anterior,
        "device_anterior": device_anterior,
    });

    inserir_sync_op(
        conn,
        &device.device_id,
        &hlc,
        tabela,
        &entidade_uuid,
        "upsert",
        contexto_causal,
        payload,
        autor,
        "local",
    )
}

/// Registra atomicamente um `tombstone` em `sync_tombstones` e em `sync_ops`.
pub fn registrar_tombstone(
    conn: &Connection,
    tabela: &str,
    entidade_uuid: &str,
    hlc_anterior: Option<&str>,
    device_anterior: Option<&str>,
    device: &DeviceLocal,
    autor: &Autor,
) -> Res<SyncOp> {
    if entidade_uuid.trim().is_empty() {
        return Err(Erro::Invalido("entidade_uuid vazio ao registrar tombstone".into()));
    }
    let hlc = avancar_hlc(conn, &device.device_id, agora_ms())?;
    let (epoca, _) = ler_poda_info(conn)?;
    let apagado_em = db::agora();

    conn.execute(
        "INSERT INTO sync_tombstones (tabela, entidade_uuid, hlc, device_id, apagado_em, epoca) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(tabela, entidade_uuid) DO UPDATE SET \
             hlc = excluded.hlc, \
             device_id = excluded.device_id, \
             apagado_em = excluded.apagado_em, \
             epoca = excluded.epoca \
         WHERE excluded.hlc > sync_tombstones.hlc",
        params![tabela, entidade_uuid, hlc, device.device_id, apagado_em, epoca],
    )?;

    let contexto_causal = json!({
        "hlc_anterior": hlc_anterior,
        "device_anterior": device_anterior,
    });
    let payload = json!({
        "apagado_em": apagado_em,
        "epoca": epoca,
    });

    inserir_sync_op(
        conn,
        &device.device_id,
        &hlc,
        tabela,
        entidade_uuid,
        "tombstone",
        contexto_causal,
        payload,
        autor,
        "local",
    )
}

/// Registra uma operação `cortar` de histórico de `conversa_eventos` em `sync_ops` (§6.2).
pub fn registrar_cortar(
    conn: &Connection,
    conversa_id: i64,
    desde_seq: i64,
    mandatario_geracao: i64,
    device: &DeviceLocal,
    autor: &Autor,
) -> Res<SyncOp> {
    let hlc = avancar_hlc(conn, &device.device_id, agora_ms())?;
    let conversa_uuid = tradutor::exigir_uuid_de_id(conn, "conversas", conversa_id).map_err(Erro::from)?;
    let payload = json!({
        "conversa_uuid": conversa_uuid,
        "desde_seq": desde_seq,
        "mandatario_geracao": mandatario_geracao,
    });

    inserir_sync_op(
        conn,
        &device.device_id,
        &hlc,
        "conversa_eventos",
        &conversa_uuid,
        "cortar",
        json!({}),
        payload,
        autor,
        "local",
    )
}

/// Lê operações de `sync_ops` com `seq > ultimo_seq` em ordem crescente, até `limite`.
pub fn ler_ops_desde(conn: &Connection, ultimo_seq: i64, limite: usize) -> Res<Vec<SyncOp>> {
    let mut st = conn.prepare(
        "SELECT seq, op_id, device_id, hlc, tabela, entidade_uuid, objeto_tag, tipo_op, \
                contexto_causal, payload, autor_json, assinatura, origem, criado_em \
         FROM sync_ops \
         WHERE seq > ?1 \
         ORDER BY seq ASC \
         LIMIT ?2",
    )?;
    let linhas = st
        .query_map(params![ultimo_seq, limite as i64], |r| {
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

/// Compacta `sync_ops` mantendo apenas a operação mais recente `(hlc DESC, seq DESC)`
/// por `objeto_tag`, preservando todas as operações `cortar`.
/// Retorna o número de operações removidas.
pub fn compactar_sync_ops(conn: &Connection) -> Res<usize> {
    let removidas = conn.execute(
        "DELETE FROM sync_ops \
         WHERE tipo_op != 'cortar' \
           AND seq IN ( \
               SELECT seq FROM ( \
                   SELECT seq, \
                          ROW_NUMBER() OVER (PARTITION BY objeto_tag ORDER BY hlc DESC, seq DESC) AS rn \
                   FROM sync_ops \
                   WHERE tipo_op != 'cortar' \
               ) WHERE rn > 1 \
           )",
        [],
    )?;
    Ok(removidas)
}

/// Lê `(poda_epoca, poda_cutoff_hlc)` de `sync_meta`.
pub fn ler_poda_info(conn: &Connection) -> Res<(i64, String)> {
    let epoca_str: Option<String> = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'poda_epoca'", [], |r| r.get(0))
        .optional()?;
    let epoca = epoca_str
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(1);

    let cutoff: String = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'poda_cutoff_hlc'", [], |r| r.get(0))
        .optional()?
        .unwrap_or_default();

    Ok((epoca, cutoff))
}

/// Incrementa `poda_epoca`, atualiza `poda_cutoff_hlc` em `sync_meta` e remove de
/// `sync_tombstones` todas as entradas com `hlc <= cutoff_hlc`.
/// Retorna o número de tombstones removidos.
pub fn podar_tombstones(conn: &Connection, cutoff_hlc: &str) -> Res<usize> {
    let (epoca_atual, _) = ler_poda_info(conn)?;
    let nova_epoca = epoca_atual + 1;

    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES ('poda_epoca', ?1) \
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        [nova_epoca.to_string()],
    )?;
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES ('poda_cutoff_hlc', ?1) \
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        [cutoff_hlc],
    )?;

    let removidos = conn.execute(
        "DELETE FROM sync_tombstones WHERE hlc <= ?1",
        [cutoff_hlc],
    )?;
    Ok(removidos)
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::db::abrir_em_memoria_com_device;

    fn preparar_banco() -> (Connection, DeviceLocal, Autor) {
        let dev = DeviceLocal::para_teste("dev-log-1", "linux");
        let autor = Autor::humano_local(&dev);
        let conn = abrir_em_memoria_com_device(&dev).unwrap();
        (conn, dev, autor)
    }

    #[test]
    fn atualizar_props_hlc_diff_so_atualiza_chaves_mudadas_e_removidas() {
        let antes = json!({ "1": "A fazer", "2": "Alta", "3": "2026-05-01" });
        let depois = json!({ "1": "Feita", "2": "Alta", "4": "Trabalho" });
        let phlc_atual = json!({
            "1": "0001-0000-dev-a",
            "2": "0001-0000-dev-a",
            "3": "0001-0000-dev-a"
        });

        let novo = atualizar_props_hlc_diff(&antes, &depois, &phlc_atual, "0002-0000-dev-b");
        assert_eq!(novo["1"], json!("0002-0000-dev-b"), "alterada recebe novo HLC");
        assert_eq!(novo["2"], json!("0001-0000-dev-a"), "inalterada preserva HLC antigo");
        assert_eq!(novo["3"], json!("0002-0000-dev-b"), "removida recebe novo HLC");
        assert_eq!(novo["4"], json!("0002-0000-dev-b"), "adicionada recebe novo HLC");
    }

    #[test]
    fn registrar_upsert_contexto_causal_e_seguranca_conversas_e_tarefas() {
        let (conn, dev, autor) = preparar_banco();
        let workspace = Path::new("/home/paulo/atelier/minha-bancada");

        conn.execute_batch(
            "INSERT INTO itens (id, codigo, titulo, tipo_id, corpo, props, props_hlc, criado_em, atualizado_em)
               VALUES (100, 'f00ba12', 'Doc Log', 1, 'Texto', '{\"1\":\"A fazer\"}', '{\"1\":\"0001-0000-dev\"}', '2026-01-01', '2026-01-01');
             INSERT INTO conversas (id, item_id, titulo, agente, sessao, sessao_agente, cwd, yolo, estado, criada_em, atualizada_em, mandatario_device_id, ultimo_os)
               VALUES (200, 100, 'Conv Secreta', 'claude', 'sessao-local-1', 'ag-1', '/home/paulo/segredo', 1, '{\"importar\":true}', '2026-01-01', '2026-01-01', 'dev-log-1', 'linux');
             INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, pasta_rel, criada_em, executor_device_id)
               VALUES (300, 200, 200, 'T1', 'fazer', 'codex', 'o3', '/home/paulo/repo-externo', '', '2026-01-01', 'dev-log-1'),
                      (301, 200, 200, 'T2', 'fazer2', 'codex', 'o3', '/home/paulo/atelier/minha-bancada/itens/f00ba12', '', '2026-01-01', 'dev-log-1');",
        )
        .unwrap();

        // Upsert de item
        let op_item = registrar_upsert(
            &conn,
            "itens",
            100.into(),
            Some("0000-0000-dev-0"),
            Some("dev-0"),
            &dev,
            &autor,
            Some(workspace),
        )
        .unwrap();
        assert_eq!(op_item.tipo_op, "upsert");
        assert_eq!(op_item.origem, "local");
        assert_eq!(op_item.contexto_causal["hlc_anterior"], json!("0000-0000-dev-0"));
        assert_eq!(op_item.contexto_causal["device_anterior"], json!("dev-0"));
        assert_eq!(op_item.objeto_tag.len(), 32);

        // Upsert de conversa: NUNCA vaza sessao, sessao_agente, cwd, yolo nem "importar"
        let op_conv = registrar_upsert(
            &conn,
            "conversas",
            200.into(),
            None,
            None,
            &dev,
            &autor,
            Some(workspace),
        )
        .unwrap();
        for proibido in tradutor::CAMPOS_LOCAIS_CONVERSA {
            assert!(
                op_conv.payload.get(*proibido).is_none(),
                "campo local proibido '{proibido}' vazou no payload de conversas"
            );
        }
        assert!(op_conv.payload["estado"].get("importar").is_none());

        // Upsert de tarefa externa: NUNCA vaza `pasta` absoluta; `pasta_rel` fica vazio
        let op_t_ext = registrar_upsert(
            &conn,
            "conversa_tarefas",
            300.into(),
            None,
            None,
            &dev,
            &autor,
            Some(workspace),
        )
        .unwrap();
        assert!(op_t_ext.payload.get("pasta").is_none());
        assert_eq!(op_t_ext.payload["pasta_rel"], json!(""));
        assert_eq!(op_t_ext.payload["executor_device_id"], json!("dev-log-1"));

        // Upsert de tarefa interna à bancada: `pasta_rel` vira `@bancada/...`
        let op_t_int = registrar_upsert(
            &conn,
            "conversa_tarefas",
            301.into(),
            None,
            None,
            &dev,
            &autor,
            Some(workspace),
        )
        .unwrap();
        assert!(op_t_int.payload.get("pasta").is_none());
        assert_eq!(op_t_int.payload["pasta_rel"], json!("@bancada/itens/f00ba12"));

        // Leitura paginada
        let lidas = ler_ops_desde(&conn, 0, 10).unwrap();
        assert_eq!(lidas.len(), 4);
        assert_eq!(lidas[0].op_id, op_item.op_id);
    }

    #[test]
    fn compactar_sync_ops_preserva_cortar_e_mantem_ultimo_por_objeto_tag() {
        let (conn, dev, autor) = preparar_banco();

        conn.execute_batch(
            "INSERT INTO itens (id, codigo, titulo, tipo_id, corpo, criado_em, atualizado_em, uuid)
               VALUES (10, 'aaaa111', 'Doc', 1, 'v1', '2026-01-01', '2026-01-01', 'uuid-item-10');
             INSERT INTO conversas (id, item_id, titulo, agente, criada_em, atualizada_em, uuid)
               VALUES (20, 10, 'Conv', 'claude', '2026-01-01', '2026-01-01', 'uuid-conv-20');",
        )
        .unwrap();

        let op1 = registrar_upsert(&conn, "itens", 10.into(), None, None, &dev, &autor, None).unwrap();
        let op2 = registrar_upsert(&conn, "itens", 10.into(), Some(&op1.hlc), Some(&dev.device_id), &dev, &autor, None).unwrap();
        let op3 = registrar_upsert(&conn, "itens", 10.into(), Some(&op2.hlc), Some(&dev.device_id), &dev, &autor, None).unwrap();

        let op_cortar_1 = registrar_cortar(&conn, 20, 5, 1, &dev, &autor).unwrap();
        let op_cortar_2 = registrar_cortar(&conn, 20, 3, 2, &dev, &autor).unwrap();
        assert_eq!(op_cortar_1.tipo_op, "cortar");
        assert_eq!(op_cortar_1.payload["desde_seq"], json!(5));
        assert_eq!(op_cortar_2.payload["mandatario_geracao"], json!(2));

        let removidas = compactar_sync_ops(&conn).unwrap();
        assert_eq!(removidas, 2, "deve remover apenas os 2 upserts antigos do item 10");

        let restantes = ler_ops_desde(&conn, 0, 20).unwrap();
        assert_eq!(restantes.len(), 3, "1 upsert mais recente + 2 cortar preservados");
        assert_eq!(restantes[0].op_id, op3.op_id);
        assert_eq!(restantes[1].op_id, op_cortar_1.op_id);
        assert_eq!(restantes[2].op_id, op_cortar_2.op_id);
    }

    #[test]
    fn tombstones_e_poda_incrementam_epoca_e_limpam_ate_cutoff() {
        let (conn, dev, autor) = preparar_banco();

        let (epoca_ini, cutoff_ini) = ler_poda_info(&conn).unwrap();
        assert_eq!(epoca_ini, 1);
        assert_eq!(cutoff_ini, "");

        let t1 = registrar_tombstone(&conn, "itens", "uuid-1", None, None, &dev, &autor).unwrap();
        let t2 = registrar_tombstone(&conn, "itens", "uuid-2", None, None, &dev, &autor).unwrap();
        let t3 = registrar_tombstone(&conn, "notas", "uuid-3", None, None, &dev, &autor).unwrap();

        let qtd_antes: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_tombstones", [], |r| r.get(0))
            .unwrap();
        assert_eq!(qtd_antes, 3);

        // Poda até o HLC de t2: remove t1 e t2, mantém t3 e incrementa poda_epoca para 2
        let podados = podar_tombstones(&conn, &t2.hlc).unwrap();
        assert_eq!(podados, 2);

        let (epoca_pos, cutoff_pos) = ler_poda_info(&conn).unwrap();
        assert_eq!(epoca_pos, 2);
        assert_eq!(cutoff_pos, t2.hlc);

        let restante: String = conn
            .query_row("SELECT entidade_uuid FROM sync_tombstones", [], |r| r.get(0))
            .unwrap();
        assert_eq!(restante, t3.entidade_uuid);
        assert!(t1.hlc < t2.hlc && t2.hlc < t3.hlc);
    }

    #[test]
    fn serializar_todas_as_12_tabelas_de_dominio() {
        let (conn, dev, autor) = preparar_banco();
        let workspace = Path::new("/tmp/bancada-12");

        conn.execute_batch(
            "INSERT INTO itens (id, codigo, titulo, tipo_id, corpo, props, props_hlc, criado_em, atualizado_em)
               VALUES (10, '1234567', 'Item 10', 1, 'Corpo', '{\"1\":\"A fazer\"}', '{\"1\":\"0001-0000-dev\"}', '2026-01-01', '2026-01-01');
             INSERT INTO notas (id, item_id, texto, autor, criado_em)
               VALUES (10, 10, 'Nota 10', 'Paulo', '2026-01-01');
             INSERT INTO versoes (id, alvo, alvo_id, conteudo, autor, criado_em)
               VALUES (10, 'item', 10, 'v0', 'Paulo', '2026-01-01');
             INSERT INTO consultas (id, nome, sql, criado_em, atualizado_em)
               VALUES (10, 'Consulta 10', 'SELECT 1', '2026-01-01', '2026-01-01');
             INSERT INTO conversas (id, item_id, titulo, agente, criada_em, atualizada_em)
               VALUES (10, 10, 'Conv 10', 'claude', '2026-01-01', '2026-01-01');
             INSERT INTO conversa_eventos (conversa_id, seq, tipo, dados, hora)
               VALUES (10, 1, 'usuario', '{\"texto\":\"oi\"}', '2026-01-01');
             INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, criada_em)
               VALUES (10, 10, 10, 'Tar 10', 'ped', 'codex', 'o3', '/tmp/bancada-12/itens/1234567', '2026-01-01');
             INSERT INTO sync_arquivos (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, hlc, device_id, modificado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados)
               VALUES ('uuid-arq-10', 'itens/1234567/leia.md', 4, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '[{\"indice\":0,\"blake3\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\"tamanho\":4}]', 1, '', 'dev-log-1', '2026-01-01T00:00:00Z', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'local', 1);
             INSERT INTO workspaces (uuid, chave, nome, usado_em, arquivado_em, hlc)
               VALUES ('uuid-ws-10', 'geral', 'Principal', 1700000000000, NULL, '');",
        )
        .unwrap();

        let casos: Vec<(&str, ChaveLocal)> = vec![
            ("tipos", 1.into()),
            ("propriedades", 1.into()),
            ("tipo_propriedades", (1, 1).into()),
            ("modelos", 1.into()),
            ("itens", 10.into()),
            ("notas", 10.into()),
            ("visoes", 1.into()),
            ("versoes", 10.into()),
            ("consultas", 10.into()),
            ("conversas", 10.into()),
            ("conversa_eventos", (10, 1).into()),
            ("conversa_tarefas", 10.into()),
            ("sync_arquivos", ChaveLocal::Uuid("uuid-arq-10".into())),
            ("workspaces", ChaveLocal::Uuid("uuid-ws-10".into())),
        ];

        for (tabela, chave) in casos {
            let op = registrar_upsert(&conn, tabela, chave, None, None, &dev, &autor, Some(workspace))
                .unwrap_or_else(|e| panic!("falha ao serializar/registrar {tabela}: {e}"));
            assert_eq!(op.tabela, tabela);
            assert!(!op.entidade_uuid.is_empty());
            assert!(op.payload.is_object());
            if tabela == "sync_arquivos" {
                assert_eq!(op.payload["arquivo_uuid"], json!("uuid-arq-10"));
                assert_eq!(op.payload["caminho_relativo"], json!("itens/1234567/leia.md"));
                assert_eq!(op.payload["executavel"], json!(true));
                assert!(op.payload["chunks"].is_array());
                assert!(op.payload.get("ultimo_sha256_sincronizado").is_none());
                assert!(op.payload.get("estado_local").is_none());
                assert!(op.payload.get("staging_baixados").is_none());
            }
        }
    }

    #[test]
    fn serializar_conversa_aposentadoria_e_aditiva_e_omitida_quando_none() {
        let (conn, dev, autor) = preparar_banco();
        garantir_colunas_aposentadoria(&conn);

        conn.execute(
            "INSERT INTO conversas (id, titulo, agente, criada_em, atualizada_em, uuid) \
             VALUES (50, 'Conv Ativa', 'claude', '2026-01-01', '2026-01-01', 'uuid-conv-50')",
            [],
        )
        .unwrap();

        let op_ativa = registrar_upsert(&conn, "conversas", 50.into(), None, None, &dev, &autor, None).unwrap();
        assert!(op_ativa.payload.get("aposentada_em").is_none(), "deve omitir aposentada_em quando None");
        assert!(op_ativa.payload.get("aposentada_zip").is_none(), "deve omitir aposentada_zip quando None");

        conn.execute(
            "UPDATE conversas SET aposentada_em = '2026-12-25T10:00:00Z', \
             aposentada_zip = 'aposentados/conversa-uuidconv-conv-ativa.zip' WHERE id = 50",
            [],
        )
        .unwrap();
        let op_apos = registrar_upsert(&conn, "conversas", 50.into(), Some(&op_ativa.hlc), Some(&dev.device_id), &dev, &autor, None).unwrap();
        assert_eq!(op_apos.payload["aposentada_em"], json!("2026-12-25T10:00:00Z"));
        assert_eq!(
            op_apos.payload["aposentada_zip"],
            json!("aposentados/conversa-uuidconv-conv-ativa.zip")
        );
    }
}
