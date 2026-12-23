//! Diário e aplicação passiva das operações do chat. As referências no fio são UUIDs.
use super::banco::{self, Agente};
use super::chamar::LicencaRemota;
use crate::db::{self, Erro, Res};
use crate::sync::DeviceLocal;
use crate::sync::identidade::{Hlc, agora_ms, tag_de_id};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use uuid::Uuid;

pub use super::banco::{agentes_com_papel_resolvido, papel_efetivo_do_agente, resolver_endereco};
pub use crate::sync::identidade::Autor;

pub const CANAL_GERAL_UUID: &str = "00000000-0000-4000-8000-000000000001";
pub const ESCOPO_DIRETORIO: &str = "diretorio";

pub fn escopo_canal(canal_uuid: &str) -> String {
    format!("canal:{canal_uuid}")
}

fn uuid_do_escopo(escopo: &str) -> &str {
    escopo.strip_prefix("canal:").unwrap_or(escopo)
}

pub(super) fn uuid_novo() -> String {
    Uuid::new_v4().to_string()
}

fn uuid_deterministico(namespace: &str, partes: &[&str]) -> String {
    let mut hash = blake3::Hasher::new_derive_key(namespace);
    for parte in partes {
        hash.update(&(parte.len() as u64).to_le_bytes());
        hash.update(parte.as_bytes());
    }
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash.finalize().as_bytes()[..16]);
    uuid_dos_bytes(bytes)
}

fn uuid_dos_bytes(bytes: [u8; 16]) -> String {
    uuid::Builder::from_custom_bytes(bytes)
        .with_version(uuid::Version::Sha1)
        .with_variant(uuid::Variant::RFC4122)
        .into_uuid()
        .to_string()
}

pub fn agente_uuid_deterministico(conversa_uuid: &str) -> String {
    uuid_deterministico("atelier-chat-agente-v1", &[conversa_uuid])
}

pub fn aviso_uuid_deterministico(chamado_uuid: &str, tentativa: i64, motivo: &str) -> String {
    uuid_deterministico("atelier-chat-aviso-v1", &[chamado_uuid, &tentativa.to_string(), motivo])
}

