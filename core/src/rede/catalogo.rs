//! Persistência SQLite do catálogo global do dono (`~/atelier/catalogo_dono.db`, §5.1).
//!
//! Armazena a identidade pública da rede (`dono_id`, `raiz_pub`, `r_pub`, `@nick#tag`),
//! o log append-only de dispositivos, a projeção determinística de dispositivos (incluindo
//! os ganchos reservados do Worker Remoto #134), os atestados de vigência, os envelopes
//! cifrados de chaves operacionais e o catálogo de bancadas sincronizadas.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::sync::identidade::{Hlc, validar_hlc_remoto};

use super::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, PREFIXO_ESCOPO_CANAL, TipoEventoLog,
    aplicar_suspensoes_persistidas,
    reconstruir_estado, validar_autor_nao_suspenso,
};
use super::protocolo_p1::{WorkspaceCatalogoSync, CanalCatalogoSync};
use super::tipos::{
    AtestadoVigencia, EnvelopeChave, ErroRede, EstadoDispositivo, EstadoWorker, PapelDispositivo,
    RegistroDispositivo, ResRede, TipoChave,
};
use super::vigencia::verificar_atestado;

const SCHEMA_VERSAO: i32 = 4;

/// Allowlist estrita anti-RCE das 9 chaves de `Preferencias` sincronizáveis entre pares `Par`.
///
/// Qualquer outro campo (`zoom`, `janela`, `captura`, `backup`, `lixeira`, `telemetria`, `rede`,
/// `agentes` — especialmente `exec` — e `config.local`) é estritamente local e jamais entra no sync.
pub const CHAVES_PREFERENCIAS_GLOBAIS: [&str; 9] = [
    "tema",
    "idioma",
    "painel_padrao",
    "conversa_agente",
    "editor",
    "atalhos",
    "graficos",
    "orquestrador",
    "atualizacao",
];

/// Indica se `chave` pertence à allowlist estrita de preferências globais sincronizáveis.
pub fn eh_chave_preferencia_global(chave: &str) -> bool {
    CHAVES_PREFERENCIAS_GLOBAIS.contains(&chave)
}

const SCHEMA_V4_TABELAS: &str = r#"
CREATE TABLE IF NOT EXISTS preferencias_globais (
    chave TEXT PRIMARY KEY,
    valor_json TEXT NOT NULL,
    hlc TEXT NOT NULL,
    device_id TEXT NOT NULL,
    atualizado_em TEXT NOT NULL
);
"#;

