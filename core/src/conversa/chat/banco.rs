//! O banco do chat: um só para todas as bancadas (`~/atelier/chat.db`), porque um canal pode atravessar bancadas.

use super::super::banco::Linha;
use super::sync::{self, CitacaoResolvida, ResolucaoEndereco};
use crate::sync::DeviceLocal;
use crate::db::{self, Erro, Res};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Cada posição é uma versão. Nunca editar uma que já rodou: acrescentar outra.
const MIGRACOES: &[&str] = &[
    // 1 — canais, quem participa, o que foi dito e quem foi chamado. Autor NULL é o Paulo.
    r#"
    CREATE TABLE bancadas (                                   -- o nome da bancada nos endereços: o que ela tinha na primeira vez
      caminho TEXT PRIMARY KEY, curto TEXT NOT NULL UNIQUE
    );
    CREATE TABLE agentes (                                    -- toda conversa que já apareceu no chat; nenhuma linha é apagada
      id INTEGER PRIMARY KEY,
      endereco TEXT NOT NULL UNIQUE,                          -- nunca muda e nunca passa a outra conversa
      bancada TEXT NOT NULL, conversa INTEGER,                -- o caminho da bancada e o número da conversa; NULL: foi apagada
      nascida TEXT NOT NULL,                                  -- quando a conversa foi criada: o número pode voltar em outra
      passou INTEGER NOT NULL DEFAULT 0,                      -- tem papel, já esteve num canal ou já foi citada
      papel TEXT NOT NULL DEFAULT '' COLLATE NOCASE,
      nome TEXT NOT NULL DEFAULT '', agente TEXT NOT NULL DEFAULT '', -- como era da última vez: legível mesmo se for apagada
      UNIQUE (bancada, conversa)
    );
    CREATE UNIQUE INDEX agentes_papel ON agentes (bancada, papel) WHERE papel <> '';
    CREATE TABLE canais (
      id INTEGER PRIMARY KEY,
      especie TEXT NOT NULL CHECK (especie IN ('geral', 'canal', 'direta')),
      nome TEXT NOT NULL DEFAULT '', assunto TEXT NOT NULL DEFAULT '',
      criado_por INTEGER REFERENCES agentes (id), criado_em TEXT NOT NULL,
      encerrado_por INTEGER REFERENCES agentes (id), encerrado_em TEXT, conclusao TEXT,
      vezes INTEGER NOT NULL DEFAULT 0,                       -- falas de agentes desde a última do Paulo
      vezes_vistas INTEGER NOT NULL DEFAULT 0,                -- quantas eram quando ele abriu o canal por último
      vezes_lembradas INTEGER NOT NULL DEFAULT 0,             -- quantas eram no último lembrete aos agentes
      parado INTEGER NOT NULL DEFAULT 0,                      -- o Paulo parou a troca
      visto INTEGER NOT NULL DEFAULT 0                        -- a última mensagem que o Paulo viu
    );
    CREATE TABLE membros (                                    -- no geral, a linha nasce no primeiro chamado: todos estão nele
      canal INTEGER NOT NULL REFERENCES canais (id) ON DELETE CASCADE,
      agente INTEGER NOT NULL REFERENCES agentes (id),
      saiu_em TEXT, visto INTEGER NOT NULL DEFAULT 0,         -- a última mensagem que entrou num turno dele
      orientado TEXT,                                         -- a sessão do agente em que ele já leu quando pedir ajuda
      PRIMARY KEY (canal, agente)
    );
    CREATE TABLE mensagens (
      id INTEGER PRIMARY KEY,
      canal INTEGER NOT NULL REFERENCES canais (id) ON DELETE CASCADE,
      especie TEXT NOT NULL DEFAULT 'fala',                   -- fala, aviso ("convidou o Revisor") ou ajuda
      autor INTEGER REFERENCES agentes (id),
      texto TEXT NOT NULL, criada_em TEXT NOT NULL,
      opcoes TEXT,                                            -- ajuda: as opções, em JSON
      resposta INTEGER REFERENCES mensagens (id)              -- ajuda: a fala do Paulo; NULL em canal aberto = esperando por ele
    );
    CREATE INDEX mensagens_canal ON mensagens (canal, id);
    CREATE TABLE chamados (
      id INTEGER PRIMARY KEY,
      mensagem INTEGER NOT NULL REFERENCES mensagens (id) ON DELETE CASCADE,
      agente INTEGER NOT NULL REFERENCES agentes (id),
      estado TEXT NOT NULL DEFAULT 'fila',                    -- fila, lendo, esperando (o Paulo, ou quem ele chamou), respondido, calado, falhou, parado, interrompido
      devolve INTEGER REFERENCES canais (id),                 -- o canal em que quem chamou conta o resultado; NULL: na conversa dele
      licenca TEXT,                                           -- o que quem chamou podia fazer: yolo, pede ou planeja; NULL: foi o Paulo
      resposta INTEGER REFERENCES mensagens (id),
      comecou_em TEXT, terminou_em TEXT, lida_em TEXT,        -- lida_em: a resposta entrou num turno de quem chamou
      UNIQUE (mensagem, agente)
    );
    CREATE INDEX chamados_agente ON chamados (agente, estado);
    INSERT INTO canais (especie, nome, assunto, criado_em) VALUES ('geral', 'geral', 'Avisos que servem para todos', datetime('now'));
    "#,
    // 2 — identidades, estado local e diário de operações do chat.
    r#"
    DROP INDEX IF EXISTS agentes_papel;
    ALTER TABLE bancadas ADD COLUMN bancada_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE bancadas ADD COLUMN curto_hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE bancadas ADD COLUMN curto_device_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN uuid TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN bancada_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN conversa_uuid TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN device_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN endereco_hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN papel_hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN papel_device_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN apagado_hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN autor_json TEXT NOT NULL DEFAULT '';
    ALTER TABLE agentes ADD COLUMN conflito_endereco INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE canais ADD COLUMN uuid TEXT NOT NULL DEFAULT '';
    ALTER TABLE canais ADD COLUMN criado_por_json TEXT NOT NULL DEFAULT '';
    ALTER TABLE canais ADD COLUMN encerrado_por_json TEXT NOT NULL DEFAULT '';
    ALTER TABLE canais ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE canais ADD COLUMN encerrado_hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE canais ADD COLUMN apagado_em TEXT;
    ALTER TABLE membros ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE membros ADD COLUMN visto_vetor_json TEXT NOT NULL DEFAULT '{}';
    ALTER TABLE mensagens ADD COLUMN uuid TEXT NOT NULL DEFAULT '';
    ALTER TABLE mensagens ADD COLUMN autor_json TEXT NOT NULL DEFAULT '';
    ALTER TABLE mensagens ADD COLUMN citacoes_json TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE mensagens ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE mensagens ADD COLUMN apagado_em TEXT;
    ALTER TABLE chamados ADD COLUMN uuid TEXT NOT NULL DEFAULT '';
    ALTER TABLE chamados ADD COLUMN executor_device_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE chamados ADD COLUMN executor_geracao INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE chamados ADD COLUMN tentativa INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE chamados ADD COLUMN licenca_teto TEXT NOT NULL DEFAULT '';
    ALTER TABLE chamados ADD COLUMN origem_remota INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE chamados ADD COLUMN autorizado_rpc INTEGER NOT NULL DEFAULT 0;    -- estritamente local: nunca vai no diário. Só o RPC `chat.chamar` liga num chamado de outro computador
    ALTER TABLE chamados ADD COLUMN lida_hlc TEXT NOT NULL DEFAULT '';
    ALTER TABLE chamados ADD COLUMN hlc TEXT NOT NULL DEFAULT '';
    CREATE UNIQUE INDEX agentes_uuid ON agentes(uuid) WHERE uuid <> '';
    CREATE UNIQUE INDEX canais_uuid ON canais(uuid) WHERE uuid <> '';
    CREATE UNIQUE INDEX mensagens_uuid ON mensagens(uuid) WHERE uuid <> '';
    CREATE UNIQUE INDEX chamados_uuid ON chamados(uuid) WHERE uuid <> '';
    CREATE INDEX chamados_executor ON chamados(executor_device_id, estado);
    CREATE INDEX bancadas_id ON bancadas(bancada_id) WHERE bancada_id <> '';
    CREATE INDEX agentes_papel_bancada ON agentes(bancada_id, papel) WHERE papel <> '';
    CREATE TABLE chat_meta (chave TEXT PRIMARY KEY, valor TEXT NOT NULL);
    CREATE TABLE chat_local (chave TEXT PRIMARY KEY, valor TEXT NOT NULL);
    CREATE TABLE chat_apelidos_locais (
      endereco TEXT PRIMARY KEY, agente_uuid TEXT NOT NULL, criado_em TEXT NOT NULL
    );
    CREATE TABLE chat_sync_ops (
      seq INTEGER PRIMARY KEY AUTOINCREMENT, op_id TEXT NOT NULL UNIQUE, canal_uuid TEXT NOT NULL,
      tabela TEXT NOT NULL, entidade_uuid TEXT NOT NULL, operacao TEXT NOT NULL DEFAULT 'upsert',
      payload_json TEXT NOT NULL, objeto_tag TEXT NOT NULL DEFAULT '', hlc TEXT NOT NULL,
      device_id TEXT NOT NULL, autor_json TEXT NOT NULL, causal_hlc TEXT, causal_device_id TEXT,
      chave_versao INTEGER NOT NULL DEFAULT 0, assinatura BLOB, criada_em TEXT NOT NULL
    );
    CREATE INDEX chat_ops_canal_seq ON chat_sync_ops(canal_uuid, seq);
    CREATE INDEX chat_ops_entidade ON chat_sync_ops(canal_uuid, tabela, entidade_uuid);
    CREATE TABLE chat_sync_inbox (
      op_id TEXT PRIMARY KEY, canal_uuid TEXT NOT NULL, peer_device_id TEXT NOT NULL,
      tabela TEXT NOT NULL, entidade_uuid TEXT NOT NULL, dependencia_uuid TEXT NOT NULL,
      op_json TEXT NOT NULL, recebida_em TEXT NOT NULL
    );
    CREATE INDEX chat_inbox_dependencia ON chat_sync_inbox(canal_uuid, dependencia_uuid);
    CREATE TABLE chat_sync_watermarks (
      peer_device_id TEXT NOT NULL, canal_uuid TEXT NOT NULL, ultimo_seq_enviado INTEGER NOT NULL DEFAULT 0,
      ultimo_seq_recebido INTEGER NOT NULL DEFAULT 0, encarnacao_remota TEXT NOT NULL DEFAULT '',
      atualizado_em TEXT NOT NULL, PRIMARY KEY(peer_device_id, canal_uuid)
    );
    CREATE TABLE chat_quarentena (
      uuid TEXT PRIMARY KEY, canal_uuid TEXT NOT NULL, mensagem_uuid TEXT, nome_arquivo TEXT NOT NULL,
      caminho_local TEXT NOT NULL DEFAULT '', tamanho_bytes INTEGER NOT NULL DEFAULT 0,
      sha256 TEXT NOT NULL DEFAULT '', extensao TEXT NOT NULL, origem_dono_id TEXT NOT NULL,
      origem_handle TEXT NOT NULL DEFAULT '', origem_tag TEXT NOT NULL DEFAULT '',
      estado TEXT NOT NULL DEFAULT 'quarentena' CHECK(estado IN ('quarentena','aprovado','rejeitado')),
      criado_em TEXT NOT NULL, decidido_em TEXT, decidido_por TEXT, hlc TEXT NOT NULL
    );
    CREATE INDEX chat_quarentena_canal_estado ON chat_quarentena(canal_uuid, estado);
    UPDATE chamados SET autorizado_rpc = 1 WHERE origem_remota = 0;               -- o que já havia nasceu aqui
    "#,
];