pub fn sufixo_canonico(uuid: &str) -> String {
    blake3::hash(uuid.as_bytes()).to_hex()[..4].to_owned()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CitacaoResolvida {
    pub endereco: String,
    pub agente_uuid: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolucaoEndereco {
    Unico(Agente),
    Ambiguo(Vec<Agente>),
    NaoEncontrado,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChatSyncOp {
    pub seq: i64,
    pub op_id: String,
    pub canal_uuid: String,
    pub tabela: String,
    pub entidade_uuid: String,
    pub operacao: String,
    pub payload_json: String,
    pub objeto_tag: String,
    pub hlc: String,
    pub device_id: String,
    pub autor: Autor,
    pub causal_hlc: Option<String>,
    pub causal_device_id: Option<String>,
    pub chave_versao: i64,
    pub assinatura: Option<Vec<u8>>,
    pub criada_em: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultadoAplicacaoChat {
    pub aplicadas: u32,
    pub ignoradas: u32,
    pub enfileiradas_inbox: u32,
    pub canais_afetados: Vec<String>,
    pub mensagens_novas_por_canal: Vec<(String, i64)>,
}

pub(super) fn json<T: Serialize>(valor: &T) -> Res<String> {
    serde_json::to_string(valor).map_err(erro_json)
}

pub(super) fn ler_json<T: serde::de::DeserializeOwned>(valor: &str) -> Res<T> {
    serde_json::from_str(valor).map_err(erro_json)
}

fn erro_json(e: serde_json::Error) -> Erro {
    Erro::Invalido(format!("JSON do chat inválido: {e}"))
}

pub(super) fn device_local(c: &Connection) -> Res<DeviceLocal> {
    ler_json(&c.query_row("SELECT device_json FROM chat_contexto", [], |r| r.get::<_, String>(0))?)
}

pub(super) fn autor_agente(uuid: &str, endereco: &str) -> Autor {
    Autor {
        tipo: "agente".into(),
        id: uuid.into(),
        handle: format!("@{endereco}"),
        tag: tag_de_id(uuid),
    }
}

pub(super) fn autor_da_mensagem(c: &Connection, id: Option<i64>) -> Res<String> {
    match id {
        Some(id) => Ok(c.query_row("SELECT autor_json FROM agentes WHERE id = ?", [id], |r| r.get(0))?),
        None => json(&Autor::humano_local(&device_local(c)?)),
    }
}

// Cada conjunto registra a versão de um campo que pode ser mesclado independentemente.
const CAMPOS: &[(&str, &[&[&str]])] = &[
    (crate::contratos_v1::TABELA_CHAT_WORKSPACES_WIRE, &[&["curto"]]),
    (
        "agentes",
        &[
            &["passou", "nome", "agente", "bancada_id", "conversa_uuid"],
            &["endereco"],
            &["papel"],
            &["conversa"],
        ],
    ),
    (
        "canais",
        &[
            &[
                "especie",
                "nome",
                "assunto",
                "criado_por",
                "criado_em",
                "parado",
                "apagado_em",
            ],
            &["encerrado_em", "encerrado_por", "conclusao"],
        ],
    ),
    ("membros", &[&["saiu_em", "visto_vetor_json"], &["visto"]]),
    (
        "mensagens",
        &[&[
            "especie",
            "autor",
            "texto",
            "criada_em",
            "opcoes",
            "resposta",
            "apagado_em",
        ]],
    ),
    (
        "chamados",
        &[
            &[
                "estado",
                "tentativa",
                "executor_device_id",
                "executor_geracao",
                "licenca_teto",
                "devolve",
                "licenca",
                "resposta",
                "comecou_em",
                "terminou_em",
            ],
            &["lida_em", "tentativa"],
        ],
    ),
];

pub(super) fn configurar(c: &Connection, device: &DeviceLocal) -> Res<()> {
    c.execute_batch(
        "CREATE TEMP TABLE chat_contexto (device_json TEXT NOT NULL, suprimir INTEGER NOT NULL DEFAULT 0);
         CREATE TEMP TABLE chat_pendentes (
            tabela TEXT NOT NULL, linha INTEGER NOT NULL, campos INTEGER NOT NULL, PRIMARY KEY(tabela, linha)
         );",
    )?;
    c.execute("INSERT INTO chat_contexto(device_json) VALUES (?)", [json(device)?])?;
    for (tabela, grupos) in CAMPOS {
        let alterados = grupos
            .iter()
            .enumerate()
            .map(|(i, campos)| {
                let mudou = campos
                    .iter()
                    .map(|campo| format!("OLD.{campo} IS NOT NEW.{campo}"))
                    .collect::<Vec<_>>()
                    .join(" OR ");
                format!("(CASE WHEN {mudou} THEN {} ELSE 0 END)", 1 << i)
            })
            .collect::<Vec<_>>()
            .join(" | ");
        for (evento, campos) in [("INSERT", ((1 << grupos.len()) - 1).to_string()), ("UPDATE", alterados)] {
            c.execute_batch(&format!(
                "CREATE TEMP TRIGGER chat_{tabela}_{evento} AFTER {evento} ON main.{tabela}
                 WHEN (SELECT suprimir FROM chat_contexto) = 0 AND ({campos}) <> 0
                 BEGIN
                   INSERT INTO chat_pendentes VALUES ('{tabela}', NEW.rowid, ({campos}))
                   ON CONFLICT(tabela, linha) DO UPDATE SET campos = campos | excluded.campos;
                 END;",
            ))?;
        }
    }
    for (tabela, chave, colunas, regra) in [
        (
            "canais",
            "'canal:' || NEW.id",
            "visto, vezes_vistas, vezes_lembradas",
            "'visto', NEW.visto, 'vezes_vistas', NEW.vezes_vistas, 'vezes_lembradas', NEW.vezes_lembradas",
        ),
        (
            "membros",
            "'membro:' || NEW.canal || ':' || NEW.agente",
            "visto, orientado",
            "'visto', NEW.visto, 'orientado', NEW.orientado",
        ),
    ] {
        for (nome, evento) in [
            ("inserir", "INSERT".to_string()),
            ("atualizar", format!("UPDATE OF {colunas}")),
        ] {
            c.execute_batch(&format!(
                "CREATE TEMP TRIGGER chat_local_{tabela}_{nome} AFTER {evento} ON main.{tabela}
                 BEGIN
                   INSERT INTO chat_local VALUES ({chave}, json_object({regra}))
                   ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor;
                 END;",
            ))?;
        }
    }
    Ok(())
}

/// A supressão é por conexão e compõe com savepoints e operações remotas aninhadas.
pub(super) fn sem_captura<T>(c: &Connection, f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
    c.execute("UPDATE chat_contexto SET suprimir = suprimir + 1", [])?;
    struct Restaurar<'a>(&'a Connection);
    impl Drop for Restaurar<'_> {
        fn drop(&mut self) {
            let _ = self.0.execute("UPDATE chat_contexto SET suprimir = suprimir - 1", []);
        }
    }
    let _restaurar = Restaurar(c);
    f(c)
}

fn meta(c: &Connection, chave: &str, valor: &str) -> Res<()> {
    c.execute(
        "INSERT INTO chat_meta VALUES (?, ?) ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        params![chave, valor],
    )?;
    Ok(())
}

fn abrir_workspace(caminho: &str) -> Option<Connection> {
    Connection::open_with_flags(
        Path::new(caminho).join("atelier.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()
}

fn id_do_workspace(c: &Connection) -> Option<String> {
    c.query_row(
        "SELECT valor FROM sync_meta WHERE chave = 'bancada_id' AND valor <> ''",
        [],
        |r| r.get(0),
    )
    .ok()
}

pub(super) fn vincular_workspace(c: &Connection, caminho: &str) -> Res<Option<String>> {
    let Some(id) = abrir_workspace(caminho).as_ref().and_then(id_do_workspace) else {
        return Ok(None);
    };
    let remoto = format!("chat-remota:{id}");
    if c.execute(
        "UPDATE bancadas SET caminho = ? WHERE caminho = ?",
        params![caminho, remoto],
    )? == 0
    {
        return Ok(None);
    }
    c.execute(
        "UPDATE agentes SET bancada = ? WHERE bancada = ?",
        params![caminho, remoto],
    )?;
    Ok(Some(c.query_row(
        "SELECT curto FROM bancadas WHERE caminho = ?",
        [caminho],
        |r| r.get(0),
    )?))
}

pub(super) fn identidade_conversa(
    c: &Connection,
    workspace: &str,
    conversa: i64,
    nascida: &str,
    conhecida: &str,
) -> Res<(String, String)> {
    let db = abrir_workspace(workspace);
    let workspace_id: String = c.query_row("SELECT bancada_id FROM bancadas WHERE caminho = ?", [workspace], |r| {
        r.get(0)
    })?;
    let workspace_id = if workspace_id.is_empty() {
        let id = db.as_ref().and_then(id_do_workspace).unwrap_or_else(uuid_novo);
        c.execute(
            "UPDATE bancadas SET bancada_id = ? WHERE caminho = ?",
            params![id, workspace],
        )?;
        id
    } else {
        workspace_id
    };
    let conversa_uuid = if conhecida.is_empty() {
        db.and_then(|c| {
            c.query_row(
                "SELECT uuid FROM conversas WHERE id = ? AND criada_em = ? AND uuid <> ''",
                params![conversa, nascida],
                |r| r.get(0),
            )
            .ok()
        })
        .unwrap_or_default()
    } else {
        conhecida.into()
    };
    Ok((workspace_id, conversa_uuid))
}

fn ids(c: &Connection, sql: &str) -> Res<Vec<i64>> {
    Ok(c.prepare(sql)?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

pub(super) fn preencher_identidades(c: &Connection) -> Res<()> {
    let device = device_local(c)?;
    for (chave, valor) in [
        ("encarnacao_id", uuid_novo()),
        ("poda_epoca", "1".into()),
        ("poda_cutoff_hlc", "".into()),
    ] {
        c.execute(
            "INSERT INTO chat_meta VALUES (?, ?) ON CONFLICT(chave) DO NOTHING",
            params![chave, valor],
        )?;
    }
    let workspaces = c
        .prepare("SELECT caminho FROM bancadas WHERE bancada_id = ''")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for caminho in workspaces {
        identidade_conversa(c, &caminho, 0, "", "")?;
    }
    for id in ids(c, "SELECT id FROM agentes WHERE uuid = '' ORDER BY id")? {
        let a = banco::agente(c, id)?;
        c.execute(
            "INSERT INTO bancadas(caminho, curto) VALUES (?1, 'legado-' || ?2) ON CONFLICT(caminho) DO NOTHING",
            params![a.workspace, uuid_novo()],
        )?;
        let (workspace_id, conversa_uuid) = identidade_conversa(c, &a.workspace, a.conversa.unwrap_or(0), &a.nascida, "")?;
        // uma pasta de bancada clonada repete a conversa: o uuid determinístico já é de outro registro, e a migração segue com um novo
        let uuid = if conversa_uuid.is_empty() {
            uuid_novo()
        } else {
            let deterministico = agente_uuid_deterministico(&conversa_uuid);
            let usado = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM agentes WHERE uuid = ? AND id <> ?)",
                params![deterministico, id],
                |r| r.get::<_, bool>(0),
            )?;
            if usado { uuid_novo() } else { deterministico }
        };
        let autor = json(&autor_agente(&uuid, &a.endereco))?;
        c.execute("UPDATE agentes SET uuid = ?, bancada_id = ?, conversa_uuid = ?, device_id = ?, autor_json = ? WHERE id = ?",
            params![uuid, workspace_id, conversa_uuid, device.device_id, autor, id])?;
    }
    for id in ids(c, "SELECT id FROM canais WHERE uuid = ''")? {
        let uuid = if id == 1 { CANAL_GERAL_UUID.into() } else { uuid_novo() };
        c.execute("UPDATE canais SET uuid = ? WHERE id = ?", params![uuid, id])?;
    }
    for id in ids(c, "SELECT id FROM mensagens WHERE uuid = '' OR autor_json = ''")? {
        let (autor, texto, citacoes): (Option<i64>, String, String) = c.query_row(
            "SELECT autor, texto, citacoes_json FROM mensagens WHERE id = ?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let citacoes = if ler_json::<Vec<CitacaoResolvida>>(&citacoes)?.is_empty() {
            json(&banco::resolver_citacoes(c, &texto)?)?
        } else {
            citacoes
        };
        c.execute("UPDATE mensagens SET uuid = COALESCE(NULLIF(uuid, ''), ?), autor_json = COALESCE(NULLIF(autor_json, ''), ?), citacoes_json = ? WHERE id = ?",
            params![uuid_novo(), autor_da_mensagem(c, autor)?, citacoes, id])?;
    }
    for id in ids(c, "SELECT id FROM chamados WHERE uuid = '' OR executor_device_id = ''")? {
        c.execute(
            "UPDATE chamados SET uuid = COALESCE(NULLIF(uuid, ''), ?),
                   executor_device_id = COALESCE(NULLIF(executor_device_id, ''), ?) WHERE id = ?",
            params![uuid_novo(), device.device_id, id],
        )?;
    }
    Ok(())
}

/// Captura o acervo legado uma vez e restaura o espelho local de bancos anteriores.
pub(super) fn registrar_legado(c: &Connection) -> Res<()> {
    for (tabela, relogio) in [
        (crate::contratos_v1::TABELA_CHAT_WORKSPACES_WIRE, "curto_hlc"),
        ("agentes", "hlc"),
        ("canais", "hlc"),
        ("membros", "hlc"),
        ("mensagens", "hlc"),
        ("chamados", "hlc"),
    ] {
        c.execute(
            &format!(
                "INSERT INTO chat_pendentes SELECT '{tabela}', rowid, 15 FROM {tabela} WHERE {relogio} = ''
             ON CONFLICT(tabela, linha) DO UPDATE SET campos = campos | excluded.campos",
            ),
            [],
        )?;
    }
    c.execute_batch(
        "INSERT INTO chat_local
         SELECT 'canal:' || id, json_object('visto', visto, 'vezes_vistas', vezes_vistas, 'vezes_lembradas', vezes_lembradas) FROM canais WHERE true
         ON CONFLICT(chave) DO NOTHING;
         INSERT INTO chat_local
         SELECT 'membro:' || canal || ':' || agente, json_object('visto', visto, 'orientado', orientado) FROM membros WHERE true
         ON CONFLICT(chave) DO NOTHING;",
    )?;
    Ok(())
}

fn proximo_hlc(c: &Connection, device: &str) -> Res<String> {
    let anterior = c
        .query_row("SELECT valor FROM chat_meta WHERE chave = 'ultimo_hlc'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .and_then(|s| s.parse::<Hlc>().ok());
    let agora = agora_ms();
    let (wall_ms, logical) = match anterior {
        Some(a) if a.wall_ms >= agora => match a.logical.checked_add(1) {
            Some(logico) => (a.wall_ms, logico),
            None => (a.wall_ms.saturating_add(1), 0),
        },
        _ => (agora, 0),
    };
    let hlc = Hlc {
        wall_ms,
        logical,
        device_id: device.into(),
    }
    .to_string();
    meta(c, "ultimo_hlc", &hlc)?;
    Ok(hlc)
}

const SNAPSHOTS: &[(&str, &str)] = &[
    (crate::contratos_v1::TABELA_CHAT_WORKSPACES_WIRE, "SELECT 'diretorio', bancada_id, json_object('curto',
        COALESCE((SELECT valor FROM chat_meta WHERE chave = 'curto:' || bancada_id), curto))
        FROM bancadas WHERE rowid = ?"),
    ("agentes", "SELECT 'diretorio', uuid, json_object(
        'endereco', CASE WHEN conflito_endereco THEN substr(endereco, 1, length(endereco)-5) ELSE endereco END,
        'bancada_id', bancada_id, 'conversa_uuid', conversa_uuid, 'device_id', device_id,
        'nome', nome, 'agente', agente, 'nascida', nascida, 'passou', passou, 'papel', papel,
        'endereco_hlc', endereco_hlc, 'papel_hlc', papel_hlc, 'papel_device_id', papel_device_id,
        'apagado_hlc', apagado_hlc, 'autor_json', autor_json, 'conflito_endereco', conflito_endereco)
        FROM agentes WHERE id = ? AND passou = 1"),
    ("canais", "SELECT uuid, uuid, json_object(
        'especie', especie, 'nome', nome, 'assunto', assunto, 'criado_em', criado_em,
        'criado_por_uuid', (SELECT uuid FROM agentes WHERE id = k.criado_por),
        'criado_por_json', criado_por_json,
        'encerrado_por_uuid', (SELECT uuid FROM agentes WHERE id = k.encerrado_por),
        'encerrado_por_json', encerrado_por_json, 'encerrado_em', encerrado_em,
        'encerrado_hlc', encerrado_hlc, 'conclusao', conclusao, 'parado', parado, 'apagado_em', apagado_em)
        FROM canais k WHERE id = ?"),
    ("mensagens", "SELECT k.uuid, m.uuid, json_object(
        'especie', m.especie, 'autor_uuid', (SELECT uuid FROM agentes WHERE id = m.autor),
        'autor_json', m.autor_json, 'texto', m.texto, 'criada_em', m.criada_em,
        'citacoes_json', json(m.citacoes_json), 'opcoes', m.opcoes,
        'resposta_uuid', (SELECT uuid FROM mensagens r WHERE r.id = m.resposta AND r.canal = m.canal),
        'apagado_em', m.apagado_em)
        FROM mensagens m JOIN canais k ON k.id = m.canal WHERE m.id = ?"),
    ("membros", "SELECT k.uuid, a.uuid, json_object(
        'agente_uuid', a.uuid, 'saiu_em', m.saiu_em, 'visto_vetor_json', json(m.visto_vetor_json))
        FROM membros m JOIN canais k ON k.id = m.canal JOIN agentes a ON a.id = m.agente
        WHERE m.rowid = ? AND a.passou = 1"),
    ("chamados", "SELECT k.uuid, h.uuid, json_object(
        'mensagem_uuid', m.uuid, 'agente_uuid', (SELECT uuid FROM agentes WHERE id = h.agente),
        'estado', h.estado, 'tentativa', h.tentativa, 'estado_hlc', h.hlc,
        'executor_device_id', h.executor_device_id, 'executor_geracao', h.executor_geracao,
        'devolve_uuid', (SELECT uuid FROM canais WHERE id = h.devolve), 'licenca', h.licenca, 'licenca_teto', h.licenca_teto,
        'resposta_uuid', (SELECT uuid FROM mensagens r WHERE r.id = h.resposta AND r.canal = m.canal),
        'comecou_em', h.comecou_em, 'terminou_em', h.terminou_em, 'lida_em', h.lida_em, 'lida_hlc', h.lida_hlc)
        FROM chamados h JOIN mensagens m ON m.id = h.mensagem JOIN canais k ON k.id = m.canal WHERE h.id = ?"),
];

pub(super) fn emitir_pendentes(c: &Connection) -> Res<Vec<String>> {
    if !c.query_row(
        "SELECT suprimir = 0 AND EXISTS (SELECT 1 FROM chat_pendentes) FROM chat_contexto",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(Vec::new());
    }
    let device = device_local(c)?;
    preencher_identidades(c)?;
    // Há chamadores legados que inserem referências diretamente. Uma referência pública
    // precisa do agente no diretório antes de poder ser materializada no receptor.
    c.execute_batch(
        "UPDATE agentes SET passou = 1 WHERE passou = 0 AND id IN (
            SELECT m.autor FROM chat_pendentes p JOIN mensagens m ON m.id = p.linha WHERE p.tabela = 'mensagens'
            UNION SELECT m.agente FROM chat_pendentes p JOIN membros m ON m.rowid = p.linha WHERE p.tabela = 'membros'
            UNION SELECT h.agente FROM chat_pendentes p JOIN chamados h ON h.id = p.linha WHERE p.tabela = 'chamados'
            UNION SELECT k.criado_por FROM chat_pendentes p JOIN canais k ON k.id = p.linha WHERE p.tabela = 'canais'
            UNION SELECT k.encerrado_por FROM chat_pendentes p JOIN canais k ON k.id = p.linha WHERE p.tabela = 'canais'
            UNION SELECT a.id FROM chat_pendentes p JOIN mensagens m ON m.id = p.linha JOIN json_each(m.citacoes_json) j
                JOIN agentes a ON a.uuid = json_extract(j.value, '$.agente_uuid') WHERE p.tabela = 'mensagens');",
    )?;
    sem_captura(c, |c| {
        let mut escopos = BTreeSet::new();
        // o diretório sai da máquina: o que é de bancada privada (e só ela sabe que existe) fica de fora
        let snap = super::chamar::estado_rede();
        for &(tabela, sql) in SNAPSHOTS {
            let pendentes = c
                .prepare("SELECT linha, campos FROM chat_pendentes WHERE tabela = ? ORDER BY linha")?
                .query_map([tabela], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            for (linha, campos) in pendentes {
                let hlc = proximo_hlc(c, &device.device_id)?;
                carimbar(c, tabela, linha, campos, &hlc, &device)?;
                let Some((canal_uuid, entidade_uuid, payload_json)) = c
                    .query_row(sql, [linha], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
                    })
                    .optional()?
                else {
                    continue;
                };
                if canal_uuid == ESCOPO_DIRETORIO && snap.rede_ativa {
                    let origem = match tabela {
                        crate::contratos_v1::TABELA_CHAT_WORKSPACES_WIRE => Some("SELECT caminho, bancada_id FROM bancadas WHERE rowid = ?"),
                        "agentes" => Some("SELECT bancada, bancada_id FROM agentes WHERE id = ?"),
                        _ => None,
                    };
                    if let Some(origem) = origem {
                        let (caminho, workspace_id): (String, String) = c.query_row(origem, [linha], |r| Ok((r.get(0)?, r.get(1)?)))?;
                        if super::chamar::workspace_privado_por(&snap, &caminho, &workspace_id) {
                            continue;
                        }
                    }
                }
                escopos.insert(canal_uuid.clone());
                let autor = match tabela {
                    "mensagens" | "agentes" => {
                        let payload: Value = ler_json(&payload_json)?;
                        ler_json(texto(&payload, "autor_json"))?
                    }
                    _ => Autor::humano_local(&device),
                };
                gravar_op(
                    c,
                    &ChatSyncOp {
                        seq: 0,
                        op_id: uuid_novo(),
                        canal_uuid,
                        tabela: tabela.into(),
                        entidade_uuid,
                        operacao: "upsert".into(),
                        payload_json,
                        objeto_tag: String::new(),
                        hlc,
                        device_id: device.device_id.clone(),
                        autor,
                        causal_hlc: None,
                        causal_device_id: None,
                        chave_versao: 0,
                        assinatura: None,
                        criada_em: db::agora(),
                    },
                )?;
            }
        }
        c.execute("DELETE FROM chat_pendentes", [])?;
        Ok(escopos.into_iter().collect())
    })
}

fn carimbar(c: &Connection, tabela: &str, linha: i64, campos: i64, hlc: &str, device: &DeviceLocal) -> Res<()> {
    let sql = match tabela {
        crate::contratos_v1::TABELA_CHAT_WORKSPACES_WIRE => "UPDATE bancadas SET curto_hlc = ?2, curto_device_id = ?4 WHERE rowid = ?1",
        "agentes" => "UPDATE agentes SET hlc = ?2,
            endereco_hlc = CASE WHEN ?3 & 2 OR endereco_hlc = '' THEN ?2 ELSE endereco_hlc END,
            papel_hlc = CASE WHEN ?3 & 4 OR papel_hlc = '' THEN ?2 ELSE papel_hlc END,
            papel_device_id = CASE WHEN ?3 & 4 OR papel_hlc = '' THEN ?4 ELSE papel_device_id END,
            apagado_hlc = CASE WHEN ?3 & 8 AND conversa IS NULL THEN ?2 ELSE apagado_hlc END
            WHERE id = ?1 AND passou = 1",
        "canais" => "UPDATE canais SET hlc = ?2,
            criado_por_json = COALESCE(NULLIF(criado_por_json, ''), (SELECT autor_json FROM agentes WHERE id = criado_por), ?5),
            encerrado_hlc = CASE WHEN encerrado_em IS NOT NULL AND (?3 & 2 OR encerrado_hlc = '') THEN ?2 ELSE encerrado_hlc END,
            encerrado_por_json = CASE WHEN encerrado_em IS NOT NULL AND (?3 & 2 OR encerrado_hlc = '')
                THEN COALESCE((SELECT autor_json FROM agentes WHERE id = encerrado_por), ?5) ELSE encerrado_por_json END
            WHERE id = ?1",
        "mensagens" => "UPDATE mensagens SET hlc = ?2 WHERE id = ?1",
        "chamados" => "UPDATE chamados SET hlc = CASE WHEN ?3 & 1 OR hlc = '' THEN ?2 ELSE hlc END,
            lida_hlc = CASE WHEN ?3 & 2 THEN ?2 ELSE lida_hlc END WHERE id = ?1",
        "membros" => "UPDATE membros SET hlc = ?2 WHERE rowid = ?1",
        _ => unreachable!(),
    };
    let valores: [&dyn rusqlite::ToSql; 5] = [
        &linha,
        &hlc,
        &campos,
        &device.device_id,
        &json(&Autor::humano_local(device))?,
    ];
    let mut st = c.prepare(sql)?;
    st.execute(&valores[..st.parameter_count()])?;
    if tabela == "membros" && campos & 2 != 0 {
        let (vetor, seq): (String, i64) = c
            .query_row(
                "SELECT m.visto_vetor_json, COALESCE(MAX(o.seq), 0) FROM membros m
             JOIN canais k ON k.id = m.canal
             LEFT JOIN mensagens x ON x.canal = m.canal AND x.id <= m.visto
             LEFT JOIN chat_sync_ops o ON o.canal_uuid = k.uuid AND o.tabela = 'mensagens' AND o.entidade_uuid = x.uuid
             WHERE m.rowid = ? GROUP BY m.rowid",
                [linha],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or_else(|| ("{}".into(), 0));
        if seq > 0 {
            let mut vetor: BTreeMap<String, i64> = ler_json(&vetor)?;
            let visto = vetor.entry(device.device_id.clone()).or_default();
            *visto = (*visto).max(seq);
            c.execute(
                "UPDATE membros SET visto_vetor_json = ? WHERE rowid = ?",
                params![json(&vetor)?, linha],
            )?;
        }
    }
    Ok(())
}

fn gravar_op(c: &Connection, op: &ChatSyncOp) -> Res<()> {
    c.execute(
        "INSERT INTO chat_sync_ops(op_id, canal_uuid, tabela, entidade_uuid, operacao, payload_json, objeto_tag,
            hlc, device_id, autor_json, causal_hlc, causal_device_id, chave_versao, assinatura, criada_em)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(op_id) DO NOTHING",
        params![
            op.op_id,
            uuid_do_escopo(&op.canal_uuid),
            op.tabela,
            op.entidade_uuid,
            op.operacao,
            op.payload_json,
            op.objeto_tag,
            op.hlc,
            op.device_id,
            json(&op.autor)?,
            op.causal_hlc,
            op.causal_device_id,
            op.chave_versao,
            op.assinatura,
            op.criada_em
        ],
    )?;
    Ok(())
}

pub fn listar_ops_canal_desde(c: &Connection, canal_uuid: &str, apos_seq: i64, limite: i64) -> Res<Vec<ChatSyncOp>> {
    let mut st = c.prepare(
        "SELECT seq, op_id, canal_uuid, tabela, entidade_uuid, operacao, payload_json, objeto_tag,
                hlc, device_id, autor_json, causal_hlc, causal_device_id, chave_versao, assinatura, criada_em
         FROM chat_sync_ops WHERE canal_uuid = ? AND seq > ? ORDER BY seq LIMIT ?",
    )?;
    let mut linhas = st.query(params![uuid_do_escopo(canal_uuid), apos_seq, limite.max(0)])?;
    let mut ops = Vec::new();
    while let Some(r) = linhas.next()? {
        ops.push(ChatSyncOp {
            seq: r.get(0)?,
            op_id: r.get(1)?,
            canal_uuid: r.get(2)?,
            tabela: r.get(3)?,
            entidade_uuid: r.get(4)?,
            operacao: r.get(5)?,
            payload_json: r.get(6)?,
            objeto_tag: r.get(7)?,
            hlc: r.get(8)?,
            device_id: r.get(9)?,
            autor: ler_json(&r.get::<_, String>(10)?)?,
            causal_hlc: r.get(11)?,
            causal_device_id: r.get(12)?,
            chave_versao: r.get(13)?,
            assinatura: r.get(14)?,
            criada_em: r.get(15)?,
        });
    }
    Ok(ops)
}

pub fn max_seq_canal(c: &Connection, canal_uuid: &str) -> Res<i64> {
    Ok(c.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM chat_sync_ops WHERE canal_uuid = ?",
        [uuid_do_escopo(canal_uuid)],
        |r| r.get(0),
    )?)
}

/// Os canais que podem sair desta máquina: com uuid, mais o diretório. Um canal `privado_local` (só de agentes de bancada
/// privada) nunca entra: ele fica aqui.
pub fn listar_canais_sincronizaveis(c: &Connection) -> Res<Vec<String>> {
    let candidatos: Vec<(i64, String)> = c
        .prepare("SELECT id, uuid FROM canais WHERE uuid <> ''")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    // o estado da rede só é lido se há canal além do geral (que nunca é privado)
    let snap = candidatos
        .iter()
        .any(|(_, u)| u != CANAL_GERAL_UUID)
        .then(super::chamar::estado_rede);
    let mut uuids = vec![ESCOPO_DIRETORIO.to_string()];
    for (id, uuid) in candidatos {
        if uuid != CANAL_GERAL_UUID
            && let Some(snap) = &snap
            && super::chamar::canal_privado_com(c, &super::banco::canal(c, id)?, snap)
        {
            continue;
        }
        uuids.push(uuid);
    }
    uuids.sort();
    uuids.dedup();
    Ok(uuids)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatermarkChat {
    pub ultimo_seq_enviado: i64,
    pub ultimo_seq_recebido: i64,
    pub encarnacao_remota: String,
    pub atualizado_em: String,
}

pub fn ler_watermark_chat(c: &Connection, peer_device_id: &str, canal_uuid: &str) -> Res<WatermarkChat> {
    Ok(c.query_row(
        "SELECT ultimo_seq_enviado, ultimo_seq_recebido, encarnacao_remota, atualizado_em
         FROM chat_sync_watermarks WHERE peer_device_id = ? AND canal_uuid = ?",
        params![peer_device_id, uuid_do_escopo(canal_uuid)],
        |r| {
            Ok(WatermarkChat {
                ultimo_seq_enviado: r.get(0)?,
                ultimo_seq_recebido: r.get(1)?,
                encarnacao_remota: r.get(2)?,
                atualizado_em: r.get(3)?,
            })
        },
    )
    .optional()?
    .unwrap_or_default())
}

pub fn gravar_watermark_chat(
    c: &Connection,
    peer_device_id: &str,
    canal_uuid: &str,
    watermark: &WatermarkChat,
) -> Res<()> {
    c.execute(
        "INSERT INTO chat_sync_watermarks VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(peer_device_id, canal_uuid) DO UPDATE SET
            ultimo_seq_enviado = CASE WHEN encarnacao_remota = excluded.encarnacao_remota
                THEN MAX(ultimo_seq_enviado, excluded.ultimo_seq_enviado) ELSE excluded.ultimo_seq_enviado END,
            ultimo_seq_recebido = CASE WHEN encarnacao_remota = excluded.encarnacao_remota
                THEN MAX(ultimo_seq_recebido, excluded.ultimo_seq_recebido) ELSE excluded.ultimo_seq_recebido END,
            encarnacao_remota = excluded.encarnacao_remota, atualizado_em = excluded.atualizado_em",
        params![
            peer_device_id,
            uuid_do_escopo(canal_uuid),
            watermark.ultimo_seq_enviado,
            watermark.ultimo_seq_recebido,
            watermark.encarnacao_remota,
            db::agora()
        ],
    )?;
    Ok(())
}

/// Materializa o lote numa unidade atômica. Operações recebidas conservam o op_id
/// original no diário para deduplicação e retransmissão, sem gerar operações locais.
pub fn aplicar_lote_remoto(
    c: &Connection,
    local_device_id: &str,
    peer_device_id: &str,
    ops: &[ChatSyncOp],
) -> Res<ResultadoAplicacaoChat> {
    atomicamente(c, || {
        sem_captura(c, |c| {
            let mut r = ResultadoAplicacaoChat::default();
            let mut chegou = BTreeSet::new();
            for op in ops {
                if aplicar(c, local_device_id, peer_device_id, op, &mut r, true)? {
                    chegou.insert(op.entidade_uuid.clone());
                }
            }
            drenar_dependencias(c, local_device_id, &mut chegou, &mut r)?;
            Ok(r)
        })
    })
}

pub fn aplicar_op_remota(
    c: &Connection,
    local_device_id: &str,
    peer_device_id: &str,
    op: &ChatSyncOp,
) -> Res<ResultadoAplicacaoChat> {
    aplicar_lote_remoto(c, local_device_id, peer_device_id, std::slice::from_ref(op))
}

pub fn drenar_inbox_canal(c: &Connection, local_device_id: &str, canal_uuid: &str) -> Res<ResultadoAplicacaoChat> {
    atomicamente(c, || {
        sem_captura(c, |c| {
            let mut r = ResultadoAplicacaoChat::default();
            let mut chegou = BTreeSet::new();
            for (peer, op) in ler_inbox(c, "canal_uuid", uuid_do_escopo(canal_uuid))? {
                let op: ChatSyncOp = ler_json(&op)?;
                if aplicar(c, local_device_id, &peer, &op, &mut r, false)? {
                    chegou.insert(op.entidade_uuid);
                }
            }
            drenar_dependencias(c, local_device_id, &mut chegou, &mut r)?;
            Ok(r)
        })
    })
}

fn atomicamente<T>(c: &Connection, f: impl FnOnce() -> Res<T>) -> Res<T> {
    if c.is_autocommit() {
        let tx = rusqlite::Transaction::new_unchecked(c, rusqlite::TransactionBehavior::Immediate)?;
        let r = f()?;
        tx.commit()?;
        return Ok(r);
    }
    // O SAVEPOINT também funciona quando o chamador já abriu uma transação.
    c.execute_batch("SAVEPOINT aplicar_chat")?;
    match f() {
        Ok(r) => {
            c.execute_batch("RELEASE aplicar_chat")?;
            Ok(r)
        }
        Err(e) => {
            c.execute_batch("ROLLBACK TO aplicar_chat; RELEASE aplicar_chat")?;
            Err(e)
        }
    }
}

fn ler_inbox(c: &Connection, coluna: &str, valor: &str) -> Res<Vec<(String, String)>> {
    Ok(c.prepare(&format!(
        "SELECT peer_device_id, op_json FROM chat_sync_inbox WHERE {coluna} = ? ORDER BY op_id"
    ))?
    .query_map([valor], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect::<Result<_, _>>()?)
}

fn drenar_dependencias(
    c: &Connection,
    local_device_id: &str,
    chegou: &mut BTreeSet<String>,
    r: &mut ResultadoAplicacaoChat,
) -> Res<()> {
    while let Some(uuid) = chegou.pop_first() {
        for (peer, op) in ler_inbox(c, "dependencia_uuid", &uuid)? {
            let op: ChatSyncOp = ler_json(&op)?;
            if aplicar(c, local_device_id, &peer, &op, r, false)? {
                chegou.insert(op.entidade_uuid);
            }
        }
    }
    Ok(())
}

enum Aplicacao {
    Mutacao { mudou: bool, mensagem_nova: bool },
    Aguarda(String),
}

impl Aplicacao {
    fn linhas(n: usize) -> Self {
        Self::Mutacao {
            mudou: n > 0,
            mensagem_nova: false,
        }
    }
}

fn aplicar(
    c: &Connection,
    local: &str,
    peer: &str,
    op: &ChatSyncOp,
    r: &mut ResultadoAplicacaoChat,
    contar_entrada: bool,
) -> Res<bool> {
    let escopo = uuid_do_escopo(&op.canal_uuid);
    if op.op_id.is_empty()
        || op.entidade_uuid.is_empty()
        || op.device_id.is_empty()
        || escopo.is_empty()
        || op.hlc.is_empty()
        || op.operacao != "upsert"
    {
        return Err(Erro::Invalido("Operação de chat inválida".into()));
    }
    let repetida = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM chat_sync_ops WHERE op_id = ?)",
        [&op.op_id],
        |r| r.get::<_, bool>(0),
    )?;
    if repetida {
        r.ignoradas += u32::from(contar_entrada);
        return Ok(false);
    }
    if contar_entrada
        && c.query_row(
            "SELECT EXISTS (SELECT 1 FROM chat_sync_inbox WHERE op_id = ?)",
            [&op.op_id],
            |r| r.get::<_, bool>(0),
        )?
    {
        r.ignoradas += 1;
        return Ok(false);
    }
    let p: Value = ler_json(&op.payload_json)?;
    if !p.is_object() {
        return Err(Erro::Invalido("Payload do chat precisa ser um objeto".into()));
    }
    match materializar(c, local, peer, op, &p, escopo)? {
        Aplicacao::Aguarda(uuid) => {
            c.execute(
                "INSERT INTO chat_sync_inbox VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(op_id) DO UPDATE SET dependencia_uuid = excluded.dependencia_uuid",
                params![
                    op.op_id,
                    escopo,
                    peer,
                    op.tabela,
                    op.entidade_uuid,
                    uuid,
                    json(op)?,
                    db::agora()
                ],
            )?;
            r.enfileiradas_inbox += u32::from(contar_entrada);
            Ok(false)
        }
        Aplicacao::Mutacao { mudou, mensagem_nova } => {
            c.execute("DELETE FROM chat_sync_inbox WHERE op_id = ?", [&op.op_id])?;
            gravar_op(c, op)?;
            let anterior = c
                .query_row("SELECT valor FROM chat_meta WHERE chave = 'ultimo_hlc'", [], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?;
            if op.hlc.parse::<Hlc>().is_ok() && anterior.as_deref().is_none_or(|a| op.hlc.as_str() > a) {
                meta(c, "ultimo_hlc", &op.hlc)?;
            }
            if mudou {
                r.aplicadas += 1;
                if let Err(i) = r.canais_afetados.binary_search_by(|e| e.as_str().cmp(escopo)) {
                    r.canais_afetados.insert(i, escopo.into());
                }
            } else {
                r.ignoradas += 1;
            }
            if mensagem_nova {
                match r
                    .mensagens_novas_por_canal
                    .binary_search_by(|(e, _)| e.as_str().cmp(escopo))
                {
                    Ok(i) => r.mensagens_novas_por_canal[i].1 += 1,
                    Err(i) => r.mensagens_novas_por_canal.insert(i, (escopo.into(), 1)),
                }
            }
            Ok(mudou)
        }
    }
}

fn texto<'a>(p: &'a Value, campo: &str) -> &'a str {
    p[campo].as_str().unwrap_or("")
}

fn obrigatorio<'a>(p: &'a Value, campo: &str) -> Res<&'a str> {
    p[campo]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Erro::Invalido(format!("Campo {campo} ausente na operação de chat")))
}