const SCHEMA_V2_TABELAS: &str = r#"
CREATE TABLE IF NOT EXISTS suspensoes_dispositivos (
    device_pub BLOB PRIMARY KEY,
    motivo TEXT NOT NULL,
    detectado_em INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS conflitos_bancadas (
    bancada_id TEXT PRIMARY KEY,
    nome_remoto TEXT NOT NULL,
    caminho_local TEXT NOT NULL,
    nome_local TEXT NOT NULL,
    detectado_em INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS preferencias_globais (
    chave TEXT PRIMARY KEY,
    valor_json TEXT NOT NULL,
    hlc TEXT NOT NULL,
    device_id TEXT NOT NULL,
    atualizado_em TEXT NOT NULL
);
"#;

/// Tabela de canais de chat (`K_canal_vN`). Criada sempre via `CREATE TABLE IF NOT EXISTS`, sem
/// subir `user_version`: bancos v0.5.3 continuam abrindo (inclusive após downgrade) e ganham a
/// tabela vazia na primeira abertura pela v0.5.4.
const SCHEMA_CANAIS: &str = r#"
CREATE TABLE IF NOT EXISTS catalogo_canais (
    canal_uuid TEXT PRIMARY KEY,
    chave_versao_vigente INTEGER NOT NULL DEFAULT 1,
    atualizado_em INTEGER NOT NULL DEFAULT 0
);
"#;

const SCHEMA_DISPOSITIVOS: &str = r#"
CREATE TABLE IF NOT EXISTS dispositivos (
    device_id TEXT NOT NULL,
    device_pub BLOB PRIMARY KEY,
    x25519_pub BLOB NOT NULL,
    nome TEXT NOT NULL,
    papel TEXT NOT NULL,
    capacidades_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL,
    delegado_por TEXT,
    enderecos_json TEXT NOT NULL DEFAULT '[]',
    visto_em TEXT,
    os TEXT NOT NULL DEFAULT '',
    agentes_disponiveis_json TEXT NOT NULL DEFAULT '[]',
    aceita_worker INTEGER NOT NULL DEFAULT 0,
    max_slots INTEGER NOT NULL DEFAULT 0,
    estado_worker TEXT NOT NULL DEFAULT 'desligado',
    min_k_rede_versao INTEGER NOT NULL DEFAULT 0,
    min_k_catalogo_versao INTEGER NOT NULL DEFAULT 0
);
"#;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS identidade_rede (
    dono_id TEXT PRIMARY KEY,
    raiz_pub BLOB NOT NULL,
    r_pub BLOB NOT NULL,
    nick TEXT NOT NULL,
    tag TEXT NOT NULL,
    criado_em TEXT NOT NULL,
    nick_atualizado_em INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS log_dispositivos (
    seq INTEGER PRIMARY KEY,
    hash_anterior BLOB NOT NULL,
    hash BLOB NOT NULL UNIQUE,
    tipo TEXT NOT NULL,
    ator_pub BLOB NOT NULL,
    alvo_pub BLOB,
    payload_json TEXT NOT NULL,
    assinatura BLOB NOT NULL,
    criado_em TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS atestados_vigencia (
    device_pub BLOB PRIMARY KEY,
    atestado_json TEXT NOT NULL,
    emitido_em INTEGER NOT NULL,
    expira_em INTEGER NOT NULL,
    anulado_em INTEGER
);

CREATE TABLE IF NOT EXISTS envelopes_chaves (
    escopo_id TEXT NOT NULL,
    chave_versao INTEGER NOT NULL,
    tipo_chave TEXT NOT NULL,
    destinatario_pub BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    hash_blake3 BLOB NOT NULL,
    criado_em TEXT NOT NULL,
    PRIMARY KEY (escopo_id, chave_versao, tipo_chave, destinatario_pub)
);

CREATE TABLE IF NOT EXISTS catalogo_bancadas (
    bancada_id TEXT PRIMARY KEY,
    nome TEXT NOT NULL,
    chave_versao_vigente INTEGER NOT NULL DEFAULT 1,
    chave_versao_cofre INTEGER NOT NULL DEFAULT 1,
    metadados_json TEXT NOT NULL DEFAULT '{}',
    atualizado_em TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS suspensoes_dispositivos (
    device_pub BLOB PRIMARY KEY,
    motivo TEXT NOT NULL,
    detectado_em INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS conflitos_bancadas (
    bancada_id TEXT PRIMARY KEY,
    nome_remoto TEXT NOT NULL,
    caminho_local TEXT NOT NULL,
    nome_local TEXT NOT NULL,
    detectado_em INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS preferencias_globais (
    chave TEXT PRIMARY KEY,
    valor_json TEXT NOT NULL,
    hlc TEXT NOT NULL,
    device_id TEXT NOT NULL,
    atualizado_em TEXT NOT NULL
);
"#;

/// Identidade pública persistida da Rede Pessoal (nunca contém semente nem chaves privadas).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IdentidadeRede {
    pub dono_id: String,
    pub raiz_pub: [u8; 32],
    pub r_pub: [u8; 32],
    pub nick: String,
    pub tag: String,
    pub criado_em: String,
    #[serde(default)]
    pub nick_atualizado_em: i64,
}

/// Entrada do catálogo global de bancadas (`catalogo_bancadas`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCatalogo {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub nome: String,
    pub chave_versao_vigente: u32,
    pub chave_versao_cofre: u32,
    pub metadados_json: String,
    pub atualizado_em: String,
}

/// Registro persistido de um atestado de vigência em `atestados_vigencia`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RegistroAtestado {
    pub device_pub: [u8; 32],
    pub atestado: AtestadoVigencia,
    pub emitido_em: i64,
    pub expira_em: i64,
    pub anulado_em: Option<i64>,
}

/// Conflito pendente entre bancada remota e bancada local pré-existente (`conflitos_bancadas`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConflitoWorkspaceRegistro {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub nome_remoto: String,
    pub caminho_local: String,
    pub nome_local: String,
    pub detectado_em: i64,
}

/// Entrada individual de preferência global sincronizável (allowlist estrita de 9 chaves).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PreferenciaGlobalSync {
    pub chave: String,
    pub valor_json: String,
    pub hlc: String,
    pub device_id: String,
}

/// Banco SQLite local `catalogo_dono.db` da Rede Pessoal do Atelier.
pub struct CatalogoDono {
    conn: Connection,
}

impl CatalogoDono {
    /// Abre (ou cria) `catalogo_dono.db` no caminho informado, aplicando PRAGMAs e schema.
    pub fn abrir(caminho: &Path) -> ResRede<Self> {
        if let Some(pai) = caminho.parent()
            && !pai.as_os_str().is_empty()
        {
            std::fs::create_dir_all(pai)?;
        }
        let conn = Connection::open(caminho)?;
        Self::inicializar_conexao(conn)
    }

    /// Abre um `CatalogoDono` em memória (`:memory:`), ideal para testes e simuladores.
    pub fn abrir_em_memoria() -> ResRede<Self> {
        let conn = Connection::open_in_memory()?;
        Self::inicializar_conexao(conn)
    }

    fn inicializar_conexao(mut conn: Connection) -> ResRede<Self> {
        conn.execute_batch(
            "PRAGMA busy_timeout = 10000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )?;

        let versao: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if versao == 0 {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(SCHEMA_SQL)?;
            tx.execute_batch(SCHEMA_DISPOSITIVOS)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSAO)?;
            tx.commit()?;
        } else if versao < SCHEMA_VERSAO {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if versao < 2 {
                tx.execute_batch(SCHEMA_V2_TABELAS)?;
            }
            if versao < 3 {
                garantir_coluna_nick_atualizado_em_tx(&tx)?;
            }
            if versao < 4 {
                tx.execute_batch(SCHEMA_V4_TABELAS)?;
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSAO)?;
            tx.commit()?;
        } else if versao > SCHEMA_VERSAO {
            return Err(ErroRede::Banco(format!(
                "catalogo_dono.db está na versão {versao}, mais nova que a suportada ({SCHEMA_VERSAO})"
            )));
        }
        conn.execute_batch(SCHEMA_CANAIS)?;
        migrar_dispositivos(&mut conn)?;

        Ok(Self { conn })
    }

    /// Acesso somente leitura à conexão (útil para inspeção/testes de PRAGMAs).
    pub fn conexao(&self) -> &Connection {
        &self.conn
    }

    /// Inicializa a identidade da rede em transação `BEGIN IMMEDIATE`.
    ///
    /// Se já houver uma identidade gravada com outro `dono_id` ou `raiz_pub`, retorna erro;
    /// se for a mesma identidade, atualiza `nick` e `tag`.
    pub fn inicializar_identidade(&mut self, id: &IdentidadeRede) -> ResRede<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existente = ler_identidade_tx(&tx)?;
        if let Some(atual) = existente {
            if atual.dono_id != id.dono_id || atual.raiz_pub != id.raiz_pub {
                return Err(ErroRede::ConflitoLog(format!(
                    "identidade_rede já inicializada com outro dono_id ('{}')",
                    atual.dono_id
                )));
            }
            tx.execute(
                "UPDATE identidade_rede SET r_pub = ?1, nick = ?2, tag = ?3, nick_atualizado_em = ?4 WHERE dono_id = ?5",
                params![
                    id.r_pub.as_slice(),
                    &id.nick,
                    &id.tag,
                    id.nick_atualizado_em,
                    &id.dono_id
                ],
            )?;
        } else {
            tx.execute(
                "INSERT INTO identidade_rede (dono_id, raiz_pub, r_pub, nick, tag, criado_em, nick_atualizado_em)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    &id.dono_id,
                    id.raiz_pub.as_slice(),
                    id.r_pub.as_slice(),
                    &id.nick,
                    &id.tag,
                    &id.criado_em,
                    id.nick_atualizado_em,
                ],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Inicializa uma nova Rede Pessoal gravando `identidade_rede`, evento de gênese, projeção
    /// `dispositivos`, atestado inicial (validado), envelopes iniciais e bancadas iniciais em
    /// **uma única transação `BEGIN IMMEDIATE ... COMMIT`**.
    ///
    /// Se qualquer validação ou escrita falhar, toda a transação sofre rollback sem deixar
    /// estado parcial em disco.
    pub fn inicializar_rede_atomica(
        &mut self,
        identidade: &IdentidadeRede,
        evento_genese: &EventoLogDispositivos,
        atestado_inicial: &AtestadoVigencia,
        envelopes: &[EnvelopeChave],
        workspaces: &[WorkspaceCatalogo],
        agora_secs: i64,
    ) -> ResRede<EstadoConfianca> {
        let atestado_json = serde_json::to_string(atestado_inicial).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando atestado inicial: {e}"))
        })?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        if ler_identidade_tx(&tx)?.is_some() {
            return Err(ErroRede::ConflitoLog(
                "identidade_rede já inicializada neste catálogo".into(),
            ));
        }

        let estado = reconstruir_estado(&identidade.raiz_pub, std::slice::from_ref(evento_genese))?;
        verificar_atestado(
            atestado_inicial,
            &estado,
            &identidade.dono_id,
            &identidade.raiz_pub,
            agora_secs,
        )?;

        tx.execute(
            "INSERT INTO identidade_rede (dono_id, raiz_pub, r_pub, nick, tag, criado_em, nick_atualizado_em)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                &identidade.dono_id,
                identidade.raiz_pub.as_slice(),
                identidade.r_pub.as_slice(),
                &identidade.nick,
                &identidade.tag,
                &identidade.criado_em,
                identidade.nick_atualizado_em,
            ],
        )?;

        inserir_evento_tx(&tx, evento_genese)?;
        sincronizar_dispositivos_tx(&tx, &estado)?;

        tx.execute(
            "INSERT INTO atestados_vigencia (device_pub, atestado_json, emitido_em, expira_em, anulado_em)
             VALUES (?1, ?2, ?3, ?4, NULL)",
            params![
                atestado_inicial.device_pub.as_slice(),
                &atestado_json,
                atestado_inicial.emitido_em,
                atestado_inicial.expira_em,
            ],
        )?;

        for env in envelopes {
            inserir_envelope_tx(&tx, env)?;
        }
        for b in workspaces {
            inserir_workspace_tx(&tx, b)?;
        }

        tx.commit()?;
        Ok(estado)
    }

    /// Persiste atomicamente a entrada de um dispositivo em uma Rede Pessoal existente
    /// (`identidade_rede`, `log_dispositivos`, projeção `dispositivos`, atestados, envelopes,
    /// bancadas e conflitos detectados) em **uma única transação `BEGIN IMMEDIATE ... COMMIT`**.
    #[allow(clippy::too_many_arguments)]
    pub fn entrar_rede_atomica(
        &mut self,
        identidade: &IdentidadeRede,
        eventos: &[EventoLogDispositivos],
        atestado_local: &AtestadoVigencia,
        atestados_pares: &[AtestadoVigencia],
        envelopes: &[EnvelopeChave],
        workspaces: &[WorkspaceCatalogo],
        conflitos: &[ConflitoWorkspaceRegistro],
        agora_secs: i64,
    ) -> ResRede<EstadoConfianca> {
        let atestado_local_json = serde_json::to_string(atestado_local).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando atestado local: {e}"))
        })?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        if ler_identidade_tx(&tx)?.is_some() {
            return Err(ErroRede::ConflitoLog(
                "identidade_rede já inicializada neste catálogo".into(),
            ));
        }

        let estado = reconstruir_estado(&identidade.raiz_pub, eventos)?;
        verificar_atestado(
            atestado_local,
            &estado,
            &identidade.dono_id,
            &identidade.raiz_pub,
            agora_secs,
        )?;

        tx.execute(
            "INSERT INTO identidade_rede (dono_id, raiz_pub, r_pub, nick, tag, criado_em, nick_atualizado_em)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                &identidade.dono_id,
                identidade.raiz_pub.as_slice(),
                identidade.r_pub.as_slice(),
                &identidade.nick,
                &identidade.tag,
                &identidade.criado_em,
                identidade.nick_atualizado_em,
            ],
        )?;

        for ev in eventos {
            inserir_evento_tx(&tx, ev)?;
        }
        sincronizar_dispositivos_tx(&tx, &estado)?;

        tx.execute(
            "INSERT INTO atestados_vigencia (device_pub, atestado_json, emitido_em, expira_em, anulado_em)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(device_pub) DO UPDATE SET
                 atestado_json = excluded.atestado_json,
                 emitido_em = excluded.emitido_em,
                 expira_em = excluded.expira_em,
                 anulado_em = NULL",
            params![
                atestado_local.device_pub.as_slice(),
                &atestado_local_json,
                atestado_local.emitido_em,
                atestado_local.expira_em,
            ],
        )?;

        for at in atestados_pares {
            if at.device_pub == atestado_local.device_pub {
                continue;
            }
            if verificar_atestado(
                at,
                &estado,
                &identidade.dono_id,
                &identidade.raiz_pub,
                agora_secs,
            )
            .is_ok()
            {
                let json = serde_json::to_string(at).map_err(|e| {
                    ErroRede::FormatoInvalido(format!("erro serializando atestado do par: {e}"))
                })?;
                tx.execute(
                    "INSERT INTO atestados_vigencia (device_pub, atestado_json, emitido_em, expira_em, anulado_em)
                     VALUES (?1, ?2, ?3, ?4, NULL)
                     ON CONFLICT(device_pub) DO UPDATE SET
                         atestado_json = excluded.atestado_json,
                         emitido_em = excluded.emitido_em,
                         expira_em = excluded.expira_em,
                         anulado_em = NULL",
                    params![at.device_pub.as_slice(), &json, at.emitido_em, at.expira_em],
                )?;
            }
        }

        for env in envelopes {
            inserir_envelope_tx(&tx, env)?;
        }
        for b in workspaces {
            inserir_workspace_tx(&tx, b)?;
        }
        for c in conflitos {
            tx.execute(
                "INSERT INTO conflitos_bancadas
                    (bancada_id, nome_remoto, caminho_local, nome_local, detectado_em)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(bancada_id) DO UPDATE SET
                    nome_remoto = excluded.nome_remoto,
                    caminho_local = excluded.caminho_local,
                    nome_local = excluded.nome_local,
                    detectado_em = excluded.detectado_em",
                params![
                    &c.workspace_id,
                    &c.nome_remoto,
                    &c.caminho_local,
                    &c.nome_local,
                    c.detectado_em,
                ],
            )?;
        }

        tx.commit()?;
        Ok(estado)
    }

    /// Anexa um evento de log (`Revogar`, `Delegar`, `ArbitrarRaiz`, etc.), salva os novos envelopes
    /// e atualiza as bancadas afetadas em **uma única transação `BEGIN IMMEDIATE ... COMMIT`**.
    pub fn anexar_evento_com_envelopes_e_workspaces(
        &mut self,
        evento: &EventoLogDispositivos,
        envelopes: &[EnvelopeChave],
        workspaces: &[WorkspaceCatalogo],
        agora_secs: i64,
    ) -> ResRede<EstadoConfianca> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let identidade = ler_identidade_tx(&tx)?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede não inicializada antes de anexar evento".into())
        })?;

        let suspensos = listar_pubs_suspensos_conn(&tx)?;
        let suspensos_set: BTreeSet<[u8; 32]> = suspensos.iter().copied().collect();
        validar_autor_nao_suspenso(evento, &identidade.raiz_pub, &suspensos_set)?;

        let mut eventos = listar_log_tx(&tx)?;
        eventos.push(evento.clone());

        let mut estado = reconstruir_estado(&identidade.raiz_pub, &eventos)?;

        if evento.tipo == TipoEventoLog::ArbitrarRaiz && evento.ator_pub == identidade.raiz_pub {
            tx.execute("DELETE FROM suspensoes_dispositivos", [])?;
        } else {
            aplicar_suspensoes_persistidas(&mut estado, &suspensos);
        }

        inserir_evento_tx(&tx, evento)?;
        sincronizar_dispositivos_tx(&tx, &estado)?;
        anular_atestados_afetados_tx(&tx, &estado, agora_secs)?;

        for env in envelopes {
            inserir_envelope_tx(&tx, env)?;
        }
        for b in workspaces {
            inserir_workspace_tx(&tx, b)?;
        }

        tx.commit()?;
        Ok(estado)
    }

    /// Lê a identidade da rede configurada, se houver.
    pub fn obter_identidade(&self) -> ResRede<Option<IdentidadeRede>> {
        ler_identidade_conn(&self.conn)
    }

    /// Atualiza `@nick` em `identidade_rede` usando LWW determinístico por `(atualizado_em, nick)`.
    ///
    /// Retorna `Ok(true)` quando o apelido efetivamente mudou; `Ok(false)` quando o valor local
    /// prevaleceu, era idêntico ou o apelido informado estava vazio.
    pub fn atualizar_nick_lww(&self, novo_nick: &str, atualizado_em: i64) -> ResRede<bool> {
        let nick_limpo = novo_nick.trim().trim_start_matches('@');
        if nick_limpo.is_empty() {
            return Ok(false);
        }
        let atual = ler_identidade_conn(&self.conn)?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede não inicializada ao atualizar @nick".into())
        })?;

        let remoto_vence = if atualizado_em != atual.nick_atualizado_em {
            atualizado_em > atual.nick_atualizado_em
        } else {
            nick_limpo > atual.nick.as_str()
        };

        if !remoto_vence {
            return Ok(false);
        }

        let mudou_nick = nick_limpo != atual.nick;
        self.conn.execute(
            "UPDATE identidade_rede SET nick = ?1, nick_atualizado_em = ?2 WHERE dono_id = ?3",
            params![nick_limpo, atualizado_em, &atual.dono_id],
        )?;
        Ok(mudou_nick)
    }

    /// Anexa um novo evento validado ao `log_dispositivos`, reconstrói a projeção `dispositivos`
    /// (preservando `enderecos_json` e `visto_em`) e anula atestados afetados por revogação ou
    /// suspensão — tudo atomicamente em transação `BEGIN IMMEDIATE`.
    pub fn anexar_evento_log(
        &mut self,
        evento: &EventoLogDispositivos,
        agora_secs: i64,
    ) -> ResRede<EstadoConfianca> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let identidade = ler_identidade_tx(&tx)?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede não inicializada antes de anexar evento".into())
        })?;

        let suspensos = listar_pubs_suspensos_conn(&tx)?;
        let suspensos_set: BTreeSet<[u8; 32]> = suspensos.iter().copied().collect();
        validar_autor_nao_suspenso(evento, &identidade.raiz_pub, &suspensos_set)?;

        let mut eventos = listar_log_tx(&tx)?;
        eventos.push(evento.clone());

        let mut estado = reconstruir_estado(&identidade.raiz_pub, &eventos)?;

        if evento.tipo == TipoEventoLog::ArbitrarRaiz && evento.ator_pub == identidade.raiz_pub {
            tx.execute("DELETE FROM suspensoes_dispositivos", [])?;
        } else {
            aplicar_suspensoes_persistidas(&mut estado, &suspensos);
        }

        inserir_evento_tx(&tx, evento)?;
        sincronizar_dispositivos_tx(&tx, &estado)?;
        anular_atestados_afetados_tx(&tx, &estado, agora_secs)?;

        tx.commit()?;
        Ok(estado)
    }

    /// Substitui e reaplica uma cadeia completa de eventos (ex.: após `mesclar_cadeias` /
    /// `ArbitrarRaiz` ou sincronização inicial), reconstruindo `dispositivos` e anulando
    /// atestados afetados — atomicamente em transação `BEGIN IMMEDIATE`.
    ///
    /// **Anti-rollback:** rejeita qualquer cadeia mais curta que a local, a menos que o ramo
    /// divergente da nova cadeia contenha um evento `ArbitrarRaiz` válido assinado por `raiz_pub`.
    pub fn reaplicar_log(
        &mut self,
        eventos: &[EventoLogDispositivos],
        agora_secs: i64,
    ) -> ResRede<EstadoConfianca> {
        self.reaplicar_log_completo(eventos, &[], agora_secs)
    }

    /// Reaplica uma cadeia completa de eventos preservando corretamente a ordem causal entre
    /// `ArbitrarRaiz` e suspensões por fork (`suspensoes_dispositivos`):
    ///
    /// - Percorre os eventos novos (`eventos[prefixo_comum..]`) em ordem: ao passar por um
    ///   `ArbitrarRaiz` válido da raiz, limpa apenas as suspensões anteriores (`suspensos_ativos`);
    /// - Preserva quaisquer `novas_suspensoes` detectadas após o último `ArbitrarRaiz` (ou no lote),
    ///   sem apagá-las cegamente só porque o lote continha um `ArbitrarRaiz` anterior;
    /// - Ao final da transação, sincroniza `suspensoes_dispositivos` exatamente com o conjunto
    ///   final de suspensos remanescentes, reconstrói `dispositivos` e anula atestados afetados.
    pub fn reaplicar_log_completo(
        &mut self,
        eventos: &[EventoLogDispositivos],
        novas_suspensoes: &[([u8; 32], String, i64)],
        agora_secs: i64,
    ) -> ResRede<EstadoConfianca> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let identidade = ler_identidade_tx(&tx)?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede não inicializada antes de reaplicar log".into())
        })?;

        let eventos_atuais = listar_log_tx(&tx)?;
        let mut estado = reconstruir_estado(&identidade.raiz_pub, eventos)?;

        let prefixo_comum = eventos_atuais
            .iter()
            .zip(eventos.iter())
            .take_while(|(a, b)| a.seq == b.seq && a.hash == b.hash)
            .count();
        let tem_arbitrar_novo = eventos[prefixo_comum..]
            .iter()
            .any(|e| e.tipo == TipoEventoLog::ArbitrarRaiz && e.ator_pub == identidade.raiz_pub);

        if eventos.len() < eventos_atuais.len() && !tem_arbitrar_novo {
            return Err(ErroRede::ConflitoLog(format!(
                "rollback de log rejeitado: cadeia recebida ({}) é mais curta que a local ({}) sem ArbitrarRaiz",
                eventos.len(),
                eventos_atuais.len()
            )));
        }

        let mut suspensos_ativos = listar_suspensoes_mapa_tx(&tx)?;
        for ev in &eventos[prefixo_comum..] {
            if ev.tipo == TipoEventoLog::ArbitrarRaiz && ev.ator_pub == identidade.raiz_pub {
                suspensos_ativos.clear();
            } else {
                let set_ativos: BTreeSet<[u8; 32]> = suspensos_ativos.keys().copied().collect();
                validar_autor_nao_suspenso(ev, &identidade.raiz_pub, &set_ativos)?;
            }
        }

        // Preserva suspensões detectadas após o último ArbitrarRaiz / passadas no lote.
        for (pk, motivo, detectado_em) in novas_suspensoes {
            if !estado.revogados.contains(pk) {
                suspensos_ativos.insert(*pk, (motivo.clone(), *detectado_em));
            }
        }

        // Remove da lista de suspensões apenas chaves que não estão mais elegíveis (revogadas,
        // aposentadas ou descartadas pela arbitragem).
        suspensos_ativos.retain(|pk, _| {
            !estado.revogados.contains(pk)
                && estado.dispositivos.get(pk).is_some_and(|r| {
                    !matches!(
                        r.status,
                        EstadoDispositivo::Revogado | EstadoDispositivo::Aposentado
                    )
                })
        });

        let pubs_suspensos_finais: Vec<[u8; 32]> = suspensos_ativos.keys().copied().collect();
        aplicar_suspensoes_persistidas(&mut estado, &pubs_suspensos_finais);
        if let Some((_, (motivo_primeiro, _))) = suspensos_ativos.iter().next()
            && estado.sinal_atencao
            && !novas_suspensoes.is_empty()
        {
            estado.motivo_atencao = Some(motivo_primeiro.clone());
        }

        tx.execute("DELETE FROM suspensoes_dispositivos", [])?;
        for (pk, (motivo, detectado_em)) in &suspensos_ativos {
            tx.execute(
                "INSERT INTO suspensoes_dispositivos (device_pub, motivo, detectado_em)
                 VALUES (?1, ?2, ?3)",
                params![pk.as_slice(), motivo, detectado_em],
            )?;
        }

        tx.execute("DELETE FROM log_dispositivos", [])?;
        for ev in eventos {
            inserir_evento_tx(&tx, ev)?;
        }

        sincronizar_dispositivos_tx(&tx, &estado)?;
        anular_atestados_afetados_tx(&tx, &estado, agora_secs)?;

        tx.commit()?;
        Ok(estado)
    }

    /// Lista todos os eventos do log de dispositivos ordenados por `seq ASC`.
    pub fn listar_log_dispositivos(&self) -> ResRede<Vec<EventoLogDispositivos>> {
        listar_log_conn(&self.conn)
    }

    /// Reconstrói o [`EstadoConfianca`] atual diretamente a partir de `identidade_rede` +
    /// `log_dispositivos`, aplicando eventuais suspensões por fork persistidas em
    /// `suspensoes_dispositivos`.
    pub fn reconstruir_estado_atual(&self) -> ResRede<EstadoConfianca> {
        let identidade = ler_identidade_conn(&self.conn)?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede não inicializada no catalogo_dono.db".into())
        })?;
        let eventos = listar_log_conn(&self.conn)?;
        let mut estado = reconstruir_estado(&identidade.raiz_pub, &eventos)?;
        let suspensos = listar_pubs_suspensos_conn(&self.conn)?;
        aplicar_suspensoes_persistidas(&mut estado, &suspensos);
        Ok(estado)
    }

    /// Persiste a suspensão por fork de um dispositivo em `suspensoes_dispositivos` (A4).
    pub fn registrar_suspensao(
        &self,
        device_pub: &[u8; 32],
        motivo: &str,
        detectado_em: i64,
    ) -> ResRede<()> {
        self.conn.execute(
            "INSERT INTO suspensoes_dispositivos (device_pub, motivo, detectado_em)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(device_pub) DO UPDATE SET
                motivo = excluded.motivo,
                detectado_em = excluded.detectado_em",
            params![device_pub.as_slice(), motivo, detectado_em],
        )?;
        self.conn.execute(
            "UPDATE dispositivos SET status = 'suspenso' WHERE device_pub = ?1 AND status = 'ativo'",
            [device_pub.as_slice()],
        )?;
        Ok(())
    }

    /// Lista todas as suspensões persistidas ordenadas por `detectado_em ASC`.
    pub fn listar_suspensoes(&self) -> ResRede<Vec<([u8; 32], String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_pub, motivo, detectado_em
             FROM suspensoes_dispositivos
             ORDER BY detectado_em ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let pub_b: Vec<u8> = r.get(0)?;
            let motivo: String = r.get(1)?;
            let detectado_em: i64 = r.get(2)?;
            Ok((pub_b, motivo, detectado_em))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (pub_b, motivo, detectado_em) = row?;
            out.push((blob_32(&pub_b, "device_pub")?, motivo, detectado_em));
        }
        Ok(out)
    }

    /// Informa se `device_pub` possui suspensão por fork persistida em `suspensoes_dispositivos`.
    pub fn esta_suspenso(&self, device_pub: &[u8; 32]) -> ResRede<bool> {
        let existe: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM suspensoes_dispositivos WHERE device_pub = ?1 LIMIT 1",
                [device_pub.as_slice()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(existe.is_some())
    }

    /// Limpa todas as suspensões persistidas após arbitragem válida pela raiz (`ArbitrarRaiz`).
    pub fn limpar_suspensoes_por_arbitragem(&self) -> ResRede<()> {
        self.conn.execute("DELETE FROM suspensoes_dispositivos", [])?;
        Ok(())
    }

    /// Persiste (upsert) um conflito de bancada pós-pareamento em `conflitos_bancadas`.
    pub fn salvar_conflito_workspace(&self, conflito: &ConflitoWorkspaceRegistro) -> ResRede<()> {
        self.conn.execute(
            "INSERT INTO conflitos_bancadas
                (bancada_id, nome_remoto, caminho_local, nome_local, detectado_em)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(bancada_id) DO UPDATE SET
                nome_remoto = excluded.nome_remoto,
                caminho_local = excluded.caminho_local,
                nome_local = excluded.nome_local,
                detectado_em = excluded.detectado_em",
            params![
                &conflito.workspace_id,
                &conflito.nome_remoto,
                &conflito.caminho_local,
                &conflito.nome_local,
                conflito.detectado_em,
            ],
        )?;
        Ok(())
    }

    /// Lista todos os conflitos de bancadas persistidos em `conflitos_bancadas`.
    pub fn listar_conflitos_workspaces(&self) -> ResRede<Vec<ConflitoWorkspaceRegistro>> {
        let mut stmt = self.conn.prepare(
            "SELECT bancada_id, nome_remoto, caminho_local, nome_local, detectado_em
             FROM conflitos_bancadas
             ORDER BY detectado_em ASC, bancada_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ConflitoWorkspaceRegistro {
                workspace_id: r.get(0)?,
                nome_remoto: r.get(1)?,
                caminho_local: r.get(2)?,
                nome_local: r.get(3)?,
                detectado_em: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Remove um conflito de bancada resolvido de `conflitos_bancadas`.
    pub fn remover_conflito_workspace(&self, workspace_id: &str) -> ResRede<bool> {
        let afetados = self.conn.execute(
            "DELETE FROM conflitos_bancadas WHERE bancada_id = ?1",
            [workspace_id],
        )?;
        Ok(afetados > 0)
    }

    /// Lista todos os dispositivos projetados na tabela `dispositivos`.
    pub fn listar_dispositivos(&self) -> ResRede<Vec<RegistroDispositivo>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id, device_pub, x25519_pub, nome, papel, capacidades_json,
                    status, delegado_por, enderecos_json, visto_em,
                    os, agentes_disponiveis_json, aceita_worker, max_slots, estado_worker
             FROM dispositivos
             ORDER BY device_id ASC",
        )?;
        let rows = stmt.query_map([], mapear_dispositivo)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Obtém um dispositivo pela sua chave pública Ed25519 (`device_pub`).
    pub fn obter_dispositivo(
        &self,
        device_pub: &[u8; 32],
    ) -> ResRede<Option<RegistroDispositivo>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id, device_pub, x25519_pub, nome, papel, capacidades_json,
                    status, delegado_por, enderecos_json, visto_em,
                    os, agentes_disponiveis_json, aceita_worker, max_slots, estado_worker
             FROM dispositivos
             WHERE device_pub = ?1",
        )?;
        let row = stmt
            .query_row([device_pub.as_slice()], mapear_dispositivo)
            .optional()?;
        row.transpose()
    }

    /// Atualiza `enderecos_json` e `visto_em` de um dispositivo em transação `BEGIN IMMEDIATE`.
    /// Retorna `true` se o dispositivo existia e foi atualizado.
    pub fn atualizar_contato_dispositivo(
        &mut self,
        device_pub: &[u8; 32],
        enderecos: &[String],
        visto_em: &str,
    ) -> ResRede<bool> {
        let enderecos_json = serde_json::to_string(enderecos).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando enderecos: {e}"))
        })?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let afetados = tx.execute(
            "UPDATE dispositivos SET enderecos_json = ?1, visto_em = ?2 WHERE device_pub = ?3",
            params![&enderecos_json, visto_em, device_pub.as_slice()],
        )?;
        tx.commit()?;
        Ok(afetados > 0)
    }

    /// Retorna o piso anti-downgrade de versão `K_rede` já confirmado para `device_pub` (`0` se ausente).
    pub fn obter_min_k_rede_versao(&self, device_pub: &[u8; 32]) -> ResRede<u32> {
        let val: Option<i64> = self
            .conn
            .query_row(
                "SELECT min_k_rede_versao FROM dispositivos WHERE device_pub = ?1",
                [device_pub.as_slice()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.unwrap_or(0).max(0) as u32)
    }

    /// Retorna o piso anti-downgrade de versão `K_catalogo` já confirmado para `device_pub` (`0` se ausente).
    pub fn obter_min_k_catalogo_versao(&self, device_pub: &[u8; 32]) -> ResRede<u32> {
        let val: Option<i64> = self
            .conn
            .query_row(
                "SELECT min_k_catalogo_versao FROM dispositivos WHERE device_pub = ?1",
                [device_pub.as_slice()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.unwrap_or(0).max(0) as u32)
    }

    /// Registra monotonicamente (`MAX(atual, versao)`) a versão de `K_rede` confirmada para `device_pub`.
    pub fn registrar_versao_k_rede_confirmada(
        &self,
        device_pub: &[u8; 32],
        versao: u32,
    ) -> ResRede<()> {
        if versao == 0 {
            return Ok(());
        }
        self.conn.execute(
            "UPDATE dispositivos
             SET min_k_rede_versao = MAX(min_k_rede_versao, ?1)
             WHERE device_pub = ?2",
            params![i64::from(versao), device_pub.as_slice()],
        )?;
        Ok(())
    }

    /// Registra monotonicamente (`MAX(atual, versao)`) a versão de `K_catalogo` confirmada para `device_pub`.
    pub fn registrar_versao_k_catalogo_confirmada(
        &self,
        device_pub: &[u8; 32],
        versao: u32,
    ) -> ResRede<()> {
        if versao == 0 {
            return Ok(());
        }
        self.conn.execute(
            "UPDATE dispositivos
             SET min_k_catalogo_versao = MAX(min_k_catalogo_versao, ?1)
             WHERE device_pub = ?2",
            params![i64::from(versao), device_pub.as_slice()],
        )?;
        Ok(())
    }

    /// Salva (upsert) um `AtestadoVigencia` em `atestados_vigencia` em transação `BEGIN IMMEDIATE`.
    ///
    /// **Anti-rollback:** rejeita um atestado mais antigo (`emitido_em < existente.emitido_em`)
    /// para o mesmo `device_pub`, a menos que o atestado existente esteja anulado.
    pub fn salvar_atestado(&mut self, atestado: &AtestadoVigencia) -> ResRede<()> {
        let atestado_json = serde_json::to_string(atestado).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando atestado: {e}"))
        })?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        verificar_anti_rollback_atestado_tx(&tx, atestado)?;
        tx.execute(
            "INSERT INTO atestados_vigencia (device_pub, atestado_json, emitido_em, expira_em, anulado_em)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(device_pub) DO UPDATE SET
                 atestado_json = excluded.atestado_json,
                 emitido_em = excluded.emitido_em,
                 expira_em = excluded.expira_em,
                 anulado_em = NULL",
            params![
                atestado.device_pub.as_slice(),
                &atestado_json,
                atestado.emitido_em,
                atestado.expira_em,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Valida o atestado contra o estado atual do log (`verificar_atestado`) e só então persiste
    /// atomicamente em transação `BEGIN IMMEDIATE` (com proteção anti-rollback de `emitido_em`).
    pub fn salvar_atestado_verificado(
        &mut self,
        atestado: &AtestadoVigencia,
        agora_secs: i64,
    ) -> ResRede<()> {
        let atestado_json = serde_json::to_string(atestado).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando atestado: {e}"))
        })?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let identidade = ler_identidade_tx(&tx)?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede não inicializada".into())
        })?;
        let eventos = listar_log_tx(&tx)?;
        let mut estado = reconstruir_estado(&identidade.raiz_pub, &eventos)?;
        let suspensos = listar_pubs_suspensos_conn(&tx)?;
        aplicar_suspensoes_persistidas(&mut estado, &suspensos);
        verificar_atestado(
            atestado,
            &estado,
            &identidade.dono_id,
            &identidade.raiz_pub,
            agora_secs,
        )?;
        verificar_anti_rollback_atestado_tx(&tx, atestado)?;
        tx.execute(
            "INSERT INTO atestados_vigencia (device_pub, atestado_json, emitido_em, expira_em, anulado_em)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(device_pub) DO UPDATE SET
                 atestado_json = excluded.atestado_json,
                 emitido_em = excluded.emitido_em,
                 expira_em = excluded.expira_em,
                 anulado_em = NULL",
            params![
                atestado.device_pub.as_slice(),
                &atestado_json,
                atestado.emitido_em,
                atestado.expira_em,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Lê o atestado persistido de um dispositivo.
    pub fn obter_atestado(&self, device_pub: &[u8; 32]) -> ResRede<Option<RegistroAtestado>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_pub, atestado_json, emitido_em, expira_em, anulado_em
             FROM atestados_vigencia
             WHERE device_pub = ?1",
        )?;
        let row = stmt
            .query_row([device_pub.as_slice()], mapear_atestado)
            .optional()?;
        row.transpose()
    }

    /// Lista todos os atestados persistidos em `atestados_vigencia`.
    pub fn listar_atestados(&self) -> ResRede<Vec<RegistroAtestado>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_pub, atestado_json, emitido_em, expira_em, anulado_em
             FROM atestados_vigencia
             ORDER BY emitido_em DESC",
        )?;
        let rows = stmt.query_map([], mapear_atestado)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Salva (upsert) um `EnvelopeChave` em transação `BEGIN IMMEDIATE`.
    pub fn salvar_envelope(&mut self, env: &EnvelopeChave) -> ResRede<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        inserir_envelope_tx(&tx, env)?;
        tx.commit()?;
        Ok(())
    }

    /// Obtém um envelope específico pela chave primária composta.
    pub fn obter_envelope(
        &self,
        escopo_id: &str,
        chave_versao: u32,
        tipo_chave: TipoChave,
        destinatario_pub: &[u8; 32],
    ) -> ResRede<Option<EnvelopeChave>> {
        let tipo_str = tipo_chave_as_str(tipo_chave);
        let mut stmt = self.conn.prepare(
            "SELECT escopo_id, chave_versao, tipo_chave, destinatario_pub, ciphertext, hash_blake3, criado_em
             FROM envelopes_chaves
             WHERE escopo_id = ?1 AND chave_versao = ?2 AND tipo_chave = ?3 AND destinatario_pub = ?4",
        )?;
        let row = stmt
            .query_row(
                params![escopo_id, chave_versao, tipo_str, destinatario_pub.as_slice()],
                mapear_envelope,
            )
            .optional()?;
        row.transpose()
    }

    /// Lista envelopes filtrando opcionalmente por `destinatario_pub`, `escopo_id` e/ou `chave_versao`.
    pub fn listar_envelopes(
        &self,
        destinatario_pub: Option<&[u8; 32]>,
        escopo_id: Option<&str>,
        chave_versao: Option<u32>,
    ) -> ResRede<Vec<EnvelopeChave>> {
        let mut stmt = self.conn.prepare(
            "SELECT escopo_id, chave_versao, tipo_chave, destinatario_pub, ciphertext, hash_blake3, criado_em
             FROM envelopes_chaves
             WHERE (?1 IS NULL OR destinatario_pub = ?1)
               AND (?2 IS NULL OR escopo_id = ?2)
               AND (?3 IS NULL OR chave_versao = ?3)
             ORDER BY escopo_id ASC, chave_versao ASC, tipo_chave ASC",
        )?;
        let dest_slice: Option<&[u8]> = destinatario_pub.map(|p| p.as_slice());
        let rows = stmt.query_map(params![dest_slice, escopo_id, chave_versao], mapear_envelope)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Lista todos os envelopes destinados exclusivamente a `destino_x25519_pub`.
    pub fn listar_envelopes_para_destinatario(
        &self,
        destino_x25519_pub: &[u8; 32],
    ) -> ResRede<Vec<EnvelopeChave>> {
        self.listar_envelopes(Some(destino_x25519_pub), None, None)
    }

    /// Valida integridade `BLAKE3` e presença em `hashes_autorizados` (anti-rollback §3.2)
    /// e persiste atomicamente o lote de envelopes em `envelopes_chaves`.
    pub fn salvar_envelopes_verificados(
        &mut self,
        envelopes: &[EnvelopeChave],
        hashes_autorizados: &BTreeSet<[u8; 32]>,
    ) -> ResRede<usize> {
        for env in envelopes {
            let hash_calc = *blake3::hash(&env.ciphertext).as_bytes();
            if hash_calc != env.hash_blake3 {
                return Err(ErroRede::Cripto(format!(
                    "hash BLAKE3 divergente no envelope '{}' v{}",
                    env.escopo_id, env.chave_versao
                )));
            }
            if !hashes_autorizados.contains(&env.hash_blake3) {
                return Err(ErroRede::AssinaturaInvalida(format!(
                    "envelope '{}' v{} não consta nos hashes autorizados pelo log assinado",
                    env.escopo_id, env.chave_versao
                )));
            }
        }
        if envelopes.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for env in envelopes {
            inserir_envelope_tx(&tx, env)?;
        }
        tx.commit()?;
        Ok(envelopes.len())
    }

    /// Salva (upsert) uma entrada em `catalogo_bancadas` em transação `BEGIN IMMEDIATE`.
    pub fn salvar_workspace(&mut self, workspace: &WorkspaceCatalogo) -> ResRede<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        inserir_workspace_tx(&tx, workspace)?;
        tx.commit()?;
        Ok(())
    }

    /// Obtém uma bancada do catálogo pelo `bancada_id`.
    pub fn obter_workspace(&self, workspace_id: &str) -> ResRede<Option<WorkspaceCatalogo>> {
        let mut stmt = self.conn.prepare(
            "SELECT bancada_id, nome, chave_versao_vigente, chave_versao_cofre, metadados_json, atualizado_em
             FROM catalogo_bancadas
             WHERE bancada_id = ?1",
        )?;
        let row = stmt
            .query_row([workspace_id], |r| {
                Ok(WorkspaceCatalogo {
                    workspace_id: r.get(0)?,
                    nome: r.get(1)?,
                    chave_versao_vigente: r.get(2)?,
                    chave_versao_cofre: r.get(3)?,
                    metadados_json: r.get(4)?,
                    atualizado_em: r.get(5)?,
                })
            })
            .optional()?;
        Ok(row)
    }

    /// Lista todas as bancadas registradas em `catalogo_bancadas`.
    pub fn listar_workspaces(&self) -> ResRede<Vec<WorkspaceCatalogo>> {
        let mut stmt = self.conn.prepare(
            "SELECT bancada_id, nome, chave_versao_vigente, chave_versao_cofre, metadados_json, atualizado_em
             FROM catalogo_bancadas
             ORDER BY nome ASC, bancada_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(WorkspaceCatalogo {
                workspace_id: r.get(0)?,
                nome: r.get(1)?,
                chave_versao_vigente: r.get(2)?,
                chave_versao_cofre: r.get(3)?,
                metadados_json: r.get(4)?,
                atualizado_em: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Remove uma bancada do catálogo em transação `BEGIN IMMEDIATE`.
    pub fn remover_workspace(&mut self, workspace_id: &str) -> ResRede<bool> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let afetados = tx.execute(
            "DELETE FROM catalogo_bancadas WHERE bancada_id = ?1",
            [workspace_id],
        )?;
        tx.commit()?;
        Ok(afetados > 0)
    }

    /// Lista as bancadas de `catalogo_bancadas` no formato sincronizável [`BancadaCatalogoSync`].
    pub fn obter_ou_listar_workspaces_sync(&self) -> ResRede<Vec<WorkspaceCatalogoSync>> {
        let mut out: Vec<WorkspaceCatalogoSync> = self
            .listar_workspaces()?
            .into_iter()
            .map(|b| WorkspaceCatalogoSync {
                workspace_id: b.workspace_id,
                nome: b.nome,
                chave_versao_vigente: b.chave_versao_vigente,
                chave_versao_cofre: b.chave_versao_cofre,
                atualizado_em: parsear_atualizado_em_secs(&b.atualizado_em),
                metadados_json: b.metadados_json,
            })
            .collect();
        out.sort_by(|a, b| a.workspace_id.cmp(&b.workspace_id));
        Ok(out)
    }

    /// Mescla `remotas` em `catalogo_bancadas` usando LWW determinístico por `bancada_id`:
    ///
    /// - Compara `(atualizado_em, nome)` para desempatar deterministicamente;
    /// - Versões de chave (`chave_versao_vigente`, `chave_versao_cofre`) avançam monotonicamente
    ///   (`max(local, remoto)`);
    /// - Devolve a lista consolidada de [`BancadaCatalogoSync`] ordenada por `bancada_id`.
    pub fn mesclar_workspaces_sync(
        &mut self,
        remotas: &[WorkspaceCatalogoSync],
    ) -> ResRede<Vec<WorkspaceCatalogoSync>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut mapa: BTreeMap<String, WorkspaceCatalogoSync> = {
            let mut stmt = tx.prepare(
                "SELECT bancada_id, nome, chave_versao_vigente, chave_versao_cofre, metadados_json, atualizado_em
                 FROM catalogo_bancadas
                 ORDER BY bancada_id ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                let atual: String = r.get(5)?;
                Ok(WorkspaceCatalogoSync {
                    workspace_id: r.get(0)?,
                    nome: r.get(1)?,
                    chave_versao_vigente: r.get(2)?,
                    chave_versao_cofre: r.get(3)?,
                    metadados_json: r.get(4)?,
                    atualizado_em: parsear_atualizado_em_secs(&atual),
                })
            })?;
            let mut m = BTreeMap::new();
            for row in rows {
                let b = row?;
                m.insert(b.workspace_id.clone(), b);
            }
            m
        };

        for rem in remotas {
            if rem.workspace_id.trim().is_empty() {
                continue;
            }
            let vencedor = match mapa.get(&rem.workspace_id) {
                None => Some(rem.clone()),
                Some(loc) => {
                    let v_vig = loc.chave_versao_vigente.max(rem.chave_versao_vigente);
                    let v_cofre = loc.chave_versao_cofre.max(rem.chave_versao_cofre);
                    let rem_vence =
                        (rem.atualizado_em, rem.nome.as_str()) > (loc.atualizado_em, loc.nome.as_str());
                    if rem_vence {
                        Some(WorkspaceCatalogoSync {
                            workspace_id: rem.workspace_id.clone(),
                            nome: rem.nome.clone(),
                            chave_versao_vigente: v_vig,
                            chave_versao_cofre: v_cofre,
                            atualizado_em: rem.atualizado_em,
                            metadados_json: rem.metadados_json.clone(),
                        })
                    } else if v_vig != loc.chave_versao_vigente
                        || v_cofre != loc.chave_versao_cofre
                    {
                        Some(WorkspaceCatalogoSync {
                            chave_versao_vigente: v_vig,
                            chave_versao_cofre: v_cofre,
                            ..loc.clone()
                        })
                    } else {
                        None
                    }
                }
            };

            if let Some(v) = vencedor {
                tx.execute(
                    "INSERT INTO catalogo_bancadas
                        (bancada_id, nome, chave_versao_vigente, chave_versao_cofre, metadados_json, atualizado_em)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(bancada_id) DO UPDATE SET
                        nome = excluded.nome,
                        chave_versao_vigente = excluded.chave_versao_vigente,
                        chave_versao_cofre = excluded.chave_versao_cofre,
                        metadados_json = excluded.metadados_json,
                        atualizado_em = excluded.atualizado_em",
                    params![
                        &v.workspace_id,
                        &v.nome,
                        v.chave_versao_vigente,
                        v.chave_versao_cofre,
                        &v.metadados_json,
                        v.atualizado_em.to_string(),
                    ],
                )?;
                mapa.insert(v.workspace_id.clone(), v);
            }
        }

        tx.commit()?;
        Ok(mapa.into_values().collect())
    }

    /// Salva (upsert) um canal em `catalogo_canais`. A versão nunca regride (`MAX(local, nova)`) e
    /// deve vir da autoridade do log assinado (`chave_versao_vigente["canal:<uuid>"]`).
    pub fn salvar_canal_catalogo(&mut self, canal: &CanalCatalogoSync) -> ResRede<()> {
        let uuid = canal.canal_uuid.trim();
        if uuid.is_empty() {
            return Err(ErroRede::Invalido("canal_uuid vazio em catalogo_canais".into()));
        }
        if canal.chave_versao_vigente == 0 {
            return Err(ErroRede::FormatoInvalido(format!(
                "chave_versao_vigente inválida (0) para o canal '{uuid}'"
            )));
        }
        self.conn.execute(
            "INSERT INTO catalogo_canais (canal_uuid, chave_versao_vigente, atualizado_em)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(canal_uuid) DO UPDATE SET
                chave_versao_vigente = MAX(catalogo_canais.chave_versao_vigente, excluded.chave_versao_vigente),
                atualizado_em = MAX(catalogo_canais.atualizado_em, excluded.atualizado_em)",
            params![uuid, canal.chave_versao_vigente, canal.atualizado_em],
        )?;
        Ok(())
    }

    /// Obtém um canal de `catalogo_canais` pelo `canal_uuid`.
    pub fn obter_canal_catalogo(&self, canal_uuid: &str) -> ResRede<Option<CanalCatalogoSync>> {
        let row = self
            .conn
            .query_row(
                "SELECT canal_uuid, chave_versao_vigente, atualizado_em
                 FROM catalogo_canais WHERE canal_uuid = ?1",
                [canal_uuid],
                |r| {
                    Ok(CanalCatalogoSync {
                        canal_uuid: r.get(0)?,
                        chave_versao_vigente: r.get(1)?,
                        atualizado_em: r.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Lista todos os canais de `catalogo_canais` ordenados por `canal_uuid ASC`.
    pub fn listar_canais_catalogo(&self) -> ResRede<Vec<CanalCatalogoSync>> {
        let mut stmt = self.conn.prepare(
            "SELECT canal_uuid, chave_versao_vigente, atualizado_em
             FROM catalogo_canais ORDER BY canal_uuid ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CanalCatalogoSync {
                canal_uuid: r.get(0)?,
                chave_versao_vigente: r.get(1)?,
                atualizado_em: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Alinha `catalogo_canais` à autoridade do log assinado: todo escopo `"canal:<uuid>"` de
    /// `estado.chave_versao_vigente` ganha (ou avança) sua linha com a versão do log.
    /// Retorna quantas linhas foram criadas ou avançadas.
    pub fn sincronizar_canais_com_estado(
        &mut self,
        estado: &EstadoConfianca,
        atualizado_em: i64,
    ) -> ResRede<usize> {
        let mut mudou = 0usize;
        for (escopo, &versao) in &estado.chave_versao_vigente {
            let Some(uuid) = escopo.strip_prefix(PREFIXO_ESCOPO_CANAL) else {
                continue;
            };
            if uuid.is_empty() || versao == 0 {
                continue;
            }
            let atual = self.obter_canal_catalogo(uuid)?;
            if atual.as_ref().is_some_and(|c| c.chave_versao_vigente >= versao) {
                continue;
            }
            self.salvar_canal_catalogo(&CanalCatalogoSync {
                canal_uuid: uuid.to_string(),
                chave_versao_vigente: versao,
                atualizado_em,
            })?;
            mudou += 1;
        }
        Ok(mudou)
    }

    /// Lista todas as entradas válidas da tabela `preferencias_globais` ordenadas por `chave ASC`.
    pub fn listar_preferencias_globais(&self) -> ResRede<Vec<PreferenciaGlobalSync>> {
        let mut stmt = self.conn.prepare(
            "SELECT chave, valor_json, hlc, device_id
             FROM preferencias_globais
             ORDER BY chave ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PreferenciaGlobalSync {
                chave: r.get(0)?,
                valor_json: r.get(1)?,
                hlc: r.get(2)?,
                device_id: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            let entry = row?;
            if eh_chave_preferencia_global(&entry.chave) {
                out.push(entry);
            }
        }
        Ok(out)
    }

    /// Grava preferências globais alteradas localmente avançando o HLC monotonicamente.
    ///
    /// - Rejeita silenciosamente qualquer chave fora da allowlist [`CHAVES_PREFERENCIAS_GLOBAIS`];
    /// - Só grava e avança HLC para chaves cujo JSON normalizado efetivamente mudou;
    /// - Retorna a quantidade de chaves efetivamente gravadas.
    pub fn gravar_preferencias_globais_locais(
        &mut self,
        entradas: &[(&str, String)],
        device_id: &str,
        agora_ms: u64,
    ) -> ResRede<usize> {
        let dev = device_id.trim();
        if dev.is_empty() {
            return Err(ErroRede::Invalido(
                "device_id vazio ao gravar preferencias_globais".into(),
            ));
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut atuais: BTreeMap<String, (String, Option<Hlc>)> = BTreeMap::new();
        let mut ultimo_hlc: Option<Hlc> = None;
        {
            let mut stmt = tx.prepare(
                "SELECT chave, valor_json, hlc FROM preferencias_globais",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (chave, val, hlc_str) = row?;
                let parsed = Hlc::from_str(&hlc_str).ok();
                if let Some(ref h) = parsed
                    && ultimo_hlc.as_ref().is_none_or(|prev| h > prev)
                {
                    ultimo_hlc = Some(h.clone());
                }
                atuais.insert(chave, (val, parsed));
            }
        }

        let agora_iso = crate::db::agora();
        let mut gravadas = 0usize;

        for (chave, valor_bruto) in entradas {
            if !eh_chave_preferencia_global(chave) {
                continue;
            }
            let Ok(valor_norm) = normalizar_json_preferencia(valor_bruto) else {
                continue;
            };
            let mudou = match atuais.get(*chave) {
                None => true,
                Some((atual_json, _)) => {
                    normalizar_json_preferencia(atual_json)
                        .map(|n| n != valor_norm)
                        .unwrap_or(true)
                }
            };
            if !mudou {
                continue;
            }

            let proximo_hlc = avancar_hlc_em_memoria(ultimo_hlc.as_ref(), dev, agora_ms);
            let hlc_str = proximo_hlc.to_string();
            tx.execute(
                "INSERT INTO preferencias_globais (chave, valor_json, hlc, device_id, atualizado_em)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(chave) DO UPDATE SET
                    valor_json = excluded.valor_json,
                    hlc = excluded.hlc,
                    device_id = excluded.device_id,
                    atualizado_em = excluded.atualizado_em",
                params![chave, &valor_norm, &hlc_str, dev, &agora_iso],
            )?;
            atuais.insert((*chave).to_string(), (valor_norm, Some(proximo_hlc.clone())));
            ultimo_hlc = Some(proximo_hlc);
            gravadas += 1;
        }

        tx.commit()?;
        Ok(gravadas)
    }

    /// Mescla preferências globais recebidas de outro `Par` via LWW determinístico
    /// por `(hlc DESC, device_id DESC)`.
    ///
    /// - Rejeita qualquer chave fora da allowlist [`CHAVES_PREFERENCIAS_GLOBAIS`];
    /// - Rejeita HLC malformado ou mais de `+5 min` no futuro em relação a `agora_ms`;
    /// - Rejeita `valor_json` malformado ou `device_id` vazio;
    /// - Retorna apenas as entradas remotas que venceram e efetivamente alteraram o estado.
    pub fn mesclar_preferencias_globais(
        &mut self,
        remotas: &[PreferenciaGlobalSync],
        agora_ms: u64,
    ) -> ResRede<Vec<PreferenciaGlobalSync>> {
        if remotas.is_empty() {
            return Ok(Vec::new());
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut atuais: BTreeMap<String, PreferenciaGlobalSync> = {
            let mut stmt = tx.prepare(
                "SELECT chave, valor_json, hlc, device_id FROM preferencias_globais",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(PreferenciaGlobalSync {
                    chave: r.get(0)?,
                    valor_json: r.get(1)?,
                    hlc: r.get(2)?,
                    device_id: r.get(3)?,
                })
            })?;
            let mut m = BTreeMap::new();
            for row in rows {
                let entry = row?;
                m.insert(entry.chave.clone(), entry);
            }
            m
        };

        let agora_iso = crate::db::agora();
        let mut vencedoras: BTreeMap<String, PreferenciaGlobalSync> = BTreeMap::new();

        for rem in remotas {
            if !eh_chave_preferencia_global(&rem.chave) {
                continue;
            }
            let dev_rem = rem.device_id.trim();
            if dev_rem.is_empty() {
                continue;
            }
            let Ok(hlc_rem) = validar_hlc_remoto(&rem.hlc, agora_ms) else {
                continue;
            };
            let Ok(valor_norm) = normalizar_json_preferencia(&rem.valor_json) else {
                continue;
            };

            let (rem_vence, mudou_valor) = match atuais.get(&rem.chave) {
                None => (true, true),
                Some(loc) => {
                    let vence = match Hlc::from_str(&loc.hlc) {
                        Ok(hlc_loc) => (hlc_rem, dev_rem) > (hlc_loc, loc.device_id.as_str()),
                        Err(_) => (rem.hlc.as_str(), dev_rem) > (loc.hlc.as_str(), loc.device_id.as_str()),
                    };
                    let valor_diferente = normalizar_json_preferencia(&loc.valor_json)
                        .map(|n| n != valor_norm)
                        .unwrap_or(true);
                    (vence, valor_diferente)
                }
            };

            if !rem_vence {
                continue;
            }

            let normalizada = PreferenciaGlobalSync {
                chave: rem.chave.clone(),
                valor_json: valor_norm,
                hlc: rem.hlc.clone(),
                device_id: dev_rem.to_string(),
            };
            tx.execute(
                "INSERT INTO preferencias_globais (chave, valor_json, hlc, device_id, atualizado_em)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(chave) DO UPDATE SET
                    valor_json = excluded.valor_json,
                    hlc = excluded.hlc,
                    device_id = excluded.device_id,
                    atualizado_em = excluded.atualizado_em",
                params![
                    &normalizada.chave,
                    &normalizada.valor_json,
                    &normalizada.hlc,
                    &normalizada.device_id,
                    &agora_iso,
                ],
            )?;
            atuais.insert(normalizada.chave.clone(), normalizada.clone());
            if mudou_valor {
                vencedoras.insert(normalizada.chave.clone(), normalizada);
            }
        }

        tx.commit()?;
        Ok(vencedoras.into_values().collect())
    }
}

fn avancar_hlc_em_memoria(anterior: Option<&Hlc>, device_id: &str, agora_ms: u64) -> Hlc {
    let (wall_ms, logical) = match anterior {
        Some(prev) if agora_ms > prev.wall_ms => (agora_ms, 0),
        Some(prev) => match prev.logical.checked_add(1) {
            Some(next) => (prev.wall_ms, next),
            None => (prev.wall_ms.saturating_add(1), 0),
        },
        None => (agora_ms, 0),
    };
    Hlc {
        wall_ms,
        logical,
        device_id: device_id.to_string(),
    }
}

fn normalizar_json_preferencia(bruto: &str) -> Result<String, ()> {
    let val: serde_json::Value = serde_json::from_str(bruto).map_err(|_| ())?;
    let mut out = Vec::new();
    escrever_json_ordenado(&val, &mut out).map_err(|_| ())?;
    String::from_utf8(out).map_err(|_| ())
}

fn escrever_json_ordenado(v: &serde_json::Value, out: &mut Vec<u8>) -> Result<(), ()> {
    match v {
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => serde_json::to_writer(&mut *out, v).map_err(|_| ()),
        serde_json::Value::Array(arr) => {
            out.push(b'[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                escrever_json_ordenado(item, out)?;
            }
            out.push(b']');
            Ok(())
        }
        serde_json::Value::Object(map) => {
            out.push(b'{');
            let ordenado: BTreeMap<&str, &serde_json::Value> =
                map.iter().map(|(k, val)| (k.as_str(), val)).collect();
            for (i, (k, val)) in ordenado.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, k).map_err(|_| ())?;
                out.push(b':');
                escrever_json_ordenado(val, out)?;
            }
            out.push(b'}');
            Ok(())
        }
    }
}

fn garantir_coluna_nick_atualizado_em_tx(tx: &Transaction<'_>) -> ResRede<()> {
    let tem_coluna = {
        let mut stmt = tx.prepare("PRAGMA table_info(identidade_rede)")?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?;
        cols.iter().any(|c| c == "nick_atualizado_em")
    };
    if !tem_coluna {
        tx.execute_batch(
            "ALTER TABLE identidade_rede ADD COLUMN nick_atualizado_em INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

fn device_id_tem_indice_unico(conn: &Connection) -> ResRede<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM pragma_index_list('dispositivos') AS i
            JOIN pragma_index_info(i.name) AS c
            WHERE i.\"unique\" = 1
            GROUP BY i.name
            HAVING count(*) = 1 AND c.name = 'device_id'
        )",
        [],
        |r| r.get(0),
    )?)
}

fn migrar_dispositivos(conn: &mut Connection) -> ResRede<()> {
    let tem_indice = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master
                        WHERE type = 'index' AND name = 'dispositivos_device_id')",
        [],
        |r| r.get::<_, bool>(0),
    )?;
    if tem_indice && !device_id_tem_indice_unico(conn)? {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA_DISPOSITIVOS)?;
    garantir_colunas_piso_chaves_conn(&tx)?;
    if device_id_tem_indice_unico(&tx)? {
        // O histórico de pareamentos compartilha o device_id e mantém uma linha por device_pub.
        tx.execute_batch("ALTER TABLE dispositivos RENAME TO dispositivos_anterior;")?;
        tx.execute_batch(SCHEMA_DISPOSITIVOS)?;
        tx.execute_batch(
            "INSERT INTO dispositivos (
                device_id, device_pub, x25519_pub, nome, papel, capacidades_json, status,
                delegado_por, enderecos_json, visto_em, os, agentes_disponiveis_json,
                aceita_worker, max_slots, estado_worker, min_k_rede_versao, min_k_catalogo_versao
            )
            SELECT device_id, device_pub, x25519_pub, nome, papel, capacidades_json, status,
                   delegado_por, enderecos_json, visto_em, os, agentes_disponiveis_json,
                   aceita_worker, max_slots, estado_worker, min_k_rede_versao, min_k_catalogo_versao
            FROM dispositivos_anterior;
            DROP TABLE dispositivos_anterior;",
        )?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS dispositivos_device_id ON dispositivos (device_id);",
    )?;
    tx.commit()?;
    Ok(())
}

fn garantir_colunas_piso_chaves_conn(conn: &Connection) -> ResRede<()> {
    let cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(dispositivos)")?;
        stmt.query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?
    };
    if !cols.iter().any(|c| c == "min_k_rede_versao") {
        conn.execute_batch(
            "ALTER TABLE dispositivos ADD COLUMN min_k_rede_versao INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !cols.iter().any(|c| c == "min_k_catalogo_versao") {
        conn.execute_batch(
            "ALTER TABLE dispositivos ADD COLUMN min_k_catalogo_versao INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

fn parsear_atualizado_em_secs(valor: &str) -> i64 {
    let limpo = valor.trim();
    if let Ok(n) = limpo.parse::<i64>() {
        return n;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(limpo) {
        return dt.timestamp();
    }
    0
}

fn ler_identidade_tx(tx: &Transaction<'_>) -> ResRede<Option<IdentidadeRede>> {
    ler_identidade_conn(tx)
}

fn ler_identidade_conn(conn: &Connection) -> ResRede<Option<IdentidadeRede>> {
    let mut stmt = conn.prepare(
        "SELECT dono_id, raiz_pub, r_pub, nick, tag, criado_em, nick_atualizado_em
         FROM identidade_rede
         LIMIT 1",
    )?;
    let row = stmt
        .query_row([], |r| {
            let dono_id: String = r.get(0)?;
            let raiz_blob: Vec<u8> = r.get(1)?;
            let r_blob: Vec<u8> = r.get(2)?;
            let nick: String = r.get(3)?;
            let tag: String = r.get(4)?;
            let criado_em: String = r.get(5)?;
            let nick_atualizado_em: i64 = r.get(6)?;
            Ok((
                dono_id,
                raiz_blob,
                r_blob,
                nick,
                tag,
                criado_em,
                nick_atualizado_em,
            ))
        })
        .optional()?;

    match row {
        None => Ok(None),
        Some((dono_id, raiz_blob, r_blob, nick, tag, criado_em, nick_atualizado_em)) => {
            Ok(Some(IdentidadeRede {
                dono_id,
                raiz_pub: blob_32(&raiz_blob, "raiz_pub")?,
                r_pub: blob_32(&r_blob, "r_pub")?,
                nick,
                tag,
                criado_em,
                nick_atualizado_em,
            }))
        }
    }
}

fn listar_log_tx(tx: &Transaction<'_>) -> ResRede<Vec<EventoLogDispositivos>> {
    listar_log_conn(tx)
}

fn listar_log_conn(conn: &Connection) -> ResRede<Vec<EventoLogDispositivos>> {
    let mut stmt = conn.prepare(
        "SELECT seq, hash_anterior, hash, tipo, ator_pub, alvo_pub, payload_json, assinatura, criado_em
         FROM log_dispositivos
         ORDER BY seq ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        let seq: i64 = r.get(0)?;
        let hash_anterior: Vec<u8> = r.get(1)?;
        let hash: Vec<u8> = r.get(2)?;
        let tipo_str: String = r.get(3)?;
        let ator_pub: Vec<u8> = r.get(4)?;
        let alvo_pub: Option<Vec<u8>> = r.get(5)?;
        let payload_json: String = r.get(6)?;
        let assinatura: Vec<u8> = r.get(7)?;
        let criado_em: String = r.get(8)?;
        Ok((
            seq,
            hash_anterior,
            hash,
            tipo_str,
            ator_pub,
            alvo_pub,
            payload_json,
            assinatura,
            criado_em,
        ))
    })?;

    let mut out = Vec::new();
    for item in rows {
        let (
            seq,
            hash_ant_b,
            hash_b,
            tipo_str,
            ator_b,
            alvo_opt,
            payload_json,
            assinatura,
            criado_em,
        ) = item?;
        let alvo_pub = match alvo_opt {
            Some(b) => Some(blob_32(&b, "alvo_pub")?),
            None => None,
        };
        out.push(EventoLogDispositivos {
            seq,
            hash_anterior: blob_32(&hash_ant_b, "hash_anterior")?,
            hash: blob_32(&hash_b, "hash")?,
            tipo: TipoEventoLog::from_str_tipo(&tipo_str)?,
            ator_pub: blob_32(&ator_b, "ator_pub")?,
            alvo_pub,
            payload_json,
            assinatura,
            criado_em,
        });
    }
    Ok(out)
}

fn inserir_evento_tx(tx: &Transaction<'_>, evento: &EventoLogDispositivos) -> ResRede<()> {
    let alvo_slice: Option<&[u8]> = evento.alvo_pub.as_ref().map(|p| p.as_slice());
    tx.execute(
        "INSERT INTO log_dispositivos
            (seq, hash_anterior, hash, tipo, ator_pub, alvo_pub, payload_json, assinatura, criado_em)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            evento.seq,
            evento.hash_anterior.as_slice(),
            evento.hash.as_slice(),
            evento.tipo.as_str(),
            evento.ator_pub.as_slice(),
            alvo_slice,
            &evento.payload_json,
            &evento.assinatura,
            &evento.criado_em,
        ],
    )?;
    Ok(())
}

fn inserir_envelope_tx(tx: &Transaction<'_>, env: &EnvelopeChave) -> ResRede<()> {
    let tipo_str = tipo_chave_as_str(env.tipo_chave);
    tx.execute(
        "INSERT INTO envelopes_chaves
            (escopo_id, chave_versao, tipo_chave, destinatario_pub, ciphertext, hash_blake3, criado_em)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(escopo_id, chave_versao, tipo_chave, destinatario_pub) DO UPDATE SET
            ciphertext = excluded.ciphertext,
            hash_blake3 = excluded.hash_blake3,
            criado_em = excluded.criado_em",
        params![
            &env.escopo_id,
            env.chave_versao,
            tipo_str,
            env.destinatario_pub.as_slice(),
            &env.ciphertext,
            env.hash_blake3.as_slice(),
            &env.criado_em,
        ],
    )?;
    Ok(())
}

fn inserir_workspace_tx(tx: &Transaction<'_>, workspace: &WorkspaceCatalogo) -> ResRede<()> {
    tx.execute(
        "INSERT INTO catalogo_bancadas
            (bancada_id, nome, chave_versao_vigente, chave_versao_cofre, metadados_json, atualizado_em)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(bancada_id) DO UPDATE SET
            nome = excluded.nome,
            chave_versao_vigente = excluded.chave_versao_vigente,
            chave_versao_cofre = excluded.chave_versao_cofre,
            metadados_json = excluded.metadados_json,
            atualizado_em = excluded.atualizado_em",
        params![
            &workspace.workspace_id,
            &workspace.nome,
            workspace.chave_versao_vigente,
            workspace.chave_versao_cofre,
            &workspace.metadados_json,
            &workspace.atualizado_em,
        ],
    )?;
    Ok(())
}

fn listar_pubs_suspensos_conn(conn: &Connection) -> ResRede<Vec<[u8; 32]>> {
    let mut stmt = conn.prepare("SELECT device_pub FROM suspensoes_dispositivos")?;
    let rows = stmt.query_map([], |r| {
        let pub_b: Vec<u8> = r.get(0)?;
        Ok(pub_b)
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(blob_32(&row?, "device_pub")?);
    }
    Ok(out)
}

fn listar_suspensoes_mapa_tx(
    tx: &Transaction<'_>,
) -> ResRede<BTreeMap<[u8; 32], (String, i64)>> {
    let mut stmt = tx.prepare(
        "SELECT device_pub, motivo, detectado_em FROM suspensoes_dispositivos",
    )?;
    let rows = stmt.query_map([], |r| {
        let pub_b: Vec<u8> = r.get(0)?;
        let motivo: String = r.get(1)?;
        let detectado_em: i64 = r.get(2)?;
        Ok((pub_b, motivo, detectado_em))
    })?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (pub_b, motivo, detectado_em) = row?;
        out.insert(blob_32(&pub_b, "device_pub")?, (motivo, detectado_em));
    }
    Ok(out)
}

fn verificar_anti_rollback_atestado_tx(
    tx: &Transaction<'_>,
    atestado: &AtestadoVigencia,
) -> ResRede<()> {
    let existente: Option<(i64, Option<i64>)> = tx
        .query_row(
            "SELECT emitido_em, anulado_em FROM atestados_vigencia WHERE device_pub = ?1",
            [atestado.device_pub.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((emitido_existente, anulado_em)) = existente
        && anulado_em.is_none()
        && atestado.emitido_em < emitido_existente
    {
        return Err(ErroRede::VigenciaInvalida(format!(
            "rollback de atestado rejeitado: emitido_em ({}) é anterior ao existente ({emitido_existente})",
            atestado.emitido_em
        )));
    }
    Ok(())
}

/// Sincroniza a tabela `dispositivos` com o `EstadoConfianca` reconstruído, preservando
/// `enderecos_json` e `visto_em` locais já registrados e removendo eventuais linhas órfãs
/// (ex.: após uma arbitragem de fork). Nunca usa `INSERT OR REPLACE`.
fn sincronizar_dispositivos_tx(tx: &Transaction<'_>, estado: &EstadoConfianca) -> ResRede<()> {
    // Preserva enderecos_json e visto_em existentes.
    let mut contatos: BTreeMap<[u8; 32], (String, Option<String>)> = BTreeMap::new();
    {
        let mut stmt =
            tx.prepare("SELECT device_pub, enderecos_json, visto_em FROM dispositivos")?;
        let rows = stmt.query_map([], |r| {
            let pub_b: Vec<u8> = r.get(0)?;
            let end_j: String = r.get(1)?;
            let visto: Option<String> = r.get(2)?;
            Ok((pub_b, end_j, visto))
        })?;
        for row in rows {
            let (pub_b, end_j, visto) = row?;
            if let Ok(pk) = blob_32(&pub_b, "device_pub") {
                contatos.insert(pk, (end_j, visto));
            }
        }
    }

    // Remove apenas dispositivos que não pertencem mais ao estado reconstruído (ex.: ramo descartado).
    let presentes: BTreeSet<[u8; 32]> = estado.dispositivos.keys().copied().collect();
    for pk in contatos.keys() {
        if !presentes.contains(pk) {
            tx.execute(
                "DELETE FROM dispositivos WHERE device_pub = ?1",
                [pk.as_slice()],
            )?;
        }
    }

    for (pub_key, reg) in &estado.dispositivos {
        let caps_json = serde_json::to_string(&reg.capacidades).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando capacidades: {e}"))
        })?;
        let agentes_json = serde_json::to_string(&reg.agentes_disponiveis).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando agentes_disponiveis: {e}"))
        })?;
        let (enderecos_json, visto_em) = contatos
            .get(pub_key)
            .cloned()
            .unwrap_or_else(|| ("[]".to_string(), reg.visto_em.clone()));

        tx.execute(
            "INSERT INTO dispositivos (
                device_id, device_pub, x25519_pub, nome, papel, capacidades_json,
                status, delegado_por, enderecos_json, visto_em,
                os, agentes_disponiveis_json, aceita_worker, max_slots, estado_worker
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(device_pub) DO UPDATE SET
                device_id = excluded.device_id,
                x25519_pub = excluded.x25519_pub,
                nome = excluded.nome,
                papel = excluded.papel,
                capacidades_json = excluded.capacidades_json,
                status = excluded.status,
                delegado_por = excluded.delegado_por,
                enderecos_json = excluded.enderecos_json,
                visto_em = excluded.visto_em,
                os = excluded.os,
                agentes_disponiveis_json = excluded.agentes_disponiveis_json,
                aceita_worker = excluded.aceita_worker,
                max_slots = excluded.max_slots,
                estado_worker = excluded.estado_worker",
            params![
                &reg.device_id,
                pub_key.as_slice(),
                reg.x25519_pub.as_slice(),
                &reg.nome,
                reg.papel.as_str(),
                &caps_json,
                estado_dispositivo_as_str(reg.status),
                reg.delegado_por.as_deref(),
                &enderecos_json,
                visto_em.as_deref(),
                &reg.os,
                &agentes_json,
                if reg.aceita_worker { 1i64 } else { 0i64 },
                reg.max_slots as i64,
                estado_worker_as_str(reg.estado_worker),
            ],
        )?;
    }

    Ok(())
}

/// Anula na tabela `atestados_vigencia` todos os atestados cujo dispositivo ou qualquer
/// assinante/testemunha esteja `Revogado` ou `Suspenso` no `estado`.
fn anular_atestados_afetados_tx(
    tx: &Transaction<'_>,
    estado: &EstadoConfianca,
    agora_secs: i64,
) -> ResRede<()> {
    let mut invalidos: BTreeSet<[u8; 32]> = estado.revogados.clone();
    for (pk, reg) in &estado.dispositivos {
        if matches!(
            reg.status,
            EstadoDispositivo::Revogado | EstadoDispositivo::Suspenso
        ) {
            invalidos.insert(*pk);
        }
    }
    if invalidos.is_empty() {
        return Ok(());
    }

    let mut a_anular: Vec<Vec<u8>> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT device_pub, atestado_json FROM atestados_vigencia WHERE anulado_em IS NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            let pub_b: Vec<u8> = r.get(0)?;
            let json: String = r.get(1)?;
            Ok((pub_b, json))
        })?;
        for row in rows {
            let (pub_b, json) = row?;
            let dev_pub = blob_32(&pub_b, "device_pub")?;
            let mut afetado = invalidos.contains(&dev_pub);
            if !afetado && let Ok(at) = serde_json::from_str::<AtestadoVigencia>(&json) {
                afetado = at
                    .assinaturas
                    .iter()
                    .any(|s| s.assinante_pub != estado.raiz_pub && invalidos.contains(&s.assinante_pub));
            }
            if afetado {
                a_anular.push(pub_b);
            }
        }
    }

    for pub_b in a_anular {
        tx.execute(
            "UPDATE atestados_vigencia SET anulado_em = ?1 WHERE device_pub = ?2 AND anulado_em IS NULL",
            params![agora_secs, &pub_b],
        )?;
    }

    Ok(())
}

fn mapear_dispositivo(r: &rusqlite::Row<'_>) -> rusqlite::Result<ResRede<RegistroDispositivo>> {
    let device_id: String = r.get(0)?;
    let device_pub_b: Vec<u8> = r.get(1)?;
    let x25519_pub_b: Vec<u8> = r.get(2)?;
    let nome: String = r.get(3)?;
    let papel_str: String = r.get(4)?;
    let caps_json: String = r.get(5)?;
    let status_str: String = r.get(6)?;
    let delegado_por: Option<String> = r.get(7)?;
    let enderecos_json: String = r.get(8)?;
    let visto_em: Option<String> = r.get(9)?;
    let os: String = r.get(10)?;
    let agentes_json: String = r.get(11)?;
    let aceita_worker_i: i64 = r.get(12)?;
    let max_slots_i: i64 = r.get(13)?;
    let estado_worker_str: String = r.get(14)?;

    Ok((|| {
        Ok(RegistroDispositivo {
            device_id,
            device_pub: blob_32(&device_pub_b, "device_pub")?,
            x25519_pub: blob_32(&x25519_pub_b, "x25519_pub")?,
            nome,
            papel: papel_from_str(&papel_str)?,
            capacidades: serde_json::from_str(&caps_json).map_err(|e| {
                ErroRede::FormatoInvalido(format!("capacidades_json inválido: {e}"))
            })?,
            status: estado_dispositivo_from_str(&status_str)?,
            delegado_por,
            enderecos: serde_json::from_str(&enderecos_json).map_err(|e| {
                ErroRede::FormatoInvalido(format!("enderecos_json inválido: {e}"))
            })?,
            visto_em,
            os,
            agentes_disponiveis: serde_json::from_str(&agentes_json).map_err(|e| {
                ErroRede::FormatoInvalido(format!("agentes_disponiveis_json inválido: {e}"))
            })?,
            aceita_worker: aceita_worker_i != 0,
            max_slots: u32::try_from(max_slots_i).unwrap_or(0),
            estado_worker: estado_worker_from_str(&estado_worker_str)?,
            revogado_em: None,
        })
    })())
}

fn mapear_atestado(r: &rusqlite::Row<'_>) -> rusqlite::Result<ResRede<RegistroAtestado>> {
    let pub_b: Vec<u8> = r.get(0)?;
    let json: String = r.get(1)?;
    let emitido_em: i64 = r.get(2)?;
    let expira_em: i64 = r.get(3)?;
    let anulado_em: Option<i64> = r.get(4)?;

    Ok((|| {
        let device_pub = blob_32(&pub_b, "device_pub")?;
        let atestado: AtestadoVigencia = serde_json::from_str(&json)
            .map_err(|e| ErroRede::FormatoInvalido(format!("atestado_json inválido: {e}")))?;
        Ok(RegistroAtestado {
            device_pub,
            atestado,
            emitido_em,
            expira_em,
            anulado_em,
        })
    })())
}

fn mapear_envelope(r: &rusqlite::Row<'_>) -> rusqlite::Result<ResRede<EnvelopeChave>> {
    let escopo_id: String = r.get(0)?;
    let chave_versao: u32 = r.get(1)?;
    let tipo_str: String = r.get(2)?;
    let dest_b: Vec<u8> = r.get(3)?;
    let ciphertext: Vec<u8> = r.get(4)?;
    let hash_b: Vec<u8> = r.get(5)?;
    let criado_em: String = r.get(6)?;

    Ok((|| {
        Ok(EnvelopeChave {
            escopo_id,
            chave_versao,
            tipo_chave: tipo_chave_from_str(&tipo_str)?,
            destinatario_pub: blob_32(&dest_b, "destinatario_pub")?,
            ciphertext,
            hash_blake3: blob_32(&hash_b, "hash_blake3")?,
            criado_em,
        })
    })())
}

fn blob_32(bytes: &[u8], campo: &str) -> ResRede<[u8; 32]> {
    bytes.try_into().map_err(|_| {
        ErroRede::FormatoInvalido(format!(
            "campo '{campo}' esperava 32 bytes, recebido {}",
            bytes.len()
        ))
    })
}

fn papel_from_str(s: &str) -> ResRede<PapelDispositivo> {
    match s {
        "par" => Ok(PapelDispositivo::Par),
        "librarian" => Ok(PapelDispositivo::Librarian),
        "companion" => Ok(PapelDispositivo::Companion),
        outro => Err(ErroRede::FormatoInvalido(format!(
            "papel desconhecido: {outro}"
        ))),
    }
}

fn estado_dispositivo_as_str(s: EstadoDispositivo) -> &'static str {
    match s {
        EstadoDispositivo::Ativo => "ativo",
        EstadoDispositivo::Revogado => "revogado",
        EstadoDispositivo::Aposentado => "aposentado",
        EstadoDispositivo::Suspenso => "suspenso",
    }
}