/// Migração 3 (em Rust, idempotente): garante `chamados.autorizado_rpc`.
///
/// Uma build intermediária gravou `user_version = 2` sem essa coluna (a 2 final a traz), e o
/// `ALTER` da 2 não roda de novo. Aqui a coluna só é criada se faltar (com o backfill do que já
/// havia nascido neste computador); onde ela já existe, é um no-op e só sobe o `user_version`.
/// Nunca editar as migrações 1 e 2.
const VERSAO_AUTORIZADO_RPC_IDEMPOTENTE: usize = 3;

fn colunas_de(c: &Connection, tabela: &str) -> Res<Vec<String>> {
    let mut stmt = c.prepare(&format!("PRAGMA table_info({tabela})"))?;
    let nomes = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<Vec<_>, _>>()?;
    Ok(nomes)
}

fn migracao_3_autorizado_rpc(c: &Connection) -> Res<()> {
    let colunas = colunas_de(c, "chamados")?;
    if colunas.iter().any(|n| n == "autorizado_rpc") {
        return Ok(());
    }
    c.execute_batch("ALTER TABLE chamados ADD COLUMN autorizado_rpc INTEGER NOT NULL DEFAULT 0")?;
    if colunas.iter().any(|n| n == "origem_remota") {
        c.execute_batch("UPDATE chamados SET autorizado_rpc = 1 WHERE origem_remota = 0")?;
    } else {
        // sem `origem_remota` nada veio de fora: tudo nasceu aqui
        c.execute_batch("UPDATE chamados SET autorizado_rpc = 1")?;
    }
    Ok(())
}

static CHAT: Mutex<Option<Connection>> = Mutex::new(None);

type NotificadorSync = Arc<dyn Fn(Vec<String>) + Send + Sync>;
static NOTIFICADOR_SYNC: Mutex<Option<NotificadorSync>> = Mutex::new(None);

pub fn registrar_notificador_sync(notificador: impl Fn(Vec<String>) + Send + Sync + 'static) {
    *NOTIFICADOR_SYNC.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(notificador));
}

/// Usa a conexão do chat numa transação e publica os escopos alterados após liberar o banco.
pub fn com<T>(f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
    com_modo(true, f)
}

pub fn com_sem_sync<T>(f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
    com_modo(false, f)
}

fn com_modo<T>(emitir: bool, f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
    let mut g = CHAT.lock().unwrap_or_else(|e| e.into_inner());
    let mut sujos = Vec::new();
    if g.is_none() {
        let (c, iniciais) = abrir_banco(
            &crate::workspace::pasta_atelier().join("chat.db"),
            &DeviceLocal::carregar_ou_criar()?,
        )?;
        *g = Some(c);
        sujos = iniciais;
    }
    let c = g.as_mut().expect("acabou de abrir");
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let r = if emitir { f(&tx)? } else { sync::sem_captura(&tx, f)? };
    if emitir {
        sujos.extend(sync::emitir_pendentes(&tx)?);
    }
    tx.commit()?;
    drop(g);
    if emitir && !sujos.is_empty() {
        sujos.sort();
        sujos.dedup();
        let notificador = NOTIFICADOR_SYNC.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(notificar) = notificador {
            notificar(sujos);
        }
    }
    Ok(r)
}