fn flag(p: &Value, campo: &str) -> bool {
    p[campo]
        .as_bool()
        .unwrap_or_else(|| p[campo].as_i64().is_some_and(|n| n != 0))
}

fn campo_json<T: Serialize + serde::de::DeserializeOwned + Default>(p: &Value, campo: &str) -> Res<T> {
    match &p[campo] {
        Value::Null => Ok(T::default()),
        Value::String(s) => ler_json(s),
        outro => ler_json(&json(outro)?),
    }
}

fn versao<'a>(p: &'a Value, campo: &str, padrao: &'a str) -> &'a str {
    p[campo].as_str().unwrap_or(padrao)
}

fn id_por_uuid(c: &Connection, tabela: &str, uuid: &str) -> Res<Option<i64>> {
    if uuid.is_empty() {
        return Ok(None);
    }
    Ok(
        c.query_row(&format!("SELECT id FROM {tabela} WHERE uuid = ?"), [uuid], |r| r.get(0))
            .optional()?,
    )
}

fn mensagem_no_canal(c: &Connection, canal: i64, uuid: &str) -> Res<Option<i64>> {
    Ok(c.query_row(
        "SELECT id FROM mensagens WHERE canal = ? AND uuid = ?",
        params![canal, uuid],
        |r| r.get(0),
    )
    .optional()?)
}

