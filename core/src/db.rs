//! Banco do atelier: SQLite num arquivo local, migrations versionadas por `user_version`.
//!
//! Tipos e propriedades são dados (como no Notion). O item guarda os valores das propriedades num JSON
//! `{ "<id da propriedade>": valor }`; trocar o tipo do item não apaga valor nenhum.

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

#[derive(Debug)]
pub enum Erro {
    NaoEncontrado(String),
    Invalido(String),
    Banco(rusqlite::Error),
}

impl From<rusqlite::Error> for Erro {
    fn from(e: rusqlite::Error) -> Self {
        Erro::Banco(e)
    }
}

impl std::fmt::Display for Erro {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Erro::NaoEncontrado(s) => write!(f, "não encontrado: {s}"),
            Erro::Invalido(s) => write!(f, "{s}"),
            Erro::Banco(e) => write!(f, "erro no banco: {e}"),
        }
    }
}

pub type Res<T> = Result<T, Erro>;

pub fn agora() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

static ABERTOS: OnceLock<Mutex<HashMap<PathBuf, crate::sync::DeviceLocal>>> = OnceLock::new();

fn abertos() -> &'static Mutex<HashMap<PathBuf, crate::sync::DeviceLocal>> {
    ABERTOS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn chave_banco(caminho: &Path) -> PathBuf {
    std::fs::canonicalize(caminho).unwrap_or_else(|_| caminho.to_path_buf())
}

fn tx_escrita(conn: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
}

pub fn abrir(caminho: &Path) -> Res<Connection> {
    let device = crate::sync::identidade::DeviceLocal::carregar_ou_criar()?;
    abrir_com_device(caminho, &device)
}

/// Abre e migra um banco local usando um `DeviceLocal` explícito (útil para testes e simulador).
pub fn abrir_com_device(caminho: impl AsRef<Path>, device: &crate::sync::DeviceLocal) -> Res<Connection> {
    let caminho = caminho.as_ref();
    if let Some(dir) = caminho.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Erro::Invalido(format!("não criei {dir:?}: {e}")))?;
    }
    let mut conn = Connection::open(caminho)?;
    conn.profile(Some(crate::telemetria::consulta_sqlite));
    conn.execute_batch("PRAGMA busy_timeout=10000; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")?;
    let antes: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    migrar_com_contexto(&conn, caminho.parent(), device)?;
    configurar_contexto_sync(&conn, device, false)?;
    {
        let _suprimir = SuprimirSyncGuard::ativar(&conn)?;
        limpar_marca_historico(&conn)?;
        // bancada nasce limpa: as sementes das migrations antigas (Task, Dívida, Hoje...) saem de bancada ainda sem itens
        if antes < 12 && conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM itens)", [], |r| r.get::<_, bool>(0))? {
            limpar_sementes(&conn)?;
        }
    }
    abertos()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(chave_banco(caminho))
        .or_insert_with(|| device.clone());
    Ok(conn)
}

/// Abre uma nova conexão com um banco já inicializado (sem reexecutar `journal_mode=WAL`, migrações nem
/// `limpar_marca_historico`). Se o arquivo ainda não foi inicializado neste processo, delega para `abrir`.
pub fn abrir_conexao(caminho: &Path) -> Res<Connection> {
    let device = if caminho.exists() {
        abertos().lock().unwrap_or_else(|e| e.into_inner()).get(&chave_banco(caminho)).cloned()
    } else {
        None
    };
    let Some(device) = device else {
        return abrir(caminho);
    };
    let mut conn = Connection::open(caminho)?;
    conn.profile(Some(crate::telemetria::consulta_sqlite));
    conn.execute_batch("PRAGMA busy_timeout=10000; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")?;
    configurar_contexto_sync(&conn, &device, false)?;
    Ok(conn)
}

/// Abre uma conexão leve para operações recorrentes de sync P1 com `device` explícito.
///
/// Configura os mesmos PRAGMAs (`busy_timeout=10000`, `journal_mode=WAL`, `foreign_keys=ON`,
/// `synchronous=NORMAL`) e `_sync_ctx`; se o arquivo já existe, `PRAGMA user_version >= VERSAO_ATUAL`
/// e `sync_meta['bancada_id']` já está presente, pula toda a rotina de migrações, backfill e sementes.
/// Caso contrário, delega para [`abrir_com_device`].
pub fn abrir_conexao_sync(caminho: &Path, device: &crate::sync::DeviceLocal) -> Res<Connection> {
    if !caminho.exists() {
        return abrir_com_device(caminho, device);
    }
    let mut conn = Connection::open(caminho)?;
    conn.profile(Some(crate::telemetria::consulta_sqlite));
    conn.execute_batch(
        "PRAGMA busy_timeout=10000; PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;",
    )?;
    let versao: usize = conn
        .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    if versao >= VERSAO_ATUAL {
        let tem_workspace_id: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sync_meta WHERE chave = ?1 AND trim(valor) != '')",
                [crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if tem_workspace_id {
            configurar_contexto_sync(&conn, device, false)?;
            return Ok(conn);
        }
    }
    drop(conn);
    abrir_com_device(caminho, device)
}

/// Abre um banco SQLite em memória já migrado com um `DeviceLocal` explícito (nunca toca no disco).
pub fn abrir_em_memoria_com_device(device: &crate::sync::DeviceLocal) -> Res<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    migrar_com_contexto(&conn, None, device)?;
    configurar_contexto_sync(&conn, device, false)?;
    Ok(conn)
}

// ---------- contexto de sync por conexão e transação/savepoint atômico ----------

/// Guard RAII de transação atômica: usa `BEGIN IMMEDIATE` quando fora de transação
/// (evita deadlock de upgrade sob WAL multi-processo) e `SAVEPOINT` quando aninhado.
pub(crate) struct TxGuard<'a> {
    conn: &'a Connection,
    savepoint: Option<String>,
    ativo: bool,
}

impl<'a> TxGuard<'a> {
    pub(crate) fn iniciar(conn: &'a Connection) -> Res<Self> {
        if conn.is_autocommit() {
            conn.execute_batch("BEGIN IMMEDIATE;")?;
            Ok(Self { conn, savepoint: None, ativo: true })
        } else {
            static CONTADOR: AtomicU64 = AtomicU64::new(1);
            let id = CONTADOR.fetch_add(1, Ordering::Relaxed);
            let nome = format!("sp_db_{id}");
            conn.execute_batch(&format!("SAVEPOINT {nome};"))?;
            Ok(Self { conn, savepoint: Some(nome), ativo: true })
        }
    }

    pub(crate) fn commit(mut self) -> Res<()> {
        match &self.savepoint {
            None => self.conn.execute_batch("COMMIT;")?,
            Some(nome) => self.conn.execute_batch(&format!("RELEASE SAVEPOINT {nome};"))?,
        }
        self.ativo = false;
        Ok(())
    }
}

impl Drop for TxGuard<'_> {
    fn drop(&mut self) {
        if self.ativo {
            match &self.savepoint {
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

/// Registra o `DeviceLocal` e a flag `suprimir` numa `TEMP TABLE` isolada desta conexão SQLite.
pub(crate) fn configurar_contexto_sync(
    conn: &Connection,
    device: &crate::sync::DeviceLocal,
    suprimir: bool,
) -> Res<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS _sync_ctx ( \
             id INTEGER PRIMARY KEY CHECK (id = 1), \
             device_id TEXT NOT NULL, \
             encarnacao_id TEXT NOT NULL, \
             nome TEXT NOT NULL, \
             os TEXT NOT NULL, \
             suprimir INTEGER NOT NULL DEFAULT 0 \
         );",
    )?;
    conn.execute(
        "INSERT INTO temp._sync_ctx (id, device_id, encarnacao_id, nome, os, suprimir) \
         VALUES (1, ?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(id) DO UPDATE SET \
             device_id = excluded.device_id, \
             encarnacao_id = excluded.encarnacao_id, \
             nome = excluded.nome, \
             os = excluded.os, \
             suprimir = excluded.suprimir",
        params![
            device.device_id,
            device.encarnacao_id,
            device.nome,
            device.os,
            if suprimir { 1 } else { 0 },
        ],
    )?;
    Ok(())
}

struct SuprimirSyncGuard<'a> {
    conn: &'a Connection,
    anterior: bool,
}

impl<'a> SuprimirSyncGuard<'a> {
    fn ativar(conn: &'a Connection) -> Res<Self> {
        let anterior = sync_suprimido(conn);
        let _ = conn.execute("UPDATE temp._sync_ctx SET suprimir = 1 WHERE id = 1", []);
        Ok(Self { conn, anterior })
    }
}

impl Drop for SuprimirSyncGuard<'_> {
    fn drop(&mut self) {
        let val = if self.anterior { 1 } else { 0 };
        let _ = self.conn.execute("UPDATE temp._sync_ctx SET suprimir = ?1 WHERE id = 1", [val]);
    }
}

pub(crate) fn sync_suprimido(conn: &Connection) -> bool {
    conn.query_row("SELECT suprimir FROM temp._sync_ctx WHERE id = 1", [], |r| r.get::<_, i64>(0))
        .map(|v| v != 0)
        .unwrap_or(false)
}

fn workspace_dir_da_conexao(conn: &Connection) -> Option<PathBuf> {
    let mut st = conn.prepare("PRAGMA database_list").ok()?;
    let mut rows = st.query([]).ok()?;
    while let Ok(Some(r)) = rows.next() {
        let nome: String = r.get(1).unwrap_or_default();
        if nome == "main" {
            let arq: String = r.get(2).unwrap_or_default();
            let arq = arq.trim();
            if !arq.is_empty() && !arq.starts_with(':') {
                return Path::new(arq).parent().map(Path::to_path_buf);
            }
            return None;
        }
    }
    None
}

/// Recupera `(DeviceLocal, bancada_dir)` associados à conexão sem tocar em `device.toml` em bancos `:memory:`.
pub(crate) fn contexto_sync(conn: &Connection) -> Res<(crate::sync::DeviceLocal, Option<PathBuf>)> {
    let workspace_dir = workspace_dir_da_conexao(conn);
    let salvo = conn
        .query_row(
            "SELECT device_id, encarnacao_id, nome, os FROM temp._sync_ctx WHERE id = 1",
            [],
            |r| {
                Ok(crate::sync::DeviceLocal {
                    device_id: r.get(0)?,
                    encarnacao_id: r.get(1)?,
                    nome: r.get(2)?,
                    os: r.get(3)?,
                })
            },
        )
        .optional();
    if let Ok(Some(dev)) = salvo {
        return Ok((dev, workspace_dir));
    }
    let dev = if workspace_dir.is_some() {
        crate::sync::DeviceLocal::carregar_ou_criar()?
    } else {
        crate::sync::DeviceLocal::para_teste("local", crate::sync::identidade::os_normalizado())
    };
    let _ = configurar_contexto_sync(conn, &dev, false);
    Ok((dev, workspace_dir))
}

fn device_de_hlc(hlc: &str) -> Option<String> {
    let dev = crate::sync::identidade::device_de_hlc(hlc);
    if dev.is_empty() { None } else { Some(dev.to_string()) }
}

pub(crate) fn ler_hlc_anterior_por_id(
    conn: &Connection,
    tabela: &str,
    id: i64,
) -> Res<(Option<String>, Option<String>)> {
    let hlc: Option<String> = conn
        .query_row(&format!("SELECT hlc FROM {tabela} WHERE id = ?1"), [id], |r| r.get(0))
        .optional()?
        .filter(|s: &String| !s.trim().is_empty());
    let dev = hlc.as_deref().and_then(device_de_hlc);
    Ok((hlc, dev))
}

fn ler_hlc_anterior_tipo_prop(
    conn: &Connection,
    tipo_id: i64,
    prop_id: i64,
) -> Res<(Option<String>, Option<String>)> {
    let hlc: Option<String> = conn
        .query_row(
            "SELECT hlc FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2",
            params![tipo_id, prop_id],
            |r| r.get(0),
        )
        .optional()?
        .filter(|s: &String| !s.trim().is_empty());
    let dev = hlc.as_deref().and_then(device_de_hlc);
    Ok((hlc, dev))
}

