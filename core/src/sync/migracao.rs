//! Backfill idempotente da Migração 22 (fundação de sincronização) e migração
//! de pastas de anexos de conversa para `conversas/<conversa_uuid>/` com nomes BLAKE3.

use crate::db::{Erro, Res, TxGuard};
use crate::sync::identidade::{Autor, DeviceLocal, agora_ms, avancar_hlc};
use crate::sync::tradutor::{
    PREFIXO_PORTATIL, limpar_props_json, limpar_refs_prop_config, limpar_refs_visao_config, limpar_refs_visao_filtro,
    resto_portatil_barra,
};
use rusqlite::{Connection, params};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::Path;
use uuid::Uuid;

/// Deriva UUID canônico determinístico para entidades semente de migração
/// (`BLAKE3("semente\0" || bancada_id || "\0" || tabela || "\0" || nome)`).
pub fn uuid_semente(workspace_id: &str, tabela: &str, nome: &str) -> String {
    let entrada = format!("semente\0{workspace_id}\0{tabela}\0{nome}");
    let hash = blake3::hash(entrada.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash.as_bytes()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes).to_string()
}

/// Tabelas com chave primária `id INTEGER` e colunas `uuid` + `hlc`.
const TABELAS_ID_UUID: &[&str] = &[
    "tipos",
    "propriedades",
    "modelos",
    "itens",
    "notas",
    "visoes",
    "versoes",
    "consultas",
    "conversas",
    "conversa_tarefas",
];

/// Preenche metadados de sincronização, UUIDs, HLCs, `props_hlc`, `autor_json`,
/// colunas de Bastão/executor e migra pastas `conversas/<id>/` → `conversas/<uuid>/`
/// (renomeando `colado-N.<ext>` para `anexo-<16hex_blake3>.<ext>`).
///
/// É 100% idempotente: pode ser chamada repetidamente ao reabrir a bancada.
pub fn backfill_fundacao(
    conn: &Connection,
    workspace_dir: Option<&Path>,
    device: &DeviceLocal,
) -> Res<()> {
    let now_ms = agora_ms();

    // Fase 1 (SQLite puro sob BEGIN IMMEDIATE): metadados, sanitização de órfãos, UUIDs e HLCs.
    // Commita ANTES de tocar no disco (M6) para que UUIDs nunca mudem se uma renomeação falhar.
    {
        let tx = TxGuard::iniciar(conn)?;

        // 1. Metadados obrigatórios em sync_meta
        garantir_meta(conn, crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL, &Uuid::new_v4().to_string())?;
        garantir_meta(conn, "poda_epoca", "1")?;
        garantir_meta(conn, "poda_cutoff_hlc", "")?;
        garantir_meta(conn, "encarnacao_id", &device.encarnacao_id)?;

        let workspace_id: String = conn.query_row(
            "SELECT valor FROM sync_meta WHERE chave = ?1",
            [crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL],
            |r| r.get(0),
        )?;

        // 1b. Sanitiza referências órfãs a propriedades/tipos apagados em bancos legados (C1)
        sanitizar_referencias_orfas(conn)?;

        // 2. UUIDs (determinísticos para sementes) e HLCs em todas as tabelas com id + uuid
        for tabela in TABELAS_ID_UUID {
            preencher_uuid_e_hlc_por_id(conn, &workspace_id, tabela, &device.device_id, now_ms)?;
        }

        // conversa_eventos usa (conversa_id, seq) e evento_uuid
        preencher_conversa_eventos(conn, &device.device_id, now_ms)?;

        // tipo_propriedades usa (tipo_id, propriedade_id) e só tem hlc
        preencher_tipo_propriedades_hlc(conn, &device.device_id, now_ms)?;

        // 3. itens.props_hlc para todas as chaves presentes em itens.props
        preencher_props_hlc(conn, &device.device_id, now_ms)?;

        // 4. autor_json estruturado (zero NULL/vazio/"{}")
        preencher_autores(conn, device)?;

        // 5. Bastão e OS em conversas; executor e pasta_rel em conversa_tarefas
        conn.execute(
            "UPDATE conversas SET mandatario_device_id = ?1 WHERE mandatario_device_id = ''",
            [&device.device_id],
        )?;
        conn.execute(
            "UPDATE conversas SET ultimo_os = ?1 WHERE ultimo_os = ''",
            [&device.os],
        )?;
        conn.execute(
            "UPDATE conversa_tarefas SET executor_device_id = ?1 WHERE executor_device_id = ''",
            [&device.device_id],
        )?;
        preencher_pasta_rel_tarefas(conn, workspace_dir)?;

        tx.commit()?;
    }

    // Fase 2 (disco, FORA da transação de UUIDs — M6):
    // migração de pastas de anexos + atualização de referências no banco.
    if let Some(dir) = workspace_dir {
        migrar_pastas_anexos(conn, dir)?;
    }

    Ok(())
}