macro_rules! referencia {
    ($uuid:expr, $busca:expr) => {{
        let uuid = $uuid;
        if uuid.is_empty() {
            None
        } else {
            let id = $busca?;
            if id.is_none() {
                return Ok(Aplicacao::Aguarda(uuid.into()));
            }
            id
        }
    }};
}

fn materializar(c: &Connection, local: &str, peer: &str, op: &ChatSyncOp, p: &Value, escopo: &str) -> Res<Aplicacao> {
    match (op.tabela.as_str(), escopo) {
        (crate::contratos_v1::TABELA_CHAT_WORKSPACES_WIRE, ESCOPO_DIRETORIO) => aplicar_workspace(c, op, p),
        // Aceita também o anúncio de agente junto ao canal.
        ("agentes", _) => aplicar_agente(c, local, op, p),
        (_, ESCOPO_DIRETORIO) => Err(Erro::Invalido("Tabela fora do diretório do chat".into())),
        ("canais", _) if op.entidade_uuid == escopo => aplicar_canal(c, op, p),
        ("mensagens" | "membros" | "chamados", _) => {
            let Some(canal) = id_por_uuid(c, "canais", escopo)? else {
                return Ok(Aplicacao::Aguarda(escopo.into()));
            };
            match op.tabela.as_str() {
                "mensagens" => aplicar_mensagem(c, op, p, canal),
                "membros" => aplicar_membro(c, op, p, canal),
                _ => aplicar_chamado(c, local, peer, op, p, canal),
            }
        }
        _ => Err(Erro::Invalido(
            "Tabela ou partição inválida para a operação de chat".into(),
        )),
    }
}