pub(crate) fn ler_uuid_e_hlc_por_id(
    conn: &Connection,
    tabela: &str,
    id: i64,
) -> Res<Option<(String, Option<String>, Option<String>)>> {
    let row: Option<(Option<String>, String)> = conn
        .query_row(&format!("SELECT uuid, hlc FROM {tabela} WHERE id = ?1"), [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    Ok(row.and_then(|(u, h)| {
        let uuid = u.filter(|s| !s.trim().is_empty())?;
        let hlc = if h.trim().is_empty() { None } else { Some(h) };
        let dev = hlc.as_deref().and_then(device_de_hlc);
        Some((uuid, hlc, dev))
    }))
}

fn avancar_hlc_local(conn: &Connection) -> Res<Option<String>> {
    if sync_suprimido(conn) {
        return Ok(None);
    }
    let (device, _) = contexto_sync(conn)?;
    let hlc = crate::sync::identidade::avancar_hlc(
        conn,
        &device.device_id,
        crate::sync::identidade::agora_ms(),
    )?;
    Ok(Some(hlc))
}

pub(crate) fn emitir_upsert(
    conn: &Connection,
    tabela: &str,
    chave: crate::sync::log::ChaveLocal,
    hlc_anterior: Option<&str>,
    device_anterior: Option<&str>,
    autor_texto: Option<&str>,
) -> Res<()> {
    if sync_suprimido(conn) {
        return Ok(());
    }
    let (device, workspace_dir) = contexto_sync(conn)?;
    let autor = match autor_texto {
        Some(a) => crate::sync::Autor::de_legado(Some(a), &device),
        None => crate::sync::Autor::humano_local(&device),
    };
    crate::sync::log::registrar_upsert(
        conn,
        tabela,
        chave,
        hlc_anterior,
        device_anterior,
        &device,
        &autor,
        workspace_dir.as_deref(),
    )?;
    Ok(())
}

pub(crate) fn emitir_tombstone(
    conn: &Connection,
    tabela: &str,
    entidade_uuid: &str,
    hlc_anterior: Option<&str>,
    device_anterior: Option<&str>,
    autor_texto: Option<&str>,
) -> Res<()> {
    if sync_suprimido(conn) || entidade_uuid.trim().is_empty() {
        return Ok(());
    }
    let (device, _) = contexto_sync(conn)?;
    let autor = match autor_texto {
        Some(a) => crate::sync::Autor::de_legado(Some(a), &device),
        None => crate::sync::Autor::humano_local(&device),
    };
    crate::sync::log::registrar_tombstone(
        conn,
        tabela,
        entidade_uuid,
        hlc_anterior,
        device_anterior,
        &device,
        &autor,
    )?;
    Ok(())
}

// Cada posição é uma versão. Nunca editar uma migration que já rodou: acrescentar outra.
const MIGRACOES: &[&str] = &[
    // 1 — estrutura
    r#"
    CREATE TABLE tipos (
        id INTEGER PRIMARY KEY,
        nome TEXT NOT NULL UNIQUE COLLATE NOCASE,
        icone TEXT NOT NULL DEFAULT '📄',
        cor TEXT,
        ordem INTEGER NOT NULL DEFAULT 0,
        criado_em TEXT NOT NULL
    );
    CREATE TABLE propriedades (
        id INTEGER PRIMARY KEY,
        nome TEXT NOT NULL UNIQUE COLLATE NOCASE,
        especie TEXT NOT NULL,
        opcoes TEXT NOT NULL DEFAULT '[]',
        criado_em TEXT NOT NULL
    );
    CREATE TABLE tipo_propriedades (
        tipo_id INTEGER NOT NULL REFERENCES tipos(id) ON DELETE CASCADE,
        propriedade_id INTEGER NOT NULL REFERENCES propriedades(id) ON DELETE CASCADE,
        ordem INTEGER NOT NULL DEFAULT 0,
        opcoes TEXT,
        PRIMARY KEY (tipo_id, propriedade_id)
    );
    CREATE TABLE itens (
        id INTEGER PRIMARY KEY,
        titulo TEXT NOT NULL DEFAULT '',
        tipo_id INTEGER REFERENCES tipos(id) ON DELETE SET NULL,
        corpo TEXT NOT NULL DEFAULT '',
        pasta TEXT,
        props TEXT NOT NULL DEFAULT '{}',
        criado_em TEXT NOT NULL,
        atualizado_em TEXT NOT NULL
    );
    CREATE INDEX itens_tipo ON itens(tipo_id);
    CREATE TABLE notas (
        id INTEGER PRIMARY KEY,
        item_id INTEGER NOT NULL REFERENCES itens(id) ON DELETE CASCADE,
        texto TEXT NOT NULL,
        autor TEXT NOT NULL,
        criado_em TEXT NOT NULL
    );
    CREATE INDEX notas_item ON notas(item_id);
    -- modelos (templates): um tipo pode ter vários; o item nasce com o título, o corpo e as propriedades do modelo
    CREATE TABLE modelos (
        id INTEGER PRIMARY KEY,
        tipo_id INTEGER NOT NULL REFERENCES tipos(id) ON DELETE CASCADE,
        nome TEXT NOT NULL,
        titulo TEXT NOT NULL DEFAULT '',
        corpo TEXT NOT NULL DEFAULT '',
        props TEXT NOT NULL DEFAULT '{}',
        padrao INTEGER NOT NULL DEFAULT 0,
        criado_em TEXT NOT NULL
    );
    "#,
    // 2 — sementes (ponto de partida; tudo editável pela tela)
    r#"
    INSERT INTO propriedades (id, nome, especie, opcoes, criado_em) VALUES
      (1, 'Status', 'status', '[]', datetime('now')),
      (2, 'Prioridade', 'selecao', '[{"nome":"Alta","cor":"red"},{"nome":"Média","cor":"yellow"},{"nome":"Baixa","cor":"gray"}]', datetime('now')),
      (3, 'Prazo', 'data', '[]', datetime('now')),
      (4, 'Espaço', 'selecao', '[{"nome":"Trabalho","cor":"blue"},{"nome":"Fábrica","cor":"orange"},{"nome":"Pessoal","cor":"green"}]', datetime('now')),
      (5, 'Tags', 'multisselecao', '[]', datetime('now')),
      (6, 'Frente', 'selecao', '[]', datetime('now'));

    INSERT INTO tipos (id, nome, icone, ordem, criado_em) VALUES
      (1, 'Task', '✅', 1, datetime('now')),
      (2, 'Dívida', '🧾', 2, datetime('now')),
      (3, 'Pendência', '⏳', 3, datetime('now')),
      (4, 'Desejo', '✨', 4, datetime('now')),
      (5, 'Nota', '📝', 5, datetime('now'));

    INSERT INTO tipo_propriedades (tipo_id, propriedade_id, ordem, opcoes) VALUES
      (1, 1, 1, '[{"nome":"A fazer","cor":"gray"},{"nome":"Em andamento","cor":"blue"},{"nome":"Feita","cor":"green","historico":true},{"nome":"Cancelada","cor":"red","historico":true}]'),
      (1, 2, 2, NULL), (1, 3, 3, NULL), (1, 4, 4, NULL), (1, 6, 5, NULL), (1, 5, 6, NULL),
      (2, 1, 1, '[{"nome":"A FAZER","cor":"gray"},{"nome":"EM ANDAMENTO","cor":"blue"},{"nome":"A VALIDAR","cor":"purple"},{"nome":"ADIADA","cor":"yellow"},{"nome":"FEITA","cor":"green","historico":true},{"nome":"DESCARTADA","cor":"red","historico":true},{"nome":"ABSORVIDA","cor":"brown","historico":true},{"nome":"ACEITA","cor":"orange","historico":true}]'),
      (2, 6, 2, NULL), (2, 2, 3, NULL), (2, 4, 4, NULL), (2, 5, 5, NULL),
      (3, 1, 1, '[{"nome":"Aberta","cor":"blue"},{"nome":"Aguardando terceiro","cor":"yellow"},{"nome":"Resolvida","cor":"green","historico":true}]'),
      (3, 3, 2, NULL), (3, 4, 3, NULL), (3, 5, 4, NULL),
      (4, 1, 1, '[{"nome":"Ideia","cor":"purple"},{"nome":"Virou demanda","cor":"green","historico":true},{"nome":"Descartado","cor":"red","historico":true}]'),
      (4, 4, 2, NULL), (4, 5, 3, NULL),
      (5, 4, 1, NULL), (5, 5, 2, NULL);

    INSERT INTO modelos (tipo_id, nome, corpo, props, padrao, criado_em) VALUES
      (1, 'Task', '## Contexto

## O que fazer

- [ ] Primeiro passo

## Referências
', '{"1":"A fazer","2":"Média"}', 1, datetime('now')),
      (2, 'Dívida', '## Problema

## Impacto

## Proposta
', '{"1":"A FAZER"}', 1, datetime('now')),
      (3, 'Pendência', '## O que falta

## Com quem
', '{"1":"Aberta"}', 1, datetime('now')),
      (4, 'Desejo', '', '{"1":"Ideia"}', 1, datetime('now'));
    "#,
    // 3 — código visível do item: 7 hexadecimais aleatórios, tamanho fixo (o id numérico fica só para o banco)
    r#"
    ALTER TABLE itens ADD COLUMN codigo TEXT;
    UPDATE itens SET codigo = substr(lower(hex(randomblob(4))), 1, 7) WHERE codigo IS NULL;
    CREATE UNIQUE INDEX itens_codigo ON itens(codigo);
    "#,
    // 4 — visões: o menu lateral. Cada uma é filtro + período + jeito de mostrar (tabela, lista, kanban, linha).
    //     filtro: { tipos: [id], sem_tipo, props: { "<id>": [valores] }, texto, historico, periodo }
    //     config: { agrupar_por: <id da propriedade>, colunas: [ids] }
    r#"
    CREATE TABLE visoes (
        id INTEGER PRIMARY KEY,
        nome TEXT NOT NULL,
        icone TEXT NOT NULL DEFAULT '◇',
        ordem INTEGER NOT NULL DEFAULT 0,
        layout TEXT NOT NULL DEFAULT 'tabela',
        filtro TEXT NOT NULL DEFAULT '{}',
        config TEXT NOT NULL DEFAULT '{}',
        criado_em TEXT NOT NULL
    );
    INSERT INTO visoes (nome, icone, ordem, layout, filtro, criado_em) VALUES
      ('Hoje', '☀️', 1, 'linha', '{"periodo":"hoje","historico":true}', datetime('now')),
      ('Caixa de entrada', '📥', 2, 'lista', '{"sem_tipo":true}', datetime('now')),
      ('Todos os itens', '🗂️', 3, 'tabela', '{}', datetime('now'));
    INSERT INTO visoes (nome, icone, ordem, layout, filtro, config, criado_em)
      SELECT 'Quadro de ' || lower(nome) || 's', '🧱', 4, 'kanban', json_object('tipos', json_array(id)),
             json_object('agrupar_por', 1), datetime('now')
      FROM tipos WHERE id = 1;
    INSERT INTO visoes (nome, icone, ordem, layout, filtro, criado_em)
      SELECT nome, icone, 10 + ordem, 'tabela', json_object('tipos', json_array(id)), datetime('now') FROM tipos;
    "#,
    // 5 — nota editada guarda a hora da edição
    r#"
    ALTER TABLE notas ADD COLUMN editado_em TEXT;
    "#,
    // 6 — lixeira (apagar é lógico) e versões anteriores de textos (corpo do item, nota)
    r#"
    ALTER TABLE itens ADD COLUMN apagado_em TEXT;
    ALTER TABLE notas ADD COLUMN apagado_em TEXT;
    CREATE TABLE versoes (
        id INTEGER PRIMARY KEY,
        alvo TEXT NOT NULL,
        alvo_id INTEGER NOT NULL,
        conteudo TEXT NOT NULL,
        autor TEXT NOT NULL,
        criado_em TEXT NOT NULL
    );
    CREATE INDEX versoes_alvo ON versoes(alvo, alvo_id);
    "#,
    // 7 — relações entre itens. tipo: pai (de é filho de para) · relacionado · bloqueia (de bloqueia para)
    //     · absorvido (de foi absorvido por para)
    r#"
    CREATE TABLE relacoes (
        id INTEGER PRIMARY KEY,
        de_id INTEGER NOT NULL REFERENCES itens(id) ON DELETE CASCADE,
        para_id INTEGER NOT NULL REFERENCES itens(id) ON DELETE CASCADE,
        tipo TEXT NOT NULL,
        criado_em TEXT NOT NULL,
        UNIQUE (de_id, para_id, tipo)
    );
    CREATE INDEX relacoes_para ON relacoes(para_id);
    "#,
    // 8 — visão "Vence em breve" onde existe a propriedade Prazo semente (vencidos + próximos 7 dias, por prazo)
    r#"
    INSERT INTO visoes (nome, icone, ordem, layout, filtro, config, criado_em)
      SELECT 'Vence em breve', '⏰', 5, 'lista',
             json_object('datas', json_object(CAST(id AS TEXT), json_object('modo', 'proximos', 'dias', 7, 'com_vencidos', json('true')))),
             json_object('ordenar', json_object('prop', id, 'asc', json('true'))), datetime('now')
      FROM propriedades WHERE nome = 'Prazo' AND especie = 'data' LIMIT 1;
    "#,
    // 9 — visões podem ficar em grupos no menu
    r#"
    ALTER TABLE visoes ADD COLUMN grupo TEXT;
    "#,
    // 10 — relações deixam de ser fixas: viram propriedades da espécie "relacao" (valor = lista de códigos), com
    //      config { inverso, um_so }. As relações gravadas na tabela antiga viram valores dessas propriedades.
    r#"
    ALTER TABLE propriedades ADD COLUMN config TEXT NOT NULL DEFAULT '{}';
    INSERT OR IGNORE INTO propriedades (nome, especie, opcoes, config, criado_em)
      SELECT 'Pai', 'relacao', '[]', '{"inverso":"Filhos","um_so":true}', datetime('now') WHERE EXISTS (SELECT 1 FROM relacoes WHERE tipo = 'pai');
    UPDATE itens SET props = json_set(props,
        '$."' || (SELECT id FROM propriedades WHERE nome = 'Pai' AND especie = 'relacao') || '"',
        json((SELECT json_group_array(o.codigo) FROM relacoes r JOIN itens o ON o.id = r.para_id WHERE r.de_id = itens.id AND r.tipo = 'pai')))
      WHERE EXISTS (SELECT 1 FROM relacoes r WHERE r.de_id = itens.id AND r.tipo = 'pai')
        AND EXISTS (SELECT 1 FROM propriedades WHERE nome = 'Pai' AND especie = 'relacao');
    INSERT OR IGNORE INTO tipo_propriedades (tipo_id, propriedade_id, ordem)
      SELECT DISTINCT i.tipo_id, p.id, 90 FROM relacoes r JOIN itens i ON i.id = r.de_id
        JOIN propriedades p ON p.nome = 'Pai' AND p.especie = 'relacao'
      WHERE r.tipo = 'pai' AND i.tipo_id IS NOT NULL;
    INSERT OR IGNORE INTO propriedades (nome, especie, opcoes, config, criado_em)
      SELECT 'Bloqueia', 'relacao', '[]', '{"inverso":"Bloqueado por"}', datetime('now') WHERE EXISTS (SELECT 1 FROM relacoes WHERE tipo = 'bloqueia');
    UPDATE itens SET props = json_set(props,
        '$."' || (SELECT id FROM propriedades WHERE nome = 'Bloqueia' AND especie = 'relacao') || '"',
        json((SELECT json_group_array(o.codigo) FROM relacoes r JOIN itens o ON o.id = r.para_id WHERE r.de_id = itens.id AND r.tipo = 'bloqueia')))
      WHERE EXISTS (SELECT 1 FROM relacoes r WHERE r.de_id = itens.id AND r.tipo = 'bloqueia')
        AND EXISTS (SELECT 1 FROM propriedades WHERE nome = 'Bloqueia' AND especie = 'relacao');
    INSERT OR IGNORE INTO tipo_propriedades (tipo_id, propriedade_id, ordem)
      SELECT DISTINCT i.tipo_id, p.id, 90 FROM relacoes r JOIN itens i ON i.id = r.de_id
        JOIN propriedades p ON p.nome = 'Bloqueia' AND p.especie = 'relacao'
      WHERE r.tipo = 'bloqueia' AND i.tipo_id IS NOT NULL;
    INSERT OR IGNORE INTO propriedades (nome, especie, opcoes, config, criado_em)
      SELECT 'Relacionado a', 'relacao', '[]', '{"inverso":"Relacionado a"}', datetime('now') WHERE EXISTS (SELECT 1 FROM relacoes WHERE tipo = 'relacionado');
    UPDATE itens SET props = json_set(props,
        '$."' || (SELECT id FROM propriedades WHERE nome = 'Relacionado a' AND especie = 'relacao') || '"',
        json((SELECT json_group_array(o.codigo) FROM relacoes r JOIN itens o ON o.id = r.para_id WHERE r.de_id = itens.id AND r.tipo = 'relacionado')))
      WHERE EXISTS (SELECT 1 FROM relacoes r WHERE r.de_id = itens.id AND r.tipo = 'relacionado')
        AND EXISTS (SELECT 1 FROM propriedades WHERE nome = 'Relacionado a' AND especie = 'relacao');
    INSERT OR IGNORE INTO tipo_propriedades (tipo_id, propriedade_id, ordem)
      SELECT DISTINCT i.tipo_id, p.id, 90 FROM relacoes r JOIN itens i ON i.id = r.de_id
        JOIN propriedades p ON p.nome = 'Relacionado a' AND p.especie = 'relacao'
      WHERE r.tipo = 'relacionado' AND i.tipo_id IS NOT NULL;
    INSERT OR IGNORE INTO propriedades (nome, especie, opcoes, config, criado_em)
      SELECT 'Absorvido por', 'relacao', '[]', '{"inverso":"Absorve","um_so":true}', datetime('now') WHERE EXISTS (SELECT 1 FROM relacoes WHERE tipo = 'absorvido');
    UPDATE itens SET props = json_set(props,
        '$."' || (SELECT id FROM propriedades WHERE nome = 'Absorvido por' AND especie = 'relacao') || '"',
        json((SELECT json_group_array(o.codigo) FROM relacoes r JOIN itens o ON o.id = r.para_id WHERE r.de_id = itens.id AND r.tipo = 'absorvido')))
      WHERE EXISTS (SELECT 1 FROM relacoes r WHERE r.de_id = itens.id AND r.tipo = 'absorvido')
        AND EXISTS (SELECT 1 FROM propriedades WHERE nome = 'Absorvido por' AND especie = 'relacao');
    INSERT OR IGNORE INTO tipo_propriedades (tipo_id, propriedade_id, ordem)
      SELECT DISTINCT i.tipo_id, p.id, 90 FROM relacoes r JOIN itens i ON i.id = r.de_id
        JOIN propriedades p ON p.nome = 'Absorvido por' AND p.especie = 'relacao'
      WHERE r.tipo = 'absorvido' AND i.tipo_id IS NOT NULL;
    DROP TABLE relacoes;
    "#,
    // 11 — busca de texto (FTS5, sem diferenciar acento): título + corpo de cada item e cada nota. Gatilhos mantêm
    //      o índice em dia. origem: 'i' (item, ref = id do item) ou 'n' (nota, ref = id da nota).
    r#"
    CREATE VIRTUAL TABLE busca USING fts5(item_id UNINDEXED, ref UNINDEXED, origem UNINDEXED, texto, tokenize = 'unicode61 remove_diacritics 2');
    INSERT INTO busca (item_id, ref, origem, texto) SELECT id, id, 'i', titulo || char(10) || corpo FROM itens;
    INSERT INTO busca (item_id, ref, origem, texto) SELECT item_id, id, 'n', texto FROM notas;
    CREATE TRIGGER busca_item_novo AFTER INSERT ON itens BEGIN
      INSERT INTO busca (item_id, ref, origem, texto) VALUES (new.id, new.id, 'i', new.titulo || char(10) || new.corpo);
    END;
    CREATE TRIGGER busca_item_muda AFTER UPDATE OF titulo, corpo ON itens BEGIN
      DELETE FROM busca WHERE origem = 'i' AND ref = old.id;
      INSERT INTO busca (item_id, ref, origem, texto) VALUES (new.id, new.id, 'i', new.titulo || char(10) || new.corpo);
    END;
    CREATE TRIGGER busca_item_sai AFTER DELETE ON itens BEGIN
      DELETE FROM busca WHERE item_id = old.id;
    END;
    CREATE TRIGGER busca_nota_nova AFTER INSERT ON notas BEGIN
      INSERT INTO busca (item_id, ref, origem, texto) VALUES (new.item_id, new.id, 'n', new.texto);
    END;
    CREATE TRIGGER busca_nota_muda AFTER UPDATE OF texto ON notas BEGIN
      DELETE FROM busca WHERE origem = 'n' AND ref = old.id;
      INSERT INTO busca (item_id, ref, origem, texto) VALUES (new.item_id, new.id, 'n', new.texto);
    END;
    CREATE TRIGGER busca_nota_sai AFTER DELETE ON notas BEGIN
      DELETE FROM busca WHERE origem = 'n' AND ref = old.id;
    END;
    "#,
    // 12 — "Todos os itens" é a visão fixa de toda bancada: não sai e não filtra (mostra até o histórico; muda só o
    //      jeito de mostrar)
    r#"
    ALTER TABLE visoes ADD COLUMN fixa INTEGER NOT NULL DEFAULT 0;
    UPDATE visoes SET fixa = 1, filtro = '{"historico":true}'
      WHERE id = (SELECT id FROM visoes WHERE nome = 'Todos os itens' ORDER BY id LIMIT 1);
    INSERT INTO visoes (nome, icone, ordem, layout, filtro, fixa, criado_em)
      SELECT 'Todos os itens', '🗂️', 0, 'tabela', '{"historico":true}', 1, datetime('now') WHERE NOT EXISTS (SELECT 1 FROM visoes WHERE fixa = 1);
    "#,
    // 13 — o item vira "documento" no que o usuário lê (0.2.1): a visão fixa muda de nome se ainda tem o de origem
    //      (as tabelas e o código continuam dizendo item)
    r#"
    UPDATE visoes SET nome = 'Todos os documentos' WHERE fixa = 1 AND nome = 'Todos os itens';
    "#,
    // 14 — ligações com índice: quem aponta para quem, por propriedade de relação. As relações moram em JSON dentro de
    //      `itens.props`; achar "quem aponta para este" varria o banco inteiro (50 ms com 20 mil documentos). Esta
    //      tabela é mantida pelo próprio banco (gatilhos) e só serve de índice: o valor de verdade continua no JSON.
    r#"
    CREATE TABLE ligacoes (item_id INTEGER NOT NULL, prop_id INTEGER NOT NULL, alvo TEXT NOT NULL);
    CREATE INDEX ligacoes_alvo ON ligacoes (alvo, prop_id);
    CREATE INDEX ligacoes_item ON ligacoes (item_id);
    CREATE TRIGGER ligacoes_ao_criar AFTER INSERT ON itens BEGIN
      INSERT INTO ligacoes (item_id, prop_id, alvo)
      SELECT NEW.id, CAST(j.key AS INTEGER), lower(x.value) FROM json_each(NEW.props) j, json_each(j.value) x
      WHERE j.type = 'array' AND CAST(j.key AS INTEGER) IN (SELECT id FROM propriedades WHERE especie = 'relacao');
    END;
    CREATE TRIGGER ligacoes_ao_mudar AFTER UPDATE OF props ON itens BEGIN
      DELETE FROM ligacoes WHERE item_id = NEW.id;
      INSERT INTO ligacoes (item_id, prop_id, alvo)
      SELECT NEW.id, CAST(j.key AS INTEGER), lower(x.value) FROM json_each(NEW.props) j, json_each(j.value) x
      WHERE j.type = 'array' AND CAST(j.key AS INTEGER) IN (SELECT id FROM propriedades WHERE especie = 'relacao');
    END;
    CREATE TRIGGER ligacoes_ao_apagar AFTER DELETE ON itens BEGIN
      DELETE FROM ligacoes WHERE item_id = OLD.id;
    END;
    INSERT INTO ligacoes (item_id, prop_id, alvo)
    SELECT i.id, CAST(j.key AS INTEGER), lower(x.value) FROM itens i, json_each(i.props) j, json_each(j.value) x
    WHERE j.type = 'array' AND CAST(j.key AS INTEGER) IN (SELECT id FROM propriedades WHERE especie = 'relacao');
    "#,
    // 15 — menções com índice: quem cita `#código` no texto ou numa nota. Achar isso varria o texto de todos (40 ms
    //      com 20 mil documentos). Quem grava texto ou nota chama `indexar_mencoes`; a migração preenche em seguida.
    r#"
    CREATE TABLE mencoes (item_id INTEGER NOT NULL, codigo TEXT NOT NULL);
    CREATE INDEX mencoes_codigo ON mencoes (codigo);
    CREATE INDEX mencoes_item ON mencoes (item_id);
    "#,
    // 16 — consultas salvas (SQL só de leitura sobre a bancada; ver consultas.rs)
    r#"
    CREATE TABLE consultas (id INTEGER PRIMARY KEY, nome TEXT NOT NULL UNIQUE, sql TEXT NOT NULL, criado_em TEXT NOT NULL, atualizado_em TEXT NOT NULL);
    "#,
    // 17 — favorito: campo fixo de todo documento (como o título), não uma propriedade
    r#"
    ALTER TABLE itens ADD COLUMN favorito INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX itens_favorito ON itens (favorito) WHERE favorito = 1;
    "#,
    // 18 — conversas com os agentes (ACP; ver conversa/). Cada conversa mora no workspace de um documento; os eventos
    //      normalizados (mensagens, ferramentas, trocas de agente) são a fonte da verdade, não o histórico do agente.
    r#"
    CREATE TABLE conversas (
      id INTEGER PRIMARY KEY,
      item_id INTEGER,
      titulo TEXT NOT NULL DEFAULT '',
      titulo_manual INTEGER NOT NULL DEFAULT 0,
      agente TEXT NOT NULL,
      sessao TEXT,
      sessao_agente TEXT,
      cwd TEXT,
      yolo INTEGER NOT NULL DEFAULT 1,
      estado TEXT NOT NULL DEFAULT '{}',
      criada_em TEXT NOT NULL,
      atualizada_em TEXT NOT NULL,
      arquivada INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX conversas_item ON conversas (item_id);
    CREATE TABLE conversa_eventos (
      conversa_id INTEGER NOT NULL,
      seq INTEGER NOT NULL,
      tipo TEXT NOT NULL,
      dados TEXT NOT NULL,
      hora TEXT NOT NULL,
      PRIMARY KEY (conversa_id, seq)
    );
    "#,
    // 19 — o orquestrador (conversa/orquestra.rs): cada trabalho que ele passa a outro modelo é uma conversa com `pai_id`
    //      (não aparece na lista nem na busca) e uma linha em `conversa_tarefas`, que diz em que pé está.
    r#"
    ALTER TABLE conversas ADD COLUMN pai_id INTEGER;
    CREATE INDEX conversas_pai ON conversas (pai_id) WHERE pai_id IS NOT NULL;
    CREATE TABLE conversa_tarefas (
      id INTEGER PRIMARY KEY,
      pai_id INTEGER NOT NULL,
      conversa_id INTEGER NOT NULL,
      evento INTEGER NOT NULL DEFAULT 0,
      titulo TEXT NOT NULL,
      pedido TEXT NOT NULL,
      agente TEXT NOT NULL,
      modelo TEXT NOT NULL,
      esforco TEXT NOT NULL DEFAULT '',
      motivo TEXT NOT NULL DEFAULT '',
      pasta TEXT NOT NULL,
      escreve INTEGER NOT NULL DEFAULT 1,
      estado TEXT NOT NULL DEFAULT 'fila',
      vez INTEGER NOT NULL DEFAULT 1,
      agora TEXT NOT NULL DEFAULT '',
      mudou INTEGER NOT NULL DEFAULT 0,
      espera TEXT,
      resultado TEXT,
      criada_em TEXT NOT NULL,
      comecou_em TEXT,
      terminou_em TEXT
    );
    CREATE INDEX conversa_tarefas_pai ON conversa_tarefas (pai_id);
    CREATE INDEX conversa_tarefas_conversa ON conversa_tarefas (conversa_id);
    "#,
    // 20 — o título de uma tarefa da equipe muda quando o trabalho dela muda; os de antes ficam aqui (lista em JSON).
    "ALTER TABLE conversa_tarefas ADD COLUMN titulos TEXT NOT NULL DEFAULT '[]';",
    // 21 — o esforço que realmente valeu na tarefa e, quando o pedido não pôde ser aplicado, o motivo.
    r#"
    ALTER TABLE conversa_tarefas ADD COLUMN esforco_aplicado TEXT NOT NULL DEFAULT '';
    ALTER TABLE conversa_tarefas ADD COLUMN esforco_erro TEXT NOT NULL DEFAULT '';
    "#,
    // 22 — fundação da sincronização P2P (v0.5.0): UUIDs, HLC, autoria estruturada, Bastão e tabelas sync_*
    r#"
    ALTER TABLE tipos ADD COLUMN uuid TEXT;
    ALTER TABLE tipos ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE tipos ADD COLUMN apagado_em TEXT;
    CREATE UNIQUE INDEX tipos_uuid ON tipos (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE propriedades ADD COLUMN uuid TEXT;
    ALTER TABLE propriedades ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE propriedades ADD COLUMN apagado_em TEXT;
    CREATE UNIQUE INDEX propriedades_uuid ON propriedades (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE tipo_propriedades ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE tipo_propriedades ADD COLUMN apagado_em TEXT;

    ALTER TABLE modelos ADD COLUMN uuid TEXT;
    ALTER TABLE modelos ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE modelos ADD COLUMN apagado_em TEXT;
    CREATE UNIQUE INDEX modelos_uuid ON modelos (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE itens ADD COLUMN uuid TEXT;
    ALTER TABLE itens ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE itens ADD COLUMN props_hlc TEXT NOT NULL DEFAULT '{}';
    ALTER TABLE itens ADD COLUMN autor_json TEXT NOT NULL DEFAULT '{}';
    CREATE UNIQUE INDEX itens_uuid ON itens (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE notas ADD COLUMN uuid TEXT;
    ALTER TABLE notas ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE notas ADD COLUMN autor_json TEXT NOT NULL DEFAULT '{}';
    CREATE UNIQUE INDEX notas_uuid ON notas (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE visoes ADD COLUMN uuid TEXT;
    ALTER TABLE visoes ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE visoes ADD COLUMN apagado_em TEXT;
    CREATE UNIQUE INDEX visoes_uuid ON visoes (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE versoes ADD COLUMN uuid TEXT;
    ALTER TABLE versoes ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE versoes ADD COLUMN autor_json TEXT NOT NULL DEFAULT '{}';
    ALTER TABLE versoes ADD COLUMN conflito INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE versoes ADD COLUMN conflito_origem TEXT;
    CREATE UNIQUE INDEX versoes_uuid ON versoes (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE consultas ADD COLUMN uuid TEXT;
    ALTER TABLE consultas ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE consultas ADD COLUMN apagado_em TEXT;
    CREATE UNIQUE INDEX consultas_uuid ON consultas (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE conversas ADD COLUMN uuid TEXT;
    ALTER TABLE conversas ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE conversas ADD COLUMN apagado_em TEXT;
    ALTER TABLE conversas ADD COLUMN autor_json TEXT NOT NULL DEFAULT '{}';
    ALTER TABLE conversas ADD COLUMN mandatario_device_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE conversas ADD COLUMN mandatario_geracao INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE conversas ADD COLUMN mandatario_turno_ativo TEXT NOT NULL DEFAULT 'ocioso';
    ALTER TABLE conversas ADD COLUMN mandatario_turno_id TEXT;
    ALTER TABLE conversas ADD COLUMN ultimo_os TEXT NOT NULL DEFAULT '';
    CREATE UNIQUE INDEX conversas_uuid ON conversas (uuid) WHERE uuid IS NOT NULL;

    ALTER TABLE conversa_eventos ADD COLUMN evento_uuid TEXT;
    ALTER TABLE conversa_eventos ADD COLUMN mandatario_geracao INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE conversa_eventos ADD COLUMN revisao INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE conversa_eventos ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE conversa_eventos ADD COLUMN apagado_em TEXT;
    ALTER TABLE conversa_eventos ADD COLUMN autor_json TEXT NOT NULL DEFAULT '{}';
    CREATE UNIQUE INDEX conversa_eventos_uuid ON conversa_eventos (evento_uuid) WHERE evento_uuid IS NOT NULL;

    ALTER TABLE conversa_tarefas ADD COLUMN uuid TEXT;
    ALTER TABLE conversa_tarefas ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE conversa_tarefas ADD COLUMN apagado_em TEXT;
    ALTER TABLE conversa_tarefas ADD COLUMN executor_device_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE conversa_tarefas ADD COLUMN pasta_rel TEXT NOT NULL DEFAULT '';
    CREATE UNIQUE INDEX conversa_tarefas_uuid ON conversa_tarefas (uuid) WHERE uuid IS NOT NULL;

    CREATE TABLE sync_meta (
        chave TEXT PRIMARY KEY,
        valor TEXT NOT NULL
    );

    CREATE TABLE sync_ops (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        op_id TEXT NOT NULL UNIQUE,
        device_id TEXT NOT NULL,
        hlc TEXT NOT NULL,
        tabela TEXT NOT NULL,
        entidade_uuid TEXT NOT NULL,
        objeto_tag BLOB NOT NULL,
        tipo_op TEXT NOT NULL,
        contexto_causal TEXT NOT NULL DEFAULT '{}',
        payload TEXT NOT NULL,
        autor_json TEXT NOT NULL,
        assinatura BLOB,
        origem TEXT NOT NULL DEFAULT 'local',
        criado_em TEXT NOT NULL
    );
    CREATE INDEX sync_ops_entidade ON sync_ops (tabela, entidade_uuid);
    CREATE INDEX sync_ops_tag ON sync_ops (objeto_tag);
    CREATE INDEX sync_ops_hlc ON sync_ops (hlc);

    CREATE TABLE sync_inbox (
        op_id TEXT PRIMARY KEY,
        dep_tabela TEXT NOT NULL,
        dep_uuid TEXT NOT NULL,
        hlc TEXT NOT NULL,
        op_json TEXT NOT NULL,
        recebido_em TEXT NOT NULL
    );
    CREATE INDEX sync_inbox_dep ON sync_inbox (dep_tabela, dep_uuid);

    CREATE TABLE sync_tombstones (
        tabela TEXT NOT NULL,
        entidade_uuid TEXT NOT NULL,
        hlc TEXT NOT NULL,
        device_id TEXT NOT NULL,
        apagado_em TEXT NOT NULL,
        epoca INTEGER NOT NULL DEFAULT 1,
        PRIMARY KEY (tabela, entidade_uuid)
    );
    CREATE INDEX sync_tombstones_epoca ON sync_tombstones (epoca, hlc);

    CREATE TABLE sync_watermarks (
        peer_device_id TEXT PRIMARY KEY,
        ultimo_seq_enviado INTEGER NOT NULL DEFAULT 0,
        ultimo_hlc_recebido TEXT NOT NULL DEFAULT '',
        atualizado_em TEXT NOT NULL
    );

    CREATE TABLE sync_arquivos (
        arquivo_uuid TEXT PRIMARY KEY,
        caminho_relativo TEXT NOT NULL UNIQUE,
        tamanho_bytes INTEGER NOT NULL,
        sha256_total TEXT NOT NULL,
        chunks_json TEXT NOT NULL DEFAULT '[]',
        executavel INTEGER NOT NULL DEFAULT 0,
        hlc TEXT NOT NULL,
        apagado_em TEXT,
        ultimo_sha256_sincronizado TEXT,
        estado_local TEXT NOT NULL DEFAULT 'local'
    );
    "#,
    // 23 — tabela estritamente local de idempotência de RPC remoto de conversas (nunca sincronizada em sync_ops)
    r#"
    CREATE TABLE IF NOT EXISTS conversa_rpc_requests (
        request_uuid TEXT PRIMARY KEY,
        conversa_uuid TEXT NOT NULL,
        geracao INTEGER NOT NULL,
        solicitante_device_id TEXT NOT NULL,
        acao TEXT NOT NULL,
        status TEXT NOT NULL,
        resposta_json TEXT,
        criado_em TEXT NOT NULL
    );
    "#,
    // 24 — recria sync_arquivos com índice único parcial em caminhos ativos, device_id, modificado_em,
    // staging_baixados, caminho_local_efetivo e conflito_local_pendente
    r#"
    CREATE TABLE sync_arquivos_v24 (
        arquivo_uuid TEXT PRIMARY KEY,
        caminho_relativo TEXT NOT NULL,
        tamanho_bytes INTEGER NOT NULL,
        sha256_total TEXT NOT NULL,
        chunks_json TEXT NOT NULL,
        executavel INTEGER NOT NULL DEFAULT 0,
        hlc TEXT NOT NULL,
        device_id TEXT NOT NULL DEFAULT '',
        modificado_em TEXT,
        apagado_em TEXT,
        ultimo_sha256_sincronizado TEXT,
        estado_local TEXT NOT NULL DEFAULT 'remoto',
        staging_baixados INTEGER NOT NULL DEFAULT 0,
        caminho_local_efetivo TEXT,
        conflito_local_pendente INTEGER NOT NULL DEFAULT 0
    );
    INSERT INTO sync_arquivos_v24 (
        arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json,
        executavel, hlc, device_id, modificado_em, apagado_em,
        ultimo_sha256_sincronizado, estado_local, staging_baixados,
        caminho_local_efetivo, conflito_local_pendente
    )
    SELECT
        arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json,
        executavel, hlc, '', NULL, apagado_em,
        ultimo_sha256_sincronizado,
        CASE WHEN estado_local IN ('local', 'remoto', 'baixando') THEN estado_local ELSE 'remoto' END,
        0,
        NULL,
        0
    FROM sync_arquivos;
    DROP TABLE sync_arquivos;
    ALTER TABLE sync_arquivos_v24 RENAME TO sync_arquivos;
    CREATE UNIQUE INDEX sync_arquivos_caminho_ativo ON sync_arquivos (caminho_relativo) WHERE apagado_em IS NULL;
    CREATE INDEX sync_arquivos_estado ON sync_arquivos (estado_local);
    CREATE INDEX sync_arquivos_prefixo ON sync_arquivos (caminho_relativo);
    CREATE INDEX sync_arquivos_caminho_local ON sync_arquivos (caminho_local_efetivo) WHERE caminho_local_efetivo IS NOT NULL;
    "#,
    // 25 — lista de bancadas do workspace sincronizável via P1
    r#"
    CREATE TABLE workspaces (
        uuid TEXT PRIMARY KEY,
        chave TEXT NOT NULL UNIQUE,
        nome TEXT,
        usado_em INTEGER NOT NULL DEFAULT 0,
        arquivado_em INTEGER,
        hlc TEXT NOT NULL DEFAULT '',
        apagado_em TEXT
    );
    "#,
    // 26 — invalidação local da UI, sem registro no P1. Relações já moram em itens.props (migração 10).
    r#"
    CREATE TABLE dominio_meta (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        versao INTEGER NOT NULL DEFAULT 1
    );
    INSERT INTO dominio_meta (id) VALUES (1);
    CREATE TRIGGER dominio_itens_insert AFTER INSERT ON itens
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_itens_update AFTER UPDATE ON itens
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_itens_delete AFTER DELETE ON itens
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_tipos_insert AFTER INSERT ON tipos
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_tipos_update AFTER UPDATE ON tipos
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_tipos_delete AFTER DELETE ON tipos
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_propriedades_insert AFTER INSERT ON propriedades
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_propriedades_update AFTER UPDATE ON propriedades
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_propriedades_delete AFTER DELETE ON propriedades
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_tipo_propriedades_insert AFTER INSERT ON tipo_propriedades
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_tipo_propriedades_update AFTER UPDATE ON tipo_propriedades
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_tipo_propriedades_delete AFTER DELETE ON tipo_propriedades
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_visoes_insert AFTER INSERT ON visoes
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_visoes_update AFTER UPDATE ON visoes
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_visoes_delete AFTER DELETE ON visoes
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_consultas_insert AFTER INSERT ON consultas
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_consultas_update AFTER UPDATE ON consultas
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_consultas_delete AFTER DELETE ON consultas
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_notas_insert AFTER INSERT ON notas
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_notas_update AFTER UPDATE ON notas
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_notas_delete AFTER DELETE ON notas
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_modelos_insert AFTER INSERT ON modelos
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_modelos_update AFTER UPDATE ON modelos
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_modelos_delete AFTER DELETE ON modelos
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_workspaces_insert AFTER INSERT ON workspaces
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_workspaces_update AFTER UPDATE ON workspaces
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_workspaces_delete AFTER DELETE ON workspaces
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_versoes_insert AFTER INSERT ON versoes
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_versoes_update AFTER UPDATE ON versoes
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    CREATE TRIGGER dominio_versoes_delete AFTER DELETE ON versoes
    BEGIN UPDATE dominio_meta SET versao = versao + 1 WHERE id = 1; END;
    "#,
    // 27 — fundação única: tabela local de timers de conversa (estado do mandatário, sem sync_ops nem dominio_meta)
    //      e colunas de aposentadoria de conversas (#76, também sem triggers em dominio_meta).
    r#"
    CREATE TABLE IF NOT EXISTS conversa_timers (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        conversa_id INTEGER NOT NULL,
        espera_id INTEGER NOT NULL,
        motivo TEXT NOT NULL,
        mensagem TEXT NOT NULL,
        disparar_em INTEGER NOT NULL,
        repetir_cada_seg INTEGER NOT NULL DEFAULT 0,
        vez_atual INTEGER NOT NULL DEFAULT 1,
        max_vezes INTEGER NOT NULL DEFAULT 1,
        estado TEXT NOT NULL DEFAULT 'ativo',
        criado_em TEXT NOT NULL,
        UNIQUE(conversa_id, espera_id)
    );
    CREATE INDEX IF NOT EXISTS idx_conversa_timers_ativos
        ON conversa_timers (estado, disparar_em);
    ALTER TABLE conversas ADD COLUMN aposentada_em TEXT DEFAULT NULL;
    ALTER TABLE conversas ADD COLUMN aposentada_zip TEXT DEFAULT NULL;
    "#,
];

pub(crate) const VERSAO_ATUAL: usize = MIGRACOES.len();

/// Versão local das tabelas que alimentam a interface. Zero indica leitura indisponível.
pub fn dominio_versao(conn: &Connection) -> i64 {
    conn.query_row("SELECT versao FROM dominio_meta WHERE id = 1", [], |r| r.get(0)).unwrap_or(0)
}

// ---------- relações ----------
//
// O atelier não conhece "pai", "filho" nem "bloqueio": relação é uma espécie de propriedade como outra qualquer,
// criada por quem usa. O valor no item é a lista de códigos dos itens apontados (`["a3f9c21", ...]`). A config da
// propriedade (`{"inverso": "Bloqueado por", "um_so": true}`) diz como se lê do outro lado e se aceita um item só.

pub fn resumo_item(conn: &Connection, id: i64) -> Res<(String, String)> {
    conn.query_row("SELECT COALESCE(codigo, ''), titulo FROM itens WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("documento {id}")))
}

/// Nome, espécie e config de uma propriedade.
fn prop_info(conn: &Connection, pid: i64) -> Res<(String, String, Value)> {
    conn.query_row("SELECT nome, especie, config FROM propriedades WHERE id = ?", [pid], |r| {
        Ok((r.get(0)?, r.get(1)?, json_col(r.get(2)?)))
    })
    .optional()?
    .ok_or(Erro::NaoEncontrado(format!("propriedade {pid}")))
}

/// Aceita o id (`12`) ou o nome (`"Bloqueado por"`, sem diferenciar maiúsculas) da propriedade.
pub fn prop_por_nome_ou_id(conn: &Connection, v: &Value) -> Res<i64> {
    if let Some(id) = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())) {
        existe(conn, "propriedades", id)?;
        return Ok(id);
    }
    let nome = v.as_str().unwrap_or("").trim();
    conn.query_row("SELECT id FROM propriedades WHERE nome = ? COLLATE NOCASE", [nome], |r| r.get(0))
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("propriedade \"{nome}\"")))
}

/// Códigos guardados num valor de relação (tolera valor antigo em texto solto).
pub fn codigos_de(v: &Value) -> Vec<String> {
    match v {
        Value::Array(l) => l.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        Value::String(s) if !s.is_empty() => vec![s.clone()],
        _ => vec![],
    }
}

/// Normaliza o que veio para uma propriedade de relação: aceita código (com ou sem #), id numérico ou lista deles;
/// confere que cada item existe e não é o próprio. `um_so` fica com o último. Lista vazia vira `null`.
fn normalizar_relacao(conn: &Connection, proprio: Option<&str>, v: &Value, um_so: bool) -> Res<Value> {
    let brutos: Vec<Value> = match v {
        Value::Null => vec![],
        Value::Array(l) => l.clone(),
        outro => vec![outro.clone()],
    };
    let mut cods: Vec<String> = vec![];
    for b in brutos {
        let id = match &b {
            Value::Number(n) => id_por_numero(conn, n.as_i64().ok_or(Erro::Invalido("documento inválido na relação".into()))?)?,
            Value::String(s) if s.trim().is_empty() => continue,
            Value::String(s) => id_por_codigo(conn, s)?,
            _ => return Err(Erro::Invalido("relação aceita códigos de documento (#a3f9c21)".into())),
        };
        let (cod, _) = resumo_item(conn, id)?;
        if Some(cod.as_str()) == proprio {
            return Err(Erro::Invalido("um documento não se relaciona com ele mesmo".into()));
        }
        if !cods.contains(&cod) {
            cods.push(cod);
        }
    }
    if um_so && cods.len() > 1 {
        cods = vec![cods.pop().unwrap_or_default()];
    }
    Ok(if cods.is_empty() { Value::Null } else { json!(cods) })
}

/// Links: lista de `{ "url": "...", "rotulo": "..." }` (aceita também só a URL em texto). Lista vazia vira `null`.
fn normalizar_links(v: &Value) -> Res<Value> {
    let brutos = match v {
        Value::Null => vec![],
        Value::Array(l) => l.clone(),
        outro => vec![outro.clone()],
    };
    let mut l = vec![];
    for b in brutos {
        let (url, rotulo) = match &b {
            Value::String(s) => (s.trim().to_string(), None),
            Value::Object(o) => (
                o.get("url").and_then(|x| x.as_str()).unwrap_or("").trim().to_string(),
                o.get("rotulo").and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            ),
            _ => return Err(Erro::Invalido("link: use a URL em texto ou { url, rotulo }".into())),
        };
        if url.is_empty() {
            continue;
        }
        l.push(match rotulo {
            Some(r) => json!({ "url": url, "rotulo": r }),
            None => json!({ "url": url }),
        });
    }
    Ok(if l.is_empty() { Value::Null } else { Value::Array(l) })
}

/// "#a3f9c21 Título, #b... Outro" para a linha do tempo.
fn codigos_legiveis(conn: &Connection, cods: &[String]) -> String {
    if cods.is_empty() {
        return "—".into();
    }
    cods.iter()
        .map(|c| {
            let t: String = conn.query_row("SELECT titulo FROM itens WHERE codigo = ?", [c], |r| r.get(0)).unwrap_or_default();
            format!("#{c} {t}").trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Como a relação se lê do lado de quem é apontado.
fn rotulo_inverso(nome: &str, config: &Value) -> String {
    config.get("inverso").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        .unwrap_or(format!("{nome} (de)"))
}

/// Liga ou desliga um item numa propriedade de relação (atalho do MCP e da API: mexe na lista sem reenviar tudo).
pub fn ligar(conn: &Connection, de: i64, prop: i64, para: i64, desligar: bool, autor: &str) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let (_, especie, _) = prop_info(conn, prop)?;
    if especie != "relacao" {
        return Err(Erro::Invalido("essa propriedade não é de relação".into()));
    }
    let atual: Value = conn
        .query_row(&format!("SELECT json_extract(props, '$.\"{prop}\"') FROM itens WHERE id = ?"), [de], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("documento {de}")))?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let mut cods = codigos_de(&atual);
    let (cod_para, _) = resumo_item(conn, para)?;
    if desligar {
        cods.retain(|c| *c != cod_para);
    } else if !cods.contains(&cod_para) {
        cods.push(cod_para);
    }
    atualizar_item(conn, de, &json!({ "props": { prop.to_string(): cods }, "autor": autor }))?;
    tx.commit()
}

/// Resumo dos itens com estes códigos (para mostrar as relações sem carregar cada item).
pub fn resumos(conn: &Connection, cods: &[String]) -> Res<Vec<Value>> {
    let mut st = conn.prepare("SELECT id, codigo, titulo, tipo_id, apagado_em IS NOT NULL, props, favorito FROM itens WHERE codigo = ?")?;
    let mut v = vec![];
    for c in cods {
        let c = c.trim().trim_start_matches('#').to_lowercase();
        if let Some(x) = st
            .query_row([&c], |r| {
                Ok(json!({ "id": r.get::<_, i64>(0)?, "codigo": r.get::<_, String>(1)?, "titulo": r.get::<_, String>(2)?,
                           "tipo_id": r.get::<_, Option<i64>>(3)?, "na_lixeira": r.get::<_, bool>(4)?, "props": json_col(r.get(5)?), "favorito": r.get::<_, bool>(6)? }))
            })
            .optional()?
        {
            v.push(x);
        }
    }
    Ok(v)
}

/// Os itens um nível abaixo na árvore de uma visão. `sentido` "aponta": os itens que este aponta na propriedade
/// (ex.: "Bloqueado por" → quem bloqueia); "apontado": os itens que apontam para este nela (ex.: "Pai" → os filhos).
/// As pastas de um item e dos descendentes dele (pelas relações de pai: as de um item só, como Pai → Filhos),
/// descendo a árvore inteira. Devolve (pasta do item, pastas dos descendentes, quantos descendentes).
pub fn pastas_da_arvore(conn: &Connection, id: i64) -> Res<(Option<String>, Vec<String>, usize)> {
    let pasta: Option<String> = conn.query_row("SELECT pasta FROM itens WHERE id = ?", [id], |r| r.get(0))?;
    let pais: Vec<i64> = conn
        .prepare("SELECT id FROM propriedades WHERE especie = 'relacao' AND json_extract(config, '$.um_so') = 1")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut vistos = std::collections::HashSet::from([id]);
    let mut fila = vec![resumo_item(conn, id)?.0];
    let mut pastas = vec![];
    while let Some(cod) = fila.pop() {
        for p in &pais {
            let mut st = conn.prepare(&format!(
                "SELECT id, codigo, pasta FROM itens WHERE apagado_em IS NULL AND EXISTS \
                 (SELECT 1 FROM json_each(itens.props, '$.\"{p}\"') WHERE value = ?1)"
            ))?;
            let filhos = st
                .query_map([&cod], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            for (fid, fcod, fpasta) in filhos {
                if vistos.insert(fid) {
                    pastas.extend(fpasta);
                    fila.push(fcod);
                }
            }
        }
    }
    Ok((pasta, pastas, vistos.len() - 1))
}

/// Os códigos dos descendentes (Pai → Filhos, a árvore inteira, pelas relações de um só valor): o "achar pela
/// cadeia" do cofre (os segredos das tasks de um projeto).
pub fn codigos_descendentes(conn: &Connection, id: i64) -> Res<Vec<String>> {
    let pais: Vec<i64> = conn
        .prepare("SELECT id FROM propriedades WHERE especie = 'relacao' AND json_extract(config, '$.um_so') = 1")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut vistos = std::collections::HashSet::from([id]);
    let mut fila = vec![resumo_item(conn, id)?.0];
    let mut codigos = vec![];
    while let Some(cod) = fila.pop() {
        for p in &pais {
            let mut st = conn.prepare(&format!(
                "SELECT id, codigo FROM itens WHERE apagado_em IS NULL AND EXISTS                  (SELECT 1 FROM json_each(itens.props, '$.\"{p}\"') WHERE value = ?1)"
            ))?;
            let filhos = st.query_map([&cod], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
            for (fid, fcod) in filhos {
                if vistos.insert(fid) {
                    codigos.push(fcod.clone());
                    fila.push(fcod);
                }
            }
        }
    }
    Ok(codigos)
}

/// Sobe pelas mesmas relações de um só valor (Pai) até o primeiro pai, o de cima da família. Ciclo ou pai apagado
/// param a subida no último que existe.
pub fn raiz_da_familia(conn: &Connection, id: i64) -> Res<i64> {
    let pais: Vec<i64> = conn
        .prepare("SELECT id FROM propriedades WHERE especie = 'relacao' AND json_extract(config, '$.um_so') = 1 ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut atual = id;
    let mut vistos = std::collections::HashSet::from([id]);
    'subir: loop {
        for p in &pais {
            let acima: Option<i64> = conn
                .query_row(
                    &format!(
                        "SELECT o.id FROM itens i, json_each(i.props, '$.\"{p}\"') j JOIN itens o ON o.codigo = j.value \
                         WHERE i.id = ?1 AND o.apagado_em IS NULL LIMIT 1"
                    ),
                    [atual],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(a) = acima {
                if vistos.insert(a) {
                    atual = a;
                    continue 'subir;
                }
            }
        }
        return Ok(atual);
    }
}

pub fn ramo(conn: &Connection, id: i64, prop: i64, sentido: &str) -> Res<Vec<Item>> {
    let (cod, _) = resumo_item(conn, id)?;
    let sql = if sentido == "apontado" {
        format!(
            "SELECT * FROM itens WHERE apagado_em IS NULL AND id <> ?1 AND EXISTS \
             (SELECT 1 FROM json_each(itens.props, '$.\"{prop}\"') WHERE value = ?2) ORDER BY atualizado_em DESC, id DESC"
        )
    } else {
        format!(
            "SELECT * FROM itens WHERE apagado_em IS NULL AND id <> ?1 AND codigo IN \
             (SELECT value FROM json_each((SELECT props FROM itens WHERE id = ?1), '$.\"{prop}\"')) AND codigo <> ?2 ORDER BY atualizado_em DESC, id DESC"
        )
    };
    let mut st = conn.prepare(&sql)?;
    let v = st.query_map(params![id, cod], item_da_linha)?.collect::<Result<_, _>>()?;
    Ok(v)
}

/// Quem aponta para este item em alguma propriedade de relação (lido do lado dele, pelo rótulo inverso), e os itens
/// que o mencionam (`#código` no texto ou numa nota).
pub fn referencias_do_item(conn: &Connection, id: i64) -> Res<(Value, Value)> {
    let codigo: String = conn.query_row("SELECT COALESCE(codigo, '') FROM itens WHERE id = ?", [id], |r| r.get(0))?;
    let mut st = conn.prepare(
        "SELECT DISTINCT o.id, COALESCE(o.codigo, ''), o.titulo, o.tipo_id, p.id, p.nome, p.config, o.props, o.atualizado_em, o.favorito \
         FROM ligacoes l JOIN itens o ON o.id = l.item_id JOIN propriedades p ON p.id = l.prop_id AND p.especie = 'relacao' \
         WHERE l.alvo = lower(?2) AND o.apagado_em IS NULL AND o.id <> ?1 \
         ORDER BY p.nome, o.atualizado_em DESC",
    )?;
    let refs: Vec<Value> = st
        .query_map(params![id, codigo], |r| {
            let nome: String = r.get(5)?;
            let config = json_col(r.get(6)?);
            Ok(json!({
                "prop_id": r.get::<_, i64>(4)?, "rotulo": rotulo_inverso(&nome, &config),
                "outro_lado": config.get("outro_lado").and_then(|v| v.as_bool()).unwrap_or(true),
                "item": { "id": r.get::<_, i64>(0)?, "codigo": r.get::<_, String>(1)?, "titulo": r.get::<_, String>(2)?,
                          "tipo_id": r.get::<_, Option<i64>>(3)?, "props": json_col(r.get(7)?), "favorito": r.get::<_, bool>(9)? },
            }))
        })?
        .collect::<Result<_, _>>()?;
    let mut men = vec![];
    if !codigo.is_empty() {
        let padrao = codigo.to_lowercase();
        let mut st = conn.prepare(
            "SELECT DISTINCT i.id, i.codigo, i.titulo, i.tipo_id, i.atualizado_em, i.props, i.favorito FROM mencoes m JOIN itens i ON i.id = m.item_id \
             WHERE m.codigo = ?2 AND i.id <> ?1 AND i.apagado_em IS NULL ORDER BY i.atualizado_em DESC LIMIT 50",
        )?;
        men = st
            .query_map(params![id, padrao], |r| {
                Ok(json!({ "id": r.get::<_, i64>(0)?, "codigo": r.get::<_, String>(1)?, "titulo": r.get::<_, String>(2)?, "tipo_id": r.get::<_, Option<i64>>(3)?, "props": json_col(r.get(5)?), "favorito": r.get::<_, bool>(6)? }))
            })?
            .collect::<Result<_, _>>()?;
    }
    Ok((Value::Array(refs), Value::Array(men)))
}

pub const LAYOUTS: &[&str] = &["tabela", "lista", "kanban", "linha"];

/// Bancada limpa: tira o que as migrations semeiam (tipos Task, Dívida..., modelos, propriedades e visões). Ficam a
/// propriedade Status (base de todo tipo novo) e a visão fixa Todos os itens. Só roda em bancada sem itens.
pub fn limpar_sementes(conn: &Connection) -> Res<()> {
    let itens: i64 = conn.query_row("SELECT COUNT(*) FROM itens", [], |r| r.get(0))?;
    if itens > 0 {
        return Err(Erro::Invalido("o workspace já tem documentos; os tipos não foram tirados".into()));
    }
    let tx = tx_escrita(conn)?;
    tx.execute("DELETE FROM visoes WHERE fixa = 0", [])?;
    tx.execute("DELETE FROM tipos", [])?;
    tx.execute("DELETE FROM propriedades WHERE especie <> 'status'", [])?;
    tx.execute("UPDATE propriedades SET opcoes = '[]'", [])?;
    tx.commit()?;
    Ok(())
}

#[derive(Serialize)]
pub struct Visao {
    pub id: i64,
    pub nome: String,
    /// grupo no menu lateral (None = solta no topo)
    pub grupo: Option<String>,
    pub icone: String,
    pub ordem: i64,
    pub layout: String,
    pub filtro: Value,
    pub config: Value,
    /// a visão Todos os itens: não se apaga nem se filtra
    pub fixa: bool,
}

pub fn listar_visoes(conn: &Connection) -> Res<Vec<Visao>> {
    let mut st = conn.prepare("SELECT id, nome, icone, ordem, layout, filtro, config, grupo, fixa FROM visoes ORDER BY fixa DESC, ordem, id")?;
    let v = st
        .query_map([], |r| {
            Ok(Visao {
                id: r.get(0)?, nome: r.get(1)?, icone: r.get(2)?, ordem: r.get(3)?, layout: r.get(4)?,
                filtro: json_col(r.get(5)?), config: json_col(r.get(6)?), grupo: r.get(7)?, fixa: r.get(8)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

fn aplicar_campos_visao(conn: &Connection, id: i64, dados: &Value) -> Res<()> {
    if let Some(n) = texto(dados, "nome").filter(|s| !s.is_empty()) {
        conn.execute("UPDATE visoes SET nome = ? WHERE id = ?", params![n, id])?;
    }
    if let Some(i) = texto(dados, "icone").filter(|s| !s.is_empty()) {
        conn.execute("UPDATE visoes SET icone = ? WHERE id = ?", params![i, id])?;
    }
    if let Some(o) = dados.get("ordem").and_then(|v| v.as_i64()) {
        conn.execute("UPDATE visoes SET ordem = ? WHERE id = ?", params![o, id])?;
    }
    if let Some(l) = texto(dados, "layout") {
        if !LAYOUTS.contains(&l.as_str()) {
            return Err(Erro::Invalido(format!("layout desconhecido: {l} (use {})", LAYOUTS.join(", "))));
        }
        conn.execute("UPDATE visoes SET layout = ? WHERE id = ?", params![l, id])?;
    }
    if let Some(g) = dados.get("grupo") {
        let g = g.as_str().map(str::trim).filter(|s| !s.is_empty());
        conn.execute("UPDATE visoes SET grupo = ? WHERE id = ?", params![g, id])?;
    }
    let fixa: bool = conn.query_row("SELECT fixa FROM visoes WHERE id = ?", [id], |r| r.get(0))?;
    for campo in ["filtro", "config"] {
        if fixa && campo == "filtro" {
            continue;
        }
        if let Some(v @ Value::Object(_)) = dados.get(campo) {
            conn.execute(&format!("UPDATE visoes SET {campo} = ? WHERE id = ?"), params![v.to_string(), id])?;
        }
    }
    Ok(())
}

pub fn criar_visao(conn: &Connection, dados: &Value) -> Res<i64> {
    let tx = TxGuard::iniciar(conn)?;
    let ordem: i64 = conn.query_row("SELECT COALESCE(MAX(ordem), 0) + 1 FROM visoes", [], |r| r.get(0))?;
    conn.execute(
        "INSERT INTO visoes (nome, ordem, criado_em) VALUES (?, ?, ?)",
        params![texto(dados, "nome").filter(|s| !s.is_empty()).unwrap_or("Nova visão".into()), ordem, agora()],
    )?;
    let id = conn.last_insert_rowid();
    aplicar_campos_visao(conn, id, dados)?;
    emitir_upsert(conn, "visoes", id.into(), None, None, None)?;
    tx.commit()?;
    Ok(id)
}

pub fn atualizar_visao(conn: &Connection, id: i64, dados: &Value) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "visoes", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "visoes", id)?;
    aplicar_campos_visao(conn, id, dados)?;
    emitir_upsert(conn, "visoes", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    tx.commit()
}

pub fn apagar_visao(conn: &Connection, id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "visoes", id)?;
    if conn.query_row("SELECT fixa FROM visoes WHERE id = ?", [id], |r| r.get::<_, bool>(0))? {
        return Err(Erro::Invalido("Todos os documentos é a visão fixa do workspace; não sai".into()));
    }
    if let Some((uuid, hlc_ant, dev_ant)) = ler_uuid_e_hlc_por_id(conn, "visoes", id)? {
        emitir_tombstone(conn, "visoes", &uuid, hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }
    conn.execute("DELETE FROM visoes WHERE id = ?", [id])?;
    tx.commit()
}

/// Sorteia um código de 7 hexadecimais que ainda não existe nesta bancada nem em nenhuma outra (um só no atelier).
fn novo_codigo(conn: &Connection) -> Res<String> {
    for _ in 0..20 {
        let c: String = conn.query_row("SELECT substr(lower(hex(randomblob(4))), 1, 7)", [], |r| r.get(0))?;
        let existe: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM itens WHERE codigo = ?)", [&c], |r| r.get(0))?;
        if !existe && !crate::workspace::codigo_em_uso(&c) {
            return Ok(c);
        }
    }
    Err(Erro::Invalido("não consegui sortear um código livre".into()))
}

/// Aceita o código (`a3f9c21`, com ou sem `#`) e devolve o id interno.
pub fn id_por_codigo(conn: &Connection, codigo: &str) -> Res<i64> {
    let c = codigo.trim().trim_start_matches('#').to_lowercase();
    conn.query_row("SELECT id FROM itens WHERE codigo = ?", [&c], |r| r.get(0))
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("documento #{c}")))
}

/// Documento citado por um número: o id interno, ou, se não há documento com esse id, o código (código só com
/// dígitos, ex.: #5585351, chega como número quando o agente manda sem aspas; zeros à esquerda se perdem: 0012345).
pub fn id_por_numero(conn: &Connection, n: i64) -> Res<i64> {
    let existe: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM itens WHERE id = ?)", [n], |r| r.get(0))?;
    if existe || n < 0 {
        return Ok(n);
    }
    id_por_codigo(conn, &format!("{n:07}")).map_err(|_| Erro::NaoEncontrado(format!("documento #{n} (nem como código, nem como id)")))
}

/// Banco em memória já migrado (para os testes dos outros módulos).
#[cfg(test)]
pub fn abrir_em_memoria() -> Connection {
    let dev = crate::sync::DeviceLocal::para_teste("teste-memoria", crate::sync::identidade::os_normalizado());
    abrir_em_memoria_com_device(&dev).unwrap()
}

#[cfg(test)]
pub(crate) fn migrar(conn: &Connection) -> Res<()> {
    let dev = crate::sync::DeviceLocal::para_teste("teste-migrar", crate::sync::identidade::os_normalizado());
    migrar_com_contexto(conn, None, &dev)
}

pub(crate) fn migrar_com_contexto(
    conn: &Connection,
    workspace_dir: Option<&Path>,
    device: &crate::sync::DeviceLocal,
) -> Res<()> {
    let versao_inicial: usize =
        conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
    let mut rodou_22 = false;
    if versao_inicial < VERSAO_ATUAL {
        // M6: abre cada migração sob BEGIN IMMEDIATE e relê PRAGMA user_version dentro do lock
        // para impedir corrida `duplicate column` quando app e atelier-mcp abrem simultaneamente.
        loop {
            let tx = TxGuard::iniciar(conn)?;
            let atual: usize =
                conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
            if atual >= VERSAO_ATUAL {
                tx.commit()?;
                break;
            }
            let i = atual;
            let sql = MIGRACOES[i];
            conn.execute_batch(sql)?;
            conn.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            if i + 1 == 15 {
                // as menções dos documentos que já existiam
                let ids: Vec<i64> = conn
                    .prepare("SELECT id FROM itens")?
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                for id in ids {
                    indexar_mencoes(conn, id)?;
                }
            }
            if i + 1 == 22 {
                rodou_22 = true;
            }
            tx.commit()?;
        }
    }
    let falta_workspace_id: bool = conn
        .query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sync_meta WHERE chave = ?1)",
            [crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL],
            |r| r.get(0),
        )
        .unwrap_or(true);
    if rodou_22 || falta_workspace_id {
        crate::sync::migracao::backfill_fundacao(conn, workspace_dir, device)?;
    }
    configurar_contexto_sync(conn, device, false)?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn migrar_ate_versao_para_teste(conn: &Connection, ate: usize) -> Res<()> {
    let versao: usize = conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
    for (i, sql) in MIGRACOES.iter().enumerate().take(ate).skip(versao) {
        let tx = tx_escrita(conn)?;
        tx.execute_batch(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
    }
    Ok(())
}

// ---------- idempotência local de RPC remoto (conversa_rpc_requests) ----------

/// Resultado da tentativa de reserva idempotente de um `request_uuid` em `conversa_rpc_requests`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReservaRpcRequest {
    Reservado,
    Existente {
        status: String,
        resposta_json: Option<String>,
    },
    /// O `request_uuid` já existe, porém pertence a outra conversa ou outra ação.
    Conflito,
}

/// Reserva atomicamente (`BEGIN IMMEDIATE` / `SAVEPOINT` + `INSERT OR IGNORE`) um `request_uuid`
/// na tabela estritamente local `conversa_rpc_requests` (nunca sincronizada em `sync_ops`).
///
/// - Limpa oportunisticamente registros concluídos com mais de 24 horas;
/// - Se `request_uuid` já existir com `conversa_uuid` ou `acao` divergentes, devolve `Conflito`;
/// - Se estiver preso em `'pendente'` há mais de 60 segundos (crash anterior), permite reassumir
///   e reexecutar atomicamente.
pub fn reservar_rpc_request(
    conn: &Connection,
    request_uuid: &str,
    conversa_uuid: &str,
    geracao: i64,
    solicitante_device_id: &str,
    acao: &str,
) -> Res<ReservaRpcRequest> {
    let req = request_uuid.trim();
    if req.is_empty() {
        return Err(Erro::Invalido("request_uuid vazio".into()));
    }
    let tx = TxGuard::iniciar(conn)?;

    // Limpeza oportunista de registros concluídos/finalizados com mais de 24 horas.
    let _ = conn.execute(
        "DELETE FROM conversa_rpc_requests \
         WHERE status != 'pendente' AND datetime(criado_em) < datetime('now', '-24 hours')",
        [],
    );

    let agora_str = agora();
    let inserido = conn.execute(
        "INSERT OR IGNORE INTO conversa_rpc_requests \
         (request_uuid, conversa_uuid, geracao, solicitante_device_id, acao, status, resposta_json, criado_em) \
         VALUES (?1, ?2, ?3, ?4, ?5, 'pendente', NULL, ?6)",
        params![req, conversa_uuid, geracao, solicitante_device_id, acao, agora_str],
    )?;
    if inserido > 0 {
        tx.commit()?;
        return Ok(ReservaRpcRequest::Reservado);
    }
    let (conv_orig, acao_orig, status, resposta_json, criado_em): (
        String,
        String,
        String,
        Option<String>,
        String,
    ) = conn.query_row(
        "SELECT conversa_uuid, acao, status, resposta_json, criado_em \
         FROM conversa_rpc_requests WHERE request_uuid = ?1",
        [req],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;

    if conv_orig != conversa_uuid || acao_orig != acao {
        tx.commit()?;
        return Ok(ReservaRpcRequest::Conflito);
    }

    if status == "pendente"
        && let Ok(dt_criado) = chrono::DateTime::parse_from_rfc3339(&criado_em)
        && chrono::Utc::now().timestamp().saturating_sub(dt_criado.timestamp()) > 60
    {
        conn.execute(
            "UPDATE conversa_rpc_requests \
             SET geracao = ?1, solicitante_device_id = ?2, status = 'pendente', \
                 resposta_json = NULL, criado_em = ?3 \
             WHERE request_uuid = ?4",
            params![geracao, solicitante_device_id, agora_str, req],
        )?;
        tx.commit()?;
        return Ok(ReservaRpcRequest::Reservado);
    }

    tx.commit()?;
    Ok(ReservaRpcRequest::Existente {
        status,
        resposta_json,
    })
}

/// Finaliza o registro local de `request_uuid` em `conversa_rpc_requests` com o status e o JSON de resposta.
pub fn concluir_rpc_request(
    conn: &Connection,
    request_uuid: &str,
    ok: bool,
    resposta_json: Option<&str>,
) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let status = if ok { "concluido" } else { "erro" };
    conn.execute(
        "UPDATE conversa_rpc_requests SET status = ?1, resposta_json = ?2 WHERE request_uuid = ?3",
        params![status, resposta_json, request_uuid],
    )?;
    tx.commit()?;
    Ok(())
}

/// Os `#código` citados no texto: '#' e 7 hexadecimais (o código de um documento), sem outra letra ou número colado.
fn codigos_citados(texto: &str) -> Vec<String> {
    let b = texto.as_bytes();
    let mut v = vec![];
    for (i, _) in texto.match_indices('#') {
        let cod = &b[i + 1..(i + 8).min(b.len())];
        let depois = b.get(i + 8);
        if cod.len() == 7 && cod.iter().all(|c| c.is_ascii_hexdigit()) && !depois.is_some_and(|c| c.is_ascii_alphanumeric()) {
            v.push(String::from_utf8_lossy(cod).to_lowercase());
        }
    }
    v
}

/// Refaz o índice de menções de um documento: o que ele cita no texto e nas notas escritas (as automáticas, como
/// "Ligado: …", não contam). Chamado por quem grava texto ou nota.
pub fn indexar_mencoes(conn: &Connection, item_id: i64) -> Res<()> {
    conn.execute("DELETE FROM mencoes WHERE item_id = ?", [item_id])?;
    let corpo: String = conn.query_row("SELECT COALESCE(corpo, '') FROM itens WHERE id = ?", [item_id], |r| r.get(0)).optional()?.unwrap_or_default();
    let notas: Vec<String> = conn
        .prepare("SELECT texto FROM notas WHERE item_id = ? AND apagado_em IS NULL")?
        .query_map([item_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let automatica = |t: &str| t.starts_with("Ligado:") || t.starts_with("Desligado:") || t.find(": ").is_some_and(|i| t[i..].contains(" → "));
    let mut cods: Vec<String> = codigos_citados(&corpo);
    for n in notas.iter().filter(|n| !automatica(n)) {
        cods.extend(codigos_citados(n));
    }
    cods.sort();
    cods.dedup();
    for c in cods {
        conn.execute("INSERT INTO mencoes (item_id, codigo) VALUES (?, ?)", params![item_id, c])?;
    }
    Ok(())
}

fn item_da_nota(conn: &Connection, nota: i64) -> Res<i64> {
    Ok(conn.query_row("SELECT item_id FROM notas WHERE id = ?", [nota], |r| r.get(0))?)
}

fn json_col(s: Option<String>) -> Value {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

fn texto(v: &Value, campo: &str) -> Option<String> {
    v.get(campo).and_then(|x| x.as_str()).map(|s| s.trim().to_string())
}

/// Se `valor` ainda não é opção da propriedade (seleção, multisseleção ou status), acrescenta, no mesmo lugar onde
/// as opções moram (no tipo, se ele tem as suas, ou na propriedade). Como digitar uma opção nova na tela.
pub fn garantir_opcao(conn: &Connection, tipo_id: Option<i64>, prop_id: i64, valor: &str) -> Res<()> {
    let especie: Option<String> = conn.query_row("SELECT especie FROM propriedades WHERE id = ?", [prop_id], |r| r.get(0)).optional()?;
    let Some(especie) = especie else { return Ok(()) };
    if !["selecao", "multisselecao", "status"].contains(&especie.as_str()) || valor.trim().is_empty() {
        return Ok(());
    }
    let do_tipo: Option<Option<String>> = match tipo_id {
        Some(t) => conn
            .query_row("SELECT opcoes FROM tipo_propriedades WHERE tipo_id = ? AND propriedade_id = ?", params![t, prop_id], |r| r.get(0))
            .optional()?,
        None => None,
    };
    let no_tipo = matches!(do_tipo, Some(Some(_))) || (especie == "status" && do_tipo.is_some());
    let atual: Value = if no_tipo {
        json_col(do_tipo.flatten())
    } else {
        json_col(conn.query_row("SELECT opcoes FROM propriedades WHERE id = ?", [prop_id], |r| r.get(0))?)
    };
    let mut lista = atual.as_array().cloned().unwrap_or_default();
    if lista.iter().any(|o| o.get("nome").and_then(|n| n.as_str()) == Some(valor)) {
        return Ok(());
    }
    lista.push(json!({ "nome": valor, "cor": "gray" }));
    let txt = Value::Array(lista).to_string();
    let tx = TxGuard::iniciar(conn)?;
    if no_tipo {
        let tid = tipo_id.ok_or_else(|| Erro::Invalido("tipo_id ausente".into()))?;
        let (hlc_ant, dev_ant) = ler_hlc_anterior_tipo_prop(conn, tid, prop_id)?;
        conn.execute("UPDATE tipo_propriedades SET opcoes = ? WHERE tipo_id = ? AND propriedade_id = ?", params![txt, tid, prop_id])?;
        emitir_upsert(conn, "tipo_propriedades", (tid, prop_id).into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    } else {
        let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "propriedades", prop_id)?;
        conn.execute("UPDATE propriedades SET opcoes = ? WHERE id = ?", params![txt, prop_id])?;
        emitir_upsert(conn, "propriedades", prop_id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }
    tx.commit()
}

/// Até a 0.2.36 o `esquema` do MCP mostrava as opções de histórico como "Concluído (histórico)"; os agentes copiavam o
/// texto e a opção falsa nascia. Tira essa marca do fim de um valor.
pub fn sem_marca_historico(valor: &str) -> &str {
    let v = valor.trim_end();
    for marca in ["(histórico)", "(historico)", "(Histórico)", "(Historico)", "(HISTÓRICO)", "(HISTORICO)"] {
        if let Some(base) = v.strip_suffix(marca) {
            return base.trim_end();
        }
    }
    v
}

/// Junta as opções falsas "X (histórico)" na opção X (os documentos passam a ter X). Roda ao abrir o banco; sem
/// opção falsa, não faz nada.
pub fn limpar_marca_historico(conn: &Connection) -> Res<usize> {
    let mut listas: Vec<(Option<i64>, i64, String)> = conn
        .prepare("SELECT tipo_id, propriedade_id, opcoes FROM tipo_propriedades WHERE opcoes LIKE '%(hist%'")?
        .query_map([], |r| Ok((Some(r.get(0)?), r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    listas.extend(
        conn.prepare("SELECT id, opcoes FROM propriedades WHERE opcoes LIKE '%(hist%'")?
            .query_map([], |r| Ok((None, r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?,
    );
    let mut feitas = 0;
    for (tipo_id, prop_id, opcoes) in listas {
        let lista: Value = serde_json::from_str(&opcoes).unwrap_or(json!([]));
        let nomes: Vec<String> = lista.as_array().into_iter().flatten().filter_map(|o| o["nome"].as_str().map(String::from)).collect();
        for falsa in nomes.iter().filter(|n| sem_marca_historico(n) != n.as_str()) {
            let base = sem_marca_historico(falsa).to_string();
            let existe = nomes.iter().any(|n| n != falsa && n.eq_ignore_ascii_case(&base));
            if existe {
                fundir_opcao(conn, tipo_id, prop_id, falsa, &base)?;
            } else {
                mudar_opcao(conn, tipo_id, prop_id, falsa, &json!({ "nome": base, "historico": true }))?;
            }
            feitas += 1;
        }
    }
    Ok(feitas)
}

/// Os documentos com a opção `de` passam a ter `para` (que já existe), e `de` sai da lista.
fn fundir_opcao(conn: &Connection, tipo_id: Option<i64>, prop_id: i64, de: &str, para: &str) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let chave = prop_id.to_string();
    // o nome certo de `para` (a caixa pode ser outra)
    let linhas: Vec<(i64, Option<i64>, String, String, String)> = conn
        .prepare(&format!("SELECT id, tipo_id, props, props_hlc, hlc FROM itens WHERE json_extract(props, '$.\"{prop_id}\"') IS NOT NULL"))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<_, _>>()?;
    for (id, t, props, props_hlc_str, hlc_str) in linhas {
        if tipo_id.is_some() && t != tipo_id {
            continue;
        }
        let v_antes: Value = serde_json::from_str(&props).unwrap_or(json!({}));
        let mut v = v_antes.clone();
        let novo = match &v[&chave] {
            Value::String(x) if x == de => json!(para),
            Value::Array(l) => {
                let mut nova: Vec<Value> = vec![];
                for x in l {
                    let x = if x.as_str() == Some(de) { json!(para) } else { x.clone() };
                    if !nova.contains(&x) {
                        nova.push(x);
                    }
                }
                json!(nova)
            }
            _ => continue,
        };
        if novo != v[&chave] {
            v[&chave] = novo;
            let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
            let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
            let props_hlc_atual: Value = serde_json::from_str(&props_hlc_str).unwrap_or(json!({}));
            if let Some(hlc_props) = avancar_hlc_local(conn)? {
                let phlc_novo = crate::sync::log::atualizar_props_hlc_diff(&v_antes, &v, &props_hlc_atual, &hlc_props);
                conn.execute("UPDATE itens SET props = ?, props_hlc = ? WHERE id = ?", params![v.to_string(), phlc_novo.to_string(), id])?;
            } else {
                conn.execute("UPDATE itens SET props = ? WHERE id = ?", params![v.to_string(), id])?;
            }
            emitir_upsert(conn, "itens", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
        }
    }
    mudar_opcao(conn, tipo_id, prop_id, de, &json!({ "apagar": true }))?;
    tx.commit()
}

// ---------- esquema: tipos e propriedades ----------

#[derive(Serialize)]
pub struct TipoProp {
    pub propriedade_id: i64,
    pub ordem: i64,
    /// Opções próprias deste tipo (status, por ex.). `null` = usa as da propriedade.
    pub opcoes: Value,
}

#[derive(Serialize)]
pub struct Tipo {
    pub id: i64,
    pub nome: String,
    pub icone: String,
    pub cor: Option<String>,
    pub ordem: i64,
    pub propriedades: Vec<TipoProp>,
}

#[derive(Serialize)]
pub struct Propriedade {
    pub id: i64,
    pub nome: String,
    pub especie: String,
    pub opcoes: Value,
    /// relação: `{ "inverso": "Bloqueado por", "um_so": true }`
    pub config: Value,
}

pub const ESPECIES: &[&str] = &[
    "texto", "numero", "data", "checkbox", "url", "email", "telefone", "selecao", "multisselecao", "status", "relacao",
    "links", "criado_em", "atualizado_em", "lista", "formula",
];

/// Espécies que aceitam `config.lista` (vários valores).
const LISTAVEIS: &[&str] = &["texto", "numero", "data", "email", "telefone", "url"];

/// Confere e ajeita um valor simples conforme a espécie e a config da propriedade
/// (`numero`: `inteiro`, `casas`; `data`: `hora`). Vazio vira `null`.
fn normalizar_simples(nome: &str, especie: &str, config: &Value, v: &Value) -> Res<Value> {
    if v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Ok(Value::Null);
    }
    let invalido = |o: &str| Erro::Invalido(format!("{nome}: {o}"));
    Ok(match especie {
        "numero" => {
            let n = match v {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                Value::String(s) => s.trim().replace(' ', "").replace(',', ".").parse::<f64>().map_err(|_| invalido(&format!("\"{s}\" não é número")))?,
                _ => return Err(invalido("use um número")),
            };
            if config.get("inteiro").and_then(|x| x.as_bool()).unwrap_or(false) {
                if n.fract() != 0.0 {
                    return Err(invalido(&format!("{n} não é inteiro")));
                }
                json!(n as i64)
            } else if let Some(c) = config.get("casas").and_then(|x| x.as_u64()) {
                let f = 10f64.powi(c.min(10) as i32);
                json!((n * f).round() / f)
            } else {
                json!(n)
            }
        }
        "data" => {
            let s = v.as_str().ok_or_else(|| invalido("use AAAA-MM-DD"))?.trim();
            let com_hora = config.get("hora").and_then(|x| x.as_bool()).unwrap_or(false);
            let ok_dia = s.len() >= 10 && chrono::NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d").is_ok();
            if !ok_dia {
                return Err(invalido(&format!("\"{s}\" não é data (AAAA-MM-DD)")));
            }
            // com hora: AAAA-MM-DDTHH:MM (sem hora fica só o dia)
            if com_hora && s.len() >= 16 { json!(s[..16].replace(' ', "T")) } else { json!(s[..10]) }
        }
        "email" => {
            let s = v.as_str().unwrap_or("").trim();
            if !s.contains('@') || s.contains(' ') {
                return Err(invalido(&format!("\"{s}\" não parece e-mail")));
            }
            json!(s)
        }
        "telefone" => {
            let s = v.as_str().map(str::trim).map(String::from).unwrap_or_else(|| v.to_string());
            if !s.chars().all(|c| c.is_ascii_digit() || " +()-.".contains(c)) {
                return Err(invalido(&format!("\"{s}\" não parece telefone")));
            }
            json!(s)
        }
        "criado_em" | "atualizado_em" => return Err(invalido("é preenchida pelo atelier")),
        _ => v.clone(),
    })
}

/// Valor conforme a propriedade: lista (se `config.lista`) ou simples.
fn normalizar_valor(nome: &str, especie: &str, config: &Value, v: &Value) -> Res<Value> {
    if especie == "lista" {
        return Err(Erro::Invalido(format!("{nome}: é uma lista dinâmica, calculada pelos documentos ligados (não se escreve nela)")));
    }
    if especie == "formula" {
        return Err(Erro::Invalido(format!("{nome}: é uma fórmula, calculada das outras propriedades (não se escreve nela)")));
    }
    let lista = config.get("lista").and_then(|x| x.as_bool()).unwrap_or(false) && LISTAVEIS.contains(&especie);
    if !lista {
        return match v {
            // valor em lista numa propriedade simples: fica o primeiro
            Value::Array(l) if !["multisselecao"].contains(&especie) && LISTAVEIS.contains(&especie) => {
                normalizar_simples(nome, especie, config, l.first().unwrap_or(&Value::Null))
            }
            _ => normalizar_simples(nome, especie, config, v),
        };
    }
    let brutos = match v {
        Value::Null => vec![],
        Value::Array(l) => l.clone(),
        outro => vec![outro.clone()],
    };
    let mut l = vec![];
    for b in brutos {
        let x = normalizar_simples(nome, especie, config, &b)?;
        if !x.is_null() {
            l.push(x);
        }
    }
    Ok(if l.is_empty() { Value::Null } else { Value::Array(l) })
}

pub fn esquema(conn: &Connection) -> Res<Value> {
    let mut st = conn.prepare("SELECT id, nome, icone, cor, ordem FROM tipos ORDER BY ordem, id")?;
    let mut tipos: Vec<Tipo> = st
        .query_map([], |r| {
            Ok(Tipo { id: r.get(0)?, nome: r.get(1)?, icone: r.get(2)?, cor: r.get(3)?, ordem: r.get(4)?, propriedades: vec![] })
        })?
        .collect::<Result<_, _>>()?;
    let mut st = conn.prepare("SELECT propriedade_id, ordem, opcoes FROM tipo_propriedades WHERE tipo_id = ? ORDER BY ordem, propriedade_id")?;
    for t in &mut tipos {
        t.propriedades = st
            .query_map([t.id], |r| Ok(TipoProp { propriedade_id: r.get(0)?, ordem: r.get(1)?, opcoes: json_col(r.get(2)?) }))?
            .collect::<Result<_, _>>()?;
    }
    let mut st = conn.prepare("SELECT id, nome, especie, opcoes, config FROM propriedades ORDER BY id")?;
    let props: Vec<Propriedade> = st
        .query_map([], |r| {
            Ok(Propriedade { id: r.get(0)?, nome: r.get(1)?, especie: r.get(2)?, opcoes: json_col(r.get(3)?), config: json_col(r.get(4)?) })
        })?
        .collect::<Result<_, _>>()?;
    let mut st = conn.prepare("SELECT id, tipo_id, nome, titulo, corpo, props, padrao FROM modelos ORDER BY tipo_id, padrao DESC, nome")?;
    let modelos: Vec<Value> = st
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "tipo_id": r.get::<_, i64>(1)?, "nome": r.get::<_, String>(2)?,
                "titulo": r.get::<_, String>(3)?, "corpo": r.get::<_, String>(4)?,
                "props": json_col(r.get(5)?), "padrao": r.get::<_, bool>(6)?,
            }))
        })?
        .collect::<Result<_, _>>()?;
    Ok(json!({ "tipos": tipos, "propriedades": props, "modelos": modelos }))
}

// ---------- modelos (templates) ----------

fn aplicar_campos_modelo(conn: &Connection, id: i64, dados: &Value) -> Res<Vec<(i64, Option<String>, Option<String>)>> {
    if let Some(nome) = texto(dados, "nome").filter(|s| !s.is_empty()) {
        conn.execute("UPDATE modelos SET nome = ? WHERE id = ?", params![nome, id])?;
    }
    if let Some(t) = dados.get("titulo").and_then(|v| v.as_str()) {
        conn.execute("UPDATE modelos SET titulo = ? WHERE id = ?", params![t, id])?;
    }
    if let Some(c) = dados.get("corpo").and_then(|v| v.as_str()) {
        conn.execute("UPDATE modelos SET corpo = ? WHERE id = ?", params![c, id])?;
    }
    if let Some(p @ Value::Object(_)) = dados.get("props") {
        conn.execute("UPDATE modelos SET props = ? WHERE id = ?", params![p.to_string(), id])?;
    }
    let mut desmarcados = vec![];
    if let Some(true) = dados.get("padrao").and_then(|v| v.as_bool()) {
        let outros: Vec<(i64, String)> = conn
            .prepare("SELECT id, hlc FROM modelos WHERE tipo_id = (SELECT tipo_id FROM modelos WHERE id = ?1) AND id <> ?1 AND padrao = 1")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (oid, ohlc) in outros {
            let h = if ohlc.trim().is_empty() { None } else { Some(ohlc) };
            let d = h.as_deref().and_then(device_de_hlc);
            desmarcados.push((oid, h, d));
        }
        conn.execute("UPDATE modelos SET padrao = (id = ?1) WHERE tipo_id = (SELECT tipo_id FROM modelos WHERE id = ?1)", [id])?;
    } else if let Some(false) = dados.get("padrao").and_then(|v| v.as_bool()) {
        conn.execute("UPDATE modelos SET padrao = 0 WHERE id = ?", [id])?;
    }
    Ok(desmarcados)
}

pub fn criar_modelo(conn: &Connection, dados: &Value) -> Res<i64> {
    let tx = TxGuard::iniciar(conn)?;
    let tipo_id = dados.get("tipo_id").and_then(|v| v.as_i64()).ok_or(Erro::Invalido("o modelo precisa de tipo_id".into()))?;
    existe(conn, "tipos", tipo_id)?;
    let nome = texto(dados, "nome").filter(|s| !s.is_empty()).unwrap_or("Modelo".into());
    conn.execute(
        "INSERT INTO modelos (tipo_id, nome, criado_em) VALUES (?, ?, ?)",
        params![tipo_id, nome, agora()],
    )?;
    let id = conn.last_insert_rowid();
    let desmarcados = aplicar_campos_modelo(conn, id, dados)?;
    emitir_upsert(conn, "modelos", id.into(), None, None, None)?;
    for (oid, h, d) in desmarcados {
        emitir_upsert(conn, "modelos", oid.into(), h.as_deref(), d.as_deref(), None)?;
    }
    tx.commit()?;
    Ok(id)
}

pub fn atualizar_modelo(conn: &Connection, id: i64, dados: &Value) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "modelos", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "modelos", id)?;
    let desmarcados = aplicar_campos_modelo(conn, id, dados)?;
    emitir_upsert(conn, "modelos", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    for (oid, h, d) in desmarcados {
        emitir_upsert(conn, "modelos", oid.into(), h.as_deref(), d.as_deref(), None)?;
    }
    tx.commit()
}

pub fn apagar_modelo(conn: &Connection, id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "modelos", id)?;
    if let Some((uuid, hlc_ant, dev_ant)) = ler_uuid_e_hlc_por_id(conn, "modelos", id)? {
        emitir_tombstone(conn, "modelos", &uuid, hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }
    conn.execute("DELETE FROM modelos WHERE id = ?", [id])?;
    tx.commit()
}

pub fn criar_tipo(conn: &Connection, dados: &Value) -> Res<i64> {
    let tx = TxGuard::iniciar(conn)?;
    let nome = texto(dados, "nome").filter(|s| !s.is_empty()).ok_or(Erro::Invalido("o tipo precisa de nome".into()))?;
    let icone = texto(dados, "icone").filter(|s| !s.is_empty()).unwrap_or("📄".into());
    let ordem: i64 = conn.query_row("SELECT COALESCE(MAX(ordem), 0) + 1 FROM tipos", [], |r| r.get(0))?;
    conn.execute(
        "INSERT INTO tipos (nome, icone, ordem, criado_em) VALUES (?, ?, ?, ?)",
        params![nome, icone, ordem, agora()],
    )
    .map_err(|e| duplicado(e, "já existe um tipo com esse nome"))?;
    let id = conn.last_insert_rowid();
    emitir_upsert(conn, "tipos", id.into(), None, None, None)?;
    // todo tipo nasce com Status, que é o mínimo para tabela e kanban fazerem sentido; nenhuma opção nasce contando como
    // concluída (`historico`): quem quiser marca na configuração do tipo
    let status: Option<i64> = conn.query_row("SELECT id FROM propriedades WHERE especie = 'status' ORDER BY id LIMIT 1", [], |r| r.get(0)).optional()?;
    if let Some(pid) = status {
        conn.execute(
            "INSERT INTO tipo_propriedades (tipo_id, propriedade_id, ordem, opcoes) VALUES (?, ?, 1, ?)",
            params![id, pid, r#"[{"nome":"A fazer","cor":"gray"},{"nome":"Em andamento","cor":"blue"},{"nome":"Feito","cor":"green"}]"#],
        )?;
        emitir_upsert(conn, "tipo_propriedades", (id, pid).into(), None, None, None)?;
    }
    // e já aparece no menu como uma visão em tabela
    // sem seções: uma lista só. Quem quiser cria as suas, com filtro, no botão Seções da visão
    criar_visao(conn, &json!({ "nome": nome, "icone": icone, "layout": "tabela", "filtro": { "tipos": [id] } }))?;
    tx.commit()?;
    Ok(id)
}

fn duplicado(e: rusqlite::Error, msg: &str) -> Erro {
    if let rusqlite::Error::SqliteFailure(f, _) = &e {
        if f.code == rusqlite::ErrorCode::ConstraintViolation {
            return Erro::Invalido(msg.into());
        }
    }
    Erro::Banco(e)
}

pub fn atualizar_tipo(conn: &Connection, id: i64, dados: &Value) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "tipos", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "tipos", id)?;
    if let Some(nome) = texto(dados, "nome").filter(|s| !s.is_empty()) {
        conn.execute("UPDATE tipos SET nome = ? WHERE id = ?", params![nome, id])
            .map_err(|e| duplicado(e, "já existe um tipo com esse nome"))?;
    }
    if let Some(icone) = texto(dados, "icone").filter(|s| !s.is_empty()) {
        conn.execute("UPDATE tipos SET icone = ? WHERE id = ?", params![icone, id])?;
    }
    if let Some(cor) = dados.get("cor") {
        conn.execute("UPDATE tipos SET cor = ? WHERE id = ?", params![cor.as_str(), id])?;
    }
    if let Some(ordem) = dados.get("ordem").and_then(|v| v.as_i64()) {
        conn.execute("UPDATE tipos SET ordem = ? WHERE id = ?", params![ordem, id])?;
    }
    emitir_upsert(conn, "tipos", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    tx.commit()
}

pub fn apagar_tipo(conn: &Connection, id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "tipos", id)?;
    let tipo_info = ler_uuid_e_hlc_por_id(conn, "tipos", id)?;
    // Captura tipo_propriedades, modelos, visões exclusivas e itens afetados ANTES do DELETE
    let tps: Vec<(String, String)> = if let Some((ref tipo_uuid, _, _)) = tipo_info {
        conn.prepare(
            "SELECT COALESCE(p.uuid, ''), tp.hlc \
             FROM tipo_propriedades tp JOIN propriedades p ON p.id = tp.propriedade_id \
             WHERE tp.tipo_id = ?1",
        )?
        .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|(pu, _)| !pu.is_empty())
        .map(|(pu, h)| (format!("{tipo_uuid}:{pu}"), h))
        .collect()
    } else {
        vec![]
    };
    let modelos_apagar: Vec<(String, String)> = conn
        .prepare("SELECT COALESCE(uuid, ''), hlc FROM modelos WHERE tipo_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let visoes_apagar: Vec<(String, String)> = conn
        .prepare("SELECT COALESCE(uuid, ''), hlc FROM visoes WHERE json_extract(filtro, '$.tipos') = json_array(?1)")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let itens_afetados: Vec<(i64, Option<String>, Option<String>)> = conn
        .prepare("SELECT id, hlc FROM itens WHERE tipo_id = ?1")?
        .query_map([id], |r| {
            let iid: i64 = r.get(0)?;
            let h: String = r.get(1)?;
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            Ok((iid, h_opt, d_opt))
        })?
        .collect::<Result<_, _>>()?;

    for (chave, h) in tps {
        let h_opt = if h.trim().is_empty() { None } else { Some(h) };
        let d_opt = h_opt.as_deref().and_then(device_de_hlc);
        emitir_tombstone(conn, "tipo_propriedades", &chave, h_opt.as_deref(), d_opt.as_deref(), None)?;
    }
    for (u, h) in modelos_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "modelos", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    for (u, h) in visoes_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "visoes", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    if let Some((uuid, hlc_ant, dev_ant)) = tipo_info {
        emitir_tombstone(conn, "tipos", &uuid, hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }

    conn.execute("DELETE FROM tipos WHERE id = ?", [id])?;
    // visões que eram só desse tipo ficariam vazias
    conn.execute("DELETE FROM visoes WHERE json_extract(filtro, '$.tipos') = json_array(?)", [id])?;

    // C1: limpa referências ao tipo apagado nas visões e propriedades que permanecem
    let rem_tipo = |tid: i64| tid == id;
    let rem_prop = |_: i64| false;
    {
        let visoes_restantes: Vec<(i64, String, String, String)> = conn
            .prepare("SELECT id, filtro, config, hlc FROM visoes WHERE filtro != '{}' OR config != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (vid, filtro_str, config_str, hlc_str) in visoes_restantes {
            let mut filtro: Value = serde_json::from_str(&filtro_str).unwrap_or_else(|_| json!({}));
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            let m1 = crate::sync::tradutor::limpar_refs_visao_filtro(&mut filtro, &rem_tipo, &rem_prop);
            let m2 = crate::sync::tradutor::limpar_refs_visao_config(&mut config, &rem_tipo, &rem_prop);
            if m1 || m2 {
                let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
                let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
                conn.execute(
                    "UPDATE visoes SET filtro = ?1, config = ?2 WHERE id = ?3",
                    params![filtro.to_string(), config.to_string(), vid],
                )?;
                emitir_upsert(conn, "visoes", vid.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
            }
        }
    }
    {
        let props_restantes: Vec<(i64, String, String)> = conn
            .prepare("SELECT id, config, hlc FROM propriedades WHERE config != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (pid, config_str, hlc_str) in props_restantes {
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            if crate::sync::tradutor::limpar_refs_prop_config(&mut config, &rem_tipo, &rem_prop) {
                let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
                let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
                conn.execute(
                    "UPDATE propriedades SET config = ?1 WHERE id = ?2",
                    params![config.to_string(), pid],
                )?;
                emitir_upsert(conn, "propriedades", pid.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
            }
        }
    }

    for (iid, h_opt, d_opt) in itens_afetados {
        emitir_upsert(conn, "itens", iid.into(), h_opt.as_deref(), d_opt.as_deref(), None)?;
    }
    tx.commit()
}

pub fn criar_propriedade(conn: &Connection, dados: &Value) -> Res<i64> {
    let tx = TxGuard::iniciar(conn)?;
    let nome = texto(dados, "nome").filter(|s| !s.is_empty()).ok_or(Erro::Invalido("a propriedade precisa de nome".into()))?;
    let especie = texto(dados, "especie").unwrap_or("texto".into());
    if !ESPECIES.contains(&especie.as_str()) {
        return Err(Erro::Invalido(format!("espécie desconhecida: {especie} (use {})", ESPECIES.join(", "))));
    }
    let opcoes = dados.get("opcoes").cloned().unwrap_or(json!([]));
    let config = dados.get("config").filter(|v| v.is_object()).cloned().unwrap_or(json!({}));
    conn.execute(
        "INSERT INTO propriedades (nome, especie, opcoes, config, criado_em) VALUES (?, ?, ?, ?, ?)",
        params![nome, especie, opcoes.to_string(), config.to_string(), agora()],
    )
    .map_err(|e| duplicado(e, "já existe uma propriedade com esse nome"))?;
    let id = conn.last_insert_rowid();
    emitir_upsert(conn, "propriedades", id.into(), None, None, None)?;
    tx.commit()?;
    Ok(id)
}

pub fn atualizar_propriedade(conn: &Connection, id: i64, dados: &Value) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "propriedades", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "propriedades", id)?;
    if let Some(nome) = texto(dados, "nome").filter(|s| !s.is_empty()) {
        conn.execute("UPDATE propriedades SET nome = ? WHERE id = ?", params![nome, id])
            .map_err(|e| duplicado(e, "já existe uma propriedade com esse nome"))?;
    }
    if let Some(especie) = texto(dados, "especie") {
        if !ESPECIES.contains(&especie.as_str()) {
            return Err(Erro::Invalido(format!("espécie desconhecida: {especie}")));
        }
        conn.execute("UPDATE propriedades SET especie = ? WHERE id = ?", params![especie, id])?;
    }
    if let Some(opcoes) = dados.get("opcoes") {
        conn.execute("UPDATE propriedades SET opcoes = ? WHERE id = ?", params![opcoes.to_string(), id])?;
    }
    if let Some(c @ Value::Object(_)) = dados.get("config") {
        conn.execute("UPDATE propriedades SET config = ? WHERE id = ?", params![c.to_string(), id])?;
    }
    emitir_upsert(conn, "propriedades", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    tx.commit()
}

/// Mexe numa opção de seleção/status: renomear (os itens que tinham o nome antigo passam a ter o novo), cor,
/// histórico (conta como concluído) ou apagar (os itens perdem esse valor). Com `tipo_id`, vale a lista do tipo (se
/// ele tiver lista própria; status sempre tem); sem, a lista da propriedade.
pub fn mudar_opcao(conn: &Connection, tipo_id: Option<i64>, prop_id: i64, nome: &str, mudanca: &Value) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let do_tipo: Option<Value> = match tipo_id {
        Some(t) => conn
            .query_row("SELECT opcoes FROM tipo_propriedades WHERE tipo_id = ? AND propriedade_id = ?", params![t, prop_id], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok()),
        None => None,
    };
    let (mut lista, no_tipo) = match do_tipo {
        Some(v) => (v, true),
        None => (json_col(conn.query_row("SELECT opcoes FROM propriedades WHERE id = ?", [prop_id], |r| r.get(0))?), false),
    };
    let ops = lista.as_array_mut().ok_or(Erro::Invalido("essa propriedade não tem opções".into()))?;
    let i = ops
        .iter()
        .position(|o| o["nome"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(nome.trim())))
        .ok_or_else(|| Erro::NaoEncontrado(format!("opção \"{nome}\"")))?;
    let antigo = ops[i]["nome"].as_str().unwrap_or("").to_string();
    let novo_nome = mudanca.get("nome").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let apagar = mudanca.get("apagar").and_then(|v| v.as_bool()).unwrap_or(false);
    if let Some(n) = &novo_nome {
        if ops.iter().enumerate().any(|(k, o)| k != i && o["nome"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(n))) {
            return Err(Erro::Invalido(format!("já existe a opção \"{n}\"")));
        }
    }
    if apagar {
        ops.remove(i);
    } else {
        if let Some(n) = &novo_nome {
            ops[i]["nome"] = json!(n);
        }
        if let Some(c) = mudanca.get("cor").and_then(|v| v.as_str()) {
            ops[i]["cor"] = json!(c);
        }
        if let Some(h) = mudanca.get("historico").and_then(|v| v.as_bool()) {
            if h {
                ops[i]["historico"] = json!(true);
            } else if let Some(o) = ops[i].as_object_mut() {
                o.remove("historico");
            }
        }
    }

    let txt = lista.to_string();
    if no_tipo {
        let tid = tipo_id.ok_or_else(|| Erro::Invalido("tipo_id ausente".into()))?;
        let (hlc_ant, dev_ant) = ler_hlc_anterior_tipo_prop(conn, tid, prop_id)?;
        conn.execute("UPDATE tipo_propriedades SET opcoes = ? WHERE tipo_id = ? AND propriedade_id = ?", params![txt, tid, prop_id])?;
        emitir_upsert(conn, "tipo_propriedades", (tid, prop_id).into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    } else {
        let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "propriedades", prop_id)?;
        conn.execute("UPDATE propriedades SET opcoes = ? WHERE id = ?", params![txt, prop_id])?;
        emitir_upsert(conn, "propriedades", prop_id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }
    // os itens acompanham: valor simples ou dentro de uma lista (multisseleção); a lista do tipo vale só para ele
    if apagar || novo_nome.is_some() {
        let mut st = conn.prepare(&format!("SELECT id, tipo_id, props, props_hlc, hlc FROM itens WHERE json_extract(props, '$.\"{prop_id}\"') IS NOT NULL"))?;
        let linhas: Vec<(i64, Option<i64>, String, String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
        drop(st);
        let chave = prop_id.to_string();
        for (id, t, props, props_hlc_str, hlc_str) in linhas {
            if no_tipo && t != tipo_id {
                continue;
            }
            let v_antes: Value = serde_json::from_str(&props).unwrap_or(json!({}));
            let mut v = v_antes.clone();
            let novo = match &v[&chave] {
                Value::String(x) if x == &antigo => novo_nome.as_ref().map(|n| json!(n)).unwrap_or(Value::Null),
                Value::Array(l) => json!(l
                    .iter()
                    .filter_map(|x| if x.as_str() == Some(antigo.as_str()) { novo_nome.as_ref().map(|n| json!(n)) } else { Some(x.clone()) })
                    .collect::<Vec<_>>()),
                outro => outro.clone(),
            };
            if novo.is_null() || novo.as_array().is_some_and(|l| l.is_empty()) {
                if let Some(o) = v.as_object_mut() {
                    o.remove(&chave);
                }
            } else {
                v[&chave] = novo;
            }
            if v != v_antes {
                let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
                let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
                let props_hlc_atual: Value = serde_json::from_str(&props_hlc_str).unwrap_or(json!({}));
                if let Some(hlc_props) = avancar_hlc_local(conn)? {
                    let phlc_novo = crate::sync::log::atualizar_props_hlc_diff(&v_antes, &v, &props_hlc_atual, &hlc_props);
                    conn.execute("UPDATE itens SET props = ?, props_hlc = ? WHERE id = ?", params![v.to_string(), phlc_novo.to_string(), id])?;
                } else {
                    conn.execute("UPDATE itens SET props = ? WHERE id = ?", params![v.to_string(), id])?;
                }
                emitir_upsert(conn, "itens", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
            }
        }
    }
    tx.commit()
}

/// A nota foi gravada pelo próprio atelier (criação, mudança de propriedade, ligação, pasta, texto editado), e não
/// escrita por alguém com "anotar"? É o que a linha do tempo agrupa e o `so_notas` do MCP tira.
pub fn nota_automatica(texto: &str) -> bool {
    let t = texto.trim();
    t == "Criado." || t == "Texto editado." || t == "Pasta desligada."
        || t.starts_with("Ligado: ") || t.starts_with("Desligado: ")
        || t.starts_with("Pasta: ") || t.starts_with("Pasta criada: ")
        || t.split_once(": ").is_some_and(|(campo, resto)| !campo.contains('\n') && campo.len() <= 60 && resto.contains(" → ") && !resto.contains('\n'))
}

/// Quantos itens (fora da lixeira) têm valor nesta propriedade: para avisar antes de apagar.
pub fn itens_com_valor(conn: &Connection, prop_id: i64) -> Res<i64> {
    Ok(conn.query_row(
        &format!("SELECT COUNT(*) FROM itens WHERE apagado_em IS NULL AND json_extract(props, '$.\"{prop_id}\"') IS NOT NULL"),
        [],
        |r| r.get(0),
    )?)
}

pub fn apagar_propriedade(conn: &Connection, id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "propriedades", id)?;
    let prop_info_sync = ler_uuid_e_hlc_por_id(conn, "propriedades", id)?;
    let tps: Vec<(String, String)> = if let Some((ref prop_uuid, _, _)) = prop_info_sync {
        conn.prepare(
            "SELECT COALESCE(t.uuid, ''), tp.hlc \
             FROM tipo_propriedades tp JOIN tipos t ON t.id = tp.tipo_id \
             WHERE tp.propriedade_id = ?1",
        )?
        .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|(tu, _)| !tu.is_empty())
        .map(|(tu, h)| (format!("{tu}:{prop_uuid}"), h))
        .collect()
    } else {
        vec![]
    };

    // Atualiza itens afetados e emite upsert ANTES do DELETE FROM propriedades
    // (assim props_hlc ainda traduz o id da propriedade para uuid sem falhar).
    let chave = id.to_string();
    let itens_afetados: Vec<(i64, String, String, String)> = conn
        .prepare(&format!(
            "SELECT id, props, props_hlc, hlc FROM itens \
             WHERE json_extract(props, '$.\"{id}\"') IS NOT NULL \
                OR json_extract(props_hlc, '$.\"{id}\"') IS NOT NULL"
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    for (iid, props_str, phlc_str, hlc_str) in itens_afetados {
        let v_antes: Value = serde_json::from_str(&props_str).unwrap_or(json!({}));
        let mut v_depois = v_antes.clone();
        if let Some(o) = v_depois.as_object_mut() {
            o.remove(&chave);
        }
        let phlc_atual: Value = serde_json::from_str(&phlc_str).unwrap_or(json!({}));
        let mut phlc_novo = if let Some(hlc_props) = avancar_hlc_local(conn)? {
            crate::sync::log::atualizar_props_hlc_diff(&v_antes, &v_depois, &phlc_atual, &hlc_props)
        } else {
            phlc_atual
        };
        // Remove a chave do props_hlc local após serialização? Não — primeiro emitimos com a propriedade ainda viva,
        // mas depois que a propriedade sumir de `propriedades`, futuras serializações desse item não podem falhar
        // tentando traduzir o id deletado! Por isso removemos a chave de `props_hlc` também: o tombstone da propriedade
        // já garante a remoção dela nas outras réplicas.
        if let Some(o) = phlc_novo.as_object_mut() {
            o.remove(&chave);
        }
        let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
        let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
        conn.execute(
            "UPDATE itens SET props = ?, props_hlc = ? WHERE id = ?",
            params![v_depois.to_string(), phlc_novo.to_string(), iid],
        )?;
        emitir_upsert(conn, "itens", iid.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }

    // C1: limpa referências à propriedade apagada também em modelos, visões e outras propriedades
    let rem_tipo = |_: i64| false;
    let rem_prop = |pid: i64| pid == id;
    {
        let modelos_afetados: Vec<(i64, String, String)> = conn
            .prepare("SELECT id, props, hlc FROM modelos WHERE props != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (mid, props_str, hlc_str) in modelos_afetados {
            let mut props: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
            if crate::sync::tradutor::limpar_props_json(&mut props, &rem_prop) {
                let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
                let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
                conn.execute(
                    "UPDATE modelos SET props = ?1 WHERE id = ?2",
                    params![props.to_string(), mid],
                )?;
                emitir_upsert(conn, "modelos", mid.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
            }
        }
    }
    {
        let visoes_afetadas: Vec<(i64, String, String, String)> = conn
            .prepare("SELECT id, filtro, config, hlc FROM visoes WHERE filtro != '{}' OR config != '{}'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (vid, filtro_str, config_str, hlc_str) in visoes_afetadas {
            let mut filtro: Value = serde_json::from_str(&filtro_str).unwrap_or_else(|_| json!({}));
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            let m1 = crate::sync::tradutor::limpar_refs_visao_filtro(&mut filtro, &rem_tipo, &rem_prop);
            let m2 = crate::sync::tradutor::limpar_refs_visao_config(&mut config, &rem_tipo, &rem_prop);
            if m1 || m2 {
                let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
                let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
                conn.execute(
                    "UPDATE visoes SET filtro = ?1, config = ?2 WHERE id = ?3",
                    params![filtro.to_string(), config.to_string(), vid],
                )?;
                emitir_upsert(conn, "visoes", vid.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
            }
        }
    }
    {
        let outras_props: Vec<(i64, String, String)> = conn
            .prepare("SELECT id, config, hlc FROM propriedades WHERE id != ?1 AND config != '{}'")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (pid, config_str, hlc_str) in outras_props {
            let mut config: Value = serde_json::from_str(&config_str).unwrap_or_else(|_| json!({}));
            if crate::sync::tradutor::limpar_refs_prop_config(&mut config, &rem_tipo, &rem_prop) {
                let hlc_ant = if hlc_str.trim().is_empty() { None } else { Some(hlc_str) };
                let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
                conn.execute(
                    "UPDATE propriedades SET config = ?1 WHERE id = ?2",
                    params![config.to_string(), pid],
                )?;
                emitir_upsert(conn, "propriedades", pid.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
            }
        }
    }

    for (chave_tp, h) in tps {
        let h_opt = if h.trim().is_empty() { None } else { Some(h) };
        let d_opt = h_opt.as_deref().and_then(device_de_hlc);
        emitir_tombstone(conn, "tipo_propriedades", &chave_tp, h_opt.as_deref(), d_opt.as_deref(), None)?;
    }
    if let Some((uuid, hlc_ant, dev_ant)) = prop_info_sync {
        emitir_tombstone(conn, "propriedades", &uuid, hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }
    conn.execute("DELETE FROM propriedades WHERE id = ?", [id])?;
    tx.commit()
}

pub fn tipo_por_propriedade(conn: &Connection, tipo_id: i64, prop_id: i64, dados: &Value) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "tipos", tipo_id)?;
    existe(conn, "propriedades", prop_id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_tipo_prop(conn, tipo_id, prop_id)?;
    // sem ordem: a que já está no tipo fica onde está (mudar só as opções não a manda para o fim); nova vai no fim
    let atual: Option<i64> = conn
        .query_row("SELECT ordem FROM tipo_propriedades WHERE tipo_id = ? AND propriedade_id = ?", params![tipo_id, prop_id], |r| r.get(0))
        .optional()?;
    let ordem = match (dados.get("ordem").and_then(|v| v.as_i64()), atual) {
        (Some(o), _) => o,
        (None, Some(o)) => o,
        (None, None) => conn.query_row("SELECT COALESCE(MAX(ordem), 0) + 1 FROM tipo_propriedades WHERE tipo_id = ?", [tipo_id], |r| r.get(0))?,
    };
    conn.execute(
        "INSERT INTO tipo_propriedades (tipo_id, propriedade_id, ordem) VALUES (?, ?, ?)
         ON CONFLICT (tipo_id, propriedade_id) DO UPDATE SET ordem = excluded.ordem",
        params![tipo_id, prop_id, ordem],
    )?;
    if let Some(opcoes) = dados.get("opcoes") {
        let s = if opcoes.is_null() { None } else { Some(opcoes.to_string()) };
        conn.execute("UPDATE tipo_propriedades SET opcoes = ? WHERE tipo_id = ? AND propriedade_id = ?", params![s, tipo_id, prop_id])?;
    }
    emitir_upsert(conn, "tipo_propriedades", (tipo_id, prop_id).into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    tx.commit()
}

pub fn tipo_tira_propriedade(conn: &Connection, tipo_id: i64, prop_id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_tipo_prop(conn, tipo_id, prop_id)?;
    let existia: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM tipo_propriedades WHERE tipo_id = ? AND propriedade_id = ?)",
        params![tipo_id, prop_id],
        |r| r.get(0),
    )?;
    if existia {
        if let Ok(chave) = crate::sync::tradutor::tipo_prop_chave_para_uuid(conn, tipo_id, prop_id) {
            emitir_tombstone(conn, "tipo_propriedades", &chave, hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
        }
    }
    // só tira do tipo; os valores ficam guardados nos itens
    conn.execute("DELETE FROM tipo_propriedades WHERE tipo_id = ? AND propriedade_id = ?", params![tipo_id, prop_id])?;
    tx.commit()
}

fn existe(conn: &Connection, tabela: &str, id: i64) -> Res<()> {
    let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {tabela} WHERE id = ?"), [id], |r| r.get(0))?;
    if n == 0 {
        return Err(Erro::NaoEncontrado(format!("{tabela} {id}")));
    }
    Ok(())
}

// ---------- itens ----------

#[derive(Serialize)]
pub struct Nota {
    pub id: i64,
    pub texto: String,
    pub autor: String,
    pub criado_em: String,
    /// quando o texto da nota foi editado depois (a hora original fica em `criado_em`)
    pub editado_em: Option<String>,
    /// true se existe ao menos uma versão de conflito pendente para esta nota
    pub tem_conflito: bool,
}

#[derive(Serialize)]
pub struct Item {
    pub id: i64,
    /// código visível, 7 hexadecimais (`a3f9c21`)
    pub codigo: String,
    pub titulo: String,
    pub tipo_id: Option<i64>,
    pub pasta: Option<String>,
    pub props: Value,
    pub criado_em: String,
    pub atualizado_em: String,
    /// favorito (a estrela): campo fixo, todo documento tem
    pub favorito: bool,
    /// total de versões de conflito pendentes (no corpo deste documento e nas suas notas ativas)
    pub conflitos_count: i64,
    /// total de versões de conflito pendentes apenas no corpo deste documento
    pub conflitos_corpo: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corpo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notas: Option<Vec<Nota>>,
    /// na lixeira desde quando (None = ativo)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apagado_em: Option<String>,
    /// quem aponta para este item numa propriedade de relação, lido do lado dele
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referencias: Option<Value>,
    /// resumo dos itens que este aponta nas suas propriedades de relação
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relacionados: Option<Value>,
    /// itens que citam `#código` deste no texto ou numa nota
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mencionado_em: Option<Value>,
    /// listas dinâmicas do tipo (propriedade da espécie "lista" → os documentos dela, já na ordem)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listas: Option<Value>,
}

fn item_da_linha(r: &rusqlite::Row) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get("id")?,
        codigo: r.get::<_, Option<String>>("codigo")?.unwrap_or_default(),
        titulo: r.get("titulo")?,
        tipo_id: r.get("tipo_id")?,
        pasta: r.get("pasta")?,
        props: json_col(r.get("props")?),
        criado_em: r.get("criado_em")?,
        atualizado_em: r.get("atualizado_em")?,
        favorito: r.get::<_, i64>("favorito")? != 0,
        conflitos_count: 0,
        conflitos_corpo: 0,
        corpo: None,
        notas: None,
        apagado_em: r.get("apagado_em")?,
        referencias: None,
        relacionados: None,
        mencionado_em: None,
        listas: None,
    })
}

#[derive(Default)]
pub struct Filtro {
    pub tipo_id: Option<i64>,
    /// vários tipos (OU); junto com `sem_tipo`, os itens sem tipo também entram
    pub tipos: Vec<i64>,
    pub sem_tipo: bool,
    pub texto: Option<String>,
    /// propriedade → valores aceitos (OU); casa com valor simples ou com um dos valores de uma multisseleção.
    /// Propriedades diferentes combinam com E.
    pub props: Vec<(i64, Vec<String>)>,
    /// só itens com atividade (nota, mudança) entre as duas datas `AAAA-MM-DD`, inclusive
    pub periodo: Option<(String, String)>,
    /// propriedade de data → intervalo (`AAAA-MM-DD`, cada ponta opcional) ou `None` = sem data preenchida
    pub datas: Vec<(i64, Option<(Option<String>, Option<String>)>)>,
    /// propriedades de relação "livres": todos os itens ligados nela estão concluídos (status de histórico), ou não
    /// há nenhum. Ex.: "Bloqueado por" livre = pode andar agora.
    pub livres: Vec<i64>,
    /// preenchido por quem consulta quando há `livres`: (tipo, propriedade de status, opções de histórico)
    pub concluidos: Vec<(i64, i64, Vec<String>)>,
    /// visão feita de uma consulta: só os documentos que o SQL devolve (coluna `codigo`), na ordem dele
    pub sql: Option<String>,
    /// só os favoritos (a estrela)
    pub favoritos: bool,
    /// quais propriedades de fórmula calcular (`None` = todas; `Some(vec![])` = nenhuma; `Some(ids)` = só essas)
    pub formulas: Option<Vec<i64>>,
}

/// Onde está o "concluído" de cada tipo: as opções de histórico de cada propriedade de status (a do tipo, se ele
/// tiver opções próprias, senão as da propriedade).
fn concluidos(conn: &Connection) -> Res<Vec<(i64, i64, Vec<String>)>> {
    let mut st = conn.prepare(
        "SELECT tp.tipo_id, p.id, COALESCE(tp.opcoes, p.opcoes) FROM tipo_propriedades tp \
         JOIN propriedades p ON p.id = tp.propriedade_id WHERE p.especie = 'status'",
    )?;
    let l = st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(l.into_iter()
        .filter_map(|(t, p, ops)| {
            let ops: Value = serde_json::from_str(ops.as_deref()?).ok()?;
            let nomes: Vec<String> = ops
                .as_array()?
                .iter()
                .filter(|o| o["historico"] == true)
                .filter_map(|o| o["nome"].as_str().map(String::from))
                .collect();
            (!nomes.is_empty()).then_some((t, p, nomes))
        })
        .collect())
}

fn sql_filtro(f: &Filtro, sql: &mut String, args: &mut Vec<Box<dyn rusqlite::ToSql>>) {
    sql.push_str(" AND itens.apagado_em IS NULL");
    if f.favoritos {
        sql.push_str(" AND itens.favorito = 1");
    }
    if let Some(t) = f.tipo_id {
        sql.push_str(" AND itens.tipo_id = ?");
        args.push(Box::new(t));
    }
    if !f.tipos.is_empty() || f.sem_tipo {
        let mut partes = vec![];
        if !f.tipos.is_empty() {
            partes.push(format!("itens.tipo_id IN ({})", vec!["?"; f.tipos.len()].join(",")));
            for t in &f.tipos {
                args.push(Box::new(*t));
            }
        }
        if f.sem_tipo {
            partes.push("itens.tipo_id IS NULL".into());
        }
        sql.push_str(&format!(" AND ({})", partes.join(" OR ")));
    }
    if let Some(q) = f.texto.as_ref().filter(|s| !s.trim().is_empty()) {
        // pedaço no meio da palavra (LIKE), código, ou palavras em qualquer lugar do item e das notas, sem
        // diferenciar acento (FTS5: "pendencia" acha "pendência")
        // o código também por pedaço: os 3 últimos dígitos já acham o documento (com ou sem o #)
        // os valores de texto das propriedades também (sigla, ID externo, URL...): só os textos do JSON, não as
        // chaves (os números das propriedades) nem números e datas soltos
        sql.push_str(
            " AND (itens.titulo LIKE ? OR itens.corpo LIKE ? \
             OR EXISTS (SELECT 1 FROM json_tree(itens.props) j WHERE j.type = 'text' AND j.value LIKE ?) \
             OR itens.codigo LIKE ?",
        );
        let like = format!("%{}%", q.trim());
        args.push(Box::new(like.clone()));
        args.push(Box::new(like.clone()));
        args.push(Box::new(like));
        args.push(Box::new(format!("%{}%", q.trim().trim_start_matches('#').to_lowercase())));
        // cada palavra tem de estar em algum lugar do item (título, texto ou alguma nota)
        let termos = termos_fts(q);
        if !termos.is_empty() {
            let um = "itens.id IN (SELECT b.item_id FROM busca b LEFT JOIN notas n ON b.origem = 'n' AND n.id = b.ref \
                      WHERE busca MATCH ? AND (b.origem = 'i' OR n.apagado_em IS NULL))";
            sql.push_str(&format!(" OR ({})", vec![um; termos.len()].join(" AND ")));
            for t in termos {
                args.push(Box::new(t));
            }
        }
        sql.push(')');
    }
    for (pid, valores) in f.props.iter().filter(|(_, v)| !v.is_empty()) {
        sql.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM json_each(itens.props, '$.\"{pid}\"') WHERE value IN ({}))",
            vec!["?"; valores.len()].join(",")
        ));
        for v in valores {
            args.push(Box::new(v.clone()));
        }
    }
    for (pid, intervalo) in &f.datas {
        let campo = format!("json_extract(itens.props, '$.\"{pid}\"')");
        match intervalo {
            None => sql.push_str(&format!(" AND ({campo} IS NULL OR {campo} = '' OR {campo} = '[]')")),
            Some((de, ate)) => {
                sql.push_str(&format!(" AND {campo} IS NOT NULL AND {campo} <> '' AND {campo} <> '[]'"));
                if let Some(de) = de {
                    sql.push_str(&format!(" AND {campo} >= ?"));
                    args.push(Box::new(de.clone()));
                }
                if let Some(ate) = ate {
                    sql.push_str(&format!(" AND {campo} <= ?"));
                    args.push(Box::new(ate.clone()));
                }
            }
        }
    }
    if let Some((de, ate)) = &f.periodo {
        sql.push_str(" AND EXISTS (SELECT 1 FROM notas n WHERE n.item_id = itens.id AND substr(n.criado_em, 1, 10) BETWEEN ? AND ?)");
        args.push(Box::new(de.clone()));
        args.push(Box::new(ate.clone()));
    }
    // relação livre: nenhum item ligado (que exista e não esteja na lixeira) fora de um status de histórico
    for pid in &f.livres {
        let mut concluido = vec![];
        for (t, sp, nomes) in &f.concluidos {
            concluido.push(format!("(o.tipo_id = ? AND json_extract(o.props, '$.\"{sp}\"') IN ({}))", vec!["?"; nomes.len()].join(",")));
            args.push(Box::new(*t));
            for n in nomes {
                args.push(Box::new(n.clone()));
            }
        }
        let concluido = if concluido.is_empty() { "0".to_string() } else { concluido.join(" OR ") };
        sql.push_str(&format!(
            " AND NOT EXISTS (SELECT 1 FROM json_each(itens.props, '$.\"{pid}\"') j JOIN itens o ON o.codigo = ltrim(lower(j.value), '#') \
             WHERE o.apagado_em IS NULL AND NOT ({concluido}))"
        ));
    }
}

/// Texto livre → uma consulta FTS5 por palavra, como prefixo (`"palav"*`).
fn termos_fts(q: &str) -> Vec<String> {
    q.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(|t| format!("\"{t}\"*")).collect()
}

fn filtro_visao_salva(v: &Value, hoje: chrono::NaiveDate) -> Filtro {
    use chrono::{Datelike, Months, TimeDelta};
    let somar = |dias| TimeDelta::try_days(dias).and_then(|d| hoje.checked_add_signed(d));
    let formatar = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();
    let seg = -i64::from(hoje.weekday().num_days_from_monday());
    let faixa = |de, ate| somar(de).zip(somar(ate));
    let periodo = match v["periodo"].as_str() {
        Some("hoje") => faixa(0, 0),
        Some("ontem") => faixa(-1, -1),
        Some("semana") => faixa(seg, seg + 6),
        Some("7d") => faixa(-6, 0),
        Some("30d") => faixa(-29, 0),
        Some("mes") => hoje.with_day(1).and_then(|de| {
            Some((de, de.checked_add_months(Months::new(1))?.pred_opt()?))
        }),
        _ => None,
    };
    let datas = v["datas"].as_object().into_iter().flatten().filter_map(|(pid, fd)| {
        let pid = pid.parse().ok()?;
        let dia = |n| somar(n).map(formatar);
        let intervalo = match fd["modo"].as_str()? {
            "sem" => None,
            "preenchido" => Some((None, None)),
            "vencidos" => Some((None, dia(-1))),
            "hoje" => Some((dia(0), dia(0))),
            "semana" => Some((dia(seg), dia(seg + 6))),
            "proximos" => Some((
                if fd["com_vencidos"] == true { None } else { dia(0) },
                dia(fd["dias"].as_i64().unwrap_or(7)),
            )),
            _ => return None,
        };
        Some((pid, intervalo))
    }).collect();
    let ids = |k: &str| v[k].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
    let props = v["props"].as_object().into_iter().flatten().filter_map(|(pid, valores)| {
        let valores = valores.as_array()?.iter().filter_map(Value::as_str).map(String::from).collect();
        Some((pid.parse().ok()?, valores))
    }).collect();
    Filtro {
        tipos: ids("tipos"),
        sem_tipo: v["sem_tipo"] == true,
        favoritos: v["favoritos"] == true,
        props,
        texto: v["texto"].as_str().map(String::from),
        periodo: periodo.map(|(de, ate)| (formatar(de), formatar(ate))),
        datas,
        livres: ids("livres"),
        sql: v["sql"].as_str().filter(|s| !s.trim().is_empty()).map(String::from),
        ..Default::default()
    }
}

/// A janela de "recentes" anda durante o dia e uma consulta SQL pode ler relógio ou tabelas locais.
fn filtro_contagem_dinamica(v: &Value) -> bool {
    v["recentes_dias"].as_f64().is_some_and(|n| n != 0.0)
        || v["sql"].as_str().is_some_and(|s| !s.trim().is_empty())
}

/// Carrega só o que a contagem usa, sem a configuração de apresentação.
pub(crate) fn filtros_das_contagens(conn: &Connection) -> Res<Vec<(i64, Value)>> {
    let mut st = conn.prepare("SELECT id, filtro FROM visoes WHERE layout <> 'linha'")?;
    Ok(st.query_map([], |r| Ok((r.get(0)?, json_col(r.get(1)?))))?.collect::<Result<_, _>>()?)
}

pub(crate) fn contagens_dependem_do_instante(filtros: &[(i64, Value)]) -> bool {
    filtros.iter().any(|(_, v)| filtro_contagem_dinamica(v))
}

type ArgsSql = Vec<Box<dyn rusqlite::ToSql>>;

/// O WHERE de uma visão salva (o de /itens mais o recorte de visivelNaVisao): `select` escolhe o começo do SQL a
/// partir do filtro (que já diz se a visão é de consulta). Serve à contagem e à lista de documentos da visão.
fn sql_da_visao(
    v: &Value,
    hoje: chrono::NaiveDate,
    historicos: &[(i64, i64, Vec<String>)],
    agora: f64,
    select: impl FnOnce(&Filtro) -> String,
) -> (Filtro, String, ArgsSql) {
    let mut f = filtro_visao_salva(v, hoje);
    if !f.livres.is_empty() {
        f.concluidos = historicos.to_vec();
    }
    let mut sql = select(&f);
    let mut args: ArgsSql = vec![];
    sql_filtro(&f, &mut sql, &mut args);
    if let Some(dias) = v["recentes_dias"].as_f64().filter(|n| *n != 0.0) {
        sql.push_str(" AND COALESCE(unixepoch(itens.atualizado_em, 'subsec') >= ?, 1)");
        args.push(Box::new(agora - dias * 86_400.0));
    }
    let abertos = v["abertos"] == true;
    if (abertos || v["esconder_historico"] == true) && !historicos.is_empty() {
        let mut historico = Vec::new();
        for (tipo, prop, nomes) in historicos {
            historico.push(format!(
                "(itens.tipo_id = ? AND json_extract(itens.props, '$.\"{prop}\"') IN ({}))",
                vec!["?"; nomes.len()].join(",")
            ));
            args.push(Box::new(*tipo));
            args.extend(nomes.iter().map(|n| Box::new(n.clone()) as Box<dyn rusqlite::ToSql>));
        }
        sql.push_str(&format!(" AND (NOT COALESCE(({}), 0)", historico.join(" OR ")));
        if !abertos {
            for (prop, valores) in f.props.iter().filter(|(_, valores)| !valores.is_empty()) {
                sql.push_str(&format!(
                    " OR (EXISTS (SELECT 1 FROM propriedades WHERE id = ? AND especie = 'status') \
                     AND COALESCE(json_extract(itens.props, '$.\"{prop}\"'), '') IN ({}))",
                    vec!["?"; valores.len()].join(",")
                ));
                args.push(Box::new(*prop));
                args.extend(valores.iter().map(|n| Box::new(n.clone()) as Box<dyn rusqlite::ToSql>));
            }
        }
        sql.push(')');
    }
    (f, sql, args)
}

/// Reaproveita o WHERE de /itens e aplica o recorte de visivelNaVisao antes de contar.
/// Só visões de consulta precisam ler os códigos dos candidatos (a consulta decide a interseção).
pub(crate) fn contar_visoes(
    conn: &Connection,
    filtros: &[(i64, Value)],
    hoje: chrono::NaiveDate,
) -> Res<std::collections::BTreeMap<i64, usize>> {
    let historicos = concluidos(conn)?;
    let mut contagens = std::collections::BTreeMap::new();
    let agora = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    for (id, v) in filtros {
        let (f, sql, args) = sql_da_visao(v, hoje, &historicos, agora, |f| {
            if f.sql.is_some() {
                String::from("SELECT codigo FROM itens WHERE 1=1")
            } else {
                String::from("SELECT COUNT(*) FROM itens WHERE 1=1")
            }
        });
        let params = rusqlite::params_from_iter(args.iter().map(|b| b.as_ref()));
        let total = if let Some(consulta) = &f.sql {
            // Uma consulta salva inválida não impede as outras visões de mostrarem a contagem.
            let Ok(codigos) = crate::consultas::codigos(conn, consulta) else { continue };
            let aceitos: std::collections::HashSet<_> = codigos.into_iter().collect();
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query(params)?;
            let mut total = 0;
            while let Some(row) = rows.next()? {
                if row.get_ref(0)?.as_str().is_ok_and(|codigo| aceitos.contains(codigo)) {
                    total += 1;
                }
            }
            total
        } else {
            conn.query_row(&sql, params, |r| r.get(0))?
        };
        contagens.insert(*id, total);
    }
    Ok(contagens)
}

/// Um documento do catálogo enxuto do Companion (`companion_documentos_listar`).
#[cfg(feature = "rede")]
pub(crate) struct DocumentoCatalogo {
    pub id: i64,
    pub codigo: String,
    pub titulo: String,
    pub tipo_nome: Option<String>,
    pub tipo_icone: Option<String>,
    pub favorito: bool,
    pub atualizado_em: String,
}

/// Os documentos (fora da lixeira) de uma visão salva, ou de todo o workspace com `visao = None`, com busca de texto
/// e favoritos opcionais: o mesmo WHERE da contagem das visões e da lista da tela. Mais recentes primeiro (uma visão de
/// consulta mantém a ordem da consulta). Só lê.
///
/// Devolve só `limite` documentos a partir de `deslocamento`. Numa visão comum o `LIMIT`/`OFFSET` vai no próprio SQL;
/// numa visão de consulta salva a interseção com a consulta é em memória, então a página sai depois dela.
#[cfg(feature = "rede")]
pub(crate) fn listar_documentos_catalogo(
    conn: &Connection,
    visao: Option<&Value>,
    busca: Option<&str>,
    somente_favoritos: bool,
    hoje: chrono::NaiveDate,
    limite: usize,
    deslocamento: usize,
) -> Res<Vec<DocumentoCatalogo>> {
    let historicos = concluidos(conn)?;
    let agora = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    let vazio = Value::Object(Default::default());
    let (f, mut sql, mut args) = sql_da_visao(visao.unwrap_or(&vazio), hoje, &historicos, agora, |_| {
        String::from(
            "SELECT itens.id, COALESCE(itens.codigo, ''), itens.titulo, tp_cat.nome, tp_cat.icone, itens.favorito, \
             itens.atualizado_em FROM itens LEFT JOIN tipos tp_cat ON tp_cat.id = itens.tipo_id WHERE 1=1",
        )
    });
    let extra = Filtro {
        texto: busca.map(str::to_owned),
        favoritos: somente_favoritos,
        ..Default::default()
    };
    sql_filtro(&extra, &mut sql, &mut args);
    sql.push_str(" ORDER BY itens.atualizado_em DESC, itens.id DESC");
    let em_memoria = f.sql.is_some();
    if !em_memoria {
        sql.push_str(" LIMIT ? OFFSET ?");
        args.push(Box::new(limite.min(i64::MAX as usize) as i64));
        args.push(Box::new(deslocamento.min(i64::MAX as usize) as i64));
    }
    let mut st = conn.prepare(&sql)?;
    let mut docs: Vec<DocumentoCatalogo> = st
        .query_map(rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())), |r| {
            Ok(DocumentoCatalogo {
                id: r.get(0)?,
                codigo: r.get(1)?,
                titulo: r.get(2)?,
                tipo_nome: r.get(3)?,
                tipo_icone: r.get(4)?,
                favorito: r.get::<_, i64>(5)? != 0,
                atualizado_em: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    if let Some(consulta) = f.sql.as_deref() {
        // consulta salva inválida: a visão fica vazia, sem derrubar a lista
        let codigos = crate::consultas::codigos(conn, consulta).unwrap_or_default();
        let pos: std::collections::HashMap<&str, usize> =
            codigos.iter().enumerate().map(|(i, c)| (c.as_str(), i)).collect();
        docs.retain(|d| pos.contains_key(d.codigo.as_str()));
        docs.sort_by_key(|d| pos[d.codigo.as_str()]);
        docs = docs.into_iter().skip(deslocamento).take(limite).collect();
    }
    Ok(docs)
}

pub fn listar_itens(conn: &Connection, f: &Filtro) -> Res<Vec<Item>> {
    let mut sql = String::from("SELECT * FROM itens WHERE 1=1");
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![];
    let com_concluidos;
    let f = if f.livres.is_empty() {
        f
    } else {
        com_concluidos = Filtro { concluidos: concluidos(conn)?, ..clone_filtro(f) };
        &com_concluidos
    };
    sql_filtro(f, &mut sql, &mut args);
    sql.push_str(" ORDER BY atualizado_em DESC, id DESC");
    let mut st = conn.prepare(&sql)?;
    let mut itens: Vec<Item> = st
        .query_map(rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())), item_da_linha)?
        .collect::<Result<_, _>>()?;
    // visão de consulta: fica só o que o SQL devolveu, na ordem dele
    if let Some(q) = f.sql.as_deref().filter(|q| !q.trim().is_empty()) {
        let cods = crate::consultas::codigos(conn, q)?;
        let pos: std::collections::HashMap<&str, usize> = cods.iter().enumerate().map(|(i, c)| (c.as_str(), i)).collect();
        itens.retain(|it| pos.contains_key(it.codigo.as_str()));
        itens.sort_by_key(|it| pos[it.codigo.as_str()]);
    }
    if !itens.is_empty() {
        let mut st_c = conn.prepare(
            "SELECT CASE WHEN v.alvo = 'item' THEN v.alvo_id ELSE n.item_id END AS iid, \
                    COUNT(*), \
                    SUM(CASE WHEN v.alvo = 'item' THEN 1 ELSE 0 END) \
             FROM versoes v \
             LEFT JOIN notas n ON v.alvo = 'nota' AND n.id = v.alvo_id AND n.apagado_em IS NULL \
             WHERE v.conflito = 1 AND (v.alvo = 'item' OR (v.alvo = 'nota' AND n.item_id IS NOT NULL)) \
             GROUP BY iid",
        )?;
        let mapa: std::collections::HashMap<i64, (i64, i64)> = st_c
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))))?
            .collect::<Result<_, _>>()?;
        if !mapa.is_empty() {
            for it in &mut itens {
                let &(total, corpo) = mapa.get(&it.id).unwrap_or(&(0, 0));
                it.conflitos_count = total;
                it.conflitos_corpo = corpo;
            }
        }
    }
    crate::formulas::calcular_selecionadas(conn, &mut itens, f.formulas.as_deref())?;
    Ok(itens)
}

/// Um acontecimento na linha do tempo: uma nota (manual ou automática) com o item a que pertence.
#[derive(Serialize)]
pub struct Evento {
    pub id: i64,
    pub texto: String,
    pub autor: String,
    pub criado_em: String,
    pub item_id: i64,
    pub codigo: String,
    pub titulo: String,
    pub tipo_id: Option<i64>,
}

/// Linha do tempo entre duas datas (`AAAA-MM-DD`, inclusive), dos itens que passam no filtro. Mais recente primeiro.
pub fn linha_do_tempo(conn: &Connection, de: &str, ate: &str, f: &Filtro) -> Res<Vec<Evento>> {
    let mut sql = String::from(
        "SELECT n.id, n.texto, n.autor, n.criado_em, itens.id, COALESCE(itens.codigo, ''), itens.titulo, itens.tipo_id \
         FROM notas n JOIN itens ON itens.id = n.item_id WHERE n.apagado_em IS NULL AND substr(n.criado_em, 1, 10) BETWEEN ? AND ?",
    );
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(de.to_string()), Box::new(ate.to_string())];
    let concl = if f.livres.is_empty() { vec![] } else { concluidos(conn)? };
    let sem_periodo = Filtro { periodo: None, concluidos: concl, ..clone_filtro(f) };
    sql_filtro(&sem_periodo, &mut sql, &mut args);
    sql.push_str(" ORDER BY n.criado_em DESC, n.id DESC LIMIT 2000");
    let mut st = conn.prepare(&sql)?;
    let ev = st
        .query_map(rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())), |r| {
            Ok(Evento {
                id: r.get(0)?, texto: r.get(1)?, autor: r.get(2)?, criado_em: r.get(3)?,
                item_id: r.get(4)?, codigo: r.get(5)?, titulo: r.get(6)?, tipo_id: r.get(7)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(ev)
}

fn clone_filtro(f: &Filtro) -> Filtro {
    Filtro {
        tipo_id: f.tipo_id,
        tipos: f.tipos.clone(),
        sem_tipo: f.sem_tipo,
        texto: f.texto.clone(),
        props: f.props.clone(),
        periodo: f.periodo.clone(),
        datas: f.datas.clone(),
        livres: f.livres.clone(),
        concluidos: f.concluidos.clone(),
        sql: f.sql.clone(),
        favoritos: f.favoritos,
        formulas: f.formulas.clone(),
    }
}

pub fn ler_item(conn: &Connection, id: i64) -> Res<Item> {
    let mut item = conn
        .query_row("SELECT * FROM itens WHERE id = ?", [id], |r| {
            let mut it = item_da_linha(r)?;
            it.corpo = Some(r.get("corpo")?);
            Ok(it)
        })
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("documento {id}")))?;
    let mut st = conn.prepare(
        "SELECT n.id, n.texto, n.autor, n.criado_em, n.editado_em, \
                EXISTS(SELECT 1 FROM versoes v WHERE v.alvo = 'nota' AND v.alvo_id = n.id AND v.conflito = 1) \
         FROM notas n WHERE n.item_id = ? AND n.apagado_em IS NULL ORDER BY n.criado_em DESC, n.id DESC",
    )?;
    item.notas = Some(
        st.query_map([id], |r| {
            Ok(Nota {
                id: r.get(0)?,
                texto: r.get(1)?,
                autor: r.get(2)?,
                criado_em: r.get(3)?,
                editado_em: r.get(4)?,
                tem_conflito: r.get::<_, i64>(5)? != 0,
            })
        })?
        .collect::<Result<_, _>>()?,
    );
    item.conflitos_corpo = conn.query_row(
        "SELECT COUNT(*) FROM versoes WHERE alvo = 'item' AND alvo_id = ?1 AND conflito = 1",
        [id],
        |r| r.get(0),
    )?;
    let conflitos_notas: i64 = conn.query_row(
        "SELECT COUNT(*) FROM versoes v \
         JOIN notas n ON n.id = v.alvo_id AND n.item_id = ?1 AND n.apagado_em IS NULL \
         WHERE v.alvo = 'nota' AND v.conflito = 1",
        [id],
        |r| r.get(0),
    )?;
    item.conflitos_count = item.conflitos_corpo + conflitos_notas;
    let (refs, men) = referencias_do_item(conn, id)?;
    item.referencias = Some(refs);
    item.mencionado_em = Some(men);
    let mut cods: Vec<String> = vec![];
    if let Value::Object(m) = &item.props {
        for (k, v) in m {
            let pid: i64 = k.parse().unwrap_or(0);
            let rel: bool = conn.query_row("SELECT especie = 'relacao' FROM propriedades WHERE id = ?", [pid], |r| r.get(0)).optional()?.unwrap_or(false);
            if rel {
                cods.extend(codigos_de(v));
            }
        }
    }
    item.relacionados = Some(json!(resumos(conn, &cods)?));
    item.listas = Some(listas_do_item(conn, &item)?);
    crate::formulas::calcular(conn, std::slice::from_mut(&mut item))?;
    Ok(item)
}

/// As listas dinâmicas do tipo do documento, calculadas: `{ "<id da propriedade>": [documentos...] }`.
pub fn listas_do_item(conn: &Connection, item: &Item) -> Res<Value> {
    let mut saida = serde_json::Map::new();
    let Some(tipo) = item.tipo_id else { return Ok(Value::Object(saida)) };
    let props: Vec<(i64, String)> = conn
        .prepare("SELECT p.id, p.config FROM propriedades p JOIN tipo_propriedades tp ON tp.propriedade_id = p.id WHERE tp.tipo_id = ? AND p.especie = 'lista' ORDER BY tp.ordem")?
        .query_map([tipo], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (pid, config) in props {
        let lista = lista_dinamica(conn, &item.codigo, &json_col(Some(config))).unwrap_or_default();
        saida.insert(pid.to_string(), json!(lista));
    }
    Ok(Value::Object(saida))
}

/// Os blocos ```atelier-lista do texto (a lista ao vivo dentro do documento), cada um como a config por nomes:
/// linhas `chave: valor` (tipos, relacao, ordenar, colunas). Sem relação, vale "Pai".
pub fn blocos_de_lista(corpo: &str) -> Vec<Value> {
    let mut blocos = vec![];
    let mut atual: Option<serde_json::Map<String, Value>> = None;
    for linha in corpo.lines() {
        let t = linha.trim();
        match &mut atual {
            None if t.starts_with("```") && t.trim_start_matches('`').trim() == "atelier-lista" => atual = Some(serde_json::Map::new()),
            Some(m) if t.starts_with("```") => {
                blocos.push(Value::Object(std::mem::take(m)));
                atual = None;
            }
            Some(m) => {
                if let Some((k, v)) = t.split_once(':') {
                    let k = k.trim().to_lowercase().replace("relação", "relacao");
                    m.insert(k, json!(v.trim()));
                }
            }
            None => {}
        }
    }
    blocos
}

/// A config de uma lista dinâmica a partir de nomes (o bloco no texto e o agente escrevem assim): `tipos` (nomes ou
/// ids, lista ou "A, B"), `relacao` (nome ou id de uma propriedade de relação), `ordenar` (nome de propriedade,
/// "titulo" ou "criado_em"; "-Ordem" = decrescente), `desc`. O que já vier em id passa direto.
pub fn config_de_lista(conn: &Connection, d: &Value) -> Res<Value> {
    let sem = |s: &str| s.trim().trim_start_matches('#').to_lowercase();
    let lista = |v: Option<&Value>| -> Vec<Value> {
        match v {
            Some(Value::Array(l)) => l.clone(),
            Some(Value::String(s)) => s.split(',').map(|x| json!(x.trim())).filter(|x| x != "").collect(),
            Some(outro) if !outro.is_null() => vec![outro.clone()],
            _ => vec![],
        }
    };
    let tipo_id = |v: &Value| -> Res<i64> {
        if let Some(n) = v.as_i64() {
            return Ok(n);
        }
        let nome = sem(v.as_str().unwrap_or(""));
        conn.query_row("SELECT id FROM tipos WHERE lower(nome) = ?", [&nome], |r| r.get(0))
            .optional()?
            .ok_or_else(|| Erro::Invalido(format!("tipo \"{nome}\" não existe")))
    };
    let prop_id = |v: &Value, especie: Option<&str>| -> Res<i64> {
        if let Some(n) = v.as_i64() {
            return Ok(n);
        }
        let nome = sem(v.as_str().unwrap_or(""));
        let (id, esp): (i64, String) = conn
            .query_row("SELECT id, especie FROM propriedades WHERE lower(nome) = ?", [&nome], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or_else(|| Erro::Invalido(format!("propriedade \"{nome}\" não existe")))?;
        if let Some(e) = especie.filter(|e| *e != esp) {
            return Err(Erro::Invalido(format!("\"{nome}\" não é uma propriedade de {e}")));
        }
        Ok(id)
    };
    let tipos: Vec<i64> = lista(d.get("tipos")).iter().map(tipo_id).collect::<Res<_>>()?;
    let relacao = prop_id(d.get("relacao").filter(|v| !v.is_null()).unwrap_or(&json!("Pai")), Some("relacao"))?;
    let mut desc = d.get("desc").and_then(|v| v.as_bool()).unwrap_or(false);
    let ordenar = match d.get("ordenar") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Number(n)) => Value::Number(n.clone()),
        Some(v) => {
            let mut t = v.as_str().unwrap_or("").trim().to_string();
            if let Some(r) = t.strip_prefix('-') {
                desc = true;
                t = r.trim().to_string();
            }
            match sem(&t).as_str() {
                "" => Value::Null,
                "titulo" | "título" => json!("titulo"),
                "criado_em" | "criado em" | "criação" => json!("criado_em"),
                _ => json!(prop_id(&json!(t), None)?),
            }
        }
    };
    Ok(json!({ "tipos": tipos, "relacao": relacao, "ordenar": ordenar, "desc": desc }))
}

/// Lista dinâmica: os documentos dos tipos `config.tipos` (vazio = qualquer tipo) cuja relação `config.relacao`
/// aponta para `codigo` ("este": o documento onde a lista está), na ordem de `config.ordenar` (id de propriedade,
/// "titulo" ou "criado_em"; `config.desc` inverte). O mesmo motor serve à propriedade da ficha e à lista no texto.
pub fn lista_dinamica(conn: &Connection, codigo: &str, config: &Value) -> Res<Vec<Item>> {
    let rel = config.get("relacao").and_then(|v| v.as_i64()).ok_or_else(|| Erro::Invalido("lista dinâmica sem relação: diga qual propriedade de relação liga os documentos".into()))?;
    let tipos: Vec<i64> = config.get("tipos").and_then(|v| v.as_array()).map(|l| l.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
    // pela tabela de ligações (índice por alvo e propriedade), não varrendo o JSON de todos
    let mut sql = String::from(
        "SELECT DISTINCT i.* FROM ligacoes l JOIN itens i ON i.id = l.item_id WHERE l.prop_id = ?1 AND l.alvo = ?2 AND i.apagado_em IS NULL",
    );
    if !tipos.is_empty() {
        sql.push_str(&format!(" AND i.tipo_id IN ({})", tipos.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(",")));
    }
    let codigo = codigo.trim().trim_start_matches('#').to_lowercase();
    let mut itens: Vec<Item> = conn.prepare(&sql)?.query_map(params![rel, codigo], item_da_linha)?.collect::<Result<_, _>>()?;
    let ordenar = config.get("ordenar").cloned().unwrap_or(Value::Null);
    let chave = |it: &Item| -> (u8, f64, String) {
        let v = match &ordenar {
            Value::Number(n) => it.props.get(n.to_string()).cloned().unwrap_or(Value::Null),
            Value::String(s) if s == "criado_em" => json!(it.criado_em),
            _ => json!(it.titulo.to_lowercase()),
        };
        match v {
            Value::Number(n) => (0, n.as_f64().unwrap_or(0.0), String::new()),
            Value::String(s) => match s.trim().replace(',', ".").parse::<f64>() {
                Ok(n) => (0, n, String::new()),
                Err(_) => (1, 0.0, s.to_lowercase()),
            },
            Value::Null => (2, 0.0, String::new()),
            outro => (1, 0.0, outro.to_string()),
        }
    };
    itens.sort_by(|a, b| {
        let (ka, kb) = (chave(a), chave(b));
        ka.0.cmp(&kb.0).then(ka.1.partial_cmp(&kb.1).unwrap_or(std::cmp::Ordering::Equal)).then(ka.2.cmp(&kb.2)).then(a.id.cmp(&b.id))
    });
    if config.get("desc").and_then(|v| v.as_bool()).unwrap_or(false) {
        // vazios continuam no fim
        let (mut com, sem): (Vec<Item>, Vec<Item>) = itens.into_iter().partition(|it| chave(it).0 < 2);
        com.reverse();
        itens = com.into_iter().chain(sem).collect();
    }
    Ok(itens)
}

fn autor(dados: &Value) -> String {
    texto(dados, "autor").filter(|s| !s.is_empty()).unwrap_or("Paulo".into())
}

/// Cria o item. Usa o modelo indicado em `modelo_id`, ou o modelo padrão do tipo (a não ser que venha
/// `"modelo_id": null`). O que vier explícito em `dados` vence o modelo.
pub fn criar_item(conn: &Connection, dados: &Value) -> Res<i64> {
    let tx = TxGuard::iniciar(conn)?;
    let mut tipo_id = dados.get("tipo_id").and_then(|v| v.as_i64());
    let modelo: Option<(i64, String, String, String)> = match dados.get("modelo_id") {
        Some(Value::Null) => None,
        Some(v) => {
            let mid = v.as_i64().ok_or(Erro::Invalido("modelo_id inválido".into()))?;
            Some(
                conn.query_row("SELECT tipo_id, titulo, corpo, props FROM modelos WHERE id = ?", [mid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .optional()?
                    .ok_or(Erro::NaoEncontrado(format!("modelo {mid}")))?,
            )
        }
        None => match tipo_id {
            Some(t) => conn
                .query_row("SELECT tipo_id, titulo, corpo, props FROM modelos WHERE tipo_id = ? AND padrao = 1", [t], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?,
            None => None,
        },
    };
    if tipo_id.is_none() {
        tipo_id = modelo.as_ref().map(|m| m.0);
    }
    if let Some(t) = tipo_id {
        existe(conn, "tipos", t)?;
    }
    let (m_titulo, m_corpo, m_props) = modelo.map(|m| (m.1, m.2, m.3)).unwrap_or_default();
    let titulo = texto(dados, "titulo").filter(|s| !s.is_empty()).unwrap_or(m_titulo);
    let corpo = dados.get("corpo").and_then(|v| v.as_str()).map(String::from).unwrap_or(m_corpo);
    let pasta = texto(dados, "pasta").filter(|s| !s.is_empty());
    let mut props: Map<String, Value> = serde_json::from_str(&m_props).unwrap_or_default();
    if let Some(Value::Object(p)) = dados.get("props") {
        for (k, v) in p {
            if v.is_null() {
                props.remove(k);
            } else {
                props.insert(k.clone(), v.clone());
            }
        }
    }
    // relações entram depois, por atualizar_item: confere os itens e anota dos dois lados
    let mut relacoes = Map::new();
    for k in props.keys().cloned().collect::<Vec<_>>() {
        let pid: i64 = k.parse().unwrap_or(0);
        let rel: bool = conn.query_row("SELECT especie = 'relacao' FROM propriedades WHERE id = ?", [pid], |r| r.get(0)).optional()?.unwrap_or(false);
        if rel {
            relacoes.insert(k.clone(), props.remove(&k).unwrap_or(Value::Null));
        }
    }
    let props_val = Value::Object(props);
    let props_hlc_val = if !props_val.as_object().is_some_and(Map::is_empty) {
        if let Some(hlc_props) = avancar_hlc_local(conn)? {
            crate::sync::log::atualizar_props_hlc_diff(&json!({}), &props_val, &json!({}), &hlc_props)
        } else {
            json!({})
        }
    } else {
        json!({})
    };
    let ts = agora();
    let quem = autor(dados);
    conn.execute(
        "INSERT INTO itens (codigo, titulo, tipo_id, corpo, pasta, props, props_hlc, criado_em, atualizado_em) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![novo_codigo(conn)?, titulo, tipo_id, corpo, pasta, props_val.to_string(), props_hlc_val.to_string(), ts, ts],
    )?;
    let id = conn.last_insert_rowid();
    indexar_mencoes(conn, id)?;
    emitir_upsert(conn, "itens", id.into(), None, None, Some(&quem))?;
    anotar(conn, id, "Criado.", &quem)?;
    if !relacoes.is_empty() {
        // Se a relação for inválida, o rollback do TxGuard desfaz item, nota e sync_ops atomicamente.
        atualizar_item(conn, id, &json!({ "props": relacoes, "autor": quem }))?;
    }
    tx.commit()?;
    Ok(id)
}

fn nome_tipo(conn: &Connection, id: Option<i64>) -> Res<String> {
    Ok(match id {
        Some(id) => conn.query_row("SELECT nome FROM tipos WHERE id = ?", [id], |r| r.get(0)).optional()?.unwrap_or("?".into()),
        None => "sem tipo".into(),
    })
}

/// Valor de propriedade como texto de linha do tempo.
fn valor_legivel(v: &Value) -> String {
    match v {
        Value::Null => "—".into(),
        Value::String(s) if s.is_empty() => "—".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "sim".into() } else { "não".into() },
        Value::Array(l) if l.is_empty() => "—".into(),
        Value::Array(l) => l.iter().map(valor_legivel).collect::<Vec<_>>().join(", "),
        // link: o rótulo, ou a URL
        Value::Object(o) if o.contains_key("url") => o.get("rotulo").or(o.get("url")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
        outro => outro.to_string(),
    }
}

/// Troca trechos do corpo sem reenviar o texto inteiro (`editar_trecho` do MCP). Cada troca é (de, para, todas):
/// `de` tem de existir; aparecendo mais de uma vez, só com `todas`. Se uma troca falha, nada é gravado. A linha do
/// tempo diz o que mudou (o pedaço diferente de cada troca), em vez de "Texto editado.".
pub fn editar_trecho(conn: &Connection, id: i64, trocas: &[(String, String, bool)], autor: &str) -> Res<String> {
    if trocas.is_empty() {
        return Err(Erro::Invalido("nenhuma troca: mande de e para (ou trocas: [{de, para}])".into()));
    }
    let tx = TxGuard::iniciar(conn)?;
    let mut corpo: String = conn.query_row("SELECT corpo FROM itens WHERE id = ? AND apagado_em IS NULL", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado("documento".into()))?;
    let mut resumo = vec![];
    for (i, (de, para, todas)) in trocas.iter().enumerate() {
        let n = if de.is_empty() { 0 } else { corpo.matches(de.as_str()).count() };
        let qual = if trocas.len() > 1 { format!("troca {}: ", i + 1) } else { String::new() };
        if n == 0 {
            return Err(Erro::Invalido(format!("{qual}o trecho `de` não está no texto (ele pode ter mudado: leia o documento de novo)")));
        }
        if n > 1 && !todas {
            return Err(Erro::Invalido(format!("{qual}o trecho `de` aparece {n} vezes: mande um pedaço maior, que seja único, ou todas: true")));
        }
        corpo = if *todas { corpo.replace(de.as_str(), para) } else { corpo.replacen(de.as_str(), para, 1) };
        resumo.push(diferenca_curta(de, para));
    }
    let nota = format!("Texto: {}", resumo.join(" · "));
    atualizar_item(conn, id, &json!({ "corpo": corpo, "autor": autor, "nota_texto": nota }))?;
    tx.commit()?;
    Ok(nota)
}

/// "antes → depois" só com o pedaço que mudou (tira o começo e o fim iguais), numa linha e curto.
fn diferenca_curta(de: &str, para: &str) -> String {
    let a: Vec<char> = de.chars().collect();
    let b: Vec<char> = para.chars().collect();
    let mut ini = 0;
    while ini < a.len() && ini < b.len() && a[ini] == b[ini] {
        ini += 1;
    }
    let mut fim = 0;
    while fim < a.len() - ini && fim < b.len() - ini && a[a.len() - 1 - fim] == b[b.len() - 1 - fim] {
        fim += 1;
    }
    // um pouco de contexto antes, até o começo da palavra
    let mut c = ini;
    while c > 0 && ini - c < 24 && !a[c - 1].is_whitespace() {
        c -= 1;
    }
    // palavra inteira que entrou ou saiu: leva a palavra de antes junto ("Texto antes" → "Texto de antes", não "∅ → de")
    if c == ini && c > 0 && (ini == a.len() - fim || ini == b.len() - fim) {
        while c > 0 && a[c - 1].is_whitespace() {
            c -= 1;
        }
        while c > 0 && ini - c < 24 && !a[c - 1].is_whitespace() {
            c -= 1;
        }
    }
    let curto = |v: &[char]| -> String {
        let t: String = v.iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
        if t.chars().count() > 70 { format!("{}…", t.chars().take(70).collect::<String>()) } else if t.is_empty() { "∅".into() } else { t }
    };
    format!("{} → {}", curto(&a[c..a.len() - fim]), curto(&b[c..b.len() - fim]))
}

/// "Texto editado." de quem já está editando há pouco vira uma entrada só (a hora vai para a última edição).
const TEXTO_EDITADO: &str = "Texto editado.";

/// Atualiza só o que veio. Em `props`, valor `null` apaga a propriedade do item.
/// Toda mudança (título, tipo, propriedade, pasta, texto) vira nota datada na linha do tempo, com o autor.
pub fn atualizar_item(conn: &Connection, id: i64, dados: &Value) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let (tipo_atual, props_atual, props_hlc_atual, titulo_atual, corpo_atual, pasta_atual, fav_atual, hlc_atual): (
        Option<i64>,
        String,
        String,
        String,
        String,
        Option<String>,
        bool,
        String,
    ) = conn
        .query_row(
            "SELECT tipo_id, props, props_hlc, titulo, corpo, pasta, favorito, hlc FROM itens WHERE id = ?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get::<_, i64>(6)? != 0, r.get(7)?)),
        )
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("documento {id}")))?;
    let hlc_ant = if hlc_atual.trim().is_empty() { None } else { Some(hlc_atual) };
    let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
    let quem = autor(dados);
    // favorito: marca e pronto (não é mudança do documento: não mexe no "atualizado" nem na linha do tempo)
    if let Some(f) = dados.get("favorito").and_then(|v| v.as_bool()) {
        if f != fav_atual {
            conn.execute("UPDATE itens SET favorito = ? WHERE id = ?", params![f as i64, id])?;
        }
        if dados.as_object().is_some_and(|o| o.keys().all(|k| k == "favorito" || k == "autor")) {
            if f != fav_atual {
                emitir_upsert(conn, "itens", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), Some(&quem))?;
            }
            return tx.commit();
        }
    }

    let mut eventos: Vec<String> = vec![];
    let mut editou_texto = false;

    if let Some(t) = dados.get("titulo").and_then(|v| v.as_str()) {
        let t = t.trim();
        if t != titulo_atual {
            conn.execute("UPDATE itens SET titulo = ? WHERE id = ?", params![t, id])?;
            eventos.push(format!("Título: {} → {}", if titulo_atual.is_empty() { "—" } else { &titulo_atual }, t));
        }
    }
    if let Some(c) = dados.get("corpo").and_then(|v| v.as_str()) {
        if c != corpo_atual {
            conn.execute("UPDATE itens SET corpo = ? WHERE id = ?", params![c, id])?;
            indexar_mencoes(conn, id)?;
            editou_texto = true;
        }
    }
    if let Some(p) = dados.get("pasta") {
        let p = p.as_str().map(|s| s.trim()).filter(|s| !s.is_empty());
        if p != pasta_atual.as_deref() {
            conn.execute("UPDATE itens SET pasta = ? WHERE id = ?", params![p, id])?;
            eventos.push(match p {
                Some(p) => format!("Pasta: {p}"),
                None => "Pasta desligada.".into(),
            });
        }
    }
    if let Some(t) = dados.get("tipo_id") {
        let novo = t.as_i64();
        if let Some(n) = novo {
            existe(conn, "tipos", n)?;
        }
        if novo != tipo_atual {
            conn.execute("UPDATE itens SET tipo_id = ? WHERE id = ?", params![novo, id])?;
            eventos.push(format!("Tipo: {} → {}", nome_tipo(conn, tipo_atual)?, nome_tipo(conn, novo)?));
        }
    }
    // relação ligada ou desligada: (outro item, rótulo do lado dele, ligou?)
    let mut do_outro_lado: Vec<(String, String, bool)> = vec![];
    if let Some(Value::Object(novos)) = dados.get("props") {
        let props_antes_val: Value = serde_json::from_str(&props_atual).unwrap_or_else(|_| json!({}));
        let mut props: Map<String, Value> = props_antes_val.as_object().cloned().unwrap_or_default();
        let (proprio, _) = resumo_item(conn, id)?;
        for (k, v) in novos {
            let pid: i64 = k.parse().map_err(|_| Erro::Invalido(format!("propriedade inválida: {k}")))?;
            let (nome, especie, config) = prop_info(conn, pid)?;
            let antes = props.get(k).cloned().unwrap_or(Value::Null);
            let v = if especie == "relacao" {
                normalizar_relacao(conn, Some(&proprio), v, config.get("um_so").and_then(|x| x.as_bool()).unwrap_or(false))?
            } else if especie == "links" {
                normalizar_links(v)?
            } else {
                normalizar_valor(&nome, &especie, &config, v)?
            };
            if antes == v {
                continue;
            }
            if especie == "relacao" {
                let (a, d) = (codigos_de(&antes), codigos_de(&v));
                eventos.push(format!("{nome}: {} → {}", codigos_legiveis(conn, &a), codigos_legiveis(conn, &d)));
                let inv = rotulo_inverso(&nome, &config);
                do_outro_lado.extend(d.iter().filter(|c| !a.contains(c)).map(|c| (c.clone(), inv.clone(), true)));
                do_outro_lado.extend(a.iter().filter(|c| !d.contains(c)).map(|c| (c.clone(), inv.clone(), false)));
            } else {
                eventos.push(format!("{nome}: {} → {}", valor_legivel(&antes), valor_legivel(&v)));
            }
            if v.is_null() {
                props.remove(k);
            } else {
                props.insert(k.clone(), v);
            }
        }
        let titulo: String = conn.query_row("SELECT titulo FROM itens WHERE id = ?", [id], |r| r.get(0))?;
        for (cod, rotulo, ligou) in &do_outro_lado {
            if let Ok(outro) = id_por_codigo(conn, cod) {
                let verbo = if *ligou { "Ligado" } else { "Desligado" };
                anotar(conn, outro, &format!("{verbo}: {rotulo} #{proprio} {titulo}").trim_end().to_string(), &quem)?;
            }
        }
        let props_depois_val = Value::Object(props);
        if props_depois_val != props_antes_val {
            let phlc_atual_val: Value = serde_json::from_str(&props_hlc_atual).unwrap_or_else(|_| json!({}));
            if let Some(hlc_props) = avancar_hlc_local(conn)? {
                let phlc_novo = crate::sync::log::atualizar_props_hlc_diff(
                    &props_antes_val,
                    &props_depois_val,
                    &phlc_atual_val,
                    &hlc_props,
                );
                conn.execute(
                    "UPDATE itens SET props = ?, props_hlc = ? WHERE id = ?",
                    params![props_depois_val.to_string(), phlc_novo.to_string(), id],
                )?;
            } else {
                conn.execute("UPDATE itens SET props = ? WHERE id = ?", params![props_depois_val.to_string(), id])?;
            }
        }
    }
    conn.execute("UPDATE itens SET atualizado_em = ? WHERE id = ?", params![agora(), id])?;
    emitir_upsert(conn, "itens", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), Some(&quem))?;
    for e in eventos {
        anotar(conn, id, &e, &quem)?;
    }
    // quem diz o que mudou (o `editar_trecho`) ganha uma linha própria, com a versão de antes guardada
    let nota_texto = dados.get("nota_texto").and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty());
    if let (true, Some(t)) = (editou_texto, nota_texto) {
        guardar_versao(conn, "item", id, &corpo_atual, &quem)?;
        anotar(conn, id, t, &quem)?;
    } else if editou_texto {
        // edições seguidas (até 30 min) da mesma pessoa viram uma entrada só, com a hora da última
        let ultima: Option<(i64, String, String, String)> = conn
            .query_row(
                "SELECT id, texto, criado_em, hlc FROM notas WHERE item_id = ? AND autor = ? ORDER BY criado_em DESC, id DESC LIMIT 1",
                params![id, quem],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let recente = ultima.as_ref().is_some_and(|(_, t, quando, _)| {
            t == TEXTO_EDITADO
                && chrono::DateTime::parse_from_str(quando, "%Y-%m-%dT%H:%M:%S%:z")
                    .is_ok_and(|d| chrono::Local::now().signed_duration_since(d).num_minutes() < 30)
        });
        match ultima {
            Some((nid, _, _, nhlc)) if recente => {
                let nh = if nhlc.trim().is_empty() { None } else { Some(nhlc) };
                let nd = nh.as_deref().and_then(device_de_hlc);
                conn.execute("UPDATE notas SET criado_em = ? WHERE id = ?", params![agora(), nid])?;
                emitir_upsert(conn, "notas", nid.into(), nh.as_deref(), nd.as_deref(), Some(&quem))?;
            }
            _ => {
                // sessão nova de edição: guarda como o texto estava antes dela
                guardar_versao(conn, "item", id, &corpo_atual, &quem)?;
                anotar(conn, id, TEXTO_EDITADO, &quem)?;
            }
        }
    }
    tx.commit()
}

/// Manda para a lixeira (não apaga de verdade). Some das visões, da busca e do MCP até ser restaurado.
pub fn apagar_item(conn: &Connection, id: i64, autor: &str) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "itens", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "itens", id)?;
    let n = conn.execute("UPDATE itens SET apagado_em = ? WHERE id = ? AND apagado_em IS NULL", params![agora(), id])?;
    if n > 0 {
        emitir_upsert(conn, "itens", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), Some(autor))?;
    }
    anotar(conn, id, "Movido para a lixeira.", autor)?;
    tx.commit()
}

pub fn restaurar_item(conn: &Connection, id: i64, autor: &str) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "itens", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "itens", id)?;
    conn.execute("UPDATE itens SET apagado_em = NULL WHERE id = ?", [id])?;
    emitir_upsert(conn, "itens", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), Some(autor))?;
    anotar(conn, id, "Restaurado da lixeira.", autor)?;
    tx.commit()
}

/// Apaga de verdade um item que já está na lixeira (com notas e versões). A pasta no disco fica.
pub fn apagar_de_vez(conn: &Connection, id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let na_lixeira: bool = conn
        .query_row("SELECT apagado_em IS NOT NULL FROM itens WHERE id = ?", [id], |r| r.get(0))
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("documento {id}")))?;
    if !na_lixeira {
        return Err(Erro::Invalido("só apaga de vez o que já está na lixeira".into()));
    }
    let item_info = ler_uuid_e_hlc_por_id(conn, "itens", id)?;
    let notas_apagar: Vec<(String, String)> = conn
        .prepare("SELECT COALESCE(uuid, ''), hlc FROM notas WHERE item_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let versoes_apagar: Vec<(String, String)> = conn
        .prepare(
            "SELECT COALESCE(uuid, ''), hlc FROM versoes \
             WHERE (alvo = 'item' AND alvo_id = ?1) \
                OR (alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE item_id = ?1))",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    for (u, h) in versoes_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "versoes", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    for (u, h) in notas_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "notas", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    if let Some((uuid, hlc_ant, dev_ant)) = item_info {
        emitir_tombstone(conn, "itens", &uuid, hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    }

    conn.execute("DELETE FROM versoes WHERE (alvo = 'item' AND alvo_id = ?1) OR (alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE item_id = ?1))", [id])?;
    conn.execute("DELETE FROM itens WHERE id = ?", [id])?;
    tx.commit()
}

/// Esvazia a lixeira: itens e notas apagados somem de vez. Devolve quantos itens e notas saíram.
pub fn esvaziar_lixeira(conn: &Connection) -> Res<(usize, usize)> {
    let tx = TxGuard::iniciar(conn)?;
    let versoes_apagar: Vec<(String, String)> = conn
        .prepare(
            "SELECT COALESCE(uuid, ''), hlc FROM versoes \
             WHERE (alvo = 'item' AND alvo_id IN (SELECT id FROM itens WHERE apagado_em IS NOT NULL)) \
                OR (alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE apagado_em IS NOT NULL OR item_id IN (SELECT id FROM itens WHERE apagado_em IS NOT NULL)))",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let notas_apagar: Vec<(String, String)> = conn
        .prepare(
            "SELECT COALESCE(uuid, ''), hlc FROM notas \
             WHERE apagado_em IS NOT NULL OR item_id IN (SELECT id FROM itens WHERE apagado_em IS NOT NULL)",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let itens_apagar: Vec<(String, String)> = conn
        .prepare("SELECT COALESCE(uuid, ''), hlc FROM itens WHERE apagado_em IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    for (u, h) in versoes_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "versoes", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    for (u, h) in notas_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "notas", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    for (u, h) in itens_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "itens", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }

    conn.execute("DELETE FROM versoes WHERE alvo = 'item' AND alvo_id IN (SELECT id FROM itens WHERE apagado_em IS NOT NULL)", [])?;
    conn.execute("DELETE FROM versoes WHERE alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE apagado_em IS NOT NULL OR item_id IN (SELECT id FROM itens WHERE apagado_em IS NOT NULL))", [])?;
    let notas = conn.execute("DELETE FROM notas WHERE apagado_em IS NOT NULL", [])?;
    let itens = conn.execute("DELETE FROM itens WHERE apagado_em IS NOT NULL", [])?;
    tx.commit()?;
    Ok((itens, notas))
}

/// Apaga de vez o que está na lixeira há mais de `dias` dias (itens e notas).
pub fn esvaziar_lixeira_antiga(conn: &Connection, dias: u32) -> Res<(usize, usize)> {
    let corte = (chrono::Local::now() - chrono::Duration::days(dias as i64)).format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    let tx = TxGuard::iniciar(conn)?;
    let versoes_apagar: Vec<(String, String)> = conn
        .prepare(
            "SELECT COALESCE(uuid, ''), hlc FROM versoes \
             WHERE (alvo = 'item' AND alvo_id IN (SELECT id FROM itens WHERE apagado_em < ?1)) \
                OR (alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE apagado_em < ?1 OR item_id IN (SELECT id FROM itens WHERE apagado_em < ?1)))",
        )?
        .query_map([&corte], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let notas_apagar: Vec<(String, String)> = conn
        .prepare(
            "SELECT COALESCE(uuid, ''), hlc FROM notas \
             WHERE apagado_em < ?1 OR item_id IN (SELECT id FROM itens WHERE apagado_em < ?1)",
        )?
        .query_map([&corte], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let itens_apagar: Vec<(String, String)> = conn
        .prepare("SELECT COALESCE(uuid, ''), hlc FROM itens WHERE apagado_em < ?1")?
        .query_map([&corte], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    for (u, h) in versoes_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "versoes", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    for (u, h) in notas_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "notas", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }
    for (u, h) in itens_apagar {
        if !u.is_empty() {
            let h_opt = if h.trim().is_empty() { None } else { Some(h) };
            let d_opt = h_opt.as_deref().and_then(device_de_hlc);
            emitir_tombstone(conn, "itens", &u, h_opt.as_deref(), d_opt.as_deref(), None)?;
        }
    }

    conn.execute("DELETE FROM versoes WHERE alvo = 'item' AND alvo_id IN (SELECT id FROM itens WHERE apagado_em < ?)", [&corte])?;
    conn.execute("DELETE FROM versoes WHERE alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE apagado_em < ?1 OR item_id IN (SELECT id FROM itens WHERE apagado_em < ?1))", [&corte])?;
    let notas = conn.execute("DELETE FROM notas WHERE apagado_em < ?", [&corte])?;
    let itens = conn.execute("DELETE FROM itens WHERE apagado_em < ?", [&corte])?;
    tx.commit()?;
    Ok((itens, notas))
}

/// O que está na lixeira: itens e notas soltas (de itens que continuam ativos).
pub fn lixeira(conn: &Connection) -> Res<Value> {
    let mut st = conn.prepare("SELECT * FROM itens WHERE apagado_em IS NOT NULL ORDER BY apagado_em DESC")?;
    let itens: Vec<Item> = st.query_map([], item_da_linha)?.collect::<Result<_, _>>()?;
    let mut st = conn.prepare(
        "SELECT n.id, n.texto, n.autor, n.criado_em, n.apagado_em, i.id, COALESCE(i.codigo, ''), i.titulo \
         FROM notas n JOIN itens i ON i.id = n.item_id WHERE n.apagado_em IS NOT NULL AND i.apagado_em IS NULL ORDER BY n.apagado_em DESC",
    )?;
    let notas: Vec<Value> = st
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "texto": r.get::<_, String>(1)?, "autor": r.get::<_, String>(2)?,
                "criado_em": r.get::<_, String>(3)?, "apagado_em": r.get::<_, String>(4)?,
                "item_id": r.get::<_, i64>(5)?, "codigo": r.get::<_, String>(6)?, "titulo": r.get::<_, String>(7)?,
            }))
        })?
        .collect::<Result<_, _>>()?;
    Ok(json!({ "itens": itens, "notas": notas }))
}

// ---------- versões ----------

fn guardar_versao(conn: &Connection, alvo: &str, alvo_id: i64, conteudo: &str, autor: &str) -> Res<()> {
    if conteudo.trim().is_empty() {
        return Ok(());
    }
    let tx = TxGuard::iniciar(conn)?;
    conn.execute(
        "INSERT INTO versoes (alvo, alvo_id, conteudo, autor, criado_em) VALUES (?, ?, ?, ?, ?)",
        params![alvo, alvo_id, conteudo, autor, agora()],
    )?;
    let vid = conn.last_insert_rowid();
    emitir_upsert(conn, "versoes", vid.into(), None, None, Some(autor))?;
    tx.commit()
}

#[derive(Serialize, Debug, Clone)]
pub struct Versao {
    pub id: i64,
    pub conteudo: String,
    pub autor: String,
    pub criado_em: String,
    pub conflito: bool,
    pub conflito_origem: Option<String>,
}

#[derive(Serialize, Debug, Clone)]
pub struct ConflitoTexto {
    pub id: i64,
    pub alvo: String,
    pub alvo_id: i64,
    pub item_id: i64,
    pub item_codigo: String,
    pub item_titulo: String,
    pub conteudo: String,
    pub autor: String,
    pub conflito_origem: Option<String>,
    pub criado_em: String,
}

/// Versões anteriores de um texto (`alvo` = "item" para o corpo, "nota" para uma nota), mais recente primeiro.
/// `criado_em` é quando aquela versão foi substituída; `autor` é quem a substituiu.
pub fn versoes(conn: &Connection, alvo: &str, alvo_id: i64) -> Res<Vec<Versao>> {
    let mut st = conn.prepare(
        "SELECT id, conteudo, autor, criado_em, conflito, conflito_origem \
         FROM versoes WHERE alvo = ? AND alvo_id = ? ORDER BY criado_em DESC, id DESC",
    )?;
    let v = st
        .query_map(params![alvo, alvo_id], |r| {
            Ok(Versao {
                id: r.get(0)?,
                conteudo: r.get(1)?,
                autor: r.get(2)?,
                criado_em: r.get(3)?,
                conflito: r.get::<_, i64>(4)? != 0,
                conflito_origem: r.get(5)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

/// Lista todas as versões de conflito pendentes (`versoes.conflito = 1`) da bancada, mais recente primeiro.
/// Para notas, resolve o documento pai via `JOIN notas`; ignora registros órfãos cujos alvos foram apagados.
pub fn listar_conflitos_texto(conn: &Connection) -> Res<Vec<ConflitoTexto>> {
    let mut st = conn.prepare(
        "SELECT v.id, v.alvo, v.alvo_id, i.id, COALESCE(i.codigo, ''), i.titulo, \
                v.conteudo, v.autor, v.conflito_origem, v.criado_em \
         FROM versoes v \
         LEFT JOIN notas n ON v.alvo = 'nota' AND n.id = v.alvo_id AND n.apagado_em IS NULL \
         INNER JOIN itens i ON i.id = CASE \
             WHEN v.alvo = 'item' THEN v.alvo_id \
             WHEN v.alvo = 'nota' THEN n.item_id \
         END \
         WHERE v.conflito = 1 \
         ORDER BY v.criado_em DESC, v.id DESC",
    )?;
    let lista = st
        .query_map([], |r| {
            Ok(ConflitoTexto {
                id: r.get(0)?,
                alvo: r.get(1)?,
                alvo_id: r.get(2)?,
                item_id: r.get(3)?,
                item_codigo: r.get(4)?,
                item_titulo: r.get(5)?,
                conteudo: r.get(6)?,
                autor: r.get(7)?,
                conflito_origem: r.get(8)?,
                criado_em: r.get(9)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(lista)
}

/// Dispensa a marcação de conflito de uma versão (`conflito = 0`), preservando o texto intacto no histórico normal
/// e emitindo `upsert` de `"versoes"` para propagar a resolução aos demais pares via P1.
pub fn dispensar_conflito_versao(conn: &Connection, versao_id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let (hlc_atual, conflito): (String, i64) = conn
        .query_row("SELECT hlc, conflito FROM versoes WHERE id = ?", [versao_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("versão {versao_id}")))?;
    if conflito == 0 {
        return tx.commit();
    }
    let hlc_ant = if hlc_atual.trim().is_empty() { None } else { Some(hlc_atual) };
    let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
    conn.execute("UPDATE versoes SET conflito = 0 WHERE id = ?", [versao_id])?;
    emitir_upsert(conn, "versoes", versao_id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    tx.commit()
}

/// Volta um texto a uma versão anterior. O texto atual vira versão também (nada se perde).
/// Se a versão restaurada estava marcada como conflito, limpa `conflito = 0` e propaga via P1.
pub fn restaurar_versao(conn: &Connection, versao_id: i64, autor: &str) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let (alvo, alvo_id, conteudo, conflito, hlc_versao): (String, i64, String, i64, String) = conn
        .query_row(
            "SELECT alvo, alvo_id, conteudo, conflito, hlc FROM versoes WHERE id = ?",
            [versao_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("versão {versao_id}")))?;
    match alvo.as_str() {
        "item" => {
            let (atual, hlc_atual): (String, String) = conn.query_row("SELECT corpo, hlc FROM itens WHERE id = ?", [alvo_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let hlc_ant = if hlc_atual.trim().is_empty() { None } else { Some(hlc_atual) };
            let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
            guardar_versao(conn, "item", alvo_id, &atual, autor)?;
            conn.execute("UPDATE itens SET corpo = ?, atualizado_em = ? WHERE id = ?", params![conteudo, agora(), alvo_id])?;
            indexar_mencoes(conn, alvo_id)?;
            emitir_upsert(conn, "itens", alvo_id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), Some(autor))?;
            anotar(conn, alvo_id, "Texto restaurado de uma versão anterior.", autor)?;
        }
        "nota" => editar_nota(conn, alvo_id, &conteudo, autor)?,
        outro => return Err(Erro::Invalido(format!("versão de tipo desconhecido: {outro}"))),
    }
    if conflito != 0 {
        let hlc_v_ant = if hlc_versao.trim().is_empty() { None } else { Some(hlc_versao) };
        let dev_v_ant = hlc_v_ant.as_deref().and_then(device_de_hlc);
        conn.execute("UPDATE versoes SET conflito = 0 WHERE id = ?", [versao_id])?;
        emitir_upsert(conn, "versoes", versao_id.into(), hlc_v_ant.as_deref(), dev_v_ant.as_deref(), Some(autor))?;
    }
    tx.commit()
}

/// Corrige o texto de uma nota; a hora original continua, e a da edição fica em `editado_em`.
pub fn editar_nota(conn: &Connection, id: i64, texto: &str, autor: &str) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    let (antes, hlc_atual): (String, String) = conn
        .query_row("SELECT texto, hlc FROM notas WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(Erro::NaoEncontrado(format!("nota {id}")))?;
    if texto.trim().is_empty() {
        return Err(Erro::Invalido("nota vazia".into()));
    }
    if antes == texto.trim() {
        return tx.commit();
    }
    let hlc_ant = if hlc_atual.trim().is_empty() { None } else { Some(hlc_atual) };
    let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);
    guardar_versao(conn, "nota", id, &antes, autor)?;
    conn.execute("UPDATE notas SET texto = ?, editado_em = ? WHERE id = ?", params![texto.trim(), agora(), id])?;
    indexar_mencoes(conn, item_da_nota(conn, id)?)?;
    emitir_upsert(conn, "notas", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), Some(autor))?;
    tx.commit()
}

/// Nota vai para a lixeira (some da linha do tempo; dá para restaurar).
pub fn apagar_nota(conn: &Connection, id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "notas", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "notas", id)?;
    conn.execute("UPDATE notas SET apagado_em = ? WHERE id = ?", params![agora(), id])?;
    indexar_mencoes(conn, item_da_nota(conn, id)?)?;
    emitir_upsert(conn, "notas", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    tx.commit()
}

pub fn restaurar_nota(conn: &Connection, id: i64) -> Res<()> {
    let tx = TxGuard::iniciar(conn)?;
    existe(conn, "notas", id)?;
    let (hlc_ant, dev_ant) = ler_hlc_anterior_por_id(conn, "notas", id)?;
    conn.execute("UPDATE notas SET apagado_em = NULL WHERE id = ?", [id])?;
    indexar_mencoes(conn, item_da_nota(conn, id)?)?;
    emitir_upsert(conn, "notas", id.into(), hlc_ant.as_deref(), dev_ant.as_deref(), None)?;
    tx.commit()
}

pub fn anotar(conn: &Connection, item_id: i64, texto: &str, autor: &str) -> Res<i64> {
    let tx = TxGuard::iniciar(conn)?;
    conn.execute(
        "INSERT INTO notas (item_id, texto, autor, criado_em) VALUES (?, ?, ?, ?)",
        params![item_id, texto, autor, agora()],
    )?;
    let id = conn.last_insert_rowid();
    // nota automática ("Ligado: …") não cita ninguém: só a escrita reindexa
    if texto.contains('#') {
        indexar_mencoes(conn, item_id)?;
    }
    emitir_upsert(conn, "notas", id.into(), None, None, Some(autor))?;
    tx.commit()?;
    Ok(id)
}

// ---------- bancadas sincronizáveis via P1 ----------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BancadaInfo {
    pub uuid: String,
    pub chave: String,
    pub item_id: Option<i64>,
    pub item_uuid: Option<String>,
    pub nome: Option<String>,
    pub doc_titulo: Option<String>,
    pub doc_icone: Option<String>,
    pub usado_em: i64,
    pub arquivado_em: Option<i64>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct EntradaBancadaLocal {
    pub chave: String,
    #[serde(default)]
    pub nome: Option<String>,
    #[serde(default)]
    pub usado_em: i64,
    #[serde(default)]
    pub arquivado_em: Option<i64>,
}

pub fn chave_portavel_bancada(conn: &Connection, chave_local: &str) -> Res<Option<String>> {
    let k = chave_local.trim();
    if k == "geral" {
        return Ok(Some("geral".to_string()));
    }
    let Some(resto) = k.strip_prefix("item:") else {
        return Ok(None);
    };
    let Ok(id) = resto.trim().parse::<i64>() else {
        return Ok(None);
    };
    let uuid: Option<String> = conn
        .query_row("SELECT uuid FROM itens WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .flatten()
        .map(|s: String| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(uuid)
}

pub fn uuid_bancada(conn: &Connection, chave_portavel: &str) -> Res<String> {
    let workspace_id = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = ?1",
            [crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bancada-local".to_string());
    Ok(crate::sync::migracao::uuid_semente(
        &workspace_id,
        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE,
        chave_portavel,
    ))
}

fn normalizar_nome_bancada(chave_portavel: &str, nome: Option<&str>) -> Option<String> {
    let n = nome?.trim();
    if n.is_empty() || crate::contratos_v1::eh_sentinela_bancada_geral(chave_portavel, n) {
        None
    } else {
        Some(n.to_string())
    }
}

pub fn listar_bancadas(conn: &Connection) -> Res<Vec<BancadaInfo>> {
    let mut st = conn.prepare(
        "SELECT w.uuid, w.chave, w.nome, w.usado_em, w.arquivado_em, \
                i.id AS item_id, i.titulo AS doc_titulo, t.icone AS doc_icone \
         FROM workspaces w \
         LEFT JOIN itens i ON w.chave != 'geral' AND i.uuid = w.chave AND i.apagado_em IS NULL \
         LEFT JOIN tipos t ON t.id = i.tipo_id \
         WHERE w.apagado_em IS NULL \
         ORDER BY (w.chave = 'geral') DESC, w.usado_em DESC",
    )?;
    let linhas = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, Option<i64>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
        ))
    })?;

    let mut out = Vec::new();
    for linha in linhas {
        let (uuid, w_chave, nome, usado_em, arquivado_em, item_id, doc_titulo, doc_icone) = linha?;
        if w_chave == "geral" {
            out.push(BancadaInfo {
                uuid,
                chave: "geral".to_string(),
                item_id: None,
                item_uuid: None,
                nome,
                doc_titulo: None,
                doc_icone: None,
                usado_em,
                arquivado_em: None,
            });
        } else if let Some(iid) = item_id {
            out.push(BancadaInfo {
                uuid,
                chave: format!("item:{iid}"),
                item_id: Some(iid),
                item_uuid: Some(w_chave),
                nome,
                doc_titulo,
                doc_icone,
                usado_em,
                arquivado_em,
            });
        }
        // Se w_chave != "geral" e item_id é None, omite sem deletar (o item pode chegar depois via P1).
    }
    Ok(out)
}

pub fn upsert_bancada(conn: &Connection, entrada: &EntradaBancadaLocal) -> Res<bool> {
    let tx = TxGuard::iniciar(conn)?;
    let Some(chave_portavel) = chave_portavel_bancada(conn, &entrada.chave)? else {
        tx.commit()?;
        return Ok(false);
    };
    let uuid = uuid_bancada(conn, &chave_portavel)?;
    let nome = normalizar_nome_bancada(&chave_portavel, entrada.nome.as_deref());
    let arquivado_em = if chave_portavel == "geral" {
        None
    } else {
        entrada.arquivado_em
    };
    let usado_em = entrada.usado_em;

    let existente: Option<(Option<String>, i64, Option<i64>, String, Option<String>)> = conn
        .query_row(
            "SELECT nome, usado_em, arquivado_em, hlc, apagado_em FROM workspaces WHERE uuid = ?1",
            [&uuid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;

    let (hlc_ant, dev_ant) = if let Some((db_nome, db_usado, db_arq, db_hlc, db_apagado)) = existente {
        if db_apagado.is_none() && db_nome == nome && db_usado == usado_em && db_arq == arquivado_em {
            tx.commit()?;
            return Ok(false);
        }
        let h = (!db_hlc.trim().is_empty()).then_some(db_hlc);
        let d = h.as_deref().and_then(device_de_hlc);
        (h, d)
    } else {
        (None, None)
    };

    conn.execute(
        "INSERT INTO workspaces (uuid, chave, nome, usado_em, arquivado_em, hlc, apagado_em) \
         VALUES (?1, ?2, ?3, ?4, ?5, '', NULL) \
         ON CONFLICT(uuid) DO UPDATE SET \
             chave = excluded.chave, \
             nome = excluded.nome, \
             usado_em = excluded.usado_em, \
             arquivado_em = excluded.arquivado_em, \
             apagado_em = NULL",
        params![uuid, chave_portavel, nome, usado_em, arquivado_em],
    )?;

    emitir_upsert(
        conn,
        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE,
        crate::sync::log::ChaveLocal::Uuid(uuid),
        hlc_ant.as_deref(),
        dev_ant.as_deref(),
        None,
    )?;

    tx.commit()?;
    Ok(true)
}

pub fn sincronizar_bancadas_lote(
    conn: &Connection,
    itens: &[EntradaBancadaLocal],
) -> Res<(Vec<BancadaInfo>, usize)> {
    let tx = TxGuard::iniciar(conn)?;
    let mut ops_emitidas = 0usize;

    for entrada in itens {
        let Some(chave_portavel) = chave_portavel_bancada(conn, &entrada.chave)? else {
            continue;
        };
        let uuid = uuid_bancada(conn, &chave_portavel)?;
        let local_nome = normalizar_nome_bancada(&chave_portavel, entrada.nome.as_deref());
        let local_arq = if chave_portavel == "geral" {
            None
        } else {
            entrada.arquivado_em
        };
        let local_usado = entrada.usado_em;

        let existente: Option<(Option<String>, i64, Option<i64>, String, Option<String>)> = conn
            .query_row(
                "SELECT nome, usado_em, arquivado_em, hlc, apagado_em FROM workspaces WHERE uuid = ?1",
                [&uuid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        // Nunca ressuscita workspace esquecido em outro PC
        let tomb_hlc: Option<String> = conn
            .query_row(
                "SELECT hlc FROM sync_tombstones WHERE tabela = 'workspaces' AND entidade_uuid = ?1",
                [&uuid],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(ref thlc) = tomb_hlc {
            let bloqueado = match &existente {
                None => true,
                Some((_, _, _, db_hlc, db_apagado)) => {
                    db_apagado.is_some() || db_hlc.as_str() <= thlc.as_str()
                }
            };
            if bloqueado {
                continue;
            }
        }

        match existente {
            None => {
                conn.execute(
                    "INSERT INTO workspaces (uuid, chave, nome, usado_em, arquivado_em, hlc, apagado_em) \
                     VALUES (?1, ?2, ?3, ?4, ?5, '', NULL) \
                     ON CONFLICT(uuid) DO UPDATE SET \
                         chave = excluded.chave, \
                         nome = excluded.nome, \
                         usado_em = excluded.usado_em, \
                         arquivado_em = excluded.arquivado_em, \
                         apagado_em = NULL",
                    params![uuid, chave_portavel, local_nome, local_usado, local_arq],
                )?;
                emitir_upsert(
                    conn,
                    crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE,
                    crate::sync::log::ChaveLocal::Uuid(uuid),
                    None,
                    None,
                    None,
                )?;
                ops_emitidas += 1;
            }
            Some((db_nome, db_usado, db_arq, db_hlc, db_apagado)) => {
                if db_apagado.is_some() {
                    continue;
                }
                let novo_usado = db_usado.max(local_usado);
                let novo_nome = if db_nome.is_none() && local_nome.is_some() {
                    local_nome
                } else {
                    db_nome.clone()
                };
                let novo_arq = if chave_portavel == "geral" {
                    None
                } else if db_arq.is_none() && local_arq.is_some() && local_usado >= db_usado {
                    local_arq
                } else {
                    db_arq
                };

                if novo_usado == db_usado && novo_nome == db_nome && novo_arq == db_arq {
                    continue;
                }

                let hlc_ant = (!db_hlc.trim().is_empty()).then_some(db_hlc);
                let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);

                conn.execute(
                    "UPDATE workspaces SET nome = ?1, usado_em = ?2, arquivado_em = ?3 WHERE uuid = ?4",
                    params![novo_nome, novo_usado, novo_arq, uuid],
                )?;
                emitir_upsert(
                    conn,
                    crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE,
                    crate::sync::log::ChaveLocal::Uuid(uuid),
                    hlc_ant.as_deref(),
                    dev_ant.as_deref(),
                    None,
                )?;
                ops_emitidas += 1;
            }
        }
    }

    let lista = listar_bancadas(conn)?;
    tx.commit()?;
    Ok((lista, ops_emitidas))
}

pub fn esquecer_bancada(conn: &Connection, chave_local: &str) -> Res<bool> {
    let tx = TxGuard::iniciar(conn)?;
    if chave_local.trim() == "geral" {
        return Err(Erro::Invalido(
            "não é possível esquecer a bancada geral".into(),
        ));
    }
    let Some(chave_portavel) = chave_portavel_bancada(conn, chave_local)? else {
        tx.commit()?;
        return Ok(false);
    };
    let uuid = uuid_bancada(conn, &chave_portavel)?;
    let hlc_row: Option<String> = conn
        .query_row("SELECT hlc FROM workspaces WHERE uuid = ?1", [&uuid], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(hlc_str) = hlc_row else {
        tx.commit()?;
        return Ok(false);
    };
    let hlc_ant = (!hlc_str.trim().is_empty()).then_some(hlc_str);
    let dev_ant = hlc_ant.as_deref().and_then(device_de_hlc);

    emitir_tombstone(
        conn,
        crate::contratos_v1::TABELA_SYNC_BANCADAS_WIRE,
        &uuid,
        hlc_ant.as_deref(),
        dev_ant.as_deref(),
        None,
    )?;
    conn.execute("DELETE FROM workspaces WHERE uuid = ?1", [&uuid])?;
    tx.commit()?;
    Ok(true)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn kat_v075_sentinelas_da_mesa_geral_viram_none() {
        let dev = crate::sync::identidade::DeviceLocal::para_teste("dev-sentinela", "linux");
        let c = abrir_em_memoria_com_device(&dev).unwrap();
        let geral = |c: &Connection| {
            listar_bancadas(c).unwrap().into_iter().find(|w| w.chave == "geral").unwrap().nome
        };
        let mut usado = 1000;
        for nome in ["Minha Mesa", "Bancada", "Outra", "Workspace", "Mais uma", "Geral"] {
            usado += 10;
            upsert_bancada(
                &c,
                &EntradaBancadaLocal { chave: "geral".into(), nome: Some(nome.into()), usado_em: usado, arquivado_em: None },
            )
            .unwrap();
            let esperado = if crate::contratos_v1::SENTINELAS_BANCADA_GERAL.contains(&nome) { None } else { Some(nome.to_string()) };
            assert_eq!(geral(&c), esperado, "nome {nome:?}");
        }
        // fora da mesa geral, "Workspace" é um nome como outro qualquer
        let id = criar_item(&c, &json!({ "titulo": "Doc", "tipo_id": 1, "modelo_id": null })).unwrap();
        upsert_bancada(
            &c,
            &EntradaBancadaLocal { chave: format!("item:{id}"), nome: Some("Workspace".into()), usado_em: 5000, arquivado_em: None },
        )
        .unwrap();
        let doc = listar_bancadas(&c).unwrap().into_iter().find(|w| w.chave == format!("item:{id}")).unwrap();
        assert_eq!(doc.nome.as_deref(), Some("Workspace"));
    }

    fn banco() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        migrar(&conn).unwrap();
        conn
    }

    #[test]
    fn dominio_ignora_escritas_de_conversa_em_outra_conexao() {
        let dir = std::env::temp_dir().join(format!("atelier-dominio-{}", uuid::Uuid::new_v4()));
        let caminho = dir.join("teste.db");
        let device = crate::sync::DeviceLocal::para_teste("teste-dominio", crate::sync::identidade::os_normalizado());
        let leitora = abrir_com_device(&caminho, &device).unwrap();
        let escritora = abrir_conexao(&caminho).unwrap();
        let dados = || leitora.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0)).unwrap();
        let antes = dominio_versao(&leitora);
        let conversa = crate::conversa::banco::criar(&escritora, None, "claude", None, "Teste", &json!({})).unwrap();
        assert_eq!(dominio_versao(&leitora), antes);
        let mut revisao = dados();
        for sql in [
            format!("INSERT INTO conversa_eventos (conversa_id, seq, tipo, dados, hora) VALUES ({conversa}, 0, 'texto', '{{}}', '')"),
            format!("INSERT INTO conversa_tarefas (pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, criada_em) VALUES ({conversa}, {conversa}, 't', 'p', 'claude', 'm', '', '')"),
            "UPDATE conversa_eventos SET dados = '{\"texto\":\"adiante\"}'".into(),
            "UPDATE conversa_tarefas SET estado = 'feito'".into(),
        ] {
            escritora.execute_batch(&sql).unwrap();
            assert_ne!(dados(), revisao, "{sql}");
            assert_eq!(dominio_versao(&leitora), antes, "{sql}");
            revisao = dados();
        }

        let item = criar_item(&escritora, &json!({"titulo": "Um"})).unwrap();
        let mut versao = dominio_versao(&leitora);
        assert!(versao > antes);
        let mut incrementou = || {
            let depois = dominio_versao(&leitora);
            assert!(depois > versao);
            versao = depois;
        };
        atualizar_item(&escritora, item, &json!({"titulo": "Dois"})).unwrap();
        incrementou();
        let tipo = criar_tipo(&escritora, &json!({"nome": "Tipo teste"})).unwrap();
        incrementou();
        atualizar_tipo(&escritora, tipo, &json!({"nome": "Tipo editado"})).unwrap();
        incrementou();
        apagar_tipo(&escritora, tipo).unwrap();
        incrementou();
        let prop = criar_propriedade(&escritora, &json!({"nome": "Prop teste", "especie": "texto"})).unwrap();
        incrementou();
        atualizar_propriedade(&escritora, prop, &json!({"nome": "Prop editada"})).unwrap();
        incrementou();
        apagar_propriedade(&escritora, prop).unwrap();
        incrementou();
        let visao = criar_visao(&escritora, &json!({"nome": "Visão teste"})).unwrap();
        incrementou();
        atualizar_visao(&escritora, visao, &json!({"nome": "Visão editada"})).unwrap();
        incrementou();
        apagar_visao(&escritora, visao).unwrap();
        incrementou();
        let nota = anotar(&escritora, item, "Nota teste", "Paulo").unwrap();
        incrementou();
        editar_nota(&escritora, nota, "Nota editada", "Paulo").unwrap();
        incrementou();
        apagar_nota(&escritora, nota).unwrap();
        incrementou();
        apagar_item(&escritora, item, "Paulo").unwrap();
        incrementou();
        let replicada = leitora.query_row(
            "SELECT EXISTS (SELECT 1 FROM sync_ops WHERE tabela = 'dominio_meta')", [], |r| r.get::<_, bool>(0)
        ).unwrap();
        assert!(!replicada);
        drop((leitora, escritora));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dominio_avanca_com_mutacoes_em_workspaces_e_versoes() {
        let c = banco();
        let mut versao = dominio_versao(&c);
        let mut incrementou = |c: &Connection, o: &str| {
            let depois = dominio_versao(c);
            assert!(depois > versao, "{o}: {depois} <= {versao}");
            versao = depois;
        };
        c.execute(
            "INSERT INTO workspaces (uuid, chave, nome, usado_em, arquivado_em, hlc, apagado_em) \
             VALUES ('ws-dom-1', 'chave-dom-1', 'Bancada', 1, NULL, '', NULL)",
            [],
        ).unwrap();
        incrementou(&c, "insert workspaces");
        c.execute("UPDATE workspaces SET nome = 'Renomeada' WHERE uuid = 'ws-dom-1'", []).unwrap();
        incrementou(&c, "update workspaces");
        c.execute("UPDATE workspaces SET arquivado_em = 2 WHERE uuid = 'ws-dom-1'", []).unwrap();
        incrementou(&c, "arquivar workspaces");
        c.execute("DELETE FROM workspaces WHERE uuid = 'ws-dom-1'", []).unwrap();
        incrementou(&c, "delete workspaces");

        c.execute(
            "INSERT INTO versoes (alvo, alvo_id, conteudo, autor, criado_em) VALUES ('item', 424242, 'a', 'Paulo', '2026-01-01')",
            [],
        ).unwrap();
        incrementou(&c, "insert versoes");
        c.execute("UPDATE versoes SET conflito = 1, conflito_origem = 'dev-b' WHERE alvo_id = 424242", []).unwrap();
        incrementou(&c, "update versoes");
        c.execute("DELETE FROM versoes WHERE alvo_id = 424242", []).unwrap();
        incrementou(&c, "delete versoes");
    }

    #[test]
    fn tipo_novo_propriedade_nova_e_troca_de_tipo() {
        let c = banco();
        let tipo = criar_tipo(&c, &json!({"nome": "Demanda", "icone": "📥"})).unwrap();
        let ops: String = c.query_row("SELECT opcoes FROM tipo_propriedades WHERE tipo_id = ?", [tipo], |r| r.get(0)).unwrap();
        assert!(ops.contains("Feito") && !ops.contains("historico"), "nenhuma opção nasce contando como concluída: {ops}");
        let prop = criar_propriedade(&c, &json!({"nome": "Solicitante", "especie": "texto"})).unwrap();
        tipo_por_propriedade(&c, tipo, prop, &json!({})).unwrap();
        let item = criar_item(&c, &json!({"titulo": "Simulador X", "tipo_id": tipo, "props": {prop.to_string(): "Fulano", "1": "A fazer"}})).unwrap();

        atualizar_item(&c, item, &json!({"tipo_id": 2, "props": {"1": "A FAZER", "6": "F2"}, "autor": "Claude"})).unwrap();
        let it = ler_item(&c, item).unwrap();
        assert_eq!(it.tipo_id, Some(2));
        assert_eq!(it.props[prop.to_string()], "Fulano", "valor de propriedade fora do tipo continua guardado");
        let notas: Vec<_> = it.notas.unwrap().into_iter().map(|n| n.texto).collect();
        assert!(notas.iter().any(|n| n == "Tipo: Demanda → Dívida"), "{notas:?}");
        assert!(notas.iter().any(|n| n == "Status: A fazer → A FAZER"), "{notas:?}");

        let da_frente = listar_itens(&c, &Filtro { props: vec![(6, vec!["F2".into()])], ..Default::default() }).unwrap();
        assert_eq!(da_frente.len(), 1);
    }

    #[test]
    fn item_nasce_do_modelo_padrao_do_tipo() {
        let c = banco();
        let id = criar_item(&c, &json!({"titulo": "Revisar PR", "tipo_id": 1, "props": {"2": "Alta"}})).unwrap();
        let it = ler_item(&c, id).unwrap();
        assert_eq!(it.props["1"], "A fazer");
        assert_eq!(it.props["2"], "Alta", "o que vem explícito vence o modelo");
        assert!(it.corpo.unwrap().contains("## O que fazer"));

        let sem = criar_item(&c, &json!({"titulo": "crua", "tipo_id": 1, "modelo_id": null})).unwrap();
        assert_eq!(ler_item(&c, sem).unwrap().corpo.unwrap(), "");
    }

    #[test]
    fn codigo_so_com_digitos_vindo_como_numero() {
        let c = banco();
        let a = criar_item(&c, &json!({ "titulo": "dívida" })).unwrap();
        let b = criar_item(&c, &json!({ "titulo": "zeros" })).unwrap();
        c.execute("UPDATE itens SET codigo = '5585351' WHERE id = ?", [a]).unwrap();
        c.execute("UPDATE itens SET codigo = '0012345' WHERE id = ?", [b]).unwrap();
        assert_eq!(id_por_numero(&c, 5585351).unwrap(), a, "número que não é id: o código");
        assert_eq!(id_por_numero(&c, 12345).unwrap(), b, "zeros à esquerda perdidos no número");
        assert_eq!(id_por_numero(&c, a).unwrap(), a, "o id interno continua valendo");
        assert!(id_por_numero(&c, 999_999).is_err());
        assert_eq!(id_por_codigo(&c, "5585351").unwrap(), a);
    }

    #[test]
    fn codigo_tem_7_hex_unico_e_acha_pela_busca() {
        let c = banco();
        let mut vistos = std::collections::HashSet::new();
        for i in 0..200 {
            let id = criar_item(&c, &json!({ "titulo": format!("x{i}") })).unwrap();
            let it = ler_item(&c, id).unwrap();
            assert_eq!(it.codigo.len(), 7);
            assert!(it.codigo.chars().all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
            assert!(vistos.insert(it.codigo.clone()));
            assert_eq!(id_por_codigo(&c, &format!("#{}", it.codigo.to_uppercase())).unwrap(), id);
        }
        let um = ler_item(&c, 1).unwrap().codigo;
        let r = listar_itens(&c, &Filtro { texto: Some(um.clone()), ..Default::default() }).unwrap();
        assert_eq!(r.len(), 1);
        // pedaço do código (os 3 últimos dígitos, com ou sem #) também acha
        for q in [um[4..].to_string(), format!("#{}", &um[4..].to_uppercase())] {
            let r = listar_itens(&c, &Filtro { texto: Some(q.clone()), ..Default::default() }).unwrap();
            assert!(r.iter().any(|i| i.id == 1), "{q}");
        }
    }

    #[test]
    fn tudo_que_muda_vai_para_a_linha_do_tempo_com_hora() {
        let c = banco();
        let id = criar_item(&c, &json!({"titulo": "a", "tipo_id": 1, "autor": "Codex"})).unwrap();
        atualizar_item(&c, id, &json!({"titulo": "b", "props": {"2": "Alta", "5": ["aws"]}, "pasta": "/x/y", "autor": "Codex"})).unwrap();
        atualizar_item(&c, id, &json!({"corpo": "um", "autor": "Codex"})).unwrap();
        atualizar_item(&c, id, &json!({"corpo": "dois", "autor": "Codex"})).unwrap();
        atualizar_item(&c, id, &json!({"titulo": "b", "autor": "Codex"})).unwrap(); // sem mudança: nada
        let hoje = chrono::Local::now().format("%Y-%m-%d").to_string();
        let ev = linha_do_tempo(&c, &hoje, &hoje, &Filtro::default()).unwrap();
        let textos: Vec<&str> = ev.iter().map(|e| e.texto.as_str()).collect();
        assert!(textos.contains(&"Título: a → b"), "{textos:?}");
        assert!(textos.contains(&"Prioridade: Média → Alta"), "{textos:?}");
        assert!(textos.contains(&"Tags: — → aws"), "{textos:?}");
        assert!(textos.contains(&"Pasta: /x/y"), "{textos:?}");
        assert_eq!(textos.iter().filter(|t| **t == TEXTO_EDITADO).count(), 1, "edições seguidas viram uma só");
        assert_eq!(textos.iter().filter(|t| t.starts_with("Título")).count(), 1);
        assert!(ev.iter().all(|e| e.autor == "Codex" && e.criado_em.len() >= 19 && e.codigo.len() == 7));
        // filtro de tipo vale na linha do tempo; outro dia não tem nada
        assert!(linha_do_tempo(&c, &hoje, &hoje, &Filtro { tipos: vec![2], ..Default::default() }).unwrap().is_empty());
        assert!(linha_do_tempo(&c, "2000-01-01", "2000-01-02", &Filtro::default()).unwrap().is_empty());
        // período em listar_itens = teve atividade no período
        assert_eq!(listar_itens(&c, &Filtro { periodo: Some((hoje.clone(), hoje)), ..Default::default() }).unwrap().len(), 1);
    }

    #[test]
    fn visoes_semente_e_tipo_novo_ganha_visao() {
        let c = banco();
        let nomes: Vec<String> = listar_visoes(&c).unwrap().into_iter().map(|v| v.nome).collect();
        assert_eq!(&nomes[..4], &["Todos os documentos", "Hoje", "Caixa de entrada", "Quadro de tasks"]);
        let t = criar_tipo(&c, &json!({"nome": "Reunião"})).unwrap();
        assert!(listar_visoes(&c).unwrap().iter().any(|v| v.nome == "Reunião" && v.filtro["tipos"] == json!([t])));
        apagar_tipo(&c, t).unwrap();
        assert!(!listar_visoes(&c).unwrap().iter().any(|v| v.nome == "Reunião"));
    }

    #[test]
    fn workspace_em_branco_fica_sem_tipos_de_trabalho() {
        let c = banco();
        limpar_sementes(&c).unwrap();
        let e = esquema(&c).unwrap();
        assert!(e["tipos"].as_array().unwrap().is_empty());
        assert_eq!(e["propriedades"].as_array().unwrap().len(), 1, "fica só o Status");
        let nomes: Vec<String> = listar_visoes(&c).unwrap().into_iter().map(|v| v.nome).collect();
        assert_eq!(nomes, ["Todos os documentos"]);
        // a fixa não sai nem filtra
        let fixa = listar_visoes(&c).unwrap()[0].id;
        assert!(apagar_visao(&c, fixa).is_err());
        atualizar_visao(&c, fixa, &json!({"filtro": {"tipos": [1]}, "layout": "lista"})).unwrap();
        let v = &listar_visoes(&c).unwrap()[0];
        assert_eq!((v.filtro.clone(), v.layout.as_str()), (json!({"historico": true}), "lista"));
        // e dá para começar o mundo do zero
        let t = criar_tipo(&c, &json!({"nome": "Personagem", "icone": "🧙"})).unwrap();
        let id = criar_item(&c, &json!({"titulo": "Elara", "tipo_id": t})).unwrap();
        assert_eq!(ler_item(&c, id).unwrap().props["1"], json!(null), "sem modelo, nasce sem status");
        assert!(limpar_sementes(&c).is_err(), "com documentos não mexe");
    }

    /// Migration fora de ordem passa num banco novo mas quebra um banco antigo (aconteceu em 2026-10-30).
    /// Cada migration tem um comentário "// N — " e eles têm de vir 1, 2, 3... na mesma ordem da lista.
    #[test]
    fn migrations_em_ordem() {
        let fonte = include_str!("db.rs");
        let inicio = fonte.find("const MIGRACOES").unwrap();
        let fim = inicio + fonte[inicio..].find("\n];").unwrap();
        let numeros: Vec<usize> = fonte[inicio..fim]
            .lines()
            .filter_map(|l| l.trim().strip_prefix("// ")?.split(" — ").next()?.parse().ok())
            .collect();
        assert_eq!(numeros, (1..=MIGRACOES.len()).collect::<Vec<_>>());
    }

    /// Um banco que parou numa versão antiga sobe sem erro até a última.
    #[test]
    fn banco_antigo_migra_ate_o_fim() {
        let c = Connection::open_in_memory().unwrap();
        for (i, sql) in MIGRACOES.iter().enumerate().take(5) {
            c.execute_batch(sql).unwrap();
            c.execute_batch(&format!("PRAGMA user_version = {}", i + 1)).unwrap();
        }
        migrar(&c).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v as usize, MIGRACOES.len());
    }

    #[test]
    fn filtro_de_prazo() {
        let c = banco();
        criar_item(&c, &json!({"titulo": "vencida", "props": {"3": "2026-10-01"}, "modelo_id": null})).unwrap();
        criar_item(&c, &json!({"titulo": "semana que vem", "props": {"3": "2026-11-04"}, "modelo_id": null})).unwrap();
        criar_item(&c, &json!({"titulo": "sem prazo", "modelo_id": null})).unwrap();
        let tit = |datas| -> Vec<String> {
            let mut l: Vec<String> = listar_itens(&c, &Filtro { datas, ..Default::default() }).unwrap().into_iter().map(|i| i.titulo).collect();
            l.sort();
            l
        };
        assert_eq!(tit(vec![(3, Some((None, Some("2026-10-30".into()))))]), ["vencida"]);
        assert_eq!(tit(vec![(3, Some((Some("2026-10-30".into()), Some("2026-11-06".into()))))]), ["semana que vem"]);
        assert_eq!(tit(vec![(3, Some((None, Some("2026-11-06".into()))))]), ["semana que vem", "vencida"]);
        assert_eq!(tit(vec![(3, None)]), ["sem prazo"]);
        assert!(listar_visoes(&c).unwrap().iter().any(|v| v.nome == "Vence em breve"));
    }

    #[test]
    fn opcao_renomeada_acompanha_os_itens() {
        let c = banco();
        // tipo 1 (semente) tem Status 1 com lista própria ("A fazer", "Em andamento", "Feita"...)
        let a = criar_item(&c, &json!({"titulo": "a", "tipo_id": 1, "modelo_id": null, "props": {"1": "Em andamento"}})).unwrap();
        mudar_opcao(&c, Some(1), 1, "em andamento", &json!({"nome": "Fazendo", "cor": "orange"})).unwrap();
        assert_eq!(ler_item(&c, a).unwrap().props["1"], "Fazendo");
        let ops = esquema(&c).unwrap()["tipos"][0]["propriedades"][0]["opcoes"].clone();
        assert!(ops.as_array().unwrap().iter().any(|o| o["nome"] == "Fazendo" && o["cor"] == "orange"), "{ops}");
        assert!(mudar_opcao(&c, Some(1), 1, "Fazendo", &json!({"nome": "A fazer"})).is_err(), "nome repetido");
        mudar_opcao(&c, Some(1), 1, "Fazendo", &json!({"apagar": true})).unwrap();
        assert!(ler_item(&c, a).unwrap().props.get("1").is_none(), "opção apagada sai do documento");
        assert_eq!(itens_com_valor(&c, 1).unwrap(), 0);
    }

    #[test]
    fn opcao_falsa_com_marca_de_historico_volta_para_a_verdadeira() {
        let c = banco();
        // tipo 1 (semente): Status 1 com "Feita" de histórico; o agente gravou "Feita (histórico)" e a opção nasceu
        let a = criar_item(&c, &json!({"titulo": "a", "tipo_id": 1, "modelo_id": null, "props": {"1": "Feita (histórico)"}})).unwrap();
        garantir_opcao(&c, Some(1), 1, "Feita (histórico)").unwrap();
        let b = criar_item(&c, &json!({"titulo": "b", "tipo_id": 1, "modelo_id": null, "props": {"1": "Feita"}})).unwrap();
        assert_eq!(limpar_marca_historico(&c).unwrap(), 1);
        assert_eq!(ler_item(&c, a).unwrap().props["1"], "Feita");
        assert_eq!(ler_item(&c, b).unwrap().props["1"], "Feita");
        let ops = esquema(&c).unwrap()["tipos"][0]["propriedades"][0]["opcoes"].clone();
        assert!(!ops.to_string().contains("(hist"), "{ops}");
        assert_eq!(limpar_marca_historico(&c).unwrap(), 0, "da segunda vez não há nada");
        assert_eq!(sem_marca_historico("Concluído (histórico)"), "Concluído");
        assert_eq!(sem_marca_historico("Concluído"), "Concluído");
    }

    #[test]
    fn mudar_opcoes_nao_tira_a_propriedade_do_lugar() {
        let c = banco();
        let ordem = |p: i64| -> i64 { c.query_row("SELECT ordem FROM tipo_propriedades WHERE tipo_id = 1 AND propriedade_id = ?", [p], |r| r.get(0)).unwrap() };
        let antes = ordem(1);
        tipo_por_propriedade(&c, 1, 1, &json!({ "opcoes": [{ "nome": "A fazer" }] })).unwrap();
        assert_eq!(ordem(1), antes);
        tipo_por_propriedade(&c, 1, 1, &json!({ "ordem": 99 })).unwrap();
        assert_eq!(ordem(1), 99);
    }

    #[test]
    fn pode_andar_agora() {
        let c = banco();
        let bloq = criar_propriedade(&c, &json!({"nome": "Bloqueado por", "especie": "relacao", "config": {"inverso": "Bloqueia"}})).unwrap();
        // tipo 1 (semente): Status 1 com "Feita" e "Cancelada" de histórico
        let novo = |t: &str| criar_item(&c, &json!({"titulo": t, "tipo_id": 1, "modelo_id": null, "props": {"1": "A fazer"}})).unwrap();
        let (a, b, solta) = (novo("A"), novo("B"), novo("solta"));
        ligar(&c, b, bloq, a, false, "Paulo").unwrap();
        let livres = || {
            let f = Filtro { tipos: vec![1], livres: vec![bloq], ..Default::default() };
            let mut l: Vec<String> = listar_itens(&c, &f).unwrap().into_iter().map(|i| i.titulo).collect();
            l.sort();
            l
        };
        assert!(!livres().contains(&"B".to_string()), "B espera A");
        assert!(livres().contains(&"solta".to_string()) && livres().contains(&"A".to_string()), "sem bloqueio pode andar");
        atualizar_item(&c, a, &json!({"props": {"1": "Feita"}})).unwrap();
        assert!(livres().contains(&"B".to_string()), "A feita: B pode andar");
        let _ = solta;
    }

    #[test]
    fn relacoes_sao_propriedades() {
        let c = banco();
        let pai = criar_propriedade(&c, &json!({"nome": "Pai", "especie": "relacao", "config": {"inverso": "Filhos", "um_so": true}})).unwrap();
        let bloq = criar_propriedade(&c, &json!({"nome": "Bloqueado por", "especie": "relacao", "config": {"inverso": "Bloqueia"}})).unwrap();
        let frente = criar_item(&c, &json!({"titulo": "Frente RM", "modelo_id": null})).unwrap();
        let cod = |id| ler_item(&c, id).unwrap().codigo;
        let a = criar_item(&c, &json!({"titulo": "Task A", "modelo_id": null, "props": {pai.to_string(): format!("#{}", cod(frente))}})).unwrap();
        let b = criar_item(&c, &json!({"titulo": "Task B", "modelo_id": null})).unwrap();
        assert_eq!(ler_item(&c, a).unwrap().props[pai.to_string()], json!([cod(frente)]), "nasce ligado, valor = lista de códigos");

        ligar(&c, b, bloq, a, false, "Claude").unwrap();
        ligar(&c, b, bloq, a, false, "Claude").unwrap(); // repetida: nada novo
        assert!(ligar(&c, a, bloq, a, false, "Paulo").is_err(), "não aponta para si");
        assert!(ligar(&c, a, 2, b, false, "Paulo").is_err(), "Prioridade não é relação");

        // do lado de quem é apontado, lê pelo rótulo inverso
        let refs = ler_item(&c, frente).unwrap().referencias.unwrap();
        assert_eq!(refs[0]["rotulo"], "Filhos");
        assert_eq!(ler_item(&c, a).unwrap().referencias.unwrap()[0]["rotulo"], "Bloqueia");
        assert_eq!(ler_item(&c, b).unwrap().relacionados.unwrap()[0]["titulo"], "Task A");
        let notas_a: Vec<String> = ler_item(&c, a).unwrap().notas.unwrap().into_iter().map(|n| n.texto).collect();
        assert_eq!(notas_a.iter().filter(|n| n.starts_with("Ligado: Bloqueia")).count(), 1, "{notas_a:?}");

        // um só: ligar outro troca
        ligar(&c, a, pai, b, false, "Paulo").unwrap();
        assert_eq!(ler_item(&c, a).unwrap().props[pai.to_string()], json!([cod(b)]));
        assert!(ler_item(&c, frente).unwrap().referencias.unwrap().as_array().unwrap().is_empty());

        // a árvore: filhos de b ("apontado" em Pai) e quem bloqueia b ("aponta" em Bloqueado por)
        let titulos = |l: Vec<Item>| l.into_iter().map(|i| i.titulo).collect::<Vec<_>>();
        assert_eq!(titulos(ramo(&c, b, pai, "apontado").unwrap()), ["Task A"]);
        assert_eq!(titulos(ramo(&c, b, bloq, "aponta").unwrap()), ["Task A"]);
        assert!(ramo(&c, a, bloq, "aponta").unwrap().is_empty());

        // filtro: contém (valor) e preenchida/vazia
        let f = Filtro { props: vec![(bloq, vec![cod(a)])], ..Default::default() };
        assert_eq!(titulos(listar_itens(&c, &f).unwrap()), ["Task B"]);
        let preenchida = Filtro { datas: vec![(bloq, Some((None, None)))], ..Default::default() };
        assert_eq!(titulos(listar_itens(&c, &preenchida).unwrap()), ["Task B"]);
        ligar(&c, b, bloq, a, true, "Paulo").unwrap();
        assert!(listar_itens(&c, &preenchida).unwrap().is_empty(), "lista esvaziada conta como vazia");

        // menção #código no texto aparece como "mencionado em"; nota automática de mudança não conta
        atualizar_item(&c, frente, &json!({"corpo": format!("depende de #{}", cod(b))})).unwrap();
        let men = ler_item(&c, b).unwrap().mencionado_em.unwrap();
        assert_eq!(men.as_array().unwrap().len(), 1);
        assert_eq!(men[0]["titulo"], "Frente RM");
    }

    #[test]
    fn relacoes_antigas_viram_propriedades() {
        let c = Connection::open_in_memory().unwrap();
        for (i, sql) in MIGRACOES.iter().enumerate().take(9) {
            c.execute_batch(sql).unwrap();
            c.execute_batch(&format!("PRAGMA user_version = {}", i + 1)).unwrap();
        }
        c.execute_batch(
            "INSERT INTO propriedades (id, nome, especie, opcoes, criado_em) VALUES (9, 'Extra', 'marca', '[]', 'x');
             INSERT INTO itens (id, codigo, titulo, tipo_id, props, criado_em, atualizado_em) VALUES
               (1, 'aaaaaaa', 'Frente', NULL, '{}', 'x', 'x'),
               (2, 'bbbbbbb', 'Filha', 1, '{\"2\":\"Alta\",\"9\":true}', 'x', 'x'),
               (3, 'ccccccc', 'Outra', NULL, '{}', 'x', 'x');
             INSERT INTO relacoes (de_id, para_id, tipo, criado_em) VALUES (2, 1, 'pai', 'x'), (2, 3, 'bloqueia', 'x'), (3, 1, 'bloqueia', 'x');",
        )
        .unwrap();
        migrar(&c).unwrap();
        let pai = prop_por_nome_ou_id(&c, &json!("Pai")).unwrap();
        let bloq = prop_por_nome_ou_id(&c, &json!("Bloqueia")).unwrap();
        assert!(prop_por_nome_ou_id(&c, &json!("Absorvido por")).is_err(), "só cria o que estava em uso");
        let filha = ler_item(&c, 2).unwrap();
        assert_eq!(filha.props[pai.to_string()], json!(["aaaaaaa"]));
        assert_eq!(filha.props[bloq.to_string()], json!(["ccccccc"]));
        assert_eq!(filha.props["2"], "Alta", "o resto das propriedades fica igual");
        assert_eq!(filha.props["9"], true);
        assert_eq!(ler_item(&c, 3).unwrap().props[bloq.to_string()], json!(["aaaaaaa"]));
        assert_eq!(ler_item(&c, 1).unwrap().referencias.unwrap().as_array().unwrap().len(), 2);
        let tipo1 = esquema(&c).unwrap()["tipos"][0]["propriedades"].as_array().unwrap().iter().any(|p| p["propriedade_id"] == pai);
        assert!(tipo1, "a propriedade entra no tipo de quem usava");
    }

    #[test]
    fn lixeira_e_versoes() {
        let c = banco();
        let id = criar_item(&c, &json!({"titulo": "x", "corpo": "v1", "modelo_id": null})).unwrap();
        atualizar_item(&c, id, &json!({"corpo": "v2", "autor": "Paulo"})).unwrap();
        atualizar_item(&c, id, &json!({"corpo": "v3", "autor": "Paulo"})).unwrap(); // mesma sessão: sem versão nova
        let vs = versoes(&c, "item", id).unwrap();
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0].conteudo, "v1");
        assert!(!vs[0].conflito);
        restaurar_versao(&c, vs[0].id, "Paulo").unwrap();
        assert_eq!(ler_item(&c, id).unwrap().corpo.unwrap(), "v1");
        assert!(versoes(&c, "item", id).unwrap().iter().any(|v| v.conteudo == "v3"), "o texto de antes da restauração não se perde");

        let nid = anotar(&c, id, "primeira", "Paulo").unwrap();
        editar_nota(&c, nid, "corrigida", "Paulo").unwrap();
        assert_eq!(versoes(&c, "nota", nid).unwrap()[0].conteudo, "primeira");
        apagar_nota(&c, nid).unwrap();
        assert!(!ler_item(&c, id).unwrap().notas.unwrap().iter().any(|n| n.id == nid));
        restaurar_nota(&c, nid).unwrap();
        assert!(ler_item(&c, id).unwrap().notas.unwrap().iter().any(|n| n.id == nid));

        apagar_item(&c, id, "Paulo").unwrap();
        assert!(listar_itens(&c, &Filtro::default()).unwrap().is_empty(), "documento na lixeira some das listas");
        assert!(ler_item(&c, id).unwrap().apagado_em.is_some());
        assert_eq!(lixeira(&c).unwrap()["itens"].as_array().unwrap().len(), 1);
        restaurar_item(&c, id, "Paulo").unwrap();
        assert_eq!(listar_itens(&c, &Filtro::default()).unwrap().len(), 1);
        assert!(apagar_de_vez(&c, id).is_err(), "só apaga de vez o que está na lixeira");
        apagar_item(&c, id, "Paulo").unwrap();
        assert_eq!(esvaziar_lixeira(&c).unwrap().0, 1);
        assert!(ler_item(&c, id).is_err());
    }

    #[test]
    fn tipos_de_propriedade() {
        let c = banco();
        let prop = |nome: &str, especie: &str, config: Value| criar_propriedade(&c, &json!({"nome": nome, "especie": especie, "config": config})).unwrap().to_string();
        let inteiro = prop("Pontos", "numero", json!({"inteiro": true}));
        let preco = prop("Preço", "numero", json!({"casas": 2}));
        let notas = prop("Notas", "numero", json!({"lista": true}));
        let reuniao = prop("Reunião", "data", json!({"hora": true}));
        let datas = prop("Entregas", "data", json!({"lista": true}));
        let email = prop("Contato", "email", json!({}));
        let criado = prop("Criado", "criado_em", json!({}));
        let id = criar_item(&c, &json!({"titulo": "x", "modelo_id": null})).unwrap();
        atualizar_item(&c, id, &json!({"props": {
            &inteiro: "3", &preco: "10,456", &notas: [7, "8,5", ""], &reuniao: "2026-11-03 14:30", &datas: ["2026-11-01", "2026-12-01"], &email: "a@b.com"
        }})).unwrap();
        let p = ler_item(&c, id).unwrap().props;
        assert_eq!(p[&inteiro], json!(3));
        assert_eq!(p[&preco], json!(10.46));
        assert_eq!(p[&notas], json!([7.0, 8.5]));
        assert_eq!(p[&reuniao], json!("2026-11-03T14:30"));
        assert_eq!(p[&datas], json!(["2026-11-01", "2026-12-01"]));
        assert!(atualizar_item(&c, id, &json!({"props": {&inteiro: 2.5}})).is_err(), "inteiro não aceita fração");
        assert!(atualizar_item(&c, id, &json!({"props": {&reuniao: "amanhã"}})).is_err());
        assert!(atualizar_item(&c, id, &json!({"props": {&email: "sem arroba"}})).is_err());
        assert!(atualizar_item(&c, id, &json!({"props": {&criado: "2020-01-01"}})).is_err(), "automática não se escreve");
    }

    #[test]
    fn links_por_ferramenta() {
        let c = banco();
        let p = criar_propriedade(&c, &json!({"nome": "Links", "especie": "links"})).unwrap();
        let id = criar_item(&c, &json!({"titulo": "x", "modelo_id": null})).unwrap();
        atualizar_item(&c, id, &json!({"props": {p.to_string(): ["https://dev.azure.com/empresa/_workitems/1", {"url": " https://github.com/x ", "rotulo": "PR"}, {"url": ""}]}})).unwrap();
        let it = ler_item(&c, id).unwrap();
        assert_eq!(it.props[p.to_string()], json!([{"url": "https://dev.azure.com/empresa/_workitems/1"}, {"url": "https://github.com/x", "rotulo": "PR"}]));
        let notas: Vec<String> = it.notas.unwrap().into_iter().map(|n| n.texto).collect();
        assert!(notas.iter().any(|n| n == "Links: — → https://dev.azure.com/empresa/_workitems/1, PR"), "{notas:?}");
        assert!(atualizar_item(&c, id, &json!({"props": {p.to_string(): [3]}})).is_err());
    }

    #[test]
    fn busca_acha_nas_notas_sem_acento() {
        let c = banco();
        let a = criar_item(&c, &json!({"titulo": "Revisar contrato", "modelo_id": null})).unwrap();
        criar_item(&c, &json!({"titulo": "Outra coisa", "corpo": "nada a ver", "modelo_id": null})).unwrap();
        let nid = anotar(&c, a, "Falei com a gerência sobre a pendência do NAT", "Paulo").unwrap();
        let achar = |q: &str| listar_itens(&c, &Filtro { texto: Some(q.into()), ..Default::default() }).unwrap().into_iter().map(|i| i.titulo).collect::<Vec<_>>();
        assert_eq!(achar("pendencia gerencia"), ["Revisar contrato"], "nota, sem acento, as duas palavras");
        assert_eq!(achar("pend"), ["Revisar contrato"], "prefixo");
        assert_eq!(achar("ontrat"), ["Revisar contrato"], "pedaço no meio do título ainda acha");
        assert_eq!(achar("pendencia contrato"), ["Revisar contrato"], "uma palavra na nota e outra no título");
        editar_nota(&c, nid, "Assunto encerrado", "Paulo").unwrap();
        assert!(achar("pendencia").is_empty(), "nota editada sai do índice");
        apagar_nota(&c, nid).unwrap();
        assert!(achar("encerrado").is_empty(), "nota na lixeira não conta");
        atualizar_item(&c, a, &json!({"corpo": "cláusula de reajuste"})).unwrap();
        assert_eq!(achar("clausula"), ["Revisar contrato"]);
    }

    #[test]
    fn busca_acha_pelo_valor_de_texto_das_propriedades() {
        let c = banco();
        let p_conta = criar_propriedade(&c, &json!({"nome": "Conta", "especie": "texto"})).unwrap();
        let p_amb = criar_propriedade(&c, &json!({"nome": "Ambiente", "especie": "multisselecao"})).unwrap();
        criar_item(&c, &json!({"titulo": "Conta da AWS", "props": {p_conta.to_string(): "ACC-998877", p_amb.to_string(): ["prod", "rede"]}, "modelo_id": null})).unwrap();
        criar_item(&c, &json!({"titulo": "Outra", "props": {p_conta.to_string(): "XYZ"}, "modelo_id": null})).unwrap();
        let achar = |q: &str| listar_itens(&c, &Filtro { texto: Some(q.into()), ..Default::default() }).unwrap().into_iter().map(|i| i.titulo).collect::<Vec<_>>();
        assert_eq!(achar("acc-9988"), ["Conta da AWS"], "pedaço do valor, sem diferenciar maiúscula");
        assert_eq!(achar("xyz"), ["Outra"]);
        assert_eq!(achar("rede"), ["Conta da AWS"], "um dos valores de uma lista");
    }

    #[test]
    fn multisselecao_filtra_por_um_dos_valores() {
        let c = banco();
        criar_item(&c, &json!({"titulo": "a", "props": {"5": ["aws", "eks"]}})).unwrap();
        criar_item(&c, &json!({"titulo": "b", "props": {"5": ["snowflake"]}})).unwrap();
        let r = listar_itens(&c, &Filtro { props: vec![(5, vec!["eks".into()])], ..Default::default() }).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].titulo, "a");
    }

    #[test]
    fn apagar_propriedade_limpa_os_itens() {
        let c = banco();
        let id = criar_item(&c, &json!({"titulo": "x", "props": {"6": "F1", "2": "Alta"}})).unwrap();
        apagar_propriedade(&c, 6).unwrap();
        let it = ler_item(&c, id).unwrap();
        assert!(it.props.get("6").is_none());
        assert_eq!(it.props["2"], "Alta");
    }

    /// Trocar um pedaço do texto: só onde o trecho é único (ou com `todas`), nada gravado se uma troca falha, e a
    /// linha do tempo diz o que mudou.
    #[test]
    fn editar_trecho_troca_so_o_pedaco() {
        let c = Connection::open_in_memory().unwrap();
        migrar(&c).unwrap();
        let id = criar_item(&c, &json!({"titulo": "Etapas", "corpo": "- ⬜ **3.7** aplicar
- ⬜ **3.8** conexão
- ⬜ fim"})).unwrap();
        let nota = editar_trecho(&c, id, &[("- ⬜ **3.8**".into(), "- ✅ **3.8**".into(), false)], "Claude").unwrap();
        assert_eq!(nota, "Texto: ⬜ → ✅");
        assert!(ler_item(&c, id).unwrap().corpo.unwrap_or_default().contains("- ✅ **3.8** conexão"));
        // repetido sem `todas`: recusa; e uma troca ruim no meio não grava a boa
        assert!(editar_trecho(&c, id, &[("- ⬜".into(), "x".into(), false)], "Claude").is_err());
        assert!(editar_trecho(&c, id, &[("**3.7**".into(), "**3.7b**".into(), false), ("não existe".into(), "y".into(), false)], "Claude").is_err());
        assert!(!ler_item(&c, id).unwrap().corpo.unwrap_or_default().contains("3.7b"));
        editar_trecho(&c, id, &[("- ⬜".into(), "- ✅".into(), true)], "Claude").unwrap();
        assert!(!ler_item(&c, id).unwrap().corpo.unwrap_or_default().contains('⬜'));
        let notas: Vec<String> = c.prepare("SELECT texto FROM notas WHERE item_id = ? ORDER BY id").unwrap()
            .query_map([id], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert!(notas.iter().any(|n| n == "Texto: ⬜ → ✅"));
        assert!(!notas.iter().any(|n| n == TEXTO_EDITADO));
        // palavra que entra vem com a vizinha, para dar para ler
        assert_eq!(diferenca_curta("Texto antes.", "Texto de antes."), "Texto → Texto de");
    }

    /// Lista dinâmica: só os tipos pedidos, ligados pela relação a este, na ordem numérica (1.5 antes de 10); não se
    /// escreve nela; e a relação diz se aparece do outro lado.
    #[test]
    fn lista_dinamica_filtra_e_ordena() {
        let c = banco();
        let passo = criar_tipo(&c, &json!({"nome": "Passo"})).unwrap();
        let pai = criar_propriedade(&c, &json!({"nome": "Pai", "especie": "relacao", "config": {"inverso": "Filhos", "um_so": true, "outro_lado": false}})).unwrap();
        let ordem = criar_propriedade(&c, &json!({"nome": "Ordem", "especie": "numero"})).unwrap();
        let passos = criar_propriedade(&c, &json!({"nome": "Passos", "especie": "lista", "config": {"tipos": [passo], "relacao": pai, "ordenar": ordem}})).unwrap();
        tipo_por_propriedade(&c, 1, passos, &json!({})).unwrap();
        let task = criar_item(&c, &json!({"titulo": "Task", "tipo_id": 1})).unwrap();
        let cod = ler_item(&c, task).unwrap().codigo;
        for (t, o) in [("dez", "10"), ("um e meio", "1.5"), ("um", "1")] {
            criar_item(&c, &json!({"titulo": t, "tipo_id": passo, "props": {pai.to_string(): [cod.clone()], ordem.to_string(): o}})).unwrap();
        }
        // de outro tipo, também filho: não entra
        criar_item(&c, &json!({"titulo": "nota solta", "tipo_id": 1, "props": {pai.to_string(): [cod.clone()]}})).unwrap();
        let it = ler_item(&c, task).unwrap();
        let lista = it.listas.unwrap()[passos.to_string()].as_array().unwrap().iter().map(|x| x["titulo"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(lista, ["um", "um e meio", "dez"]);
        // escrever na lista é recusado
        assert!(atualizar_item(&c, task, &json!({"props": {passos.to_string(): ["x"]}})).is_err());
        // o lado de lá diz que não aparece
        assert_eq!(it.referencias.unwrap().as_array().unwrap().iter().filter(|r| r["outro_lado"] == false).count(), 4);
    }

    #[test]
    fn conflitos_texto_db_e_convergencia() {
        use crate::sync::aplicador::{ResultadoAplicacao, aplicar_op_remota};
        use crate::sync::identidade::{DeviceLocal, agora_ms};
        use crate::sync::log::ler_ops_desde;

        let dev_a = DeviceLocal::para_teste("dev-db-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-db-b", "windows");
        let ca = abrir_em_memoria_com_device(&dev_a).unwrap();
        let cb = abrir_em_memoria_com_device(&dev_b).unwrap();

        let id_a = criar_item(&ca, &json!({ "titulo": "Plano", "corpo": "Base", "modelo_id": null })).unwrap();
        let nid_a = anotar(&ca, id_a, "Nota base", "Paulo").unwrap();

        let init = ler_ops_desde(&ca, 0, 100).unwrap();
        let seq_a0 = init.last().unwrap().seq;
        for op in &init {
            aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
        }
        let seq_b0 = ler_ops_desde(&cb, 0, 100).unwrap().last().map(|o| o.seq).unwrap_or(0);
        let id_b: i64 = cb.query_row("SELECT id FROM itens WHERE titulo = 'Plano'", [], |r| r.get(0)).unwrap();
        let nid_b: i64 = cb
            .query_row("SELECT id FROM notas WHERE item_id = ?1 AND texto = 'Nota base'", [id_b], |r| r.get(0))
            .unwrap();

        // Edições concorrentes em A e B
        atualizar_item(&ca, id_a, &json!({ "corpo": "Corpo A", "autor": "Paulo" })).unwrap();
        editar_nota(&ca, nid_a, "Nota A", "Paulo").unwrap();
        atualizar_item(&cb, id_b, &json!({ "corpo": "Corpo B", "autor": "Paulo" })).unwrap();
        editar_nota(&cb, nid_b, "Nota B", "Paulo").unwrap();

        let ops_a = ler_ops_desde(&ca, seq_a0, 100).unwrap();
        let ops_b = ler_ops_desde(&cb, seq_b0, 100).unwrap();
        let mut seq_a = ops_a.last().unwrap().seq;
        for op in &ops_a {
            aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
        }
        for op in &ops_b {
            aplicar_op_remota(&ca, op, &dev_a, agora_ms(), None).unwrap();
        }
        seq_a = ler_ops_desde(&ca, seq_a, 100).unwrap().last().map(|o| o.seq).unwrap_or(seq_a);

        // Insere um registro órfão (alvo apagado) em A: deve ser ignorado por listar_conflitos_texto
        ca.execute(
            "INSERT INTO versoes (uuid, alvo, alvo_id, conteudo, autor, conflito, conflito_origem, criado_em, hlc) \
             VALUES ('orfao-1', 'nota', 99999, 'orfao', 'Paulo', 1, 'dev-db-b', '2026-01-01', '0001-0001-dev-db-b')",
            [],
        )
        .unwrap();

        let conflitos_a = listar_conflitos_texto(&ca).unwrap();
        assert_eq!(conflitos_a.len(), 2);
        let conf_item = conflitos_a.iter().find(|x| x.alvo == "item").unwrap();
        let conf_nota = conflitos_a.iter().find(|x| x.alvo == "nota").unwrap();
        assert_eq!(conf_item.item_id, id_a);
        assert_eq!(conf_nota.item_id, id_a);
        assert_eq!(ler_item(&ca, id_a).unwrap().conflitos_count, 2);
        assert_eq!(ler_item(&ca, id_a).unwrap().conflitos_corpo, 1);
        assert!(ler_item(&ca, id_a).unwrap().notas.unwrap().iter().any(|n| n.id == nid_a && n.tem_conflito));

        // Menor #4: conflito em nota apagada NÃO conta em `conflitos_count` nem em `listar_conflitos_texto`
        let nid_apagada = anotar(&ca, id_a, "Nota para apagar", "Paulo").unwrap();
        ca.execute(
            "INSERT INTO versoes (uuid, alvo, alvo_id, conteudo, autor, conflito, conflito_origem, criado_em, hlc) \
             VALUES ('conf-nota-apagada', 'nota', ?1, 'conflito nota apagada', 'Paulo', 1, 'dev-db-b', '2026-01-01', '0001-0002-dev-db-b')",
            [nid_apagada],
        )
        .unwrap();
        assert_eq!(ler_item(&ca, id_a).unwrap().conflitos_count, 3);
        assert_eq!(ler_item(&ca, id_a).unwrap().conflitos_corpo, 1);
        ca.execute(
            "UPDATE notas SET apagado_em = '2026-12-18T12:00:00Z' WHERE id = ?1",
            [nid_apagada],
        )
        .unwrap();
        assert_eq!(ler_item(&ca, id_a).unwrap().conflitos_count, 2);
        assert_eq!(ler_item(&ca, id_a).unwrap().conflitos_corpo, 1);
        assert_eq!(listar_itens(&ca, &Filtro::default()).unwrap()[0].conflitos_count, 2);
        assert_eq!(listar_itens(&ca, &Filtro::default()).unwrap()[0].conflitos_corpo, 1);
        assert_eq!(listar_conflitos_texto(&ca).unwrap().len(), 2);

        // Dispensa conflito do item em A e propaga para B
        dispensar_conflito_versao(&ca, conf_item.id).unwrap();
        assert!(versoes(&ca, "item", id_a).unwrap().iter().any(|v| v.id == conf_item.id && !v.conflito));
        let ops_disp = ler_ops_desde(&ca, seq_a, 100).unwrap();
        assert!(ops_disp.iter().any(|o| o.tabela == "versoes" && o.payload["conflito"] == false));
        seq_a = ops_disp.last().unwrap().seq;
        for op in &ops_disp {
            let r = aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
            assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }));
        }
        assert_eq!(listar_conflitos_texto(&cb).unwrap().len(), 1);
        assert_eq!(listar_conflitos_texto(&cb).unwrap()[0].alvo, "nota");

        // Restaura conflito da nota em A e propaga para B
        let texto_esperado_nota = conf_nota.conteudo.clone();
        restaurar_versao(&ca, conf_nota.id, "Paulo").unwrap();
        assert!(listar_conflitos_texto(&ca).unwrap().is_empty());
        assert_eq!(ler_item(&ca, id_a).unwrap().conflitos_count, 0);
        let ops_rest = ler_ops_desde(&ca, seq_a, 100).unwrap();
        assert!(ops_rest.iter().any(|o| o.tabela == "versoes" && o.payload["conflito"] == false));
        for op in &ops_rest {
            let r = aplicar_op_remota(&cb, op, &dev_b, agora_ms(), None).unwrap();
            assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }));
        }
        assert!(listar_conflitos_texto(&cb).unwrap().is_empty());
        let lido_b = ler_item(&cb, id_b).unwrap();
        assert_eq!(lido_b.conflitos_count, 0);
        assert_eq!(
            lido_b.notas.unwrap().into_iter().find(|n| n.id == nid_b).unwrap().texto,
            texto_esperado_nota
        );
    }

    #[test]
    fn abrir_conexao_sync_leve_configura_ctx() {
        let dir = std::env::temp_dir().join(format!("atelier-db-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let arq = dir.join("atelier.db");
        let dev = crate::sync::identidade::DeviceLocal::para_teste("dev-sync-leve", "linux");

        // 1ª abertura inicializa e migra
        let c1 = abrir_com_device(&arq, &dev).unwrap();
        let id1 = criar_item(&c1, &json!({ "titulo": "Antes leve" })).unwrap();
        assert!(id1 > 0);
        drop(c1);

        // 2ª abertura usa caminho leve (user_version >= VERSAO_ATUAL e bancada_id presente)
        let c2 = abrir_conexao_sync(&arq, &dev).unwrap();
        let (dev_ctx, _): (String, i64) = c2
            .query_row("SELECT device_id, suprimir FROM temp._sync_ctx WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(dev_ctx, "dev-sync-leve");
        let id2 = criar_item(&c2, &json!({ "titulo": "Depois leve" })).unwrap();
        assert!(id2 > id1);
        drop(c2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migracao_v24_para_v25_cria_workspaces_e_uuid_deterministico() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrar_ate_versao_para_teste(&c, 24).unwrap();
        let v24: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v24, 24);
        let existe_antes: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'workspaces')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!existe_antes);

        migrar(&c).unwrap();
        let atual: usize = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(atual, VERSAO_ATUAL);
        let existe_depois: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'workspaces')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(existe_depois);

        // Dois bancos distintos com o mesmo bancada_id derivam o mesmo UUID determinístico
        let dev1 = crate::sync::identidade::DeviceLocal::para_teste("dev-ws-1", "linux");
        let dev2 = crate::sync::identidade::DeviceLocal::para_teste("dev-ws-2", "windows");
        let c1 = abrir_em_memoria_com_device(&dev1).unwrap();
        let c2 = abrir_em_memoria_com_device(&dev2).unwrap();
        let bid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        for conn in [&c1, &c2] {
            conn.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [bid],
            )
            .unwrap();
        }
        assert_eq!(
            uuid_bancada(&c1, "geral").unwrap(),
            uuid_bancada(&c2, "geral").unwrap()
        );
        let item_uuid = "11111111-2222-4333-8444-555555555555";
        assert_eq!(
            uuid_bancada(&c1, item_uuid).unwrap(),
            uuid_bancada(&c2, item_uuid).unwrap()
        );
        assert_ne!(
            uuid_bancada(&c1, "geral").unwrap(),
            uuid_bancada(&c1, item_uuid).unwrap()
        );
    }

    #[test]
    fn bancadas_backfill_nao_destrutivo_e_anti_ressurreicao() {
        let dev = crate::sync::identidade::DeviceLocal::para_teste("dev-ws-bf", "linux");
        let c = abrir_em_memoria_com_device(&dev).unwrap();

        let id1 = criar_item(&c, &json!({ "titulo": "Doc Alpha", "tipo_id": 1, "modelo_id": null })).unwrap();
        let id2 = criar_item(&c, &json!({ "titulo": "Doc Beta", "tipo_id": 1, "modelo_id": null })).unwrap();
        let id3 = criar_item(&c, &json!({ "titulo": "Doc Esquecido", "tipo_id": 1, "modelo_id": null })).unwrap();

        // Upsert normaliza "Bancada" -> None e ignora arquivado_em em "geral"
        let e_geral = EntradaBancadaLocal {
            chave: "geral".into(),
            nome: Some("Bancada".into()),
            usado_em: 1000,
            arquivado_em: Some(999),
        };
        assert!(upsert_bancada(&c, &e_geral).unwrap());
        // No-op não emite sync_op duplicada
        let ops_antes: i64 = c
            .query_row("SELECT COUNT(*) FROM sync_ops WHERE tabela = 'workspaces'", [], |r| r.get(0))
            .unwrap();
        assert!(!upsert_bancada(&c, &e_geral).unwrap());
        let ops_depois: i64 = c
            .query_row("SELECT COUNT(*) FROM sync_ops WHERE tabela = 'workspaces'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ops_antes, ops_depois);

        // Cria workspaces para id1 (renomeado), id2 (remoto) e id3 (será esquecido)
        assert!(upsert_bancada(
            &c,
            &EntradaBancadaLocal {
                chave: format!("item:{id1}"),
                nome: Some("Frente A".into()),
                usado_em: 2000,
                arquivado_em: None,
            }
        )
        .unwrap());
        assert!(upsert_bancada(
            &c,
            &EntradaBancadaLocal {
                chave: format!("item:{id2}"),
                nome: Some("Remoto B".into()),
                usado_em: 3000,
                arquivado_em: Some(2500),
            }
        )
        .unwrap());
        assert!(upsert_bancada(
            &c,
            &EntradaBancadaLocal {
                chave: format!("item:{id3}"),
                nome: Some("Para esquecer".into()),
                usado_em: 1500,
                arquivado_em: None,
            }
        )
        .unwrap());

        // Esquecer "geral" é recusado; esquecer inexistente retorna false sem erro
        assert!(esquecer_bancada(&c, "geral").is_err());
        assert!(!esquecer_bancada(&c, "item:999999").unwrap());
        assert!(esquecer_bancada(&c, &format!("item:{id3}")).unwrap());
        assert!(!esquecer_bancada(&c, &format!("item:{id3}")).unwrap());

        // Backfill local: não tem id2 (deve ser preservado), tenta ressuscitar id3 (tombstone bloqueia),
        // manda "geral" com usado_em menor (não emite op), manda id1 sem nome com usado_em maior (preserva nome "Frente A")
        let (lista, ops_emitidas) = sincronizar_bancadas_lote(
            &c,
            &[
                EntradaBancadaLocal {
                    chave: "geral".into(),
                    nome: None,
                    usado_em: 500,
                    arquivado_em: None,
                },
                EntradaBancadaLocal {
                    chave: format!("item:{id1}"),
                    nome: None,
                    usado_em: 4000,
                    arquivado_em: None,
                },
                EntradaBancadaLocal {
                    chave: format!("item:{id3}"),
                    nome: Some("Tentativa zumbi".into()),
                    usado_em: 9999,
                    arquivado_em: None,
                },
            ],
        )
        .unwrap();

        assert_eq!(ops_emitidas, 1, "apenas id1 teve usado_em maior");
        assert_eq!(lista.len(), 3, "geral + id1 + id2 preservado; id3 não ressuscitou");
        assert_eq!(lista[0].chave, "geral");
        assert!(lista[0].nome.is_none());
        assert!(lista[0].arquivado_em.is_none());
        let w1 = lista.iter().find(|w| w.item_id == Some(id1)).unwrap();
        assert_eq!(w1.nome.as_deref(), Some("Frente A"));
        assert_eq!(w1.usado_em, 4000);
        let w2 = lista.iter().find(|w| w.item_id == Some(id2)).unwrap();
        assert_eq!(w2.nome.as_deref(), Some("Remoto B"));
        assert_eq!(w2.arquivado_em, Some(2500));
        assert!(lista.iter().all(|w| w.item_id != Some(id3)));
    }

    #[test]
    fn migracao_v26_para_v27_cria_timers_e_aposentadoria_sem_alterar_dominio_versao() {
        // 1. Banco subindo do zero
        let zero = abrir_em_memoria();
        let ver_zero: usize = zero.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(ver_zero, VERSAO_ATUAL);
        let tabela_zero: bool = zero
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'conversa_timers')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tabela_zero, "conversa_timers deve existir em banco novo");
        let idx_zero: bool = zero
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_conversa_timers_ativos')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(idx_zero, "índice idx_conversa_timers_ativos deve existir em banco novo");

        // 2. Banco pré-existente na versão 26 (com backfill de fundação v22 já aplicado, como em produção)
        let dev = crate::sync::identidade::DeviceLocal::para_teste("dev-v27-teste", "linux");
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        migrar_ate_versao_para_teste(&c, 26).unwrap();
        crate::sync::migracao::backfill_fundacao(&c, None, &dev).unwrap();
        let v26: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v26, 26);

        c.execute(
            "INSERT INTO conversas (titulo, agente, criada_em, atualizada_em) VALUES ('Pre-v27', 'claude', '2026-12-25T10:00:00Z', '2026-12-25T10:00:00Z')",
            [],
        )
        .unwrap();
        let conv_id = c.last_insert_rowid();
        let dom_antes = dominio_versao(&c);
        assert!(dom_antes >= 1);

        // Sobe para v27 e confere idempotência ao chamar novamente
        migrar(&c).unwrap();
        migrar(&c).unwrap();
        let atual: usize = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(atual, VERSAO_ATUAL);
        assert_eq!(dominio_versao(&c), dom_antes, "migração v27 não pode alterar dominio_versao");

        // Colunas de aposentadoria em conversas nascem NULL
        let (ap_em, ap_zip): (Option<String>, Option<String>) = c
            .query_row(
                "SELECT aposentada_em, aposentada_zip FROM conversas WHERE id = ?1",
                [conv_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(ap_em.is_none());
        assert!(ap_zip.is_none());

        // Atualizar aposentadoria e manipular conversa_timers NÃO pode alterar dominio_versao nem gerar sync_ops
        c.execute(
            "UPDATE conversas SET aposentada_em = '2026-12-25T12:00:00Z', aposentada_zip = 'conv.zip' WHERE id = ?1",
            [conv_id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO conversa_timers (conversa_id, espera_id, motivo, mensagem, disparar_em, repetir_cada_seg, vez_atual, max_vezes, estado, criado_em) \
             VALUES (?1, 1, 'Checar deploy', 'Verificar pods', 1798200000000, 60, 1, 3, 'ativo', '2026-12-25T12:00:00Z')",
            [conv_id],
        )
        .unwrap();
        // UNIQUE(conversa_id, espera_id) deve rejeitar duplicata
        let dup = c.execute(
            "INSERT INTO conversa_timers (conversa_id, espera_id, motivo, mensagem, disparar_em, criado_em) \
             VALUES (?1, 1, 'Duplicado', 'Msg', 1798200001000, '2026-12-25T12:00:01Z')",
            [conv_id],
        );
        assert!(dup.is_err(), "UNIQUE(conversa_id, espera_id) deve impedir duplicata");

        assert_eq!(dominio_versao(&c), dom_antes, "operações em timers e aposentadoria não alteram dominio_versao");
    }

    /// Mede (não roda no CI): 20 mil documentos, cada um filho de um de 200 pais; quanto custa ler um pai (lado de lá
    /// da relação + lista dinâmica). `cargo test --lib volume -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn volume_relacoes() {
        let c = banco();
        let pai = criar_propriedade(&c, &json!({"nome": "Pai", "especie": "relacao", "config": {"um_so": true}})).unwrap();
        let filhos = criar_propriedade(&c, &json!({"nome": "Filhos", "especie": "lista", "config": {"relacao": pai}})).unwrap();
        tipo_por_propriedade(&c, 1, filhos, &json!({})).unwrap();
        let mut pais = vec![];
        for i in 0..200 {
            let id = criar_item(&c, &json!({"titulo": format!("pai {i}"), "tipo_id": 1})).unwrap();
            pais.push((id, ler_item(&c, id).unwrap().codigo));
        }
        for i in 0..20_000 {
            let cod = &pais[i % 200].1;
            criar_item(&c, &json!({"titulo": format!("filho {i}"), "tipo_id": 1, "props": {pai.to_string(): [cod]}})).unwrap();
        }
        let t = std::time::Instant::now();
        for (id, _) in pais.iter().take(20) {
            let it = ler_item(&c, *id).unwrap();
            assert_eq!(it.listas.unwrap()[filhos.to_string()].as_array().unwrap().len(), 100);
        }
        println!("ler um pai com 100 filhos, em 20 200 documentos: {:?} por leitura", t.elapsed() / 20);
        let (id, cod) = &pais[0];
        let t = std::time::Instant::now();
        for _ in 0..20 { referencias_do_item(&c, *id).unwrap(); }
        println!("  referencias_do_item: {:?}", t.elapsed() / 20);
        let t = std::time::Instant::now();
        for _ in 0..20 { lista_dinamica(&c, cod, &json!({"relacao": pai})).unwrap(); }
        println!("  lista_dinamica: {:?}", t.elapsed() / 20);
    }
}
