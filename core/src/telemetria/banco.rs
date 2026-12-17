//! Abertura dos arquivos SQLite de telemetria (um por dia, sem `profile` para a telemetria não medir a si mesma).

use rusqlite::{Connection, OpenFlags};
use std::path::Path;

const ESQUEMA: &str = r#"
CREATE TABLE IF NOT EXISTS origens (
    id INTEGER PRIMARY KEY,
    versao TEXT NOT NULL,
    maquina TEXT NOT NULL,
    UNIQUE(versao, maquina)
);
CREATE TABLE IF NOT EXISTS etapas (
    id INTEGER PRIMARY KEY,
    nome TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS eventos (
    quando INTEGER NOT NULL,
    etapa_id INTEGER NOT NULL,
    origem_id INTEGER NOT NULL,
    duracao_ms REAL NOT NULL,
    detalhe TEXT
);
CREATE INDEX IF NOT EXISTS idx_eventos_etapa ON eventos (etapa_id, quando);
CREATE TABLE IF NOT EXISTS amostras (
    quando INTEGER NOT NULL,
    etapa_id INTEGER NOT NULL,
    origem_id INTEGER NOT NULL,
    valor REAL NOT NULL
);
"#;

/// Abre (ou cria) o banco de um dia para acrescentar eventos em lote.
/// Usa `journal_mode = DELETE` para não deixar arquivos `-wal`/`-shm` ao lado do `.db`.
pub fn abrir_gravacao(caminho: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let c = Connection::open_with_flags(caminho, flags)?;
    c.execute_batch(
        "PRAGMA journal_mode = DELETE; \
         PRAGMA synchronous = NORMAL; \
         PRAGMA temp_store = MEMORY; \
         PRAGMA busy_timeout = 2000;",
    )?;
    c.execute_batch(ESQUEMA)?;
    Ok(c)
}

/// Abre o banco de um dia só para leitura, sem criar nem alterar nada no disco.
pub fn abrir_leitura(caminho: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let c = Connection::open_with_flags(caminho, flags)?;
    c.execute_batch(
        "PRAGMA query_only = ON; \
         PRAGMA temp_store = MEMORY; \
         PRAGMA cache_size = -2000;",
    )?;
    Ok(c)
}