fn sanitizar_referencias_orfas(conn: &Connection) -> Res<()> {
    let tipos_validos: HashSet<i64> = conn
        .prepare("SELECT id FROM tipos")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let props_validas: HashSet<i64> = conn
        .prepare("SELECT id FROM propriedades")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;

    let rem_tipo = |id: i64| !tipos_validos.contains(&id);
    let rem_prop = |id: i64| !props_validas.contains(&id);

    // 1. itens.props e itens.props_hlc
    {
        let linhas: Vec<(i64, String, String)> = conn
            .prepare("SELECT id, props, props_hlc FROM itens WHERE props != '{}' OR props_hlc != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE itens SET props = ?1, props_hlc = ?2 WHERE id = ?3")?;
        for (id, props_str, phlc_str) in linhas {
            let mut props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| Value::Object(Map::new()));
            let mut phlc: Value = serde_json::from_str(&phlc_str).unwrap_or_else(|_| Value::Object(Map::new()));
            let m1 = limpar_props_json(&mut props, &rem_prop);
            let m2 = limpar_props_json(&mut phlc, &rem_prop);
            if m1 || m2 {
                upd.execute(params![props.to_string(), phlc.to_string(), id])?;
            }
        }
    }

    // 2. modelos.props
    {
        let linhas: Vec<(i64, String)> = conn
            .prepare("SELECT id, props FROM modelos WHERE props != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE modelos SET props = ?1 WHERE id = ?2")?;
        for (id, props_str) in linhas {
            let mut props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| Value::Object(Map::new()));
            if limpar_props_json(&mut props, &rem_prop) {
                upd.execute(params![props.to_string(), id])?;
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
        for (id, filtro_str, config_str) in linhas {
            let mut filtro: Value = serde_json::from_str(&filtro_str).unwrap_or_else(|_| Value::Object(Map::new()));
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| Value::Object(Map::new()));
            let m1 = limpar_refs_visao_filtro(&mut filtro, &rem_tipo, &rem_prop);
            let m2 = limpar_refs_visao_config(&mut config, &rem_tipo, &rem_prop);
            if m1 || m2 {
                upd.execute(params![filtro.to_string(), config.to_string(), id])?;
            }
        }
    }

    // 4. propriedades.config
    {
        let linhas: Vec<(i64, String)> = conn
            .prepare("SELECT id, config FROM propriedades WHERE config != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE propriedades SET config = ?1 WHERE id = ?2")?;
        for (id, config_str) in linhas {
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| Value::Object(Map::new()));
            if limpar_refs_prop_config(&mut config, &rem_tipo, &rem_prop) {
                upd.execute(params![config.to_string(), id])?;
            }
        }
    }

    Ok(())
}

fn garantir_meta(conn: &Connection, chave: &str, valor: &str) -> Res<()> {
    conn.execute(
        "INSERT OR IGNORE INTO sync_meta (chave, valor) VALUES (?1, ?2)",
        params![chave, valor],
    )?;
    Ok(())
}

fn uuid_semente_se_aplicavel(
    conn: &Connection,
    workspace_id: &str,
    tabela: &str,
    id: i64,
) -> Res<Option<String>> {
    match tabela {
        "visoes" => {
            let (nome, fixa): (String, i64) =
                conn.query_row("SELECT nome, fixa FROM visoes WHERE id = ?1", [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            let eh_semente = fixa != 0
                || matches!(
                    nome.as_str(),
                    "Todos os documentos"
                        | "Todos os itens"
                        | "Hoje"
                        | "Caixa de entrada"
                        | "Vence em breve"
                );
            if !eh_semente {
                return Ok(None);
            }
            let cand = uuid_semente(workspace_id, "visoes", &nome);
            let ocupado: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM visoes WHERE uuid = ?1)",
                [&cand],
                |r| r.get(0),
            )?;
            Ok((!ocupado).then_some(cand))
        }
        "propriedades" => {
            let nome: String =
                conn.query_row("SELECT nome FROM propriedades WHERE id = ?1", [id], |r| r.get(0))?;
            if matches!(
                nome.as_str(),
                "Status" | "Prioridade" | "Prazo" | "Espaço" | "Tags" | "Frente"
            ) {
                let cand = uuid_semente(workspace_id, "propriedades", &nome);
                let ocupado: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM propriedades WHERE uuid = ?1)",
                    [&cand],
                    |r| r.get(0),
                )?;
                Ok((!ocupado).then_some(cand))
            } else {
                Ok(None)
            }
        }
        "tipos" => {
            let nome: String =
                conn.query_row("SELECT nome FROM tipos WHERE id = ?1", [id], |r| r.get(0))?;
            if matches!(nome.as_str(), "Task" | "Dívida" | "Pendência" | "Desejo" | "Nota") {
                let cand = uuid_semente(workspace_id, "tipos", &nome);
                let ocupado: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tipos WHERE uuid = ?1)",
                    [&cand],
                    |r| r.get(0),
                )?;
                Ok((!ocupado).then_some(cand))
            } else {
                Ok(None)
            }
        }
        _ => Ok(None),
    }
}

fn preencher_uuid_e_hlc_por_id(
    conn: &Connection,
    workspace_id: &str,
    tabela: &str,
    device_id: &str,
    now_ms: u64,
) -> Res<()> {
    let sql_sel = format!(
        "SELECT id, COALESCE(uuid, ''), COALESCE(hlc, '') FROM {tabela} \
         WHERE uuid IS NULL OR uuid = '' OR hlc = '' ORDER BY id"
    );
    let linhas: Vec<(i64, String, String)> = conn
        .prepare(&sql_sel)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;

    if linhas.is_empty() {
        return Ok(());
    }

    let sql_upd = format!("UPDATE {tabela} SET uuid = ?1, hlc = ?2 WHERE id = ?3");
    let mut upd = conn.prepare(&sql_upd)?;
    for (id, uuid_atual, hlc_atual) in linhas {
        let uuid = if uuid_atual.is_empty() {
            match uuid_semente_se_aplicavel(conn, workspace_id, tabela, id)? {
                Some(u) => u,
                None => Uuid::new_v4().to_string(),
            }
        } else {
            uuid_atual
        };
        let hlc = if hlc_atual.is_empty() {
            avancar_hlc(conn, device_id, now_ms)?
        } else {
            hlc_atual
        };
        upd.execute(params![uuid, hlc, id])?;
    }
    Ok(())
}