fn aplicar_workspace(c: &Connection, op: &ChatSyncOp, p: &Value) -> Res<Aplicacao> {
    if p.get("caminho").is_some() {
        return Err(Erro::Invalido("Caminho local em bancada remota".into()));
    }
    let curto = obrigatorio(p, "curto")?;
    if !banco::e_endereco(&format!("{curto}/1")) {
        return Err(Erro::Invalido("Nome curto de bancada inválido".into()));
    }
    let reg = c
        .query_row(
            "SELECT caminho, curto_hlc, curto_device_id FROM bancadas WHERE bancada_id = ? ORDER BY caminho LIMIT 1",
            [&op.entidade_uuid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .optional()?;
    let caminho = if let Some((caminho, hlc, device)) = reg {
        if (op.hlc.as_str(), op.device_id.as_str()) <= (&hlc, &device) {
            return Ok(Aplicacao::linhas(0));
        }
        caminho
    } else {
        format!("chat-remota:{}", op.entidade_uuid)
    };
    meta(c, &format!("curto:{}", op.entidade_uuid), curto)?;
    // A coluna legada é UNIQUE. Reserva um nome temporário durante a sondagem.
    c.execute(
        "INSERT INTO bancadas(caminho, curto, bancada_id, curto_hlc, curto_device_id) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(caminho) DO UPDATE SET curto_hlc = excluded.curto_hlc, curto_device_id = excluded.curto_device_id",
        params![
            caminho,
            format!("chat:{}", op.entidade_uuid),
            op.entidade_uuid,
            op.hlc,
            op.device_id
        ],
    )?;
    canonizar_workspaces(c)?;
    Ok(Aplicacao::linhas(1))
}

fn canonizar_workspaces(c: &Connection) -> Res<()> {
    let workspaces = c
        .prepare(
            "SELECT caminho, bancada_id, curto, COALESCE(
            (SELECT valor FROM chat_meta WHERE chave = 'curto:' || bancada_id), curto)
         FROM bancadas ORDER BY bancada_id, caminho",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let bases: BTreeSet<_> = workspaces.iter().map(|(_, _, _, base)| base.as_str()).collect();
    let mut usados = BTreeSet::new();
    let mut alteracoes = Vec::new();
    for (caminho, id, curto, base) in &workspaces {
        let novo = if usados.insert(base.clone()) {
            base.clone()
        } else {
            let tag = sufixo_canonico(id);
            (0..)
                .map(|n| {
                    if n == 0 {
                        format!("{base}-{tag}")
                    } else {
                        format!("{base}-{tag}-{n}")
                    }
                })
                .find(|s| !bases.contains(s.as_str()) && usados.insert(s.clone()))
                .expect("há um nome livre")
        };
        if *curto != novo {
            meta(c, &format!("curto:{id}"), base)?;
            alteracoes.push((caminho, novo));
        }
    }
    for (caminho, _) in &alteracoes {
        c.execute(
            "UPDATE bancadas SET curto = 'chat:' || rowid WHERE caminho = ?",
            [caminho],
        )?;
    }
    for (caminho, nome) in alteracoes {
        c.execute(
            "UPDATE bancadas SET curto = ? WHERE caminho = ?",
            params![nome, caminho],
        )?;
    }
    Ok(())
}

fn aplicar_agente(c: &Connection, local: &str, op: &ChatSyncOp, p: &Value) -> Res<Aplicacao> {
    if p.get("bancada").is_some() {
        return Err(Erro::Invalido("Caminho local em agente remoto".into()));
    }
    let endereco = obrigatorio(p, "endereco")?;
    if !banco::e_endereco(endereco) {
        return Err(Erro::Invalido(format!("Endereço de chat inválido: {endereco}")));
    }
    let id = id_por_uuid(c, "agentes", &op.entidade_uuid)?;
    if id.is_none() && !flag(p, "passou") {
        return Ok(Aplicacao::linhas(0));
    }
    let workspace = texto(p, "bancada_id");
    let caminho_remoto = format!("chat-remota:{workspace}");
    let device = versao(p, "device_id", &op.device_id);
    let endereco_hlc = versao(p, "endereco_hlc", &op.hlc);
    let papel_hlc = versao(p, "papel_hlc", &op.hlc);
    let papel_device = versao(p, "papel_device_id", &op.device_id);
    let apagado = texto(p, "apagado_hlc");
    let autor = if texto(p, "autor_json").is_empty() {
        json(&autor_agente(&op.entidade_uuid, endereco))?
    } else {
        json(&ler_json::<Autor>(texto(p, "autor_json"))?)?
    };
    let (mudar_endereco, ja_conflitava) = if let Some(id) = id {
        let (antes, conflito): (String, bool) = c.query_row(
            "SELECT endereco_hlc, conflito_endereco FROM agentes WHERE id = ?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        (endereco_hlc > antes.as_str(), conflito)
    } else {
        (true, false)
    };
    let conflito = ja_conflitava || flag(p, "conflito_endereco");
    let temporario = format!("chat-pendente:{}", op.entidade_uuid);
    let n = c.execute(
        "INSERT INTO agentes(endereco, bancada, nascida, passou, papel, nome, agente, uuid, bancada_id, conversa_uuid, device_id,
            hlc, endereco_hlc, papel_hlc, papel_device_id, apagado_hlc, autor_json, conflito_endereco)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(uuid) WHERE uuid <> '' DO UPDATE SET
            passou = MAX(agentes.passou, excluded.passou),
            nome = IIF(excluded.hlc > agentes.hlc, excluded.nome, agentes.nome),
            agente = IIF(excluded.hlc > agentes.hlc, excluded.agente, agentes.agente),
            bancada_id = IIF(excluded.hlc > agentes.hlc, excluded.bancada_id, agentes.bancada_id),
            conversa_uuid = IIF(excluded.hlc > agentes.hlc, excluded.conversa_uuid, agentes.conversa_uuid),
            hlc = MAX(agentes.hlc, excluded.hlc),
            endereco_hlc = MAX(agentes.endereco_hlc, excluded.endereco_hlc),
            papel = IIF((excluded.papel_hlc, excluded.papel_device_id) > (agentes.papel_hlc, agentes.papel_device_id), excluded.papel, agentes.papel),
            papel_device_id = IIF((excluded.papel_hlc, excluded.papel_device_id) > (agentes.papel_hlc, agentes.papel_device_id), excluded.papel_device_id, agentes.papel_device_id),
            papel_hlc = MAX(agentes.papel_hlc, excluded.papel_hlc),
            conversa = IIF(excluded.apagado_hlc > agentes.apagado_hlc, NULL, agentes.conversa),
            apagado_hlc = MAX(agentes.apagado_hlc, excluded.apagado_hlc)
         WHERE excluded.hlc > agentes.hlc OR excluded.passou > agentes.passou OR excluded.endereco_hlc > agentes.endereco_hlc
            OR (excluded.papel_hlc, excluded.papel_device_id) > (agentes.papel_hlc, agentes.papel_device_id)
            OR excluded.apagado_hlc > agentes.apagado_hlc",
        params![temporario, caminho_remoto, texto(p, "nascida"), flag(p, "passou"), texto(p, "papel"),
            texto(p, "nome"), texto(p, "agente"), op.entidade_uuid, workspace, texto(p, "conversa_uuid"),
            device, op.hlc, endereco_hlc, papel_hlc, papel_device, apagado, autor, conflito],
    )?;
    let conflito_novo = conflito && !ja_conflitava && !mudar_endereco;
    if mudar_endereco || conflito_novo {
        canonizar_enderecos(c, local, &op.entidade_uuid, endereco, mudar_endereco, conflito)?;
    }
    Ok(Aplicacao::linhas(n.max(usize::from(conflito_novo))))
}

struct EnderecoAgente {
    uuid: String,
    endereco: String,
    device: String,
    conflito: bool,
}

fn canonizar_enderecos(
    c: &Connection,
    local: &str,
    alterado: &str,
    novo: &str,
    mudar: bool,
    conflito: bool,
) -> Res<()> {
    if mudar
        && !conflito
        && !c.query_row(
            "SELECT EXISTS (SELECT 1 FROM agentes WHERE uuid <> ?1 AND (
            endereco = ?2 OR conflito_endereco = 1 AND substr(endereco, 1, length(endereco)-5) = ?2))",
            params![alterado, novo],
            |r| r.get::<_, bool>(0),
        )?
    {
        c.execute(
            "UPDATE agentes SET endereco = ? WHERE uuid = ?",
            params![novo, alterado],
        )?;
        return Ok(());
    }
    let mut por_base: BTreeMap<String, Vec<EnderecoAgente>> = BTreeMap::new();
    let mut st = c.prepare("SELECT uuid, endereco, device_id, conflito_endereco FROM agentes ORDER BY uuid")?;
    for a in st.query_map([], |r| {
        Ok(EnderecoAgente {
            uuid: r.get(0)?,
            endereco: r.get(1)?,
            device: r.get(2)?,
            conflito: r.get(3)?,
        })
    })? {
        let mut a = a?;
        let base = if a.uuid == alterado && mudar {
            novo.into()
        } else if a.conflito {
            a.endereco
                .rsplit_once('-')
                .map_or(a.endereco.as_str(), |(s, _)| s)
                .into()
        } else {
            a.endereco.clone()
        };
        if a.uuid == alterado && (mudar || base == novo) {
            a.conflito |= conflito;
        }
        por_base.entry(base).or_default().push(a);
    }

    // Reserva as bases sem colisão (incluindo sufixos numéricos legados).
    let mut usados: BTreeSet<_> = por_base
        .iter()
        .filter(|(_, l)| l.len() == 1 && !l[0].conflito)
        .map(|(base, _)| base.clone())
        .collect();
    let mut alteracoes = Vec::new();
    for (base, agentes) in por_base {
        let conflitou = agentes.len() > 1 || agentes[0].conflito;
        for a in agentes {
            let endereco = if conflitou {
                if a.device == local && a.endereco == base {
                    c.execute(
                        "INSERT OR IGNORE INTO chat_apelidos_locais VALUES (?, ?, ?)",
                        params![base, a.uuid, db::agora()],
                    )?;
                }
                let inicial = u16::from_str_radix(&sufixo_canonico(&a.uuid), 16).expect("sufixo hexadecimal");
                (0..=u16::MAX)
                    .map(|salto| format!("{base}-{:04x}", inicial.wrapping_add(salto)))
                    .find(|e| usados.insert(e.clone()))
                    .ok_or_else(|| Erro::Invalido(format!("Endereços do chat esgotados para {base}")))?
            } else {
                base.clone()
            };
            if endereco != a.endereco || conflitou != a.conflito {
                alteracoes.push((a.uuid, endereco, conflitou));
            }
        }
    }
    // Um canônico pode mudar na sondagem após a chegada de outra identidade.
    // Libera todas as posições antes de gravar as definitivas sob o índice UNIQUE.
    for (uuid, _, _) in &alteracoes {
        c.execute(
            "UPDATE agentes SET endereco = 'chat-pendente:' || uuid WHERE uuid = ?",
            [uuid],
        )?;
    }
    for (uuid, endereco, conflito) in alteracoes {
        c.execute(
            "UPDATE agentes SET endereco = ?, conflito_endereco = ? WHERE uuid = ?",
            params![endereco, conflito, uuid],
        )?;
    }
    Ok(())
}