pub fn abrir(caminho: &Path) -> Res<Connection> {
    let device = if caminho == Path::new(":memory:") {
        DeviceLocal::para_teste("chat-em-memoria", crate::sync::identidade::os_normalizado())
    } else {
        DeviceLocal::carregar_ou_criar_em(caminho.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")))?
    };
    abrir_com_device(caminho, &device)
}

pub fn abrir_com_device(caminho: &Path, device: &DeviceLocal) -> Res<Connection> {
    Ok(abrir_banco(caminho, device)?.0)
}

fn abrir_banco(caminho: &Path, device: &DeviceLocal) -> Res<(Connection, Vec<String>)> {
    let mut c = Connection::open(caminho)?;
    c.execute_batch("PRAGMA busy_timeout=10000; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")?;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let versao: usize = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
    for (i, sql) in MIGRACOES.iter().enumerate().skip(versao) {
        tx.execute_batch(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
    }
    if versao < VERSAO_AUTORIZADO_RPC_IDEMPOTENTE {
        migracao_3_autorizado_rpc(&tx)?;
        tx.execute_batch(&format!("PRAGMA user_version = {VERSAO_AUTORIZADO_RPC_IDEMPOTENTE}"))?;
    }
    sync::configurar(&tx, device)?;
    sync::preencher_identidades(&tx)?;
    sync::registrar_legado(&tx)?;
    recomecar(&tx)?;
    let sujos = sync::emitir_pendentes(&tx)?;
    tx.commit()?;
    Ok((c, sujos))
}

/// Transação local em uma conexão aberta explicitamente, sem o notificador global.
pub fn transacao_local<T>(c: &Connection, f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
    let tx = rusqlite::Transaction::new_unchecked(c, TransactionBehavior::Immediate)?;
    let r = f(&tx)?;
    sync::emitir_pendentes(&tx)?;
    tx.commit()?;
    Ok(r)
}

/// Ninguém acorda sozinho ao abrir o app: o que ficou no meio fica dito no canal. Num canal que espera o Paulo, a fila e
/// quem pediu ajuda continuam como estavam: andam quando ele responder.
/// O aviso de quem não respondeu porque o app fechou; `chamar_de_novo` o reconhece por este começo.
const FECHOU: &str = "O app fechou antes da resposta de";

fn recomecar(c: &Connection) -> Res<()> {
    recomecar_para_device(c, &sync::device_local(c)?.device_id)
}

pub fn recomecar_para_device(c: &Connection, local_device_id: &str) -> Res<()> {
    let espera = format!("m.canal IN (SELECT m.canal FROM mensagens m WHERE {AJUDA_ABERTA})");
    fechar_filtrado(c, &format!("(h.executor_device_id = ?1 OR h.executor_device_id = '') AND NOT (h.estado = 'fila' AND {espera})"),
        "interrompido", FECHOU, [local_device_id])?;
    c.execute(&format!(
        "UPDATE chamados SET estado = IIF(resposta IS NULL, 'interrompido', 'respondido')
         WHERE estado = 'esperando' AND (executor_device_id = ?1 OR executor_device_id = '')
         AND mensagem IN (SELECT m.id FROM mensagens m WHERE NOT {espera})"
    ), [local_device_id])?;
    // Quem chamou lê as respostas ao voltar. Uma fala humana remota também tem autor legado NULL. Quem tem a conversa aqui só
    // conta se o Bastão dela é daqui de fato: o `device_id` do agente vem do diário e pode já ser de antes de ele passar a outro.
    let longe = bastao_em_outro(c, local_device_id)?;
    c.execute(&format!(
        "UPDATE chamados AS alvo SET lida_em = ?2 WHERE lida_em IS NULL
         AND EXISTS (SELECT 1 FROM mensagens m LEFT JOIN agentes a ON a.id = m.autor
                     WHERE m.id = alvo.mensagem AND (
                        (m.autor IS NOT NULL AND m.autor NOT IN ({longe})
                            AND (a.device_id = ?1 OR a.device_id = '' AND alvo.executor_device_id IN (?1, '')))
                        OR (m.autor IS NULL AND alvo.executor_device_id IN (?1, '')
                            AND (m.autor_json = '' OR json_extract(m.autor_json, '$.id') = ?1))))
         AND mensagem NOT IN (
             SELECT h.mensagem FROM chamados h JOIN mensagens m ON m.id = h.mensagem
             WHERE h.estado IN ('fila', 'esperando') OR {espera})"
    ), params![local_device_id, db::agora()])?;
    Ok(())
}

/// Os agentes (ids, separados por vírgula; `-1` se não houver) cuja conversa está aqui mas cujo Bastão é de outro computador.
fn bastao_em_outro(c: &Connection, local: &str) -> Res<String> {
    let aqui: Vec<(i64, String, i64)> = c.prepare("SELECT id, bancada, conversa FROM agentes WHERE conversa IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let mut ids: Vec<String> = aqui.into_iter()
        .filter(|(_, workspace, conversa)| super::chamar::dono_do_bastao(workspace, *conversa).is_some_and(|(dono, _)| !super::chamar::bastao_e_daqui(&dono, local)))
        .map(|(id, ..)| id.to_string()).collect();
    ids.push("-1".into());
    Ok(ids.join(","))
}

// ---------- agentes ----------

#[derive(Clone, Debug, PartialEq)]
pub struct Agente {
    pub id: i64,
    /// Como os agentes se chamam: `casa/12`. Em colisões de sync, o canônico ganha sufixo e o endereço anterior pode virar apelido local.
    pub endereco: String,
    pub workspace: String,
    pub conversa: Option<i64>,
    pub nascida: String,
    pub passou: bool,
    pub papel: String,
    pub nome: String,
    pub agente: String,
}

impl Agente {
    /// O papel, ou o título da conversa.
    pub fn rotulo(&self) -> &str {
        if self.papel.is_empty() { &self.nome } else { &self.papel }
    }
}

/// O nome que a bancada tem agora. A que saiu da lista fica com o da pasta.
pub fn nome_do_workspace(caminho: &str) -> String {
    nome_em(&crate::workspace::carregar(), caminho)
}

pub fn nome_em(cfg: &crate::workspace::Config, caminho: &str) -> String {
    cfg.workspaces.iter().find(|b| crate::workspace::mesmo_caminho(&b.caminho, caminho)).map(|b| b.nome.clone())
        .unwrap_or_else(|| Path::new(caminho).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
}

/// O primeiro de `forma(1)`, `forma(2)`... que ninguém usou.
fn livre(c: &Connection, usado: &str, forma: impl Fn(usize) -> String) -> Res<String> {
    let mut st = c.prepare(usado)?;
    for n in 1.. {
        if !st.exists([forma(n)])? {
            return Ok(forma(n));
        }
    }
    unreachable!()
}

/// O nome da bancada nos endereços: o da primeira vez, e nunca o que outra pasta já usou.
fn curto(c: &Connection, workspace: &str) -> Res<String> {
    if let Some(s) = c.query_row("SELECT curto FROM bancadas WHERE caminho = ?", [workspace], |r| r.get(0)).optional()? {
        return Ok(s);
    }
    if let Some(s) = sync::vincular_workspace(c, workspace)? {
        return Ok(s);
    }
    let s = crate::pastas::slug(&nome_do_workspace(workspace));
    let s = livre(c, "SELECT 1 FROM bancadas WHERE curto = ?", |n| if n == 1 { s.clone() } else { format!("{s}-{n}") })?;
    c.execute("INSERT INTO bancadas (caminho, curto) VALUES (?, ?)", [workspace, &s])?;
    Ok(s)
}

/// O texto com os trechos de código em branco, do mesmo tamanho: o que está em código não chama ninguém.
pub fn sem_codigo(texto: &str) -> String {
    let mut s = String::with_capacity(texto.len());
    let mut resto = texto;
    while let Some(p) = resto.find('`') {
        s.push_str(&resto[..p]);
        resto = &resto[p..];
        let cerca = if resto.starts_with("```") { "```" } else { "`" };
        let fim = resto[cerca.len()..].find(cerca).map(|f| f + 2 * cerca.len());
        let tamanho = match fim {
            Some(f) if cerca.len() == 3 || !resto[..f].contains('\n') => f,
            // a cerca sem fim vai até o fim do texto; a crase solta é só uma crase
            _ if cerca.len() == 3 => resto.len(),
            _ => 1,
        };
        s.push_str(&"`".repeat(tamanho));
        resto = &resto[tamanho..];
    }
    s.push_str(resto);
    s
}

/// Os endereços citados com @ num texto, e onde cada um termina. Dentro de código não conta.
pub fn enderecos(texto: &str) -> Vec<(&str, usize)> {
    let limpo = sem_codigo(texto);
    limpo.match_indices('@').filter_map(|(i, _)| {
        let colado = limpo[..i].chars().next_back().is_some_and(|x| x.is_alphanumeric() || x == '_' || x == '.');
        let fim = i + 1 + tamanho_do_endereco(&limpo[i + 1..]);
        (!colado && fim > i + 1).then(|| (&texto[i + 1..fim], fim))
    }).collect()
}

pub fn e_endereco(s: &str) -> bool {
    !s.is_empty() && tamanho_do_endereco(s) == s.len()
}

/// `casa/12`, `casa/12-2` (a segunda conversa que teve aquele número), `casa/12-a1b2` (o sufixo canônico de uma colisão de sync)
/// ou `casa/12-2-a1b2` (as duas coisas), no começo de `s`.
fn tamanho_do_endereco(s: &str) -> usize {
    let enquanto = |s: &str, f: fn(char) -> bool| s.find(|x| !f(x)).unwrap_or(s.len());
    let digitos = |s: &str| enquanto(s, |x| x.is_ascii_digit());
    let hexa = |s: &str| enquanto(s, |x| x.is_ascii_digit() || ('a'..='f').contains(&x));
    let curto = enquanto(s, |x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '-');
    let Some(resto) = s[curto..].strip_prefix('/').filter(|_| curto > 0) else { return 0 };
    let n = digitos(resto);
    if n == 0 {
        return 0;
    }
    let base = curto + 1 + n;
    let Some(depois) = resto[n..].strip_prefix('-') else { return base };
    let (d, h) = (digitos(depois), hexa(depois));
    // quatro hexadecimais que não são só dígitos: o sufixo canônico, e acaba aí
    if h == 4 && d != h {
        return base + 1 + h;
    }
    if d == 0 {
        return base;
    }
    let base = base + 1 + d;
    // a vez e o sufixo canônico juntos: `-2-a1b2`, e o próximo caractere não pode continuar a palavra
    match depois[d..].strip_prefix('-') {
        Some(s) if hexa(s) == 4 && !s[4..].starts_with(|x: char| x.is_ascii_alphanumeric()) => base + 1 + 4,
        _ => base,
    }
}

pub(super) fn do_agente(r: &rusqlite::Row) -> rusqlite::Result<Agente> {
    Ok(Agente {
        id: r.get(0)?, endereco: r.get(1)?, workspace: r.get(2)?, conversa: r.get(3)?, nascida: r.get(4)?, passou: r.get(5)?,
        papel: r.get(6)?, nome: r.get(7)?, agente: r.get(8)?,
    })
}

/// Os agentes que o chat conhece. `onde` é um filtro sobre `a`.
const PAPEL_EFETIVO: &str = "CASE WHEN a.papel <> '' AND EXISTS (
    SELECT 1 FROM agentes p WHERE p.papel = a.papel
    AND (p.bancada_id = a.bancada_id AND a.bancada_id <> '' OR
         p.bancada_id = '' AND a.bancada_id = '' AND p.bancada = a.bancada)
    AND (p.papel_hlc, p.papel_device_id, p.uuid) > (a.papel_hlc, a.papel_device_id, a.uuid)
) THEN '' ELSE a.papel END";

pub fn papel_efetivo_do_agente(c: &Connection, agente_id: i64) -> Res<String> {
    Ok(agente(c, agente_id)?.papel)
}

pub fn agentes_com_papel_resolvido(c: &Connection) -> Res<Vec<Agente>> {
    agentes(c, "ORDER BY a.id", [])
}

pub fn agentes(c: &Connection, onde: &str, valores: impl rusqlite::Params) -> Res<Vec<Agente>> {
    let mut st = c.prepare(&format!("SELECT a.id, a.endereco, a.bancada, a.conversa, a.nascida, a.passou, ({PAPEL_EFETIVO}), a.nome, a.agente FROM agentes a {onde}"))?;
    Ok(st.query_map(valores, do_agente)?.collect::<Result<_, _>>()?)
}

pub fn agente(c: &Connection, id: i64) -> Res<Agente> {
    agentes(c, "WHERE a.id = ?", [id])?.pop().ok_or_else(|| Erro::NaoEncontrado(format!("agente {id}")))
}

pub fn da_conversa(c: &Connection, workspace: &str, conversa: i64) -> Res<Option<Agente>> {
    Ok(agentes(c, "WHERE a.bancada = ? AND a.conversa = ?", params![workspace, conversa])?.pop())
}

pub fn do_endereco(c: &Connection, endereco: &str) -> Res<Option<Agente>> {
    Ok(match resolver_endereco(c, endereco)? {
        ResolucaoEndereco::Unico(a) => Some(a),
        _ => None,
    })
}

pub fn resolver_endereco(c: &Connection, endereco: &str) -> Res<ResolucaoEndereco> {
    if let Some(a) = agentes(c, "WHERE a.endereco = ?", [endereco])?.pop() {
        return Ok(ResolucaoEndereco::Unico(a));
    }
    if let Some(a) = agentes(c, "JOIN chat_apelidos_locais l ON l.agente_uuid = a.uuid WHERE l.endereco = ?", [endereco])?.pop() {
        return Ok(ResolucaoEndereco::Unico(a));
    }
    let candidatos = agentes(c, "WHERE a.conflito_endereco = 1 ORDER BY a.endereco", [])?
        .into_iter().filter(|a| a.endereco.rsplit_once('-').is_some_and(|(base, _)| base == endereco))
        .collect::<Vec<_>>();
    Ok(if candidatos.len() > 1 { ResolucaoEndereco::Ambiguo(candidatos) } else { ResolucaoEndereco::NaoEncontrado })
}

pub fn titulo(l: &Linha) -> String {
    titulo_ou_numero(&l.titulo, l.id)
}

pub fn titulo_ou_numero(titulo: &str, conversa: i64) -> String {
    if titulo.is_empty() { format!("Conversa {conversa}") } else { titulo.into() }
}

/// O registro desta conversa. Na primeira vez ela ganha o endereço, que é dela para sempre: se o número for o de uma apagada, ou
/// se a pasta da bancada for outra com o mesmo caminho, é outra conversa (`nascida`) e ganha outro endereço.
pub fn conhecer(c: &Connection, workspace: &str, conversa: i64, nascida: &str, nome: &str, agente: &str) -> Res<Agente> {
    conhecer_com_uuid(c, workspace, conversa, nascida, nome, agente, "")
}

fn conhecer_com_uuid(c: &Connection, workspace: &str, conversa: i64, nascida: &str, nome: &str, agente: &str, conversa_uuid: &str) -> Res<Agente> {
    if let Some(a) = da_conversa(c, workspace, conversa)? {
        if a.nascida == nascida {
            if a.nome == nome && a.agente == agente {
                return Ok(a);
            }
            c.execute("UPDATE agentes SET nome = ?, agente = ? WHERE id = ?", params![nome, agente, a.id])?;
            return Ok(Agente { nome: nome.into(), agente: agente.into(), ..a });
        }
        soltar(c, &a)?;
    }
    let curto = curto(c, workspace)?;
    let (workspace_id, conversa_uuid) = sync::identidade_conversa(c, workspace, conversa, nascida, conversa_uuid)?;
    let uuid = if conversa_uuid.is_empty() { sync::uuid_novo() } else { sync::agente_uuid_deterministico(&conversa_uuid) };
    if let Some(a) = agentes(c, "WHERE a.uuid = ?", [&uuid])?.pop() {
        // apagada em outro computador (lápide): a conversa daqui não volta a ser a dele, e o apagado não ressuscita
        let apagado: bool = c.query_row("SELECT apagado_hlc <> '' FROM agentes WHERE id = ?", [a.id], |r| r.get(0))?;
        if apagado {
            c.execute("UPDATE agentes SET nome = ?, agente = ? WHERE id = ?", params![nome, agente, a.id])?;
        } else {
            c.execute("UPDATE agentes SET bancada = ?, conversa = ?, nascida = ?, nome = ?, agente = ? WHERE id = ?",
                params![workspace, conversa, nascida, nome, agente, a.id])?;
        }
        return self::agente(c, a.id);
    }
    let endereco = livre(c, "SELECT 1 FROM agentes WHERE endereco = ?1 UNION ALL SELECT 1 FROM chat_apelidos_locais WHERE endereco = ?1 UNION ALL SELECT 1 FROM agentes WHERE conflito_endereco = 1 AND substr(endereco, 1, length(endereco)-5) = ?1", |n| if n == 1 { format!("{curto}/{conversa}") } else { format!("{curto}/{conversa}-{n}") })?;
    let device = sync::device_local(c)?;
    let autor = sync::autor_agente(&uuid, &endereco);
    c.execute("INSERT INTO agentes (endereco, bancada, conversa, nascida, nome, agente, uuid, bancada_id, conversa_uuid, device_id, autor_json)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![endereco, workspace, conversa, nascida, nome, agente, uuid, workspace_id, conversa_uuid, device.device_id, sync::json(&autor)?])?;
    Ok(da_conversa(c, workspace, conversa)?.expect("acabou de entrar"))
}

/// A conversa entra de vez no chat: quem já passou por ele continua na lista, mesmo de outra bancada ou apagado.
pub fn registrar(c: &Connection, workspace: &str, l: &Linha) -> Res<Agente> {
    let a = conhecer_com_uuid(c, workspace, l.id, &l.criada_em, &titulo(l), &l.agente, &l.uuid)?;
    passou(c, a.id)?;
    Ok(Agente { passou: true, ..a })
}

fn passou(c: &Connection, agente: i64) -> Res<()> {
    c.execute("UPDATE agentes SET passou = 1 WHERE id = ?", [agente])?;
    Ok(())
}

/// A conversa deste registro não existe mais. Ele fica, com o endereço e o que foi dito, e não chama ninguém. Devolve os
/// canais em que isso aparece.
pub fn soltar(c: &Connection, a: &Agente) -> Res<Vec<i64>> {
    let mut canais = fechar(c, &format!("h.agente = {}", a.id), "parado", "Você apagou a conversa antes da resposta de")?;
    c.execute("UPDATE agentes SET conversa = NULL, papel = '' WHERE id = ?", [a.id])?;
    canais.extend(c.prepare("SELECT canal FROM membros WHERE agente = ? AND saiu_em IS NULL")?.query_map([a.id], |r| r.get::<_, i64>(0))?.collect::<Result<Vec<_>, _>>()?);
    c.execute("UPDATE membros SET saiu_em = ? WHERE agente = ? AND saiu_em IS NULL", params![db::agora(), a.id])?;
    canais.sort();
    canais.dedup();
    Ok(canais)
}

/// O papel não se repete na bancada. `fora`: a conversa já não está no chat, e o papel dela fica livre.
pub fn definir_papel(c: &Connection, a: &Agente, papel: &str, fora: impl Fn(i64) -> bool) -> Res<()> {
    let papel = &super::texto::uma_linha(papel);
    if papel.eq_ignore_ascii_case("todos") {
        return Err(Erro::Invalido("\"todos\" chama todo mundo no Swarm. Escolha outro nome.".into()));
    }
    if !papel.is_empty() {
        for outro in agentes(c, "WHERE a.papel = ? COLLATE NOCASE AND a.id <> ? AND
            (a.bancada = ? OR a.bancada_id <> '' AND a.bancada_id = (SELECT bancada_id FROM agentes WHERE id = ?2))",
            params![papel, a.id, a.workspace])? {
            let remoto_ativo = outro.workspace.starts_with("chat-remota:") && c.query_row(
                "SELECT apagado_hlc = '' FROM agentes WHERE id = ?", [outro.id], |r| r.get::<_, bool>(0),
            )?;
            if remoto_ativo || !outro.conversa.is_none_or(&fora) {
                return Err(Erro::Invalido(format!("Já existe {} neste workspace: a conversa \"{}\". Escolha outro nome.", outro.papel, outro.nome)));
            }
            if outro.conversa.is_some() {
                c.execute("UPDATE agentes SET papel = '' WHERE id = ?", [outro.id])?;
            }
        }
    }
    c.execute("UPDATE agentes SET papel = ? WHERE id = ?", params![papel, a.id])?;
    Ok(())
}

// ---------- canais ----------

pub struct Canal {
    pub id: i64,
    pub especie: String,
    pub nome: String,
    pub assunto: String,
    pub criado_por: Option<i64>,
    pub criado_em: String,
    pub encerrado_por: Option<i64>,
    pub encerrado_em: Option<String>,
    pub conclusao: Option<String>,
    pub visto: i64,
    pub vezes: i64,
    pub vezes_vistas: i64,
    pub vezes_lembradas: i64,
    pub parado: bool,
}

/// A cada tantas falas de agentes sem o Paulo: uma exclamação para ele e um lembrete para eles. Ninguém para por isso.
pub const MUITAS: i64 = 20;

impl Canal {
    /// Como o canal é chamado num texto para o agente.
    pub fn rotulo(&self) -> String {
        if self.especie == "direta" { format!("Conversa {} entre dois agentes, sobre \"{}\"", self.id, self.assunto) } else { format!("Canal {}, \"{}\"", self.id, self.nome) }
    }

    pub fn titulo(&self) -> &str {
        if self.especie == "direta" { &self.assunto } else { &self.nome }
    }
}

/// Os abertos na ordem em que nasceram, depois os encerrados, o mais recente primeiro.
pub fn canais(c: &Connection) -> Res<Vec<i64>> {
    let mut st = c.prepare("SELECT id FROM canais ORDER BY encerrado_em IS NOT NULL, encerrado_em DESC, id")?;
    Ok(st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

pub fn canal(c: &Connection, id: i64) -> Res<Canal> {
    c.query_row("SELECT id, especie, nome, assunto, criado_por, criado_em, encerrado_por, encerrado_em, conclusao, visto, vezes, vezes_vistas, vezes_lembradas, parado FROM canais WHERE id = ?", [id], |r| {
        Ok(Canal {
            id: r.get(0)?, especie: r.get(1)?, nome: r.get(2)?, assunto: r.get(3)?, criado_por: r.get(4)?, criado_em: r.get(5)?,
            encerrado_por: r.get(6)?, encerrado_em: r.get(7)?, conclusao: r.get(8)?, visto: r.get(9)?,
            vezes: r.get(10)?, vezes_vistas: r.get(11)?, vezes_lembradas: r.get(12)?, parado: r.get(13)?,
        })
    }).optional()?.ok_or_else(|| Erro::NaoEncontrado(format!("canal {id}")))
}

pub fn aberto(c: &Connection, id: i64) -> Res<Canal> {
    let k = canal(c, id)?;
    if k.encerrado_em.is_some() {
        return Err(Erro::Invalido(format!("\"{}\" já foi encerrado. Abra outro canal.", k.titulo())));
    }
    Ok(k)
}

/// Quem está no canal, na ordem em que entrou. No geral estão todos, então só vêm os que já foram chamados lá.
pub fn membros(c: &Connection, canal: i64) -> Res<Vec<Agente>> {
    agentes(c, "JOIN membros m ON m.agente = a.id WHERE m.canal = ? AND m.saiu_em IS NULL ORDER BY m.rowid", [canal])
}

/// Todos os que já estiveram no canal, inclusive os que saíram ou cuja conversa foi apagada: quem viu o que se disse ali não deixa de
/// ter visto. É daqui que sai o que decide se um canal é privado.
pub fn membros_historicos(c: &Connection, canal: i64) -> Res<Vec<Agente>> {
    agentes(c, "JOIN membros m ON m.agente = a.id WHERE m.canal = ? ORDER BY m.rowid", [canal])
}

pub fn entrar(c: &Connection, canal: i64, agente: i64) -> Res<()> {
    c.execute("INSERT INTO membros (canal, agente) VALUES (?, ?) ON CONFLICT DO UPDATE SET saiu_em = NULL", params![canal, agente])?;
    passou(c, agente)
}

pub fn dizer(c: &Connection, canal: i64, especie: &str, autor: Option<i64>, texto: &str) -> Res<i64> {
    dizer_com_uuid_e_autor(c, canal, especie, autor, texto, &sync::uuid_novo(), None)
}

pub fn dizer_com_autor_json(
    c: &Connection,
    canal: i64,
    especie: &str,
    autor: Option<i64>,
    texto: &str,
    autor_json: &str,
) -> Res<i64> {
    dizer_com_uuid_e_autor(c, canal, especie, autor, texto, &sync::uuid_novo(), Some(autor_json))
}

fn dizer_com_uuid(c: &Connection, canal: i64, especie: &str, autor: Option<i64>, texto: &str, uuid: &str) -> Res<i64> {
    dizer_com_uuid_e_autor(c, canal, especie, autor, texto, uuid, None)
}

fn dizer_com_uuid_e_autor(
    c: &Connection,
    canal: i64,
    especie: &str,
    autor: Option<i64>,
    texto: &str,
    uuid: &str,
    autor_json_override: Option<&str>,
) -> Res<i64> {
    if let Some(id) = c.query_row("SELECT id FROM mensagens WHERE uuid = ?", [uuid], |r| r.get(0)).optional()? {
        return Ok(id);
    }
    if especie == "fala" {
        c.execute(if autor.is_some() { "UPDATE canais SET vezes = vezes + 1 WHERE id = ?" } else { "UPDATE canais SET vezes = 0, vezes_vistas = 0, vezes_lembradas = 0, parado = 0 WHERE id = ?" }, [canal])?;
    }
    let citacoes = resolver_citacoes(c, texto)?;
    for citacao in &citacoes {
        c.execute("UPDATE agentes SET passou = 1 WHERE uuid = ? AND passou = 0", [&citacao.agente_uuid])?;
    }
    if let Some(autor) = autor {
        passou(c, autor)?;
    }
    let autor_json = match autor_json_override {
        Some(j) => j.to_string(),
        None => sync::autor_da_mensagem(c, autor)?,
    };
    c.execute("INSERT INTO mensagens (canal, especie, autor, texto, criada_em, uuid, autor_json, citacoes_json) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![canal, especie, autor, texto, db::agora(), uuid, autor_json, sync::json(&citacoes)?])?;
    Ok(c.last_insert_rowid())
}

pub(super) fn resolver_citacoes(c: &Connection, texto: &str) -> Res<Vec<CitacaoResolvida>> {
    let mut citacoes = Vec::new();
    for (endereco, _) in enderecos(texto) {
        if let ResolucaoEndereco::Unico(a) = resolver_endereco(c, endereco)? {
            let agente_uuid = c.query_row("SELECT uuid FROM agentes WHERE id = ?", [a.id], |r| r.get(0))?;
            citacoes.push(CitacaoResolvida { endereco: endereco.into(), agente_uuid });
        }
    }
    Ok(citacoes)
}

// ---------- chamados ----------

/// O Paulo pode chamar de novo a partir deste aviso (`m`): o app fechou antes da resposta, e o canal continua aberto.
pub fn da_para_repetir(c: &Connection, aviso: i64) -> Res<bool> {
    Ok(c.query_row(&format!(
        "SELECT EXISTS (SELECT 1 FROM mensagens m JOIN canais k ON k.id = m.canal JOIN chamados h ON h.agente = m.autor AND h.estado = 'interrompido' \
         JOIN mensagens p ON p.id = h.mensagem AND p.canal = m.canal WHERE m.id = ? AND p.id < m.id AND m.especie = 'aviso' AND m.texto LIKE '{FECHOU}%' AND k.encerrado_em IS NULL)"
    ), [aviso], |r| r.get(0))?)
}

/// Devolve à fila o que o app interrompeu deste agente no canal. Quem o chamou volta a esperar a resposta. Devolve os chamados
/// reabertos: `(chamado, mensagem)`.
pub fn repetir(c: &Connection, canal: i64, agente: i64) -> Res<Vec<(i64, i64)>> {
    let reabertos = c.prepare("SELECT id, mensagem FROM chamados WHERE agente = ? AND estado = 'interrompido' AND mensagem IN (SELECT id FROM mensagens WHERE canal = ?)")?
        .query_map([agente, canal], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    c.execute(
        "UPDATE chamados SET estado = 'fila', tentativa = tentativa + 1, comecou_em = NULL, terminou_em = NULL, lida_em = NULL, resposta = NULL WHERE agente = ? AND estado = 'interrompido' AND mensagem IN (SELECT id FROM mensagens WHERE canal = ?)",
        [agente, canal],
    )?;
    Ok(reabertos)
}

/// Desiste dos chamados que ainda não acabaram e conta no canal. `onde` filtra sobre `h` (chamados) e `m` (mensagens).
/// Devolve os canais em que havia algum.
pub fn fechar(c: &Connection, onde: &str, estado: &str, porque: &str) -> Res<Vec<i64>> {
    fechar_filtrado(c, onde, estado, porque, [])
}

fn fechar_filtrado(c: &Connection, onde: &str, estado: &str, porque: &str, valores: impl rusqlite::Params) -> Res<Vec<i64>> {
    let l = c.prepare(&format!(
        "SELECT h.id, m.canal, h.agente, h.uuid, h.tentativa FROM chamados h JOIN mensagens m ON m.id = h.mensagem
         WHERE h.estado IN ('fila', 'lendo') AND {onde} ORDER BY h.uuid, h.id"))?
        .query_map(valores, |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut contados: Vec<(i64, i64)> = vec![];
    for (id, canal, quem, uuid, tentativa) in l {
        let uuid = if uuid.is_empty() { sync::uuid_novo() } else { uuid };
        c.execute("UPDATE chamados SET estado = ?, terminou_em = ?, uuid = ? WHERE id = ?", params![estado, db::agora(), uuid, id])?;
        // dois chamados do mesmo canal ao mesmo agente são um aviso só
        if !contados.contains(&(canal, quem)) {
            contados.push((canal, quem));
            if !porque.is_empty() {
                dizer_com_uuid(c, canal, "aviso", Some(quem), &format!("{porque} @{}", agente(c, quem)?.endereco),
                    &sync::aviso_uuid_deterministico(&uuid, tentativa, porque))?;
            }
        }
    }
    let mut canais: Vec<i64> = contados.into_iter().map(|(k, _)| k).collect();
    canais.sort();
    canais.dedup();
    Ok(canais)
}

/// Um pedido de ajuda que ainda espera o Paulo (`m`): quem pediu continua no canal, e o canal está aberto.
pub const AJUDA_ABERTA: &str = "(m.especie = 'ajuda' AND m.resposta IS NULL AND EXISTS (SELECT 1 FROM membros x JOIN canais k ON k.id = x.canal \
    WHERE x.canal = m.canal AND x.agente = m.autor AND x.saiu_em IS NULL AND k.encerrado_em IS NULL))";

/// Os pedidos de ajuda abertos do canal: a mensagem e quem pediu.
pub fn ajudas(c: &Connection, canal: i64) -> Res<Vec<(i64, i64)>> {
    Ok(c.prepare(&format!("SELECT m.id, m.autor FROM mensagens m WHERE m.canal = ? AND {AJUDA_ABERTA} ORDER BY m.id"))?.query_map([canal], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)
}

/// O fim de um pedido de ajuda: o que o Paulo respondeu, ou None se ele não vale mais. `Err`: continua aberto.
pub fn fim_da_ajuda(c: &Connection, mensagem: i64) -> Res<Result<Option<String>, ()>> {
    let aberta: bool = c.query_row(&format!("SELECT EXISTS (SELECT 1 FROM mensagens m WHERE m.id = ? AND {AJUDA_ABERTA})"), [mensagem], |r| r.get(0))?;
    Ok(if aberta { Err(()) } else {
        Ok(c.query_row("SELECT r.texto FROM mensagens m JOIN mensagens r ON r.id = m.resposta WHERE m.id = ?", [mensagem], |r| r.get(0)).optional()?)
    })
}

/// Os dois já conversam neste canal: ele é só dos dois, ou `outro` chamou `eu` ou respondeu a ele ali.
pub fn conversam(c: &Connection, canal: i64, eu: i64, outro: i64) -> Res<bool> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM canais WHERE id = ?1 AND especie = 'direta') OR EXISTS (SELECT 1 FROM chamados h JOIN mensagens m ON m.id = h.mensagem \
         WHERE m.canal = ?1 AND (m.autor = ?3 AND h.agente = ?2 OR m.autor = ?2 AND h.agente = ?3 AND h.resposta IS NOT NULL))",
        [canal, eu, outro], |r| r.get(0),
    )?)
}

/// Quem é citado nestas mensagens. `onde`: filtro sobre `m`.
pub fn citados(c: &Connection, onde: &str) -> Res<Vec<Agente>> {
    let mensagens = c.prepare(&format!("SELECT m.texto, m.citacoes_json FROM mensagens m WHERE {onde} ORDER BY m.id"))?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    let mut l = Vec::new();
    for (texto, gravadas) in mensagens {
        let gravadas: Vec<CitacaoResolvida> = sync::ler_json(&gravadas)?;
        let citacoes = if gravadas.is_empty() { resolver_citacoes(c, &texto)? } else { gravadas };
        for citacao in citacoes {
            if let Some(a) = agentes(c, "WHERE a.uuid = ?", [&citacao.agente_uuid])?.pop().filter(|a| !l.contains(a)) {
                l.push(a);
            }
        }
    }
    Ok(l)
}

#[cfg(test)]
mod testes {
    use super::*;

    fn linha(id: i64, titulo: &str) -> Linha {
        super::super::sem_a_casa_do_paulo();
        Linha {
            id, uuid: format!("uuid-chat-{id}"), item_id: None, titulo: titulo.into(), titulo_manual: false, agente: "claude".into(), sessao: None, sessao_agente: None, cwd: None, yolo: true,
            estado: serde_json::json!({}), criada_em: "2026-12-16T09:00:00-03:00".into(), atualizada_em: String::new(), arquivada: false, pai_id: None,
            mandatario_device_id: String::new(), mandatario_geracao: 0, mandatario_turno_ativo: "ocioso".into(), mandatario_turno_id: None, ultimo_os: String::new(),
            aposentada_em: None, aposentada_zip: None,
        }
    }

    #[test]
    fn banco_novo_e_reaberto() {
        let d = std::env::temp_dir().join(format!("atelier-chat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let arq = d.join("chat.db");
        let c = abrir(&arq).unwrap();
        assert_eq!(canal(&c, 1).unwrap().especie, "geral");
        let a = registrar(&c, "/x/casa", &linha(12, "Reforma")).unwrap();
        assert_eq!(a.endereco, "casa/12");
        let m = dizer(&c, 1, "fala", None, "oi").unwrap();
        c.execute("INSERT INTO chamados (mensagem, agente) VALUES (?, ?)", [m, a.id]).unwrap();
        drop(c);
        // de novo: nada se repete, e o chamado que ficou no meio vira aviso
        let c = abrir(&arq).unwrap();
        assert_eq!(canais(&c).unwrap(), [1]);
        assert_eq!(c.query_row("SELECT estado FROM chamados", [], |r| r.get::<_, String>(0)).unwrap(), "interrompido");
        let aviso: String = c.query_row("SELECT texto FROM mensagens WHERE especie = 'aviso'", [], |r| r.get(0)).unwrap();
        assert_eq!(aviso, "O app fechou antes da resposta de @casa/12");
        drop(c);
        let c = abrir(&arq).unwrap();
        assert_eq!(c.query_row("SELECT COUNT(*) FROM mensagens", [], |r| r.get::<_, i64>(0)).unwrap(), 2, "o aviso sai uma vez só");
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reaberto_com_um_pedido_de_ajuda() {
        let c = abrir(Path::new(":memory:")).unwrap();
        let [a, b] = [1, 2].map(|n| registrar(&c, "/x/casa", &linha(n, "Reforma")).unwrap().id);
        let canal = |nome: &str| { c.execute("INSERT INTO canais (especie, nome, criado_em) VALUES ('canal', ?, '')", [nome]).unwrap(); let k = c.last_insert_rowid(); entrar(&c, k, a).unwrap(); entrar(&c, k, b).unwrap(); k };
        let (travado, solto) = (canal("travado"), canal("solto"));
        let chamado = |k: i64, autor: Option<i64>, quem: i64, estado: &str| {
            let m = dizer(&c, k, "fala", autor, "x").unwrap();
            c.execute("INSERT INTO chamados (mensagem, agente, estado, licenca) VALUES (?, ?, ?, 'yolo')", params![m, quem, estado]).unwrap();
            c.last_insert_rowid()
        };
        // nos dois: b chamou a, que espera; e a chamou b, que ainda não começou. Num deles, a pediu ajuda
        let (pediu, parou) = (chamado(travado, Some(b), a, "esperando"), chamado(solto, Some(b), a, "esperando"));
        let ajuda = dizer(&c, travado, "ajuda", Some(a), "Qual caminho?").unwrap();
        let (espera, sumiu) = (chamado(travado, Some(a), b, "fila"), chamado(solto, Some(a), b, "fila"));
        recomecar(&c).unwrap();
        let estado = |id: i64| c.query_row("SELECT estado || IIF(lida_em IS NULL, '', ', lida') FROM chamados WHERE id = ?", [id], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!([pediu, espera, parou, sumiu].map(estado), ["esperando", "fila", "interrompido, lida", "interrompido, lida"]);
        assert_eq!(ajudas(&c, travado).unwrap(), [(ajuda, a)]);
        assert_eq!(fim_da_ajuda(&c, ajuda).unwrap(), Err(()));

        // ninguém acorda, nem com outra pergunta no mesmo canal, até o Paulo responder
        let proxima = |n: i64| super::super::texto::proxima(&c, "/x/casa", n, "2026-12-16T09:00:00-03:00", None, false, false).unwrap().map(|e| e.texto);
        assert_eq!((proxima(1), proxima(2)), (None, None));
        let r = dizer(&c, travado, "fala", None, "Em disco").unwrap();
        c.execute("UPDATE mensagens SET resposta = ? WHERE id = ?", [r, ajuda]).unwrap();
        c.execute("INSERT INTO chamados (mensagem, agente) VALUES (?, ?)", [r, a]).unwrap();
        assert!(proxima(1).unwrap().contains("O PAULO respondeu ao seu pedido de ajuda (\"Qual caminho?\"):\nEm disco\n"));
        assert!(proxima(2).unwrap().contains("pede a você"));
        assert_eq!(fim_da_ajuda(&c, ajuda).unwrap(), Ok(Some("Em disco".into())));
    }

    #[test]
    fn quem_chamou_espera_todos_ou_o_prazo() {
        let c = abrir(Path::new(":memory:")).unwrap();
        let [a, b, d] = [1, 2, 3].map(|n| registrar(&c, "/x/casa", &linha(n, "Reforma")).unwrap().id);
        let m = dizer(&c, 1, "fala", Some(a), "o que acham?").unwrap();
        for quem in [b, d] {
            c.execute("INSERT INTO chamados (mensagem, agente, estado) VALUES (?, ?, 'lendo')", [m, quem]).unwrap();
        }
        let proxima = || super::super::texto::proxima(&c, "/x/casa", 1, "2026-12-16T09:00:00-03:00", None, false, false).unwrap().map(|e| e.texto);
        let responde = |quem: i64, ha: i64| {
            let r = dizer(&c, 1, "fala", Some(quem), &format!("acho isto, {quem}")).unwrap();
            let t = (chrono::Local::now() - chrono::Duration::minutes(ha)).to_rfc3339();
            c.execute("UPDATE chamados SET estado = 'respondido', resposta = ?, terminou_em = ? WHERE agente = ?", params![r, t, quem]).unwrap();
        };
        responde(b, 9);
        assert_eq!(proxima(), None, "falta um, e ainda não passou o prazo");
        responde(b, 11);
        let t = proxima().unwrap();
        assert!(t.contains(&format!("> acho isto, {b}")) && t.contains("casa/3 (Reforma) ainda não respondeu; a resposta dele chega depois."), "{t}");
        assert_eq!(proxima(), None, "não repete");
        responde(d, 0);
        let t = proxima().unwrap();
        assert!(t.contains(&format!("> acho isto, {d}")) && !t.contains("ainda não respondeu"), "{t}");
        // enquanto um deles espera o Paulo, o prazo não corre
        let m = dizer(&c, 1, "fala", Some(a), "e agora?").unwrap();
        c.execute("INSERT INTO chamados (mensagem, agente, estado, terminou_em) VALUES (?, ?, 'respondido', '2026-12-16T01:00:00-03:00')", [m, b]).unwrap();
        c.execute("INSERT INTO chamados (mensagem, agente, estado) VALUES (?, ?, 'esperando')", [m, d]).unwrap();
        assert_eq!(proxima(), None);
    }

    #[test]
    fn o_endereco_nunca_passa_a_outra_conversa() {
        let c = abrir(Path::new(":memory:")).unwrap();
        let em = |b: &str, n: i64, nascida: &str| conhecer(&c, b, n, nascida, "Reforma", "claude").unwrap();
        super::super::sem_a_casa_do_paulo();
        let a = em("/x/casa", 4, "ontem");
        assert_eq!((a.endereco.as_str(), em("/x/casa", 4, "ontem").id), ("casa/4", a.id), "a mesma continua a mesma");
        // a pasta de outra bancada com o mesmo nome
        assert_eq!(em("/y/casa", 4, "ontem").endereco, "casa-2/4");
        // apagada pelo app, e o número volta
        soltar(&c, &a).unwrap();
        let b = em("/x/casa", 4, "ontem");
        assert_eq!((b.endereco.as_str(), agente(&c, a.id).unwrap().conversa), ("casa/4-2", None));
        // a pasta foi trocada por outra, com uma conversa de mesmo número: ninguém avisou o chat
        assert_eq!(em("/x/casa", 4, "hoje").endereco, "casa/4-3");
        assert_eq!(do_endereco(&c, "casa/4-2").unwrap().unwrap().conversa, None);
        // uma bancada que se chame como o número deixaria outra
        assert_eq!(em("/x/casa-2", 1, "hoje").endereco, "casa-2-2/1");
    }

    #[test]
    fn citados_no_texto() {
        let l = |t: &'static str| enderecos(t).into_iter().map(|x| x.0).collect::<Vec<_>>();
        assert_eq!(l("oi @casa/12, e @casa-2/4-2. Também (@oficina/7)"), ["casa/12", "casa-2/4-2", "oficina/7"]);
        assert_eq!(l("a@casa/1 `@casa/2` ```\n@casa/3\n``` @casa/4"), ["casa/4"]);
        assert_eq!(l("um ` solto\n@casa/5 e `@casa/6"), ["casa/5", "casa/6"]);
        assert_eq!(l("``` sem fim @casa/7"), [] as [&str; 0]);
        assert_eq!(l("@Gerente @casa/ @/3 @types/node @casa/8-"), ["casa/8"]);
        // a vez e o sufixo canônico de uma colisão de sync, juntos ou separados
        assert_eq!(l("@casa/12-2-a1b2, @casa/12-a1b2 e @casa/12-12ab."), ["casa/12-2-a1b2", "casa/12-a1b2", "casa/12-12ab"]);
        assert_eq!(l("@casa/12-2-a1b2x @casa/12-2-a1 @casa/12-1234"), ["casa/12-2", "casa/12-2", "casa/12-1234"]);
        assert!(e_endereco("casa/12-2-a1b2") && !e_endereco("casa/12-2-a1b2x"));
    }

    #[test]
    fn a_conversa_apagada_em_outro_computador_nao_ressuscita_ao_ser_registrada() {
        let c = abrir(Path::new(":memory:")).unwrap();
        let a = registrar(&c, "/x/casa", &linha(12, "Reforma")).unwrap();
        // a lápide veio do diário: a conversa foi apagada lá
        c.execute("UPDATE agentes SET conversa = NULL, apagado_hlc = '99' WHERE id = ?", [a.id]).unwrap();
        let de_novo = registrar(&c, "/x/casa", &linha(12, "Reforma nova")).unwrap();
        assert_eq!((de_novo.id, de_novo.conversa), (a.id, None), "o registro segue apagado");
        assert_eq!(de_novo.nome, "Reforma nova");
    }

    #[test]
    fn papel_unico_no_workspace() {
        let c = abrir(Path::new(":memory:")).unwrap();
        let r = |b: &str, n: i64| registrar(&c, b, &linha(n, &format!("Conversa {n}"))).unwrap();
        let (a, b, outra) = (r("/x/casa", 1), r("/x/casa", 2), r("/x/oficina", 1));
        let nunca = |_: i64| false;
        definir_papel(&c, &a, " Revisor ", nunca).unwrap();
        assert_eq!(agente(&c, a.id).unwrap().papel, "Revisor");
        let e = definir_papel(&c, &b, "revisor", nunca).unwrap_err().to_string();
        assert!(e.contains("Já existe Revisor") && e.contains("Conversa 1"), "{e}");
        definir_papel(&c, &outra, "Revisor", nunca).unwrap();
        definir_papel(&c, &a, "Revisor", nunca).unwrap();
        assert!(definir_papel(&c, &a, " Todos ", nunca).is_err(), "@todos é de todo mundo");
        // sem papel, quantos quiserem; e o de quem saiu do chat fica livre
        definir_papel(&c, &b, "", nunca).unwrap();
        definir_papel(&c, &b, "Revisor", |n| n == 1).unwrap();
        assert_eq!((agente(&c, a.id).unwrap().papel, agente(&c, b.id).unwrap().papel), (String::new(), "Revisor".into()));
        // registrar de novo atualiza o nome e não perde o papel
        registrar(&c, "/x/casa", &linha(2, "Nome novo")).unwrap();
        assert_eq!(agente(&c, b.id).unwrap(), Agente { nome: "Nome novo".into(), papel: "Revisor".into(), ..b });
    }
    fn pasta_temp(nome: &str) -> std::path::PathBuf {
        super::super::sem_a_casa_do_paulo();
        let d = std::env::temp_dir().join(format!("atelier-chat-mig3-{nome}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn dispositivo() -> DeviceLocal {
        DeviceLocal::para_teste("chat-mig3", crate::sync::identidade::os_normalizado())
    }

    fn versao(c: &Connection) -> i64 {
        c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    }

    /// Cria um `chat.db` no estado em que a produção ficou: migrações 1 e 2, `user_version = 2`,
    /// mas **sem** `autorizado_rpc` (build intermediária anterior ao Fix A).
    fn banco_v2_sem_autorizado_rpc(arq: &Path) {
        let c = Connection::open(arq).unwrap();
        c.execute_batch(MIGRACOES[0]).unwrap();
        let sem: String = MIGRACOES[1].lines().filter(|l| !l.contains("autorizado_rpc")).collect::<Vec<_>>().join("\n");
        c.execute_batch(&sem).unwrap();
        c.execute_batch("PRAGMA user_version = 2").unwrap();
        assert!(!colunas_de(&c, "chamados").unwrap().iter().any(|n| n == "autorizado_rpc"));
    }

    fn inserir_chamado(c: &Connection, mensagem: i64, origem_remota: i64) {
        c.execute("INSERT INTO chamados (mensagem, agente, origem_remota) VALUES (?, 1, ?)", params![mensagem, origem_remota]).unwrap();
    }

    #[test]
    fn migracao_3_banco_v2_sem_autorizado_rpc_migra_e_faz_backfill() {
        let d = pasta_temp("sem-coluna");
        let arq = d.join("chat.db");
        banco_v2_sem_autorizado_rpc(&arq);
        {
            let c = Connection::open(&arq).unwrap();
            c.execute("INSERT INTO agentes (id, endereco, bancada, nascida) VALUES (1, 'casa/1', '/x/casa', '')", []).unwrap();
            for m in [1, 2] {
                c.execute("INSERT INTO mensagens (id, canal, especie, texto, criada_em) VALUES (?, 1, 'fala', 'x', '')", [m]).unwrap();
            }
            inserir_chamado(&c, 1, 0); // nasceu aqui
            inserir_chamado(&c, 2, 1); // veio de outro computador
        }

        let c = abrir_com_device(&arq, &dispositivo()).expect("migra v2 → v3 sem erro");

        assert_eq!(versao(&c), 3);
        assert!(colunas_de(&c, "chamados").unwrap().iter().any(|n| n == "autorizado_rpc"));
        let valor = |m: i64| c.query_row("SELECT autorizado_rpc FROM chamados WHERE mensagem = ?", [m], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(valor(1), 1, "origem_remota = 0 vira autorizado_rpc = 1");
        assert_eq!(valor(2), 0, "origem_remota = 1 continua autorizado_rpc = 0");
        // a consulta que quebrava em produção
        c.query_row("SELECT COUNT(*) FROM chamados h WHERE h.autorizado_rpc = 0", [], |r| r.get::<_, i64>(0)).unwrap();
        drop(c);
        // reabrir não repete nada
        let c = abrir_com_device(&arq, &dispositivo()).unwrap();
        assert_eq!(versao(&c), 3);
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn migracao_3_banco_v2_com_autorizado_rpc_e_no_op_que_preserva_valores() {
        let d = pasta_temp("com-coluna");
        let arq = d.join("chat.db");
        {
            // um banco da 2 final, criado de ponta a ponta
            let c = Connection::open(&arq).unwrap();
            for sql in MIGRACOES { c.execute_batch(sql).unwrap(); }
            c.execute_batch("PRAGMA user_version = 2").unwrap();
            c.execute("INSERT INTO agentes (id, endereco, bancada, nascida) VALUES (1, 'casa/1', '/x/casa', '')", []).unwrap();
            for m in [1, 2] {
                c.execute("INSERT INTO mensagens (id, canal, especie, texto, criada_em) VALUES (?, 1, 'fala', 'x', '')", [m]).unwrap();
            }
            inserir_chamado(&c, 1, 0);
            inserir_chamado(&c, 2, 1);
            // valores que a migração NÃO pode reescrever: local não autorizado, remoto autorizado pelo RPC
            c.execute("UPDATE chamados SET autorizado_rpc = 0 WHERE mensagem = 1", []).unwrap();
            c.execute("UPDATE chamados SET autorizado_rpc = 1 WHERE mensagem = 2", []).unwrap();
        }

        let c = abrir_com_device(&arq, &dispositivo()).expect("v2 final migra para v3 sem erro");

        assert_eq!(versao(&c), 3);
        let valor = |m: i64| c.query_row("SELECT autorizado_rpc FROM chamados WHERE mensagem = ?", [m], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(valor(1), 0, "sem backfill: valor preservado");
        assert_eq!(valor(2), 1, "valor do RPC preservado");
        assert_eq!(colunas_de(&c, "chamados").unwrap().iter().filter(|n| *n == "autorizado_rpc").count(), 1);
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn banco_novo_nasce_na_versao_3() {
        let c = abrir(Path::new(":memory:")).unwrap();
        assert_eq!(versao(&c), 3);
        assert!(colunas_de(&c, "chamados").unwrap().iter().any(|n| n == "autorizado_rpc"));
    }
}