fn preencher_conversa_eventos(conn: &Connection, device_id: &str, now_ms: u64) -> Res<()> {
    let linhas: Vec<(i64, i64, String, String)> = conn
        .prepare(
            "SELECT conversa_id, seq, COALESCE(evento_uuid, ''), COALESCE(hlc, '') \
             FROM conversa_eventos \
             WHERE evento_uuid IS NULL OR evento_uuid = '' OR hlc = '' \
             ORDER BY conversa_id, seq",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;

    if linhas.is_empty() {
        return Ok(());
    }

    let mut upd = conn.prepare(
        "UPDATE conversa_eventos SET evento_uuid = ?1, hlc = ?2 WHERE conversa_id = ?3 AND seq = ?4",
    )?;
    for (cid, seq, uuid_atual, hlc_atual) in linhas {
        let uuid = if uuid_atual.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            uuid_atual
        };
        let hlc = if hlc_atual.is_empty() {
            avancar_hlc(conn, device_id, now_ms)?
        } else {
            hlc_atual
        };
        upd.execute(params![uuid, hlc, cid, seq])?;
    }
    Ok(())
}

fn preencher_tipo_propriedades_hlc(conn: &Connection, device_id: &str, now_ms: u64) -> Res<()> {
    let linhas: Vec<(i64, i64)> = conn
        .prepare(
            "SELECT tipo_id, propriedade_id FROM tipo_propriedades \
             WHERE hlc = '' ORDER BY tipo_id, propriedade_id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    if linhas.is_empty() {
        return Ok(());
    }

    let mut upd = conn.prepare(
        "UPDATE tipo_propriedades SET hlc = ?1 WHERE tipo_id = ?2 AND propriedade_id = ?3",
    )?;
    for (tid, pid) in linhas {
        let hlc = avancar_hlc(conn, device_id, now_ms)?;
        upd.execute(params![hlc, tid, pid])?;
    }
    Ok(())
}

fn preencher_props_hlc(conn: &Connection, device_id: &str, now_ms: u64) -> Res<()> {
    let linhas: Vec<(i64, String, String, String)> = conn
        .prepare("SELECT id, props, props_hlc, hlc FROM itens WHERE props != '{}' ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;

    let mut upd = conn.prepare("UPDATE itens SET props_hlc = ?1 WHERE id = ?2")?;
    for (id, props_str, props_hlc_str, item_hlc) in linhas {
        let Ok(Value::Object(props)) = serde_json::from_str::<Value>(&props_str) else {
            continue;
        };
        if props.is_empty() {
            continue;
        }
        let mut phlc: Map<String, Value> = serde_json::from_str::<Value>(&props_hlc_str)
            .ok()
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();

        let mut mudou = false;
        let hlc_base = if item_hlc.is_empty() {
            avancar_hlc(conn, device_id, now_ms)?
        } else {
            item_hlc
        };

        for k in props.keys() {
            let ja_tem = phlc
                .get(k)
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty());
            if !ja_tem {
                phlc.insert(k.clone(), Value::String(hlc_base.clone()));
                mudou = true;
            }
        }

        if mudou {
            upd.execute(params![Value::Object(phlc).to_string(), id])?;
        }
    }
    Ok(())
}