fn aplicar_canal(c: &Connection, op: &ChatSyncOp, p: &Value) -> Res<Aplicacao> {
    let criado_uuid = texto(p, "criado_por_uuid");
    let encerrado_uuid = texto(p, "encerrado_por_uuid");
    let criado = referencia!(criado_uuid, id_por_uuid(c, "agentes", criado_uuid));
    let encerrado = referencia!(encerrado_uuid, id_por_uuid(c, "agentes", encerrado_uuid));
    let encerrado_em = p["encerrado_em"].as_str();
    let encerrado_hlc = if encerrado_em.is_some() {
        versao(p, "encerrado_hlc", &op.hlc)
    } else {
        ""
    };
    let criado_por_json = autoria(p, "criado_por_json", &op.autor)?;
    let encerrado_por_json = if encerrado_em.is_some() {
        autoria(p, "encerrado_por_json", &op.autor)?
    } else {
        String::new()
    };
    let especie = obrigatorio(p, "especie")?;
    if (especie == "geral") != (op.entidade_uuid == CANAL_GERAL_UUID) {
        return Err(Erro::Invalido("Identidade do canal geral inválida".into()));
    }
    Ok(Aplicacao::linhas(c.execute(
        "INSERT INTO canais(uuid, especie, nome, assunto, criado_em, criado_por, criado_por_json, hlc,
                            encerrado_por, encerrado_por_json, encerrado_em, encerrado_hlc, conclusao, parado, apagado_em)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT(uuid) WHERE uuid <> '' DO UPDATE SET
            nome = IIF(excluded.hlc > canais.hlc, excluded.nome, canais.nome),
            assunto = IIF(excluded.hlc > canais.hlc, excluded.assunto, canais.assunto),
            criado_em = IIF(excluded.hlc > canais.hlc, excluded.criado_em, canais.criado_em),
            criado_por = IIF(excluded.hlc > canais.hlc, excluded.criado_por, canais.criado_por),
            criado_por_json = IIF(excluded.hlc > canais.hlc, excluded.criado_por_json, canais.criado_por_json),
            parado = IIF(excluded.hlc > canais.hlc, excluded.parado, canais.parado),
            hlc = MAX(canais.hlc, excluded.hlc),
            apagado_em = COALESCE(MAX(canais.apagado_em, excluded.apagado_em), canais.apagado_em, excluded.apagado_em)
         WHERE excluded.hlc > canais.hlc OR (canais.apagado_em IS NULL AND excluded.apagado_em IS NOT NULL)
         ", params![op.entidade_uuid, especie, texto(p, "nome"), texto(p, "assunto"), texto(p, "criado_em"),
            criado, criado_por_json, op.hlc, encerrado, encerrado_por_json, encerrado_em, encerrado_hlc,
            p["conclusao"].as_str(), flag(p, "parado"), p["apagado_em"].as_str()],
    )? + if encerrado_em.is_some() {
        c.execute(
            "UPDATE canais SET encerrado_por = ?, encerrado_por_json = ?, encerrado_em = ?, encerrado_hlc = ?, conclusao = ?
             WHERE uuid = ? AND (encerrado_em IS NULL OR encerrado_hlc < ?4)",
            params![encerrado, encerrado_por_json, encerrado_em, encerrado_hlc, p["conclusao"].as_str(), op.entidade_uuid],
        )?
    } else { 0 }))
}