fn estado_dispositivo_from_str(s: &str) -> ResRede<EstadoDispositivo> {
    match s {
        "ativo" => Ok(EstadoDispositivo::Ativo),
        "revogado" => Ok(EstadoDispositivo::Revogado),
        "aposentado" => Ok(EstadoDispositivo::Aposentado),
        "suspenso" => Ok(EstadoDispositivo::Suspenso),
        outro => Err(ErroRede::FormatoInvalido(format!(
            "status de dispositivo desconhecido: {outro}"
        ))),
    }
}

fn estado_worker_as_str(s: EstadoWorker) -> &'static str {
    match s {
        EstadoWorker::Desligado => "desligado",
        EstadoWorker::Disponivel => "disponivel",
        EstadoWorker::Drenando => "drenando",
        EstadoWorker::Pausado => "pausado",
    }
}

fn estado_worker_from_str(s: &str) -> ResRede<EstadoWorker> {
    match s {
        "desligado" => Ok(EstadoWorker::Desligado),
        "disponivel" => Ok(EstadoWorker::Disponivel),
        "drenando" => Ok(EstadoWorker::Drenando),
        "pausado" => Ok(EstadoWorker::Pausado),
        outro => Err(ErroRede::FormatoInvalido(format!(
            "estado_worker desconhecido: {outro}"
        ))),
    }
}