fn preencher_autores(conn: &Connection, device: &DeviceLocal) -> Res<()> {
    let humano_json = serde_json::to_string(&Autor::humano_local(device))
        .map_err(|e| Erro::Invalido(format!("erro ao serializar autor humano: {e}")))?;

    // itens e conversas não tinham coluna autor legada
    conn.execute(
        "UPDATE itens SET autor_json = ?1 WHERE autor_json = '' OR autor_json = '{}'",
        [&humano_json],
    )?;
    conn.execute(
        "UPDATE conversas SET autor_json = ?1 WHERE autor_json = '' OR autor_json = '{}'",
        [&humano_json],
    )?;

    // notas
    let notas: Vec<(i64, String)> = conn
        .prepare("SELECT id, autor FROM notas WHERE autor_json = '' OR autor_json = '{}'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if !notas.is_empty() {
        let mut upd = conn.prepare("UPDATE notas SET autor_json = ?1 WHERE id = ?2")?;
        for (id, autor_txt) in notas {
            let autor = Autor::de_legado(Some(&autor_txt), device);
            let json_str = serde_json::to_string(&autor)
                .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
            upd.execute(params![json_str, id])?;
        }
    }

    // versoes
    let versoes: Vec<(i64, String)> = conn
        .prepare("SELECT id, autor FROM versoes WHERE autor_json = '' OR autor_json = '{}'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if !versoes.is_empty() {
        let mut upd = conn.prepare("UPDATE versoes SET autor_json = ?1 WHERE id = ?2")?;
        for (id, autor_txt) in versoes {
            let autor = Autor::de_legado(Some(&autor_txt), device);
            let json_str = serde_json::to_string(&autor)
                .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
            upd.execute(params![json_str, id])?;
        }
    }

    // conversa_eventos
    let eventos: Vec<(i64, i64, String, String)> = conn
        .prepare(
            "SELECT e.conversa_id, e.seq, e.tipo, COALESCE(c.agente, '') \
             FROM conversa_eventos e LEFT JOIN conversas c ON c.id = e.conversa_id \
             WHERE e.autor_json = '' OR e.autor_json = '{}'",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    if !eventos.is_empty() {
        let mut upd = conn.prepare(
            "UPDATE conversa_eventos SET autor_json = ?1 WHERE conversa_id = ?2 AND seq = ?3",
        )?;
        for (cid, seq, tipo, agente) in eventos {
            let tipo_lower = tipo.to_lowercase();
            let autor = if tipo_lower == "usuario" || tipo_lower == "humano" || agente.trim().is_empty() {
                Autor::humano_local(device)
            } else {
                Autor::de_legado(Some(&agente), device)
            };
            let json_str = serde_json::to_string(&autor)
                .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
            upd.execute(params![json_str, cid, seq])?;
        }
    }

    Ok(())
}

fn preencher_pasta_rel_tarefas(conn: &Connection, workspace_dir: Option<&Path>) -> Res<()> {
    let linhas: Vec<(i64, String)> = conn
        .prepare("SELECT id, pasta FROM conversa_tarefas WHERE pasta_rel = '' AND pasta != ''")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    if linhas.is_empty() {
        return Ok(());
    }

    let mut upd = conn.prepare("UPDATE conversa_tarefas SET pasta_rel = ?1 WHERE id = ?2")?;
    for (id, pasta) in linhas {
        let rel = if resto_portatil_barra(&pasta).is_some() {
            Some(pasta)
        } else if let Some(dir) = workspace_dir {
            normalizar_pasta_rel(&pasta, dir)
        } else {
            None
        };
        if let Some(r) = rel {
            upd.execute(params![r, id])?;
        }
    }
    Ok(())
}

fn normalizar_pasta_rel(pasta: &str, workspace_dir: &Path) -> Option<String> {
    let p = Path::new(pasta);
    let rel = p.strip_prefix(workspace_dir).ok()?;
    let norm = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    if norm.is_empty() {
        Some(PREFIXO_PORTATIL.to_string())
    } else {
        Some(format!("{PREFIXO_PORTATIL}/{norm}"))
    }
}

/// Move `<bancada>/conversas/<id>/` → `<bancada>/conversas/<uuid>/`, renomeia
/// `anexos/colado-N.<ext>` → `anexos/anexo-<16hex_blake3>.<ext>` e atualiza referências no banco.
fn migrar_pastas_anexos(conn: &Connection, workspace_dir: &Path) -> Res<()> {
    let raiz_conversas = workspace_dir.join("conversas");
    let meta_raiz = match std::fs::symlink_metadata(&raiz_conversas) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => m,
        _ => return Ok(()),
    };
    let _ = meta_raiz;

    let conversas: Vec<(i64, String)> = conn
        .prepare("SELECT id, uuid FROM conversas WHERE uuid IS NOT NULL AND uuid != '' ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    for (id, uuid) in conversas {
        let origem = raiz_conversas.join(id.to_string());
        let destino = raiz_conversas.join(&uuid);

        let mut moveu_pasta = false;
        if let Ok(meta) = std::fs::symlink_metadata(&origem) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                if std::fs::symlink_metadata(&destino).is_err() {
                    if std::fs::rename(&origem, &destino).is_ok() {
                        moveu_pasta = true;
                    }
                }
            }
        }

        let mut renomeados: Vec<(String, String)> = vec![];
        if let Ok(meta_dest) = std::fs::symlink_metadata(&destino) {
            if meta_dest.is_dir() && !meta_dest.file_type().is_symlink() {
                let anexos_dir = destino.join("anexos");
                if let Ok(meta_anexos) = std::fs::symlink_metadata(&anexos_dir) {
                    if meta_anexos.is_dir() && !meta_anexos.file_type().is_symlink() {
                        renomeados = renomear_anexos_colados(&anexos_dir)?;
                    }
                }
            }
        }

        if moveu_pasta || !renomeados.is_empty() {
            let tx = TxGuard::iniciar(conn)?;
            atualizar_referencias_conversa(conn, id, &uuid, &renomeados)?;
            tx.commit()?;
        }
    }

    Ok(())
}

fn renomear_anexos_colados(anexos_dir: &Path) -> Res<Vec<(String, String)>> {
    let mut trocas = vec![];
    let entradas = match std::fs::read_dir(anexos_dir) {
        Ok(e) => e,
        Err(_) => return Ok(trocas),
    };

    for entrada in entradas.flatten() {
        let caminho = entrada.path();
        let meta = match std::fs::symlink_metadata(&caminho) {
            Ok(m) if m.is_file() && !m.file_type().is_symlink() => m,
            _ => continue,
        };
        let _ = meta;

        let Some(nome_antigo) = caminho.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        if !eh_nome_colado(&nome_antigo) {
            continue;
        }

        let Ok(bytes) = std::fs::read(&caminho) else {
            continue;
        };
        let hash = blake3::hash(&bytes);
        let hex16 = &hash.to_hex()[..16];
        let ext = caminho.extension().and_then(|e| e.to_str()).unwrap_or("");
        let novo_nome = if ext.is_empty() {
            format!("anexo-{hex16}")
        } else {
            format!("anexo-{hex16}.{ext}")
        };

        let novo_caminho = anexos_dir.join(&novo_nome);
        if std::fs::symlink_metadata(&novo_caminho).is_err() {
            if std::fs::rename(&caminho, &novo_caminho).is_ok() {
                trocas.push((nome_antigo, novo_nome));
            }
        }
    }

    Ok(trocas)
}

fn eh_nome_colado(nome: &str) -> bool {
    let Some(resto) = nome.strip_prefix("colado-") else {
        return false;
    };
    let num = resto.split('.').next().unwrap_or("");
    !num.is_empty() && num.chars().all(|c| c.is_ascii_digit())
}