fn autoria(p: &Value, campo: &str, padrao: &Autor) -> Res<String> {
    match &p[campo] {
        Value::Null => json(padrao),
        Value::String(s) if s.is_empty() => json(padrao),
        Value::String(s) => json(&ler_json::<Autor>(s)?),
        a => json(&ler_json::<Autor>(&json(a)?)?),
    }
}

fn aplicar_mensagem(c: &Connection, op: &ChatSyncOp, p: &Value, canal: i64) -> Res<Aplicacao> {
    let autor_uuid = texto(p, "autor_uuid");
    let autor = referencia!(autor_uuid, id_por_uuid(c, "agentes", autor_uuid));
    let resposta_uuid = texto(p, "resposta_uuid");
    let resposta = referencia!(resposta_uuid, mensagem_no_canal(c, canal, resposta_uuid));
    let citacoes: Vec<CitacaoResolvida> = campo_json(p, "citacoes_json")?;
    for citacao in &citacoes {
        let uuid = &citacao.agente_uuid;
        if id_por_uuid(c, "agentes", uuid)?.is_none() {
            return Ok(Aplicacao::Aguarda(uuid.clone()));
        }
    }
    let anterior = id_por_uuid(c, "mensagens", &op.entidade_uuid)?;
    if anterior.is_some() && mensagem_no_canal(c, canal, &op.entidade_uuid)?.is_none() {
        return Err(Erro::Invalido("Mensagem pertence a outro canal".into()));
    }
    let autor_json = autoria(p, "autor_json", &op.autor)?;
    let especie = versao(p, "especie", "fala");
    let mudou = c.execute(
        "INSERT INTO mensagens(uuid, canal, especie, autor, autor_json, texto, criada_em, citacoes_json, opcoes, resposta, hlc, apagado_em)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(uuid) WHERE uuid <> '' DO UPDATE SET
            especie = IIF(excluded.hlc > mensagens.hlc, excluded.especie, mensagens.especie),
            autor = IIF(excluded.hlc > mensagens.hlc, excluded.autor, mensagens.autor),
            autor_json = IIF(excluded.hlc > mensagens.hlc, excluded.autor_json, mensagens.autor_json),
            texto = IIF(excluded.hlc > mensagens.hlc, excluded.texto, mensagens.texto),
            criada_em = IIF(excluded.hlc > mensagens.hlc, excluded.criada_em, mensagens.criada_em),
            citacoes_json = IIF(excluded.hlc > mensagens.hlc, excluded.citacoes_json, mensagens.citacoes_json),
            opcoes = IIF(excluded.hlc > mensagens.hlc, excluded.opcoes, mensagens.opcoes),
            resposta = IIF(excluded.hlc > mensagens.hlc, excluded.resposta, mensagens.resposta),
            hlc = MAX(mensagens.hlc, excluded.hlc),
            apagado_em = COALESCE(excluded.apagado_em, mensagens.apagado_em)
         WHERE excluded.hlc > mensagens.hlc OR (mensagens.apagado_em IS NULL AND excluded.apagado_em IS NOT NULL)",
        params![op.entidade_uuid, canal, especie, autor, autor_json, texto(p, "texto"), texto(p, "criada_em"),
            json(&citacoes)?, p["opcoes"].as_str(), resposta, op.hlc, p["apagado_em"].as_str()],
    )? > 0;
    if mudou && especie == "fala" {
        c.execute(
            "UPDATE canais SET vezes = (
                SELECT COUNT(*) FROM mensagens m WHERE m.canal = ?1 AND m.especie = 'fala' AND m.autor IS NOT NULL
                AND m.apagado_em IS NULL AND NOT EXISTS (
                    SELECT 1 FROM mensagens h WHERE h.canal = ?1 AND h.especie = 'fala' AND h.autor IS NULL
                    AND h.apagado_em IS NULL AND (h.criada_em, h.uuid) > (m.criada_em, m.uuid)
                )
            ) WHERE id = ?1",
            [canal],
        )?;
    }
    Ok(Aplicacao::Mutacao {
        mudou,
        mensagem_nova: mudou && anterior.is_none(),
    })
}

