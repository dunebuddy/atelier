//! Um SQLite por dia (data local de quando o evento começou): `AAAA-MM-DD.db`.
//! Gravação só acrescentando, em lote dentro de uma transação. Retenção é apagar arquivo.

use super::{banco, Evento};
use chrono::{Local, NaiveDate, TimeZone};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Um arquivo da pasta. Serve também `AAAA-MM-DD-qualquer-coisa.db`, para juntar aqui os de outro computador.
#[derive(Debug, Clone)]
pub struct Dia {
    pub data: NaiveDate,
    pub caminho: PathBuf,
    pub bytes: u64,
}

pub fn listar(pasta: &Path) -> Vec<Dia> {
    let mut dias: Vec<Dia> = std::fs::read_dir(pasta)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| {
            let nome = f.file_name().into_string().ok()?;
            let base = nome.strip_suffix(".db")?;
            if base.len() > 10 && base.as_bytes()[10] != b'-' {
                return None;
            }
            let data = NaiveDate::parse_from_str(base.get(..10)?, "%Y-%m-%d").ok()?;
            Some(Dia { data, caminho: f.path(), bytes: f.metadata().ok()?.len() })
        })
        .collect();
    dias.sort_by(|a, b| (a.data, &a.caminho).cmp(&(b.data, &b.caminho)));
    dias
}

/// A data local de um instante.
pub fn data_de(ms: i64) -> NaiveDate {
    Local.timestamp_millis_opt(ms).earliest().map(|d| d.date_naive()).unwrap_or_default()
}

/// Acrescenta os eventos aos dias deles. No erro, devolve os que não foram gravados.
pub fn gravar(pasta: &Path, versao: &str, maquina: &str, eventos: Vec<Evento>) -> Result<(), (Vec<Evento>, String)> {
    let mut por_dia: BTreeMap<NaiveDate, Vec<Evento>> = BTreeMap::new();
    for e in eventos {
        por_dia.entry(data_de(e.quando)).or_default().push(e);
    }
    if let Err(e) = std::fs::create_dir_all(pasta) {
        return Err((por_dia.into_values().flatten().collect(), format!("não criei {}: {e}", pasta.display())));
    }
    let mut resto = vec![];
    let mut erro = None;
    for (dia, lote) in por_dia {
        if erro.is_none() {
            erro = gravar_dia(pasta, dia, versao, maquina, &lote).err().map(|e| format!("não gravei o dia {dia}: {e}"));
        }
        if erro.is_some() {
            resto.extend(lote);
        }
    }
    match erro {
        Some(e) => Err((resto, e)),
        None => Ok(()),
    }
}

fn remover_auxiliares(caminho: &Path) {
    let base = caminho.as_os_str();
    for suf in ["-journal", "-wal", "-shm"] {
        let mut aux = base.to_os_string();
        aux.push(suf);
        let _ = std::fs::remove_file(PathBuf::from(aux));
    }
}

fn eh_banco_estragado(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
    )
}

fn gravar_dia(pasta: &Path, dia: NaiveDate, versao: &str, maquina: &str, lote: &[Evento]) -> Result<(), Box<dyn std::error::Error>> {
    let destino = pasta.join(format!("{dia}.db"));
    match gravar_em(&destino, versao, maquina, lote) {
        Ok(()) => Ok(()),
        Err(erro) if destino.exists() && eh_banco_estragado(&erro) => {
            // estragado: fica de lado (e fora das consultas) e o dia recomeça
            eprintln!("atelier: telemetria: {} não abre ({erro}); guardei como .quebrado", destino.display());
            remover_auxiliares(&destino);
            std::fs::rename(&destino, pasta.join(format!("{dia}.quebrado")))?;
            gravar_em(&destino, versao, maquina, lote)?;
            Ok(())
        }
        Err(erro) => Err(Box::new(erro)),
    }
}

fn gravar_em(destino: &Path, versao: &str, maquina: &str, lote: &[Evento]) -> rusqlite::Result<()> {
    let mut c = banco::abrir_gravacao(destino)?;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;

    tx.execute("INSERT OR IGNORE INTO origens (versao, maquina) VALUES (?1, ?2)", params![versao, maquina])?;
    let origem_id: i64 = tx.query_row("SELECT id FROM origens WHERE versao = ?1 AND maquina = ?2", params![versao, maquina], |r| r.get(0))?;

    let mut etapas: HashMap<String, i64> = HashMap::new();
    {
        let mut s = tx.prepare("SELECT id, nome FROM etapas")?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            etapas.insert(r.get(1)?, r.get(0)?);
        }
    }

    {
        let mut ins_etapa = tx.prepare("INSERT OR IGNORE INTO etapas (nome) VALUES (?1)")?;
        let mut sel_etapa = tx.prepare("SELECT id FROM etapas WHERE nome = ?1")?;
        let mut ins_evento = tx.prepare("INSERT INTO eventos (quando, etapa_id, origem_id, duracao_ms, detalhe) VALUES (?1, ?2, ?3, ?4, ?5)")?;
        let mut ins_amostra = tx.prepare("INSERT INTO amostras (quando, etapa_id, origem_id, valor) VALUES (?1, ?2, ?3, ?4)")?;

        for e in lote {
            let etapa_id = if let Some(&id) = etapas.get(&e.etapa) {
                id
            } else {
                ins_etapa.execute(params![&e.etapa])?;
                let id: i64 = sel_etapa.query_row(params![&e.etapa], |r| r.get(0)).optional()?.unwrap_or_default();
                etapas.insert(e.etapa.clone(), id);
                id
            };
            if let Some(dur) = e.duracao_ms {
                ins_evento.execute(params![e.quando, etapa_id, origem_id, dur, &e.detalhe])?;
            }
            if let Some(val) = e.valor {
                ins_amostra.execute(params![e.quando, etapa_id, origem_id, val])?;
            }
        }
    }

    tx.commit()?;
    Ok(())
}

/// Apaga os dias além do prazo (contando hoje) e, se ainda passar do tamanho, os mais velhos (nunca o de hoje).
/// Devolve quantos saíram.
pub fn limpar(pasta: &Path, hoje: NaiveDate, dias: u32, max_bytes: u64) -> usize {
    let primeiro = hoje.checked_sub_days(chrono::Days::new(u64::from(dias.max(1)) - 1)).unwrap_or(NaiveDate::MIN);
    let todos = listar(pasta);
    let mut total: u64 = todos.iter().map(|d| d.bytes).sum();
    let mut saiu = 0;
    for d in todos {
        if (d.data < primeiro || (total > max_bytes && d.data < hoje)) && std::fs::remove_file(&d.caminho).is_ok() {
            remover_auxiliares(&d.caminho);
            total -= d.bytes;
            saiu += 1;
        }
    }
    saiu
}