fn substituir_referencias(
    texto: &str,
    id: i64,
    uuid: &str,
    renomeados: &[(String, String)],
    escopo_conversa: bool,
) -> String {
    let mut out = texto.to_string();

    // 1. Caminhos completos incluindo o arquivo colado renomeado
    for (antigo, novo) in renomeados {
        let padroes = [
            format!("conversas/{id}/anexos/{antigo}"),
            format!("conversas\\{id}\\anexos\\{antigo}"),
            format!("conversas/{uuid}/anexos/{antigo}"),
            format!("conversas\\{uuid}\\anexos\\{antigo}"),
        ];
        let destino = format!("conversas/{uuid}/anexos/{novo}");
        for p in &padroes {
            if out.contains(p) {
                out = out.replace(p, &destino);
            }
        }
    }

    // 2. Prefixo geral da pasta da conversa
    let pref_unix = format!("conversas/{id}/");
    let pref_win = format!("conversas\\{id}\\");
    let pref_novo = format!("conversas/{uuid}/");
    if out.contains(&pref_unix) {
        out = out.replace(&pref_unix, &pref_novo);
    }
    if out.contains(&pref_win) {
        out = out.replace(&pref_win, &pref_novo);
    }

    // 3. Dentro da própria conversa, também atualiza nomes relativos/soltos dos anexos renomeados
    if escopo_conversa {
        for (antigo, novo) in renomeados {
            let rel_unix = format!("anexos/{antigo}");
            let rel_win = format!("anexos\\{antigo}");
            let rel_novo = format!("anexos/{novo}");
            if out.contains(&rel_unix) {
                out = out.replace(&rel_unix, &rel_novo);
            }
            if out.contains(&rel_win) {
                out = out.replace(&rel_win, &rel_novo);
            }
            let citado = format!("\"{antigo}\"");
            let citado_novo = format!("\"{novo}\"");
            if out.contains(&citado) {
                out = out.replace(&citado, &citado_novo);
            }
        }
    }

    out
}