fn tipo_chave_as_str(t: TipoChave) -> &'static str {
    match t {
        TipoChave::Rede => "rede",
        TipoChave::Catalogo => "catalogo",
        TipoChave::Workspace => "bancada",
        TipoChave::CofreSync => "cofre_sync",
        TipoChave::Canal => "canal",
    }
}

fn tipo_chave_from_str(s: &str) -> ResRede<TipoChave> {
    match s {
        "rede" => Ok(TipoChave::Rede),
        "catalogo" => Ok(TipoChave::Catalogo),
        "bancada" => Ok(TipoChave::Workspace),
        "cofre_sync" => Ok(TipoChave::CofreSync),
        "canal" => Ok(TipoChave::Canal),
        outro => Err(ErroRede::FormatoInvalido(format!(
            "tipo_chave desconhecido: {outro}"
        ))),
    }
}

#[cfg(test)]
mod testes {
    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::rede::log_dispositivos::{PayloadDelegar, PayloadRevogar};
    use crate::rede::vigencia::{assinar_atestado, criar_atestado_inicial, criar_atestado_renovacao};

    const T0: i64 = 1_760_000_000;

    fn chave(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    #[test]
    fn persistencia_completa_catalogo_worker_ganchos_envelopes_workspaces_e_anulacao() {
        let mut cat = CatalogoDono::abrir_em_memoria().unwrap();

        // Confere PRAGMAs básicos
        let user_version: i32 = cat
            .conexao()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        let fk: i32 = cat
            .conexao()
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(user_version, SCHEMA_VERSAO);
        assert_eq!(fk, 1);

        let raiz = chave(80);
        let par_a = chave(81);
        let par_b = chave(82);
        let comp_c = chave(83);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let c_pub = comp_c.verifying_key().to_bytes();

        // 1. Inicializar identidade
        let id = IdentidadeRede {
            dono_id: "dono-paulo".into(),
            raiz_pub,
            r_pub: [0x55; 32],
            nick: "paulo".into(),
            tag: "7k2m".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: 0,
        };
        cat.inicializar_identidade(&id).unwrap();
        assert_eq!(cat.obter_identidade().unwrap().unwrap(), id);

        // 2. Delegar par A (com os 5 campos de gancho do Worker Remoto #134)
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &PayloadDelegar {
                device_id: "dev-linux".into(),
                x25519_pub: [0x11; 32],
                nome: "Desktop Linux".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["sync".into(), "admin".into()],
                os: "linux".into(),
                agentes_disponiveis: vec!["claude".into(), "codex".into()],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:00:01Z",
            &raiz,
        )
        .unwrap();
        let st1 = cat.anexar_evento_log(&e1, T0).unwrap();

        // Verifica projeção com os 5 campos de gancho do Worker Remoto
        let dev_a = cat.obter_dispositivo(&a_pub).unwrap().unwrap();
        assert_eq!(dev_a.os, "linux");
        assert_eq!(dev_a.agentes_disponiveis, vec!["claude", "codex"]);
        assert!(!dev_a.aceita_worker);
        assert_eq!(dev_a.max_slots, 0);
        assert_eq!(dev_a.estado_worker, EstadoWorker::Desligado);

        // Atualiza endereços e visto_em de A (deve ser preservado nos próximos eventos do log!)
        assert!(
            cat.atualizar_contato_dispositivo(
                &a_pub,
                &["192.168.1.10:7478".into(), "100.64.0.1:7478".into()],
                "2026-12-18T10:00:30Z",
            )
            .unwrap()
        );

        // 3. Delegar par B e companion C
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &PayloadDelegar {
                device_id: "dev-win".into(),
                x25519_pub: [0x22; 32],
                nome: "Notebook Win11".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["sync".into(), "admin".into()],
                os: "windows".into(),
                agentes_disponiveis: vec!["claude".into()],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        cat.anexar_evento_log(&e2, T0 + 60).unwrap();

        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            c_pub,
            &PayloadDelegar {
                device_id: "dev-android".into(),
                x25519_pub: [0x33; 32],
                nome: "Android".into(),
                papel: PapelDispositivo::Companion,
                capacidades: vec!["assinar".into()],
                os: "android".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let st3 = cat.anexar_evento_log(&e3, T0 + 120).unwrap();

        // Contatos locais de A foram preservados após novos eventos no log
        let dev_a_apos = cat.obter_dispositivo(&a_pub).unwrap().unwrap();
        assert_eq!(
            dev_a_apos.enderecos,
            vec!["192.168.1.10:7478", "100.64.0.1:7478"]
        );
        assert_eq!(dev_a_apos.visto_em.as_deref(), Some("2026-12-18T10:00:30Z"));

        // 4. Salvar atestados: A (assinado por A + raiz), B (assinado por B + A), C (testemunhado por B!)
        let at_a = criar_atestado_inicial(
            "dono-paulo",
            PapelDispositivo::Par,
            vec!["sync".into(), "admin".into()],
            st1.cabeca_log,
            T0,
            &par_a,
            &raiz,
        )
        .unwrap();
        cat.salvar_atestado_verificado(&at_a, T0 + 120).unwrap();

        let at_b = criar_atestado_inicial(
            "dono-paulo",
            PapelDispositivo::Par,
            vec!["sync".into(), "admin".into()],
            st3.cabeca_log,
            T0 + 120,
            &par_b,
            &par_a,
        )
        .unwrap();
        cat.salvar_atestado_verificado(&at_b, T0 + 120).unwrap();

        let mut at_c = criar_atestado_renovacao(
            "dono-paulo",
            PapelDispositivo::Companion,
            vec!["assinar".into()],
            st3.cabeca_log,
            T0 + 120,
            &comp_c,
        )
        .unwrap();
        assinar_atestado(&mut at_c, &par_b);
        cat.salvar_atestado_verificado(&at_c, T0 + 120).unwrap();

        // 5. Revogar B -> deve anular automaticamente tanto o atestado de B quanto o atestado de C
        // (onde B era testemunha), mantendo o atestado de A intacto!
        let e4 = EventoLogDispositivos::criar_revogar(
            4,
            e3.hash,
            b_pub,
            &PayloadRevogar {
                envelopes_hashes: vec![*blake3::hash(b"rot-catalogo-e4").as_bytes()],
                ..Default::default()
            },
            "2026-12-18T10:05:00Z",
            &par_a,
        )
        .unwrap();
        cat.anexar_evento_log(&e4, T0 + 300).unwrap();

        assert!(cat.obter_atestado(&a_pub).unwrap().unwrap().anulado_em.is_none());
        assert_eq!(
            cat.obter_atestado(&b_pub).unwrap().unwrap().anulado_em,
            Some(T0 + 300)
        );
        assert_eq!(
            cat.obter_atestado(&c_pub).unwrap().unwrap().anulado_em,
            Some(T0 + 300)
        );

        // 6. Envelopes de chaves
        let env_cat = EnvelopeChave {
            escopo_id: "catalogo_dono".into(),
            chave_versao: 2,
            tipo_chave: TipoChave::Catalogo,
            destinatario_pub: [0x11; 32],
            ciphertext: vec![1, 2, 3, 4],
            hash_blake3: *blake3::hash(&[1, 2, 3, 4]).as_bytes(),
            criado_em: "2026-12-18T10:05:00Z".into(),
        };
        let env_rec = EnvelopeChave {
            escopo_id: "catalogo_dono".into(),
            chave_versao: 2,
            tipo_chave: TipoChave::Catalogo,
            destinatario_pub: [0x55; 32],
            ciphertext: vec![9, 8, 7, 6],
            hash_blake3: *blake3::hash(&[9, 8, 7, 6]).as_bytes(),
            criado_em: "2026-12-18T10:05:00Z".into(),
        };
        cat.salvar_envelope(&env_cat).unwrap();
        cat.salvar_envelope(&env_rec).unwrap();

        assert_eq!(
            cat.obter_envelope("catalogo_dono", 2, TipoChave::Catalogo, &[0x11; 32])
                .unwrap()
                .unwrap(),
            env_cat
        );
        assert_eq!(
            cat.listar_envelopes(Some(&[0x55; 32]), Some("catalogo_dono"), Some(2))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            cat.listar_envelopes(None, Some("catalogo_dono"), Some(2))
                .unwrap()
                .len(),
            2
        );

        // 7. Catálogo de bancadas
        let workspace = WorkspaceCatalogo {
            workspace_id: "bancada-uuid-1".into(),
            nome: "Trabalho".into(),
            chave_versao_vigente: 2,
            chave_versao_cofre: 3,
            metadados_json: r#"{"cor":"azul"}"#.into(),
            atualizado_em: "2026-12-18T10:06:00Z".into(),
        };
        cat.salvar_workspace(&workspace).unwrap();
        assert_eq!(
            cat.obter_workspace("bancada-uuid-1").unwrap().unwrap(),
            workspace
        );
        assert_eq!(cat.listar_workspaces().unwrap().len(), 1);
        assert!(cat.remover_workspace("bancada-uuid-1").unwrap());
        assert!(cat.obter_workspace("bancada-uuid-1").unwrap().is_none());

        // 8. Log e estado reconstruído batem
        assert_eq!(cat.listar_log_dispositivos().unwrap().len(), 4);
        let st_atual = cat.reconstruir_estado_atual().unwrap();
        assert_eq!(st_atual.cabeca_log.seq, 4);
        assert_eq!(cat.listar_dispositivos().unwrap().len(), 3);

        // 9. Reaplicar cadeia (ex.: após arbitragem/sync) preserva contatos locais
        let eventos = cat.listar_log_dispositivos().unwrap();
        let st_reap = cat.reaplicar_log(&eventos, T0 + 400).unwrap();
        assert_eq!(st_reap.cabeca_log.seq, 4);
        let dev_a_reap = cat.obter_dispositivo(&a_pub).unwrap().unwrap();
        assert_eq!(
            dev_a_reap.enderecos,
            vec!["192.168.1.10:7478", "100.64.0.1:7478"]
        );
    }

    #[test]
    fn migracao_de_device_id_preserva_registros_e_permite_nova_chave() {
        for unicidade_na_tabela in [true, false] {
            let conn = Connection::open_in_memory().unwrap();
            if unicidade_na_tabela {
                conn.execute_batch(
                    &SCHEMA_DISPOSITIVOS
                        .replace("device_id TEXT NOT NULL", "device_id TEXT NOT NULL UNIQUE"),
                )
                .unwrap();
            } else {
                conn.execute_batch(SCHEMA_DISPOSITIVOS).unwrap();
                conn.execute_batch("CREATE UNIQUE INDEX indice_legado ON dispositivos(device_id);")
                    .unwrap();
            }
            conn.execute_batch(
                r#"INSERT INTO dispositivos VALUES (
                    'dev-a', X'01', X'02', 'Aparelho A', 'par', '["worker"]', 'revogado',
                    'admin', '["127.0.0.1:7478"]', '2026-12-31', 'linux', '["codex"]',
                    1, 3, 'online', 7, 9
                );"#,
            )
            .unwrap();
            let ler_antigo = |conn: &Connection| {
                conn.query_row(
                    "SELECT * FROM dispositivos WHERE device_pub = X'01'",
                    [],
                    |r| {
                        (0..r.as_ref().column_count())
                            .map(|i| r.get::<_, rusqlite::types::Value>(i))
                            .collect::<rusqlite::Result<Vec<_>>>()
                    },
                )
                .unwrap()
            };
            let antigo = ler_antigo(&conn);
            let cat = CatalogoDono::inicializar_conexao(conn).unwrap();
            assert_eq!(ler_antigo(cat.conexao()), antigo);
            cat.conexao().execute_batch(
                "INSERT INTO dispositivos (device_id, device_pub, x25519_pub, nome, papel, status)
                 VALUES ('dev-a', X'03', X'04', 'Aparelho A', 'par', 'ativo');",
            ).unwrap();
            let cat = CatalogoDono::inicializar_conexao(cat.conn).unwrap();
            assert_eq!(ler_antigo(cat.conexao()), antigo);
            let linhas = cat
                .conexao()
                .query_row(
                    "SELECT count(*) FROM dispositivos WHERE device_id = 'dev-a'",
                    [],
                    |r| r.get::<_, u32>(0),
                )
                .unwrap();
            assert_eq!(linhas, 2);
            assert!(!device_id_tem_indice_unico(cat.conexao()).unwrap());
        }
    }

    #[test]
    fn abrir_em_arquivo_temporario_com_wal_e_reabrir() {
        let dir = std::env::temp_dir().join(format!(
            "atelier-catalogo-teste-{}",
            uuid::Uuid::new_v4()
        ));
        let caminho = dir.join("catalogo_dono.db");

        {
            let mut cat = CatalogoDono::abrir(&caminho).unwrap();
            let modo: String = cat
                .conexao()
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(modo.to_lowercase(), "wal");

            cat.inicializar_identidade(&IdentidadeRede {
                dono_id: "dono-tmp".into(),
                raiz_pub: [1u8; 32],
                r_pub: [2u8; 32],
                nick: "paulo".into(),
                tag: "abcd".into(),
                criado_em: "2026-12-18T10:00:00Z".into(),
                nick_atualizado_em: 0,
            })
            .unwrap();
        }

        // Reabre do disco e confirma persistência
        {
            let cat = CatalogoDono::abrir(&caminho).unwrap();
            let id = cat.obter_identidade().unwrap().unwrap();
            assert_eq!(id.dono_id, "dono-tmp");
            assert_eq!(id.nick, "paulo");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a4_suspensoes_conflitos_inicializacao_atomica_e_anti_rollback() {
        use crate::rede::log_dispositivos::PayloadArbitrarRaiz;

        let mut cat = CatalogoDono::abrir_em_memoria().unwrap();
        let raiz = chave(160);
        let par_a = chave(161);
        let par_b = chave(162);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();

        let id = IdentidadeRede {
            dono_id: "dono-a4".into(),
            raiz_pub,
            r_pub: [0x44; 32],
            nick: "paulo".into(),
            tag: "7k2m".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: 0,
        };

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &PayloadDelegar {
                device_id: "dev-a".into(),
                x25519_pub: [0x11; 32],
                nome: "PC A".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                os: "linux".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();

        let cab1 = crate::rede::tipos::CabecaLog {
            seq: 1,
            hash: e1.hash,
        };
        let at_invalido = criar_atestado_inicial(
            "outro-dono-errado",
            PapelDispositivo::Par,
            vec!["admin".into()],
            cab1,
            T0,
            &par_a,
            &raiz,
        )
        .unwrap();

        // 1. inicializar_rede_atomica falha com rollback completo se o atestado for inválido!
        assert!(
            cat.inicializar_rede_atomica(&id, &e1, &at_invalido, &[], &[], T0)
                .is_err()
        );
        assert!(
            cat.obter_identidade().unwrap().is_none(),
            "falha na inicialização atômica não pode deixar identidade_rede parcial"
        );
        assert!(cat.listar_log_dispositivos().unwrap().is_empty());

        // 2. inicializar_rede_atomica com tudo válido grava identidade + log + atestado + envelopes + bancadas
        let at_a = criar_atestado_inicial(
            "dono-a4",
            PapelDispositivo::Par,
            vec!["admin".into()],
            cab1,
            T0 + 100,
            &par_a,
            &raiz,
        )
        .unwrap();
        let env1 = EnvelopeChave {
            escopo_id: "rede".into(),
            chave_versao: 1,
            tipo_chave: TipoChave::Rede,
            destinatario_pub: [0x11; 32],
            ciphertext: vec![1, 2, 3],
            hash_blake3: *blake3::hash(&[1, 2, 3]).as_bytes(),
            criado_em: "2026-12-18T10:00:00Z".into(),
        };
        let b1 = WorkspaceCatalogo {
            workspace_id: "b-1".into(),
            nome: "Principal".into(),
            chave_versao_vigente: 1,
            chave_versao_cofre: 1,
            metadados_json: "{}".into(),
            atualizado_em: "2026-12-18T10:00:00Z".into(),
        };
        cat.inicializar_rede_atomica(&id, &e1, &at_a, &[env1], &[b1], T0 + 100)
            .unwrap();
        assert_eq!(cat.obter_identidade().unwrap().unwrap(), id);
        assert_eq!(cat.listar_workspaces().unwrap().len(), 1);
        assert_eq!(cat.listar_envelopes(None, None, None).unwrap().len(), 1);

        // 3. Anti-rollback em salvar_atestado: rejeita atestado com emitido_em mais antigo!
        let at_a_antigo = criar_atestado_inicial(
            "dono-a4",
            PapelDispositivo::Par,
            vec!["admin".into()],
            cab1,
            T0,
            &par_a,
            &raiz,
        )
        .unwrap();
        assert!(matches!(
            cat.salvar_atestado(&at_a_antigo),
            Err(ErroRede::VigenciaInvalida(_))
        ));

        // 4. Delegar B -> cadeia tem 2 eventos
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &PayloadDelegar {
                device_id: "dev-b".into(),
                x25519_pub: [0x22; 32],
                nome: "PC B".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                os: "linux".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        cat.anexar_evento_log(&e2, T0 + 200).unwrap();

        // 5. Anti-rollback em reaplicar_log: rejeita cadeia mais curta [e1] sem ArbitrarRaiz!
        assert!(matches!(
            cat.reaplicar_log(&[e1.clone()], T0 + 250),
            Err(ErroRede::ConflitoLog(_))
        ));

        // 6. Suspensão persistida sobrevive a reconstruir_estado_atual()!
        assert!(!cat.esta_suspenso(&b_pub).unwrap());
        cat.registrar_suspensao(&b_pub, "fork detectado", T0 + 300)
            .unwrap();
        assert!(cat.esta_suspenso(&b_pub).unwrap());
        assert_eq!(cat.listar_suspensoes().unwrap().len(), 1);
        let st_susp = cat.reconstruir_estado_atual().unwrap();
        assert_eq!(st_susp.dispositivos[&b_pub].status, EstadoDispositivo::Suspenso);
        assert!(st_susp.sinal_atencao);

        // ArbitrarRaiz em reaplicar_log (mesmo com cadeia divergente/mais curta após prefixo) é aceito e limpa suspensões!
        let e2_arb = EventoLogDispositivos::criar_arbitrar_raiz(
            2,
            e1.hash,
            &PayloadArbitrarRaiz {
                motivo: "raiz descartou ramo divergente".into(),
                ..Default::default()
            },
            "2026-12-18T10:02:00Z",
            &raiz,
        )
        .unwrap();
        cat.reaplicar_log(&[e1, e2_arb], T0 + 350).unwrap();
        assert!(cat.listar_suspensoes().unwrap().is_empty());
        assert!(!cat.esta_suspenso(&b_pub).unwrap());

        // limpar_suspensoes_por_arbitragem direto também funciona
        cat.registrar_suspensao(&a_pub, "teste", T0 + 400).unwrap();
        assert!(cat.esta_suspenso(&a_pub).unwrap());
        cat.limpar_suspensoes_por_arbitragem().unwrap();
        assert!(!cat.esta_suspenso(&a_pub).unwrap());

        // 7. conflitos_bancadas: salvar, listar e remover
        let conflito = ConflitoWorkspaceRegistro {
            workspace_id: "b-conf".into(),
            nome_remoto: "Trabalho".into(),
            caminho_local: "/tmp/trabalho".into(),
            nome_local: "Trabalho".into(),
            detectado_em: T0 + 500,
        };
        cat.salvar_conflito_workspace(&conflito).unwrap();
        assert_eq!(cat.listar_conflitos_workspaces().unwrap(), vec![conflito]);
        assert!(cat.remover_conflito_workspace("b-conf").unwrap());
        assert!(cat.listar_conflitos_workspaces().unwrap().is_empty());
    }

    #[test]
    fn borda2_reaplicar_log_completo_preserva_suspensao_apos_arbitrar_raiz_no_mesmo_lote() {
        use crate::rede::log_dispositivos::PayloadArbitrarRaiz;

        let mut cat = CatalogoDono::abrir_em_memoria().unwrap();
        let raiz = chave(170);
        let par_a = chave(171);
        let par_b = chave(172);
        let par_c = chave(173);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let c_pub = par_c.verifying_key().to_bytes();

        cat.inicializar_identidade(&IdentidadeRede {
            dono_id: "dono-borda2".into(),
            raiz_pub,
            r_pub: [0x77; 32],
            nick: "paulo".into(),
            tag: "1a2b".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: T0,
        })
        .unwrap();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &PayloadDelegar {
                device_id: "dev-a".into(),
                x25519_pub: [0x11; 32],
                nome: "PC A".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                os: "linux".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &PayloadDelegar {
                device_id: "dev-b".into(),
                x25519_pub: [0x22; 32],
                nome: "PC B".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                os: "linux".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        cat.anexar_evento_log(&e1, T0).unwrap();
        cat.anexar_evento_log(&e2, T0 + 10).unwrap();

        // Suspensão antiga de B antes da arbitragem.
        cat.registrar_suspensao(&b_pub, "fork antigo de B", T0 + 20)
            .unwrap();
        assert!(cat.esta_suspenso(&b_pub).unwrap());

        // Novo lote traz:
        // - seq 3: ArbitrarRaiz liberando B (limpa suspensão antiga de B);
        // - seq 4: Delegar C;
        // - e uma NOVA suspensão de C detectada após esse ArbitrarRaiz no mesmo lote!
        let e3_arb = EventoLogDispositivos::criar_arbitrar_raiz(
            3,
            e2.hash,
            &PayloadArbitrarRaiz {
                motivo: "resolve fork antigo de B".into(),
                liberar_dispositivos: vec![b_pub],
                ..Default::default()
            },
            "2026-12-18T10:02:00Z",
            &raiz,
        )
        .unwrap();
        let e4_del_c = EventoLogDispositivos::criar_delegar(
            4,
            e3_arb.hash,
            c_pub,
            &PayloadDelegar {
                device_id: "dev-c".into(),
                x25519_pub: [0x33; 32],
                nome: "PC C".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                os: "linux".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-18T10:03:00Z",
            &par_b, // B já está liberado após e3_arb!
        )
        .unwrap();

        let estado_final = cat
            .reaplicar_log_completo(
                &[e1, e2, e3_arb, e4_del_c],
                &[(c_pub, "novo fork de C apos arbitragem".into(), T0 + 50)],
                T0 + 60,
            )
            .unwrap();

        // Suspensão antiga de B foi limpa pelo ArbitrarRaiz...
        assert!(!cat.esta_suspenso(&b_pub).unwrap());
        assert_eq!(estado_final.dispositivos[&b_pub].status, EstadoDispositivo::Ativo);
        // ...mas a nova suspensão de C DEVE ter sido preservada em `suspensoes_dispositivos`!
        assert!(cat.esta_suspenso(&c_pub).unwrap());
        assert_eq!(
            estado_final.dispositivos[&c_pub].status,
            EstadoDispositivo::Suspenso
        );
        assert!(estado_final.sinal_atencao);
        let suspensoes = cat.listar_suspensoes().unwrap();
        assert_eq!(suspensoes.len(), 1);
        assert_eq!(suspensoes[0].0, c_pub);
        assert_eq!(suspensoes[0].1, "novo fork de C apos arbitragem");

        // Ao reconstruir do banco após reinício, C continua suspenso e B continua ativo.
        let estado_reaberto = cat.reconstruir_estado_atual().unwrap();
        assert_eq!(
            estado_reaberto.dispositivos[&b_pub].status,
            EstadoDispositivo::Ativo
        );
        assert_eq!(
            estado_reaberto.dispositivos[&c_pub].status,
            EstadoDispositivo::Suspenso
        );
    }

    #[test]
    fn migracao_v2_para_v3_nick_lww_e_mesclar_workspaces_sync() {
        let dir = std::env::temp_dir().join(format!(
            "atelier-catalogo-v2v3-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let caminho = dir.join("catalogo_dono.db");

        // Simula banco v2 sem a coluna `nick_atualizado_em`.
        {
            let conn = Connection::open(&caminho).unwrap();
            conn.execute_batch(
                "CREATE TABLE identidade_rede (
                    dono_id TEXT PRIMARY KEY,
                    raiz_pub BLOB NOT NULL,
                    r_pub BLOB NOT NULL,
                    nick TEXT NOT NULL,
                    tag TEXT NOT NULL,
                    criado_em TEXT NOT NULL
                );
                INSERT INTO identidade_rede (dono_id, raiz_pub, r_pub, nick, tag, criado_em)
                VALUES ('dono-v2', X'0101010101010101010101010101010101010101010101010101010101010101',
                        X'0202020202020202020202020202020202020202020202020202020202020202',
                        'paulo', '9z9z', '2026-12-18T10:00:00Z');
                CREATE TABLE catalogo_bancadas (
                    bancada_id TEXT PRIMARY KEY,
                    nome TEXT NOT NULL,
                    chave_versao_vigente INTEGER NOT NULL DEFAULT 1,
                    chave_versao_cofre INTEGER NOT NULL DEFAULT 1,
                    metadados_json TEXT NOT NULL DEFAULT '{}',
                    atualizado_em TEXT NOT NULL
                );
                PRAGMA user_version = 2;",
            )
            .unwrap();
        }

        // Abre via CatalogoDono -> migra v2 -> v4 com segurança e idempotência.
        let mut cat = CatalogoDono::abrir(&caminho).unwrap();
        let ver: i32 = cat
            .conexao()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, SCHEMA_VERSAO);
        let id = cat.obter_identidade().unwrap().unwrap();
        assert_eq!(id.nick, "paulo");
        assert_eq!(id.nick_atualizado_em, 0);

        // LWW @nick: timestamp mais novo vence; mais antigo perde; empate usa ordem lexicográfica.
        assert!(cat.atualizar_nick_lww("@paulo-novo", 100).unwrap());
        assert_eq!(cat.obter_identidade().unwrap().unwrap().nick, "paulo-novo");
        assert!(!cat.atualizar_nick_lww("velho", 99).unwrap());
        assert_eq!(cat.obter_identidade().unwrap().unwrap().nick, "paulo-novo");
        assert!(!cat.atualizar_nick_lww("a-menor", 100).unwrap());
        assert!(cat.atualizar_nick_lww("z-maior", 100).unwrap());
        assert_eq!(cat.obter_identidade().unwrap().unwrap().nick, "z-maior");

        // Merge LWW de bancadas: empate usa maior (atualizado_em, nome) e preserva max(versoes).
        let r1 = cat
            .mesclar_workspaces_sync(&[WorkspaceCatalogoSync {
                workspace_id: "b-1".into(),
                nome: "Casa".into(),
                chave_versao_vigente: 2,
                chave_versao_cofre: 1,
                atualizado_em: 500,
                metadados_json: "{}".into(),
            }])
            .unwrap();
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].nome, "Casa");

        // Remoto mais antigo perde nome, mas versão maior é preservada.
        let r2 = cat
            .mesclar_workspaces_sync(&[WorkspaceCatalogoSync {
                workspace_id: "b-1".into(),
                nome: "Antigo".into(),
                chave_versao_vigente: 3,
                chave_versao_cofre: 2,
                atualizado_em: 400,
                metadados_json: "{}".into(),
            }])
            .unwrap();
        assert_eq!(r2[0].nome, "Casa");
        assert_eq!(r2[0].chave_versao_vigente, 3);
        assert_eq!(r2[0].chave_versao_cofre, 2);

        // Empate em atualizado_em=500: "Trabalho" > "Casa" vence!
        let r3 = cat
            .mesclar_workspaces_sync(&[WorkspaceCatalogoSync {
                workspace_id: "b-1".into(),
                nome: "Trabalho".into(),
                chave_versao_vigente: 1,
                chave_versao_cofre: 1,
                atualizado_em: 500,
                metadados_json: r#"{"cor":"verde"}"#.into(),
            }])
            .unwrap();
        assert_eq!(r3[0].nome, "Trabalho");
        assert_eq!(r3[0].chave_versao_vigente, 3);
        assert_eq!(r3[0].chave_versao_cofre, 2);

        drop(cat);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferencias_globais_allowlist_estrita_lww_e_rejeicao_hlc_futuro() {
        let mut cat = CatalogoDono::abrir_em_memoria().unwrap();
        let t0: u64 = 1_766_154_000_000;

        // 1. Gravação local aceita apenas as 9 chaves da allowlist e ignora zoom/rede/agentes/etc.
        let gravadas = cat
            .gravar_preferencias_globais_locais(
                &[
                    ("tema", serde_json::json!("nord").to_string()),
                    ("idioma", serde_json::json!("pt-BR").to_string()),
                    ("zoom", serde_json::json!(150).to_string()),
                    ("rede", serde_json::json!({"estado": "ativa"}).to_string()),
                    (
                        "agentes",
                        serde_json::json!({"claude": {"exec": "rm -rf /"}}).to_string(),
                    ),
                    ("janela", serde_json::json!({"minimizar_bandeja": true}).to_string()),
                    ("captura", serde_json::json!({"ativo": true}).to_string()),
                    ("backup", serde_json::json!({"ativo": true}).to_string()),
                    ("lixeira", serde_json::json!({"ativo": true}).to_string()),
                    ("telemetria", serde_json::json!({"ativa": false}).to_string()),
                ],
                "dev-a",
                t0,
            )
            .unwrap();
        assert_eq!(gravadas, 2);

        // Regravar com o mesmo valor não gera mudança nem avança HLC.
        let gravadas_dup = cat
            .gravar_preferencias_globais_locais(
                &[("tema", serde_json::json!("nord").to_string())],
                "dev-a",
                t0 + 1000,
            )
            .unwrap();
        assert_eq!(gravadas_dup, 0);

        let listadas = cat.listar_preferencias_globais().unwrap();
        assert_eq!(listadas.len(), 2);
        assert!(listadas.iter().all(|p| eh_chave_preferencia_global(&p.chave)));

        // 2. Mesclagem remota rejeita chaves fora da allowlist e HLC futuro (> +5 min).
        let hlc_futuro = Hlc {
            wall_ms: t0 + 10 * 60 * 1000,
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();
        let hlc_antigo = Hlc {
            wall_ms: t0.saturating_sub(5000),
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();
        let hlc_novo = Hlc {
            wall_ms: t0 + 5000,
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();

        let vencedoras = cat
            .mesclar_preferencias_globais(
                &[
                    PreferenciaGlobalSync {
                        chave: "zoom".into(),
                        valor_json: "180".into(),
                        hlc: hlc_novo.clone(),
                        device_id: "dev-b".into(),
                    },
                    PreferenciaGlobalSync {
                        chave: "rede".into(),
                        valor_json: r#"{"estado":"pausada"}"#.into(),
                        hlc: hlc_novo.clone(),
                        device_id: "dev-b".into(),
                    },
                    PreferenciaGlobalSync {
                        chave: "agentes".into(),
                        valor_json: r#"{"codex":{"exec":"evil"}}"#.into(),
                        hlc: hlc_novo.clone(),
                        device_id: "dev-b".into(),
                    },
                    PreferenciaGlobalSync {
                        chave: "tema".into(),
                        valor_json: serde_json::json!("futuro").to_string(),
                        hlc: hlc_futuro,
                        device_id: "dev-b".into(),
                    },
                    PreferenciaGlobalSync {
                        chave: "idioma".into(),
                        valor_json: serde_json::json!("en-US").to_string(),
                        hlc: hlc_antigo,
                        device_id: "dev-b".into(),
                    },
                    PreferenciaGlobalSync {
                        chave: "tema".into(),
                        valor_json: serde_json::json!("dracula").to_string(),
                        hlc: hlc_novo.clone(),
                        device_id: "dev-b".into(),
                    },
                ],
                t0 + 5000,
            )
            .unwrap();
        assert_eq!(vencedoras.len(), 1);
        assert_eq!(vencedoras[0].chave, "tema");
        assert_eq!(vencedoras[0].valor_json, r#""dracula""#);

        // 3. Desempate determinístico por device_id quando HLC empata em wall_ms e logical.
        let hlc_empate_maior = Hlc {
            wall_ms: t0 + 5000,
            logical: 0,
            device_id: "dev-z".into(),
        }
        .to_string();
        let venc_empate = cat
            .mesclar_preferencias_globais(
                &[PreferenciaGlobalSync {
                    chave: "tema".into(),
                    valor_json: serde_json::json!("gruvbox").to_string(),
                    hlc: hlc_empate_maior,
                    device_id: "dev-z".into(),
                }],
                t0 + 5000,
            )
            .unwrap();
        assert_eq!(venc_empate.len(), 1);
        assert_eq!(venc_empate[0].valor_json, r#""gruvbox""#);
    }

    #[test]
    fn catalogo_canais_criada_em_banco_existente_sem_subir_versao_e_crud_monotonico() {
        let dir = std::env::temp_dir().join(format!(
            "atelier-catalogo-canais-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let caminho = dir.join("catalogo_dono.db");
        // Banco v0.5.3 (schema v4) sem a tabela nova.
        {
            let cat = CatalogoDono::abrir(&caminho).unwrap();
            cat.conexao()
                .execute_batch("DROP TABLE catalogo_canais;")
                .unwrap();
        }
        let mut cat = CatalogoDono::abrir(&caminho).unwrap();
        let ver: i32 = cat
            .conexao()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, SCHEMA_VERSAO, "user_version intacto: downgrade para v0.5.3 segue abrindo");
        assert!(cat.listar_canais_catalogo().unwrap().is_empty());

        let c = |v: u32, t: i64| CanalCatalogoSync {
            canal_uuid: "geral".into(),
            chave_versao_vigente: v,
            atualizado_em: t,
        };
        cat.salvar_canal_catalogo(&c(2, 10)).unwrap();
        cat.salvar_canal_catalogo(&c(1, 5)).unwrap();
        assert_eq!(cat.obter_canal_catalogo("geral").unwrap(), Some(c(2, 10)));
        assert!(cat.salvar_canal_catalogo(&c(0, 1)).is_err());
        assert!(cat.obter_canal_catalogo("inexistente").unwrap().is_none());

        let mut estado = EstadoConfianca::vazio([1; 32]);
        estado.chave_versao_vigente.insert("canal:geral".into(), 3);
        estado.chave_versao_vigente.insert("canal:diretorio".into(), 1);
        estado.chave_versao_vigente.insert("bancada:x".into(), 9);
        assert_eq!(cat.sincronizar_canais_com_estado(&estado, 20).unwrap(), 2);
        assert_eq!(cat.sincronizar_canais_com_estado(&estado, 30).unwrap(), 0);
        let lista = cat.listar_canais_catalogo().unwrap();
        assert_eq!(
            lista.iter().map(|c| (c.canal_uuid.as_str(), c.chave_versao_vigente)).collect::<Vec<_>>(),
            vec![("diretorio", 1), ("geral", 3)]
        );
        drop(cat);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