fn aplicar_membro(c: &Connection, op: &ChatSyncOp, p: &Value, canal: i64) -> Res<Aplicacao> {
    let uuid = versao(p, "agente_uuid", &op.entidade_uuid);
    let Some(agente) = id_por_uuid(c, "agentes", uuid)? else {
        return Ok(Aplicacao::Aguarda(uuid.into()));
    };
    let anterior = c
        .query_row(
            "SELECT visto_vetor_json FROM membros WHERE canal = ? AND agente = ?",
            params![canal, agente],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let mut vetor: BTreeMap<String, i64> = anterior.as_deref().map(ler_json).transpose()?.unwrap_or_default();
    for (device, seq) in campo_json::<BTreeMap<String, i64>>(p, "visto_vetor_json")? {
        let visto = vetor.entry(device).or_default();
        *visto = (*visto).max(seq);
    }
    let vetor = json(&vetor)?;
    Ok(Aplicacao::linhas(c.execute(
        "INSERT INTO membros(canal, agente, saiu_em, hlc, visto_vetor_json) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(canal, agente) DO UPDATE SET
            saiu_em = IIF(excluded.hlc > membros.hlc, excluded.saiu_em, membros.saiu_em),
            hlc = MAX(membros.hlc, excluded.hlc), visto_vetor_json = excluded.visto_vetor_json
         WHERE excluded.hlc > membros.hlc OR excluded.visto_vetor_json <> membros.visto_vetor_json",
        params![canal, agente, p["saiu_em"].as_str(), op.hlc, vetor],
    )?))
}

fn rank(estado: &str) -> Res<(u8, bool)> {
    Ok(match estado {
        "fila" => (1, false),
        "lendo" => (2, false),
        "esperando" => (3, false),
        "respondido" => (4, true),
        "calado" | "falhou" | "parado" | "interrompido" => (4, false),
        _ => return Err(Erro::Invalido(format!("Estado de chamado inválido: {estado}"))),
    })
}

fn aplicar_chamado(c: &Connection, local: &str, peer: &str, op: &ChatSyncOp, p: &Value, canal: i64) -> Res<Aplicacao> {
    let m = obrigatorio(p, "mensagem_uuid")?;
    let a = obrigatorio(p, "agente_uuid")?;
    let Some(mensagem) = mensagem_no_canal(c, canal, m)? else {
        return Ok(Aplicacao::Aguarda(m.into()));
    };
    let Some(agente) = id_por_uuid(c, "agentes", a)? else {
        return Ok(Aplicacao::Aguarda(a.into()));
    };
    let estado = obrigatorio(p, "estado")?;
    let estado_rank = rank(estado)?;
    let tentativa = p["tentativa"].as_i64().unwrap_or(1);
    if tentativa < 1 {
        return Err(Erro::Invalido("Tentativa de chamado inválida".into()));
    }
    let estado_hlc = versao(p, "estado_hlc", &op.hlc);
    let lida_hlc = versao(p, "lida_hlc", &op.hlc);
    let anterior = c
        .query_row(
            "SELECT uuid, tentativa, estado, hlc, lida_hlc FROM chamados WHERE mensagem = ? AND agente = ?",
            params![mensagem, agente],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let (ganha, leitura, uuid) = if let Some((uuid, t, e, h, l)) = anterior {
        (
            (tentativa, estado_rank, estado_hlc) > (t, rank(&e)?, &h),
            lida_hlc > l.as_str(),
            uuid.min(op.entidade_uuid.clone()),
        )
    } else {
        (true, true, op.entidade_uuid.clone())
    };
    let devolve = id_por_uuid(c, "canais", texto(p, "devolve_uuid"))?;
    let resposta_uuid = texto(p, "resposta_uuid");
    let resposta = if ganha {
        referencia!(resposta_uuid, mensagem_no_canal(c, canal, resposta_uuid))
    } else {
        None
    };
    let executor = p["executor_device_id"]
        .as_str()
        .filter(|d| !d.is_empty())
        .unwrap_or(&op.device_id);
    // Tudo o que vem de outro par é de origem remota, seja o que for que `op.device_id` diga: quem repassa um diário pode escrever
    // nele o que quiser. A licença nunca passa de `pede`, e sem ela o teto também é `pede`.
    let remoto = peer != local || op.device_id != local;
    let (licenca, licenca_teto) = if remoto {
        let licenca = p["licenca"].as_str().map(|l| if l == "planeja" { "planeja" } else { "pede" });
        let teto = LicencaRemota::parse(texto(p, "licenca_teto")).map_or("pede", LicencaRemota::as_str);
        (licenca, teto)
    } else {
        (p["licenca"].as_str(), texto(p, "licenca_teto"))
    };
    // `autorizado_rpc` é só daqui: o diário não o traz nem o leva, e quem o liga é o RPC `chat.chamar`.
    // Um chamado que nasceu aqui (`origem_remota = 0`) não perde licença nem teto por uma op de outro par.
    Ok(Aplicacao::linhas(c.execute(
        "INSERT INTO chamados(uuid, mensagem, agente, estado, tentativa, executor_device_id, executor_geracao,
             devolve, licenca, licenca_teto, resposta, comecou_em, terminou_em, lida_em, lida_hlc, hlc, origem_remota, autorizado_rpc)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, 0)
         ON CONFLICT(mensagem, agente) DO UPDATE SET
             uuid = excluded.uuid,
             estado = IIF(?18, excluded.estado, chamados.estado),
             tentativa = IIF(?18, excluded.tentativa, chamados.tentativa),
             executor_device_id = IIF(?18, excluded.executor_device_id, chamados.executor_device_id),
             executor_geracao = IIF(?18, excluded.executor_geracao, chamados.executor_geracao),
             devolve = IIF(?18, excluded.devolve, chamados.devolve),
             licenca = IIF(?18 AND (chamados.origem_remota = 1 OR NOT ?17), excluded.licenca, chamados.licenca),
             licenca_teto = IIF(?18 AND (chamados.origem_remota = 1 OR NOT ?17), excluded.licenca_teto, chamados.licenca_teto),
             origem_remota = IIF(chamados.origem_remota = 1 OR (?17 AND chamados.executor_device_id IN (?20, '')), 1, 0),
             resposta = IIF(?18, excluded.resposta, chamados.resposta),
             comecou_em = IIF(?18, excluded.comecou_em, chamados.comecou_em),
             terminou_em = IIF(?18, excluded.terminou_em, chamados.terminou_em),
             hlc = IIF(?18, excluded.hlc, chamados.hlc),
             lida_em = IIF(?19, excluded.lida_em, chamados.lida_em),
             lida_hlc = IIF(?19, excluded.lida_hlc, chamados.lida_hlc)
         WHERE ?18 OR ?19 OR chamados.uuid <> excluded.uuid",
        params![
            uuid,
            mensagem,
            agente,
            estado,
            tentativa,
            executor,
            p["executor_geracao"].as_i64().unwrap_or(0),
            devolve,
            licenca,
            licenca_teto,
            resposta,
            p["comecou_em"].as_str(),
            p["terminou_em"].as_str(),
            p["lida_em"].as_str(),
            lida_hlc,
            estado_hlc,
            remoto,
            ganha,
            leitura,
            local
        ],
    )?))
}