fn atualizar_referencias_conversa(
    conn: &Connection,
    id: i64,
    uuid: &str,
    renomeados: &[(String, String)],
) -> Res<()> {
    // conversa_eventos.dados
    {
        let linhas: Vec<(i64, i64, String)> = conn
            .prepare("SELECT conversa_id, seq, dados FROM conversa_eventos")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare(
            "UPDATE conversa_eventos SET dados = ?1 WHERE conversa_id = ?2 AND seq = ?3",
        )?;
        for (cid, seq, dados) in linhas {
            let novo = substituir_referencias(&dados, id, uuid, renomeados, cid == id);
            if novo != dados {
                upd.execute(params![novo, cid, seq])?;
            }
        }
    }

    // itens.corpo e itens.props
    {
        let linhas: Vec<(i64, String, String)> = conn
            .prepare("SELECT id, corpo, props FROM itens")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd_corpo = conn.prepare("UPDATE itens SET corpo = ?1 WHERE id = ?2")?;
        let mut upd_props = conn.prepare("UPDATE itens SET props = ?1 WHERE id = ?2")?;
        for (iid, corpo, props) in linhas {
            let novo_corpo = substituir_referencias(&corpo, id, uuid, renomeados, false);
            if novo_corpo != corpo {
                upd_corpo.execute(params![novo_corpo, iid])?;
            }
            let novo_props = substituir_referencias(&props, id, uuid, renomeados, false);
            if novo_props != props {
                upd_props.execute(params![novo_props, iid])?;
            }
        }
    }

    // notas.texto
    {
        let linhas: Vec<(i64, String)> = conn
            .prepare("SELECT id, texto FROM notas")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE notas SET texto = ?1 WHERE id = ?2")?;
        for (nid, texto) in linhas {
            let novo = substituir_referencias(&texto, id, uuid, renomeados, false);
            if novo != texto {
                upd.execute(params![novo, nid])?;
            }
        }
    }

    // conversas.estado
    {
        let linhas: Vec<(i64, String)> = conn
            .prepare("SELECT id, estado FROM conversas")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd = conn.prepare("UPDATE conversas SET estado = ?1 WHERE id = ?2")?;
        for (cid, estado) in linhas {
            let novo = substituir_referencias(&estado, id, uuid, renomeados, cid == id);
            if novo != estado {
                upd.execute(params![novo, cid])?;
            }
        }
    }

    // conversa_tarefas.pedido e conversa_tarefas.resultado
    {
        let linhas: Vec<(i64, i64, i64, String, Option<String>)> = conn
            .prepare("SELECT id, pai_id, conversa_id, pedido, resultado FROM conversa_tarefas")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
        let mut upd_pedido =
            conn.prepare("UPDATE conversa_tarefas SET pedido = ?1 WHERE id = ?2")?;
        let mut upd_res =
            conn.prepare("UPDATE conversa_tarefas SET resultado = ?1 WHERE id = ?2")?;
        for (tid, pai_id, cid, pedido, resultado) in linhas {
            let escopo = pai_id == id || cid == id;
            let novo_pedido = substituir_referencias(&pedido, id, uuid, renomeados, escopo);
            if novo_pedido != pedido {
                upd_pedido.execute(params![novo_pedido, tid])?;
            }
            if let Some(res) = resultado {
                let novo_res = substituir_referencias(&res, id, uuid, renomeados, escopo);
                if novo_res != res {
                    upd_res.execute(params![novo_res, tid])?;
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::db::{abrir_com_device, migrar_ate_versao_para_teste};

    #[test]
    fn migracao_v21_para_v22_com_anexos_blake3_e_idempotencia() {
        let dir = std::env::temp_dir().join(format!("atelier-mig22-{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("conversas/1/anexos")).unwrap();
        let conteudo_anexo = b"conteudo de teste para hash blake3\n";
        std::fs::write(dir.join("conversas/1/anexos/colado-1.txt"), conteudo_anexo).unwrap();

        let esperado_hex16 = blake3::hash(conteudo_anexo).to_hex()[..16].to_string();
        let nome_esperado = format!("anexo-{esperado_hex16}.txt");

        let db_path = dir.join("atelier.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
            migrar_ate_versao_para_teste(&conn, 21).unwrap();

            let pasta_tarefa = dir.join("itens/abc").to_string_lossy().to_string();
            conn.execute_batch(&format!(
                "INSERT INTO itens (id, codigo, titulo, tipo_id, corpo, props, criado_em, atualizado_em) VALUES
                   (1, 'a1b2c3d', 'Doc legado', 1, 'Veja conversas/1/anexos/colado-1.txt', '{{\"1\":\"A fazer\",\"2\":\"Alta\",\"ref\":\"conversas/1/anexos/colado-1.txt\"}}', '2026-01-01', '2026-01-01');
                 INSERT INTO notas (id, item_id, texto, autor, criado_em) VALUES
                   (1, 1, 'Nota aponta conversas/1/anexos/colado-1.txt', 'Paulo', '2026-01-01'),
                   (2, 1, 'Nota do agente', 'Claude', '2026-01-01');
                 INSERT INTO versoes (id, alvo, alvo_id, conteudo, autor, criado_em) VALUES
                   (1, 'item', 1, 'versao antiga', '', '2026-01-01');
                 INSERT INTO consultas (id, nome, sql, criado_em, atualizado_em) VALUES
                   (1, 'Tudo', 'SELECT id FROM itens', '2026-01-01', '2026-01-01');
                 INSERT INTO conversas (id, item_id, titulo, agente, estado, criada_em, atualizada_em) VALUES
                   (1, 1, 'Conversa 1', 'claude', '{{\"anexo\":\"conversas/1/anexos/colado-1.txt\"}}', '2026-01-01', '2026-01-01');
                 INSERT INTO conversa_eventos (conversa_id, seq, tipo, dados, hora) VALUES
                   (1, 1, 'usuario', '{{\"caminho\":\"conversas/1/anexos/colado-1.txt\",\"nome\":\"colado-1.txt\"}}', '2026-01-01'),
                   (1, 2, 'agente', '{{\"texto\":\"ok\"}}', '2026-01-01');
                 INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, resultado, criada_em) VALUES
                   (1, 1, 1, 'Tarefa 1', 'Ler conversas/1/anexos/colado-1.txt', 'claude', 'sonnet', '{pasta_tarefa}', 'Feito em conversas/1/anexos/colado-1.txt', '2026-01-01');"
            ))
            .unwrap();
        }

        let dev = DeviceLocal::para_teste("dev-teste-1", "linux");
        let conn = abrir_com_device(&db_path, &dev).unwrap();

        let versao: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(versao as usize, crate::db::VERSAO_ATUAL);

        // sync_meta preenchido
        let workspace_id: String = conn
            .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
            .unwrap();
        assert!(!workspace_id.is_empty());
        let poda_epoca: String = conn
            .query_row("SELECT valor FROM sync_meta WHERE chave = 'poda_epoca'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(poda_epoca, "1");
        let encarnacao: String = conn
            .query_row("SELECT valor FROM sync_meta WHERE chave = 'encarnacao_id'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(encarnacao, dev.encarnacao_id);

        // UUID da conversa e migração da pasta/arquivo BLAKE3
        let (conv_uuid, mand_dev, ultimo_os, conv_estado): (String, String, String, String) = conn
            .query_row(
                "SELECT uuid, mandatario_device_id, ultimo_os, estado FROM conversas WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert!(!conv_uuid.is_empty());
        assert_eq!(mand_dev, "dev-teste-1");
        assert_eq!(ultimo_os, "linux");

        assert!(!dir.join("conversas/1").exists(), "pasta antiga deve ter sido movida");
        let caminho_novo = dir.join("conversas").join(&conv_uuid).join("anexos").join(&nome_esperado);
        assert!(caminho_novo.exists(), "anexo renomeado por BLAKE3 deve existir: {caminho_novo:?}");

        let ref_esperada = format!("conversas/{conv_uuid}/anexos/{nome_esperado}");
        assert!(conv_estado.contains(&ref_esperada), "{conv_estado}");

        // Referências atualizadas nas demais tabelas
        let (corpo, props, props_hlc, item_autor): (String, String, String, String) = conn
            .query_row(
                "SELECT corpo, props, props_hlc, autor_json FROM itens WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert!(corpo.contains(&ref_esperada), "{corpo}");
        assert!(props.contains(&ref_esperada), "{props}");
        let phlc_val: Value = serde_json::from_str(&props_hlc).unwrap();
        assert!(phlc_val["1"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(phlc_val["2"].as_str().is_some_and(|s| !s.is_empty()));
        let autor_item: Autor = serde_json::from_str(&item_autor).unwrap();
        assert_eq!(autor_item.tipo, "humano");
        assert_eq!(autor_item.id, "dev-teste-1");

        let nota1_txt: String = conn
            .query_row("SELECT texto FROM notas WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert!(nota1_txt.contains(&ref_esperada), "{nota1_txt}");

        let nota2_autor: Autor = serde_json::from_str(
            &conn.query_row::<String, _, _>("SELECT autor_json FROM notas WHERE id = 2", [], |r| r.get(0)).unwrap(),
        )
        .unwrap();
        assert_eq!(nota2_autor.tipo, "agente");

        let versao_autor: Autor = serde_json::from_str(
            &conn.query_row::<String, _, _>("SELECT autor_json FROM versoes WHERE id = 1", [], |r| r.get(0)).unwrap(),
        )
        .unwrap();
        assert_eq!(versao_autor.tipo, "humano");
        assert_eq!(versao_autor.id, "dev-teste-1");

        let (ev1_uuid, ev1_dados, ev1_autor): (String, String, String) = conn
            .query_row(
                "SELECT evento_uuid, dados, autor_json FROM conversa_eventos WHERE conversa_id = 1 AND seq = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert!(!ev1_uuid.is_empty());
        assert!(ev1_dados.contains(&ref_esperada), "{ev1_dados}");
        assert!(ev1_dados.contains(&nome_esperado), "{ev1_dados}");
        assert_eq!(serde_json::from_str::<Autor>(&ev1_autor).unwrap().tipo, "humano");

        let ev2_autor: Autor = serde_json::from_str(
            &conn.query_row::<String, _, _>("SELECT autor_json FROM conversa_eventos WHERE conversa_id = 1 AND seq = 2", [], |r| r.get(0)).unwrap(),
        )
        .unwrap();
        assert_eq!(ev2_autor.tipo, "agente");

        let (t_exec, t_rel, t_pedido, t_res): (String, String, String, String) = conn
            .query_row(
                "SELECT executor_device_id, pasta_rel, pedido, resultado FROM conversa_tarefas WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(t_exec, "dev-teste-1");
        assert_eq!(t_rel, "@bancada/itens/abc");
        assert!(t_pedido.contains(&ref_esperada), "{t_pedido}");
        assert!(t_res.contains(&ref_esperada), "{t_res}");

        drop(conn);

        // Idempotência ao reabrir o banco já migrado e ao rodar backfill novamente
        let conn2 = abrir_com_device(&db_path, &dev).unwrap();
        backfill_fundacao(&conn2, Some(&dir), &dev).unwrap();
        let workspace_id_2: String = conn2
            .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
            .unwrap();
        let conv_uuid_2: String = conn2
            .query_row("SELECT uuid FROM conversas WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(workspace_id, workspace_id_2);
        assert_eq!(conv_uuid, conv_uuid_2);
        assert!(caminho_novo.exists());

        drop(conn2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrar_com_contexto_recupera_crash_entre_user_version_22_e_backfill() {
        let dir = std::env::temp_dir().join(format!("atelier-crash22-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("atelier.db");

        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
            // Simula schema já em v22 sem ter executado `backfill_fundacao`
            migrar_ate_versao_para_teste(&conn, 22).unwrap();
            let tem_workspace_id: bool = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM sync_meta WHERE chave = 'bancada_id')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!tem_workspace_id);
        }

        let dev = DeviceLocal::para_teste("dev-crash-1", "linux");
        let conn = abrir_com_device(&db_path, &dev).unwrap();
        let workspace_id: String = conn
            .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
            .unwrap();
        assert!(!workspace_id.is_empty());

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c1_backfill_sanitiza_orfaos_e_gera_uuid_deterministico_para_sementes() {
        let dir1 = std::env::temp_dir().join(format!("atelier-sem1-{}", Uuid::new_v4()));
        let dir2 = std::env::temp_dir().join(format!("atelier-sem2-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();
        let p1 = dir1.join("atelier.db");
        let p2 = dir2.join("atelier.db");
        let workspace_fixa = "11111111-2222-4333-8444-555555555555";

        for p in [&p1, &p2] {
            let conn = Connection::open(p).unwrap();
            conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
            migrar_ate_versao_para_teste(&conn, 22).unwrap();
            conn.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)",
                [workspace_fixa],
            )
            .unwrap();
            // Injeta referências órfãs a prop 999 e tipo 888
            conn.execute_batch(
                "INSERT INTO itens (id, codigo, titulo, tipo_id, corpo, props, props_hlc, criado_em, atualizado_em) VALUES
                   (1, 'a1b2c3d', 'Doc', 1, '', '{\"1\":\"A fazer\",\"999\":\"fantasma\"}', '{\"1\":\"h1\",\"999\":\"h2\"}', '2026-01-01', '2026-01-01');
                 UPDATE modelos SET props = '{\"1\":\"A fazer\",\"999\":\"fantasma\"}' WHERE id = 1;
                 INSERT INTO visoes (id, nome, layout, filtro, config, criado_em) VALUES
                   (90, 'Orfa', 'tabela', '{\"tipos\":[1,888],\"props\":{\"999\":[\"x\"]},\"livres\":[999]}', '{\"agrupar_por\":999,\"colunas\":[1,999],\"ordenar\":{\"prop\":999,\"asc\":true}}', '2026-01-01');
                 UPDATE propriedades SET config = '{\"tipos\":[1,888],\"relacao\":999,\"ordenar\":999}' WHERE id = 2;",
            )
            .unwrap();
        }

        let dev1 = DeviceLocal::para_teste("dev-1", "linux");
        let dev2 = DeviceLocal::para_teste("dev-2", "windows");
        let c1 = abrir_com_device(&p1, &dev1).unwrap();
        let c2 = abrir_com_device(&p2, &dev2).unwrap();
        // Roda backfill explícito porque bancada_id já existia (simulando migração sobre bancada pareada)
        backfill_fundacao(&c1, Some(&dir1), &dev1).unwrap();
        backfill_fundacao(&c2, Some(&dir2), &dev2).unwrap();

        // UUID determinístico das sementes idêntico nos dois dispositivos
        let u_todos_1: String = c1
            .query_row("SELECT uuid FROM visoes WHERE fixa = 1", [], |r| r.get(0))
            .unwrap();
        let u_todos_2: String = c2
            .query_row("SELECT uuid FROM visoes WHERE fixa = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(u_todos_1, u_todos_2);
        assert_eq!(u_todos_1, uuid_semente(workspace_fixa, "visoes", "Todos os documentos"));

        let u_status_1: String = c1
            .query_row("SELECT uuid FROM propriedades WHERE nome = 'Status'", [], |r| r.get(0))
            .unwrap();
        let u_status_2: String = c2
            .query_row("SELECT uuid FROM propriedades WHERE nome = 'Status'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(u_status_1, u_status_2);
        assert_eq!(u_status_1, uuid_semente(workspace_fixa, "propriedades", "Status"));

        // Referências órfãs sanitizadas
        let (ip, iph): (String, String) = c1
            .query_row("SELECT props, props_hlc FROM itens WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert!(!ip.contains("999"), "{ip}");
        assert!(!iph.contains("999"), "{iph}");

        let mp: String = c1
            .query_row("SELECT props FROM modelos WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert!(!mp.contains("999"), "{mp}");

        let (vf, vc): (String, String) = c1
            .query_row("SELECT filtro, config FROM visoes WHERE id = 90", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert!(!vf.contains("888") && !vf.contains("999"), "{vf}");
        assert!(!vc.contains("999"), "{vc}");

        let pc: String = c1
            .query_row("SELECT config FROM propriedades WHERE id = 2", [], |r| r.get(0))
            .unwrap();
        assert!(!pc.contains("888") && !pc.contains("999"), "{pc}");

        drop(c1);
        drop(c2);
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn m6_migracao_concorrente_multi_conexao_sem_duplicate_column() {
        use std::sync::{Arc, Barrier};

        let dir = std::env::temp_dir().join(format!("atelier-m6-race-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("atelier.db");

        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;").unwrap();
            migrar_ate_versao_para_teste(&conn, 21).unwrap();
            conn.execute(
                "INSERT INTO itens (id, codigo, titulo, tipo_id, corpo, props, criado_em, atualizado_em) \
                 VALUES (1, 'a1b2c3d', 'Concorrente', 1, 'corpo', '{}', '2026-01-01', '2026-01-01')",
                [],
            )
            .unwrap();
        }

        let n = 8usize;
        let barreira = Arc::new(Barrier::new(n));
        let mut handles = Vec::with_capacity(n);
        for i in 0..n {
            let b = barreira.clone();
            let p = db_path.clone();
            handles.push(std::thread::spawn(move || {
                let dev = DeviceLocal::para_teste(&format!("dev-m6-{i}"), "linux");
                b.wait();
                let conn = abrir_com_device(&p, &dev).unwrap();
                let versao: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
                assert_eq!(versao as usize, crate::db::VERSAO_ATUAL);
                let item_uuid: String = conn
                    .query_row("SELECT uuid FROM itens WHERE id = 1", [], |r| r.get(0))
                    .unwrap();
                let workspace_id: String = conn
                    .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
                    .unwrap();
                (workspace_id, item_uuid)
            }));
        }

        let res: Vec<(String, String)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for par in &res[1..] {
            assert_eq!(par, &res[0], "todas as conexões devem enxergar o mesmo bancada_id e item_uuid");
        }
        assert!(!res[0].0.is_empty() && !res[0].1.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migracao_v23_para_v24_preserva_linhas_e_cria_indice_parcial() {
        let dir = std::env::temp_dir().join(format!("atelier-mig24-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("atelier.db");

        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
            migrar_ate_versao_para_teste(&conn, 23).unwrap();
            let sha = "a".repeat(64);
            conn.execute(
                "INSERT INTO sync_arquivos \
                 (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, hlc, apagado_em, ultimo_sha256_sincronizado, estado_local) \
                 VALUES ('u-old-apagado', 'itens/p/a.md', 5, ?1, '[]', 0, 'h1', '2026-01-01T00:00:00Z', ?1, 'local'), \
                        ('u-ativo', 'itens/p/b.md', 10, ?1, '[]', 1, 'h2', NULL, ?1, 'local')",
                [sha],
            )
            .unwrap();
        }

        let dev = DeviceLocal::para_teste("dev-mig24", "linux");
        let conn = abrir_com_device(&db_path, &dev).unwrap();
        let versao: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(versao as usize, crate::db::VERSAO_ATUAL);

        // Linhas preservadas com novas colunas inicializadas
        let (dev_id, mod_em, staging): (String, Option<String>, i64) = conn
            .query_row(
                "SELECT device_id, modificado_em, staging_baixados FROM sync_arquivos WHERE arquivo_uuid = 'u-ativo'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(dev_id, "");
        assert!(mod_em.is_none());
        assert_eq!(staging, 0);

        // Índice único parcial permite recriar `itens/p/a.md` porque o anterior tem `apagado_em IS NOT NULL`
        let sha2 = "b".repeat(64);
        conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, hlc, device_id, apagado_em, estado_local, staging_baixados) \
             VALUES ('u-novo-ativo', 'itens/p/a.md', 7, ?1, '[]', 0, 'h3', 'dev-mig24', NULL, 'remoto', 0)",
            [&sha2],
        )
        .unwrap();

        // Mas continua proibindo dois ativos no mesmo caminho
        let dup = conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, hlc, device_id, apagado_em, estado_local, staging_baixados) \
             VALUES ('u-dup', 'itens/p/a.md', 7, ?1, '[]', 0, 'h4', 'dev-mig24', NULL, 'remoto', 0)",
            [&sha2],
        );
        assert!(dup.is_err(), "índice parcial deve impedir dois ativos no mesmo caminho");

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
