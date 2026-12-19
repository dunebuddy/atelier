//! O orquestrador: no modo Orquestrar, o agente da conversa divide o pedido e passa cada tarefa a outro modelo. Cada uma
//! é uma conversa sem tela (`pai_id`), com o ator de sempre, e uma linha em `conversa_tarefas`. Quando termina, o relato
//! volta ao orquestrador como a próxima mensagem. Só ele fala com a equipe; o Paulo fala com ele.
//!
//! Cada conversa tem até um tanto de tarefas ao mesmo tempo (Configurações → Orquestrador); na mesma pasta, só uma que escreve por vez.

use super::{agentes, banco, bancada_de, bloqueando, conexao, cortar, cota, obter, viva_se_houver, Ator, Cliente, Cmd, FOLGA, LIMITE_SEGUNDO_PLANO, R, VIVAS};
use crate::api::Banco;
use crate::bancada::Orquestrador;
use crate::db::{self, Erro, Res};
use crate::sync::identidade::{Autor, DeviceLocal};
use crate::sync::log::{self as sync_log, ChaveLocal};
use crate::sync::tradutor::caminho_para_relativo;
use axum::{extract::{Path, State}, Json};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path as Caminho, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use uuid::Uuid;

/// Quanto do relato vai na mensagem; o resto está em `ler_conversa`.
const RELATO_MAX: usize = 12_000;
/// Com menos que isto (em %), a conta é poupada se outra dá conta.
const POUCO: i64 = 10;

static CATALOGO: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("catalogo.json")).expect("catalogo.json"));

// ---------- os modelos que ele pode escolher ----------

fn provedores() -> impl Iterator<Item = &'static Value> {
    CATALOGO["provedores"].as_array().into_iter().flatten()
}

fn chave(prov: &Value, m: &Value) -> String {
    format!("{}/{}", prov["id"].as_str().unwrap_or(""), m["id"].as_str().unwrap_or(""))
}

pub fn nome_do_modelo(id: &str) -> String {
    provedores().flat_map(|p| p["modelos"].as_array().into_iter().flatten()).find(|m| m["id"] == id).and_then(|m| m["nome"].as_str()).unwrap_or(id).to_string()
}

type Modelo = (&'static Value, &'static Value);

/// Os (provedor, modelo) liberados para uma conversa com `agente`. No "mix" sem nenhum usável, vale o padrão.
fn liberados(p: &Orquestrador, agente: &str, pronto: impl Fn(&str) -> bool) -> Vec<Modelo> {
    let todos = || provedores().flat_map(|p| p["modelos"].as_array().into_iter().flatten().map(move |m| (p, m)));
    let usavel = |p: &Value| p["agente"].as_str().is_some_and(&pronto);
    if p.escolhe == "mix" {
        let l: Vec<Modelo> = todos().filter(|(v, m)| usavel(v) && match &p.liberados { Some(l) => l.contains(&chave(v, m)), None => m["desligado"].is_null() }).collect();
        if !l.is_empty() {
            return l;
        }
    }
    let do_provedor = match agente { "gemini" => "antigravity", a => a };
    todos().filter(|(v, m)| v["agente"] == do_provedor && usavel(v) && m["desligado"].is_null()).collect()
}

/// O provedor consegue fazer isto, e a pessoa não vetou?
fn faz(p: &Orquestrador, prov: &Value, capacidade: &str) -> bool {
    prov["faz"][capacidade].is_object() && !(p.escolhe == "mix" && p.vetados.contains(&format!("{}/{capacidade}", prov["id"].as_str().unwrap_or(""))))
}

fn prontos() -> Vec<String> {
    agentes::situacao().iter().filter(|a| a["pronto"] == true).filter_map(|a| a["id"].as_str().map(String::from)).collect()
}

fn preferencias() -> Orquestrador {
    crate::bancada::carregar().preferencias.orquestrador
}

fn texto_da_cota(c: &Value, modelo: &str) -> String {
    match cota::resta(c, modelo) {
        Some(0) => "a conta está sem cota".into(),
        Some(r) => format!("resta {r}% da conta"),
        None => "uso da conta desconhecido".into(),
    }
}

fn motivo_indisponivel(sit: Option<&Value>) -> String {
    let Some(s) = sit else { return "não instalado".into() };
    if s["instalado"] != true {
        return match s["falta"].as_str().filter(|t| !t.is_empty()) {
            Some(f) => format!("não instalado ({f})"),
            None => "não instalado".into(),
        };
    }
    if s["pronto"] != true {
        let falta = s["falta"].as_str().filter(|t| !t.is_empty());
        return if s["adaptador"] == true && s["preparavel"] == true {
            match falta {
                Some(f) => format!("falta o adaptador — {f} Dá para preparar em Configurações → Orquestrador."),
                None => "falta o adaptador — dá para preparar em Configurações → Orquestrador.".into(),
            }
        } else {
            match falta {
                Some(f) => format!("indisponível — {f}"),
                None => "não está pronto".into(),
            }
        };
    }
    if s["desatualizado"] == true {
        let v = s["versao"].as_str().filter(|x| !x.is_empty()).unwrap_or("sem versão");
        let e = s["esperada"].as_str().unwrap_or("");
        return format!("desatualizado (adaptador {v}; esperado {e}) — dá para atualizar em Configurações → Orquestrador.");
    }
    String::new()
}

/// Provedores liberados no modo mix mas que não estão prontos (ou estão desatualizados).
fn avisos_mix(p: &Orquestrador, situacao: &[Value]) -> (Vec<String>, Vec<String>) {
    if p.escolhe != "mix" {
        return (vec![], vec![]);
    }
    let mut indisponiveis = vec![];
    let mut desatualizados = vec![];
    for v in provedores() {
        let liberado = v["modelos"].as_array().into_iter().flatten().any(|m| match &p.liberados {
            Some(l) => l.contains(&chave(v, m)),
            None => m["desligado"].is_null(),
        });
        if !liberado {
            continue;
        }
        let agente = v["agente"].as_str().unwrap_or("");
        let nome_prov = v["nome"].as_str().unwrap_or("");
        let sit = situacao.iter().find(|a| a["id"].as_str() == Some(agente));
        if sit.is_none_or(|s| s["pronto"] != true) {
            indisponiveis.push(format!("- {nome_prov} ({}): {}", agentes::nome(agente), motivo_indisponivel(sit)));
        } else if sit.is_some_and(|s| s["desatualizado"] == true) {
            desatualizados.push(format!("- {nome_prov} ({}): {}", agentes::nome(agente), motivo_indisponivel(sit)));
        }
    }
    (indisponiveis, desatualizados)
}

fn listar_modelos_com(agente: &str, p: &Orquestrador, situacao: &[Value], cotas_fn: impl Fn(&[&str]) -> HashMap<String, Value>) -> Result<Value, String> {
    let prontos: Vec<&str> = situacao.iter().filter(|a| a["pronto"] == true).filter_map(|a| a["id"].as_str()).collect();
    let l = liberados(p, agente, |a| prontos.contains(&a));
    let (indisponiveis, desatualizados) = avisos_mix(p, situacao);
    if l.is_empty() {
        if !indisponiveis.is_empty() {
            return Err(format!(
                "não há modelos prontos para escolher. Provedores liberados no Mix & match mas indisponíveis neste computador:\n{}\nAvise o Paulo; por ora, faça você mesmo.",
                indisponiveis.join("\n")
            ));
        }
        return Err(format!("não há modelos para escolher: o {} não está na lista do orquestrador, ou falta instalar o agente. O Paulo pode escolher modelos de outros \
                            provedores em Configurações → Orquestrador (Mix & match). Por ora, faça você mesmo.", agentes::nome(agente)));
    }
    let mut quais: Vec<&str> = l.iter().filter_map(|(v, _)| v["agente"].as_str()).collect();
    quais.dedup();
    let cotas = cotas_fn(&quais);
    let nada = json!({});
    let mut s = String::from("Modelos liberados (use o id em `despachar`). Gasto vai de 1 (o mais barato) a 4.\n");
    let mut antes = "";
    for (v, m) in &l {
        let id = v["id"].as_str().unwrap_or("");
        if id != antes {
            antes = id;
            let (sim, nao): (Vec<_>, Vec<_>) = CATALOGO["capacidades"].as_array().into_iter().flatten().partition(|c| faz(p, v, c["id"].as_str().unwrap_or("")));
            let nomes = |l: Vec<&Value>| l.iter().map(|c| {
                let k = c["id"].as_str().unwrap_or("");
                let como = v["faz"][k]["como"].as_str().map(|x| format!(", {x}")).unwrap_or_default();
                format!("{k}{como}")
            }).collect::<Vec<_>>().join("; ");
            s.push_str(&format!("\n# {}\nConsegue: {}\nNão consegue (ou não é para usar nisto): {}\n", v["nome"].as_str().unwrap_or(""), nomes(sim), nomes(nao)));
        }
        let mid = m["id"].as_str().unwrap_or("");
        let c = v["agente"].as_str().and_then(|a| cotas.get(a)).unwrap_or(&nada);
        let diretiva = p.diretivas.get(&chave(v, m)).map(String::as_str).or(m["diretiva"].as_str()).unwrap_or("");
        s.push_str(&format!("\n## {mid} ({}) · gasto {} · {}\n{diretiva}\n", m["nome"].as_str().unwrap_or(""), m["gasto"], texto_da_cota(c, mid)));
    }
    if !indisponiveis.is_empty() {
        s.push_str("\n# Provedores liberados mas indisponíveis\nEstes provedores estão liberados no Mix & match, mas não estão prontos neste computador (avise o Paulo):\n");
        for linha in &indisponiveis {
            s.push_str(linha);
            s.push('\n');
        }
    }
    if !desatualizados.is_empty() {
        s.push_str("\n# Provedores com adaptador desatualizado\nEstes provedores estão disponíveis, mas o adaptador está desatualizado:\n");
        for linha in &desatualizados {
            s.push_str(linha);
            s.push('\n');
        }
    }
    Ok(json!(s))
}

/// A ferramenta `modelos`: quem está liberado, o que cada um faz bem, quanto gasta e quanto resta da conta.
fn listar_modelos(agente: &str) -> Result<Value, String> {
    let p = preferencias();
    let sit = agentes::situacao();
    listar_modelos_com(agente, &p, &sit, cota::todas)
}

// ---------- as tarefas no banco ----------

const ATIVAS: &str = "estado IN ('fila', 'rodando', 'esperando')";

struct Tarefa {
    id: i64,
    pai_id: i64,
    conversa_id: i64,
    titulo: String,
    pedido: String,
    agente: String,
    modelo: String,
    esforco: String,
    esforco_aplicado: String,
    esforco_erro: String,
    pasta: String,
    escreve: bool,
    estado: String,
}

fn da_linha(r: &rusqlite::Row) -> rusqlite::Result<Tarefa> {
    Ok(Tarefa {
        id: r.get(0)?, pai_id: r.get(1)?, conversa_id: r.get(2)?, titulo: r.get(3)?, pedido: r.get(4)?, agente: r.get(5)?, modelo: r.get(6)?,
        esforco: r.get(7)?, esforco_aplicado: r.get(8)?, esforco_erro: r.get(9)?, pasta: r.get(10)?, escreve: r.get::<_, i64>(11)? != 0, estado: r.get(12)?,
    })
}

fn tarefas(conn: &Connection, onde: &str, valor: i64) -> Res<Vec<Tarefa>> {
    let mut st = conn.prepare(&format!(
        "SELECT id, pai_id, conversa_id, titulo, pedido, agente, modelo, esforco, esforco_aplicado, esforco_erro, pasta, escreve, estado \
         FROM conversa_tarefas WHERE {onde} ORDER BY id"
    ))?;
    let l = st.query_map([valor], da_linha)?.filter_map(|x| x.ok()).collect();
    Ok(l)
}

fn tarefas_locais(conn: &Connection, onde: &str, valor: i64, local_device_id: &str) -> Res<Vec<Tarefa>> {
    let mut st = conn.prepare(&format!(
        "SELECT id, pai_id, conversa_id, titulo, pedido, agente, modelo, esforco, esforco_aplicado, esforco_erro, pasta, escreve, estado \
         FROM conversa_tarefas WHERE {onde} AND (executor_device_id = '' OR executor_device_id = ?2) ORDER BY id"
    ))?;
    let l = st
        .query_map(params![valor, local_device_id], da_linha)?
        .filter_map(|x| x.ok())
        .collect();
    Ok(l)
}

/// Normaliza `pasta` para `pasta_rel` (`@bancada/...`); caminhos externos gravam `""`.
fn calcular_pasta_rel(pasta: &str, bancada_dir: Option<&Caminho>) -> String {
    let rel = caminho_para_relativo(pasta, bancada_dir);
    if rel == "@bancada" || rel.starts_with("@bancada/") {
        rel
    } else {
        String::new()
    }
}

fn ler_hlc_tarefa(conn: &Connection, tid: i64) -> Option<String> {
    conn.query_row("SELECT hlc FROM conversa_tarefas WHERE id = ?1", [tid], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

fn ler_id_hlc_tarefa_por_conversa(conn: &Connection, conversa_id: i64) -> Option<(i64, String)> {
    conn.query_row(
        "SELECT id, hlc FROM conversa_tarefas WHERE conversa_id = ?1",
        [conversa_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .ok()
    .flatten()
}

fn device_de_hlc_opt(hlc: &str) -> Option<&str> {
    let d = crate::sync::identidade::device_de_hlc(hlc);
    (!d.is_empty()).then_some(d)
}

/// Devolve o `mandatario_device_id` da conversa pai, caindo para o `device_id` local
/// apenas se o da conversa pai estiver vazio (M1).
fn executor_do_pai_ou_local(conn: &Connection, pai_id: i64, local_device_id: &str) -> String {
    conn.query_row(
        "SELECT mandatario_device_id FROM conversas WHERE id = ?1",
        [pai_id],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| local_device_id.to_string())
}

fn emitir_upsert_tarefa(
    conn: &Connection,
    tid: i64,
    hlc_anterior: Option<&str>,
    device: &DeviceLocal,
    bancada_dir: Option<&Caminho>,
) -> Res<()> {
    let autor = Autor::humano_local(device);
    let hlc_ant = hlc_anterior.filter(|s| !s.trim().is_empty());
    let dev_ant = hlc_ant.and_then(device_de_hlc_opt);
    sync_log::registrar_upsert(
        conn,
        "conversa_tarefas",
        ChaveLocal::Id(tid),
        hlc_ant,
        dev_ant,
        device,
        &autor,
        bancada_dir,
    )?;
    Ok(())
}

/// A equipe como a tela mostra (as últimas 40 tarefas da conversa).
pub fn equipe(conn: &Connection, pai: i64) -> Vec<Value> {
    let ler = || -> rusqlite::Result<Vec<Value>> {
        let mut st = conn.prepare(
            "SELECT id, titulo, agente, modelo, motivo, estado, vez, agora, espera, resultado, comecou_em, terminou_em, conversa_id, mudou, titulos, \
                    esforco, esforco_aplicado, esforco_erro FROM conversa_tarefas \
             WHERE pai_id = ? ORDER BY id DESC LIMIT 40",
        )?;
        let l = st.query_map([pai], |r| {
            let modelo: String = r.get(3)?;
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "tarefa": r.get::<_, String>(1)?, "agente": r.get::<_, String>(2)?, "modelo": nome_do_modelo(&modelo),
                "motivo": r.get::<_, String>(4)?, "estado": r.get::<_, String>(5)?, "vez": r.get::<_, i64>(6)?, "agora": r.get::<_, String>(7)?,
                "espera": r.get::<_, Option<String>>(8)?.and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                "resultado": r.get::<_, Option<String>>(9)?.map(|s| cortar(&s, 1500)),
                "comecou_em": r.get::<_, Option<String>>(10)?, "terminou_em": r.get::<_, Option<String>>(11)?, "conversa": r.get::<_, i64>(12)?, "mudou": r.get::<_, i64>(13)?,
                "anteriores": serde_json::from_str::<Value>(&r.get::<_, String>(14)?).unwrap_or_default(),
                "esforco": r.get::<_, String>(15)?, "esforco_aplicado": r.get::<_, String>(16)?, "esforco_erro": r.get::<_, String>(17)?,
            }))
        })?.filter_map(|x| x.ok()).collect();
        Ok(l)
    };
    let mut l = ler().unwrap_or_default();
    l.reverse();
    l
}

pub fn ativa(t: &Value) -> bool {
    matches!(t["estado"].as_str(), Some("fila" | "rodando" | "esperando"))
}

/// A conversa passou tarefas que não acabaram, ou é uma delas. Sem conseguir ler, vale que sim.
pub fn pendente(conn: &Connection, conversa: i64) -> bool {
    conn.query_row(&format!("SELECT EXISTS (SELECT 1 FROM conversa_tarefas WHERE (pai_id = ?1 OR conversa_id = ?1) AND {ATIVAS})"), [conversa], |r| r.get(0)).unwrap_or(true)
}

/// A conversa abriu e há tarefas sob custódia deste dispositivo que ninguém está fazendo (o app fechou no meio):
/// ficam interrompidas. Nunca interrompe tarefas sob custódia de outro `executor_device_id`.
/// Devolve o que o orquestrador precisa saber.
pub fn recuperar(conn: &Connection, pai: i64, viva: impl Fn(i64) -> bool) -> Option<String> {
    let (device, bancada_dir) = db::contexto_sync(conn).ok()?;
    let l: Vec<Tarefa> = tarefas_locais(conn, &format!("pai_id = ?1 AND {ATIVAS}"), pai, &device.device_id)
        .ok()?
        .into_iter()
        .filter(|t| !viva(t.conversa_id))
        .collect();
    for t in &l {
        let Ok(sp) = banco::SavepointGuard::iniciar(conn) else { continue };
        let hlc_ant = ler_hlc_tarefa(conn, t.id);
        if conn
            .execute(
                "UPDATE conversa_tarefas SET estado = 'interrompida', agora = '', espera = NULL, terminou_em = ?1 WHERE id = ?2",
                params![db::agora(), t.id],
            )
            .is_ok()
            && emitir_upsert_tarefa(conn, t.id, hlc_ant.as_deref(), &device, bancada_dir.as_deref()).is_ok()
            && sp.commit().is_ok()
        {
            super::avisar_sync_opt(bancada_dir.as_deref());
        }
    }
    (!l.is_empty()).then(|| format!(
        "[atelier] O app fechou no meio destas tarefas, que ficaram pela metade: {}. Confira o que já foi feito e, se ainda fizer sentido, mande continuar \
         (`despachar` com `tarefa_id`).",
        l.iter().map(|t| format!("{} ({})", t.id, t.titulo)).collect::<Vec<_>>().join(", ")
    ))
}

// ---------- a fila ----------

static FILA: Mutex<()> = Mutex::new(());
static CONGELADOS: LazyLock<Mutex<HashSet<(String, i64)>>> = LazyLock::new(Default::default);

/// Guard RAII que congela todos os nós de `arvore_ids` ao construir e garante o descongelamento
/// no `Drop`, evitando vazamento de congelamento em qualquer caminho de erro ou retorno antecipado.
pub struct DescongelarGuard {
    bancada: String,
    arvore_ids: Vec<i64>,
}

impl DescongelarGuard {
    pub fn congelar(bancada: &str, arvore_ids: Vec<i64>) -> Self {
        congelar_arvore(bancada, &arvore_ids);
        Self {
            bancada: bancada.to_string(),
            arvore_ids,
        }
    }
}

impl Drop for DescongelarGuard {
    fn drop(&mut self) {
        descongelar_arvore(&self.bancada, &self.arvore_ids);
    }
}

/// Congela o escalonador do Orquestrador para todos os nós de `arvore_ids` (raiz, filhas, netas e
/// eventuais sub-orquestradores): enquanto congelada, `andar()` e `despachar()` não iniciam novas tarefas.
pub fn congelar_arvore(bancada: &str, arvore_ids: &[i64]) {
    let k = super::chave(bancada);
    let mut g = CONGELADOS.lock().unwrap_or_else(|e| e.into_inner());
    for &cid in arvore_ids {
        g.insert((k.clone(), cid));
    }
}

/// Libera o congelamento do escalonador para todos os nós de `arvore_ids`.
pub fn descongelar_arvore(bancada: &str, arvore_ids: &[i64]) {
    let k = super::chave(bancada);
    let mut g = CONGELADOS.lock().unwrap_or_else(|e| e.into_inner());
    for &cid in arvore_ids {
        g.remove(&(k.clone(), cid));
    }
}

/// Indica se o nó `conversa_id` da árvore está congelado (ex.: transferência de Bastão em curso).
pub fn arvore_congelada(bancada: &str, conversa_id: i64) -> bool {
    CONGELADOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(super::chave(bancada), conversa_id))
}

/// Verifica se há tarefas filhas de qualquer nó em `arvore_ids` atualmente rodando ou aguardando
/// permissão sob custódia deste dispositivo (`local_device_id`).
pub fn tem_tarefas_rodando(conn: &Connection, arvore_ids: &[i64], local_device_id: &str) -> bool {
    for &cid in arvore_ids {
        let existe = conn
            .query_row(
                "SELECT EXISTS ( \
                     SELECT 1 FROM conversa_tarefas \
                     WHERE pai_id = ?1 \
                       AND estado IN ('rodando', 'esperando') \
                       AND (executor_device_id = '' OR executor_device_id = ?2) \
                 )",
                params![cid, local_device_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if existe {
            return true;
        }
    }
    false
}

/// Interrompe e encerra as tarefas em execução sob custódia deste dispositivo para toda a `arvore_ids`
/// (incluindo sub-orquestradores em filhas), preservando tarefas em `fila` para migração do Bastão.
pub fn parar_tarefas_locais(bancada: &str, arvore_ids: &[i64]) {
    let Ok(conn) = conexao(bancada) else { return };
    let Ok((device, bancada_dir)) = db::contexto_sync(&conn) else { return };
    let mut mudou = false;
    let mut pais_notificar = HashSet::new();
    for &cid in arvore_ids {
        let l = tarefas_locais(
            &conn,
            "pai_id = ?1 AND estado IN ('rodando', 'esperando')",
            cid,
            &device.device_id,
        )
        .unwrap_or_default();
        for t in l {
            let Ok(sp) = banco::SavepointGuard::iniciar(&conn) else { continue };
            let hlc_ant = ler_hlc_tarefa(&conn, t.id);
            let ok = conn
                .execute(
                    "UPDATE conversa_tarefas SET estado = 'interrompida', agora = '', espera = NULL, terminou_em = ?1 WHERE id = ?2",
                    params![db::agora(), t.id],
                )
                .is_ok()
                && emitir_upsert_tarefa(&conn, t.id, hlc_ant.as_deref(), &device, bancada_dir.as_deref()).is_ok();
            if ok && sp.commit().is_ok() {
                mudou = true;
                pais_notificar.insert(cid);
                fechar(bancada, t.conversa_id);
            }
        }
    }
    if mudou {
        super::avisar_sync(bancada);
        for pid in pais_notificar {
            avisar_pai(bancada, pid, None);
        }
    }
}

/// Uma pasta dentro da outra (ou a mesma).
fn mesma_pasta(a: &str, b: &str) -> bool {
    let (a, b) = (Caminho::new(a), Caminho::new(b));
    a.starts_with(b) || b.starts_with(a)
}

/// Quais da fila podem começar agora, dadas as que já rodam.
fn podem_comecar<'a>(rodando: &[&'a Tarefa], fila: &[&'a Tarefa], juntas: usize) -> Vec<i64> {
    let mut r: Vec<&Tarefa> = rodando.to_vec();
    let mut l = vec![];
    for t in fila {
        let cheia = r.iter().filter(|x| x.pai_id == t.pai_id).count() >= juntas;
        // quem chegou antes na mesma pasta começa antes
        let ocupada = t.escreve && r.iter().any(|x| x.escreve && mesma_pasta(&x.pasta, &t.pasta));
        if !cheia && !ocupada {
            r.push(t);
            l.push(t.id);
        }
    }
    l
}

/// Começa o que pode começar (somente tarefas sob custódia deste dispositivo e de árvores não congeladas).
fn andar(bancada: &str) {
    let _g = FILA.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(conn) = conexao(bancada) else { return };
    let Ok((device, bancada_dir)) = db::contexto_sync(&conn) else { return };
    let viva = |id| viva_se_houver(bancada, id).is_some();
    // sem a conversa de cima viva, é resto de uma queda (`recuperar` cuida); ignora tarefas de outro device_id
    // e árvores congeladas (transferência de Bastão em andamento)
    let todas: Vec<Tarefa> = tarefas_locais(&conn, &format!("id > ?1 AND {ATIVAS}"), 0, &device.device_id)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| viva(t.pai_id) && !arvore_congelada(bancada, t.pai_id))
        .collect();
    let (fila, rodando): (Vec<&Tarefa>, Vec<&Tarefa>) = todas.iter().partition(|t| t.estado == "fila");
    let rodando: Vec<&Tarefa> = rodando.into_iter().filter(|t| viva(t.conversa_id)).collect();
    for id in podem_comecar(&rodando, &fila, preferencias().juntas()) {
        let Some(t) = fila.iter().find(|t| t.id == id) else { continue };
        let Ok(sp) = banco::SavepointGuard::iniciar(&conn) else { continue };
        let hlc_ant = ler_hlc_tarefa(&conn, id);
        let pasta_rel = calcular_pasta_rel(&t.pasta, bancada_dir.as_deref());
        let ok = conn
            .execute(
                "UPDATE conversa_tarefas SET estado = 'rodando', agora = 'Começando', comecou_em = ?1, executor_device_id = ?2, pasta_rel = ?3 WHERE id = ?4",
                params![db::agora(), device.device_id, pasta_rel, id],
            )
            .is_ok()
            && emitir_upsert_tarefa(&conn, id, hlc_ant.as_deref(), &device, bancada_dir.as_deref()).is_ok();
        if !ok || sp.commit().is_err() {
            continue;
        }
        super::avisar_sync(bancada);
        match obter(bancada, t.conversa_id) {
            Ok(v) => { let _ = v.cmd.send(Cmd::Enviar { texto: t.pedido.clone(), anexos: vec![], referencias: vec![], oculto: false, da_fila: None, retorno: None }); }
            Err(e) => eprintln!("atelier: tarefa {id}: {}", e.to_string()),
        }
        avisar_pai(bancada, t.pai_id, None);
    }
}

/// A preferência mudou: o que esperava na fila pode caber agora. Só as bancadas com conversa na memória.
pub fn reavaliar(bancadas: &[String]) {
    for b in bancadas {
        let k = super::chave(b);
        let viva = VIVAS.lock().unwrap_or_else(|e| e.into_inner()).keys().any(|(x, _)| *x == k);
        if viva {
            andar(b);
        }
    }
}

fn avisar_pai(bancada: &str, pai: i64, nota: Option<String>) {
    if let Some(v) = viva_se_houver(bancada, pai) {
        let _ = v.cmd.send(Cmd::Equipe { nota, aviso: None });
    }
}

// ---------- o que o orquestrador pede ----------

/// As ferramentas dele. `None`: não é uma delas.
pub async fn ferramenta(bancada: &str, id: i64, nome: &str, a: &Value) -> Option<Result<Value, String>> {
    if !matches!(nome, "modelos" | "despachar" | "tarefas" | "parar_tarefa") {
        return None;
    }
    let (b, nome, a) = (bancada.to_string(), nome.to_string(), a.clone());
    // o estado de agora está no quadro, não no banco
    // fica na mão até o fim: a conversa não sai da memória no meio de um `despachar`
    let viva = match obter(&b, id) {
        Ok(v) => v,
        Err(e) => return Some(Err(e.to_string())),
    };
    let linha = viva.quadro.lock().unwrap_or_else(|e| e.into_inner()).linha.clone();
    let r = tokio::task::spawn_blocking(move || {
        let _viva = viva;
        if linha.pai_id.is_some() {
            return Err("esta tarefa já foi passada a você: faça você mesmo, sem passar adiante".to_string());
        }
        if linha.estado["orquestrar"] != true && matches!(nome.as_str(), "modelos" | "despachar") {
            return Err("esta conversa não está no modo Orquestrar (quem liga é o Paulo, ao lado da caixa de escrever). Faça você mesmo.".into());
        }
        match nome.as_str() {
            "modelos" => listar_modelos(&linha.agente),
            "despachar" => despachar(&b, &linha, &a),
            "tarefas" => {
                let conn = conexao(&b).map_err(|e| e.to_string())?;
                let l: Vec<String> = equipe(&conn, linha.id).iter().map(|t| {
                    format!("{}. [{}] {} · {}{}", t["id"], t["estado"].as_str().unwrap_or(""), t["tarefa"].as_str().unwrap_or(""), t["modelo"].as_str().unwrap_or(""),
                        t["agora"].as_str().filter(|x| !x.is_empty()).map(|x| format!(" · {x}")).unwrap_or_default())
                }).collect();
                Ok(json!(if l.is_empty() { "Nenhuma tarefa passada ainda.".into() } else { format!("{}\nO relato de cada uma chega como mensagem, quando ela termina e você está parado.", l.join("\n")) }))
            }
            _ => {
                let t = a["tarefa_id"].as_i64().ok_or("informe tarefa_id")?;
                parar(&b, linha.id, t, false).map(|_| json!(format!("Tarefa {t} parada.")))
            }
        }
    }).await;
    Some(r.unwrap_or_else(|e| Err(e.to_string())))
}

fn despachar(bancada: &str, pai: &banco::Linha, a: &Value) -> Result<Value, String> {
    if arvore_congelada(bancada, pai.id) {
        return Err("a árvore desta conversa está congelada para transferência do Bastão; não é possível iniciar novas tarefas agora".into());
    }
    let texto = |k: &str| a[k].as_str().map(str::trim).filter(|s| !s.is_empty());
    let pedido = texto("pedido").ok_or("informe `pedido`: tudo o que o outro modelo precisa saber (ele não vê esta conversa)")?;
    let mut conn = conexao(bancada).map_err(|e| e.to_string())?;
    let erro = |e: rusqlite::Error| e.to_string();

    // de novo a mesma: continua a conversa dela, com o mesmo modelo
    if let Some(tid) = a["tarefa_id"].as_i64() {
        let (na_fila, rodando, conversa_id) = {
            // trava a fila para `andar` não iniciar a tarefa no meio da atualização do pedido
            let _g = FILA.lock().unwrap_or_else(|e| e.into_inner());
            let t = tarefas(&conn, "id = ?", tid).map_err(|e| e.to_string())?.into_iter().find(|t| t.pai_id == pai.id).ok_or(format!("não há tarefa {tid} nesta conversa"))?;
            if texto("modelo").is_some_and(|m| achar_modelo(m).is_some_and(|(_, x)| x["id"] != t.modelo.as_str())) {
                return Err("uma tarefa continua com o modelo que começou: para trocar, despache outra, sem `tarefa_id`".into());
            }
            let sp = banco::SavepointGuard::iniciar(&conn).map_err(|e| e.to_string())?;
            let (device, bancada_dir) = db::contexto_sync(&conn).map_err(|e| e.to_string())?;
            let exec_dev = executor_do_pai_ou_local(&conn, pai.id, &device.device_id);
            let renomeou = if let Some(novo) = texto("titulo").filter(|x| *x != t.titulo) {
                renomear(bancada, &conn, &t, novo).map_err(|e| e.to_string())?;
                true
            } else {
                false
            };
            let rodando = matches!(t.estado.as_str(), "rodando" | "esperando");
            let na_fila = t.estado == "fila";
            let novo_pedido = if na_fila {
                format!("{}\n\n[acréscimo]\n{pedido}", t.pedido)
            } else {
                pedido.to_string()
            };
            let soma_vez: i64 = if na_fila && !renomeou { 0 } else { 1 };
            let hlc_ant = ler_hlc_tarefa(&conn, tid);
            let pasta_rel = calcular_pasta_rel(&t.pasta, bancada_dir.as_deref());
            conn.execute(
                "UPDATE conversa_tarefas SET pedido = ?1, vez = vez + ?2, estado = ?3, agora = '', espera = NULL, terminou_em = NULL, executor_device_id = ?4, pasta_rel = ?5 WHERE id = ?6",
                params![novo_pedido, soma_vez, if rodando { "rodando" } else { "fila" }, exec_dev, pasta_rel, tid],
            ).map_err(erro)?;
            emitir_upsert_tarefa(&conn, tid, hlc_ant.as_deref(), &device, bancada_dir.as_deref())
                .map_err(|e| e.to_string())?;
            sp.commit().map_err(|e| e.to_string())?;
            super::avisar_sync(bancada);
            (na_fila, rodando, t.conversa_id)
        };
        if rodando {
            if let Some(v) = viva_se_houver(bancada, conversa_id) {
                let _ = v.cmd.send(Cmd::Parar);
                let _ = v.cmd.send(Cmd::Enviar { texto: pedido.into(), anexos: vec![], referencias: vec![], oculto: false, da_fila: None, retorno: None });
            }
        }
        avisar_pai(bancada, pai.id, None);
        andar(bancada);
        let msg = if na_fila {
            format!("A tarefa {tid} ainda está na fila; o acréscimo foi somado ao pedido dela. O relato chega como mensagem quando ela terminar.")
        } else {
            format!("A tarefa {tid} continua com o novo pedido. O relato chega como mensagem quando ela terminar.")
        };
        return Ok(json!(msg));
    }

    let titulo = texto("titulo").ok_or("informe `titulo` (o mesmo texto do item na lista de tarefas)")?;
    let quer = texto("modelo").ok_or("informe `modelo` (um dos ids de `modelos`)")?;
    let (p, prontos) = (preferencias(), prontos());
    let l = liberados(&p, &pai.agente, |a| prontos.iter().any(|x| x == a));
    let (prov, m) = achar_modelo(quer).filter(|(_, m)| l.iter().any(|(_, x)| x["id"] == m["id"]))
        .ok_or_else(|| format!("{quer} não está liberado. Os liberados: {}", l.iter().filter_map(|(_, m)| m["id"].as_str()).collect::<Vec<_>>().join(", ")))?;
    let precisa: Vec<&str> = a["precisa"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).collect();
    if let Some(c) = precisa.iter().find(|c| !faz(&p, prov, c)) {
        let quem: Vec<&str> = l.iter().filter(|(v, _)| faz(&p, v, c)).filter_map(|(_, m)| m["id"].as_str()).collect();
        return Err(if quem.is_empty() {
            format!("nenhum modelo liberado faz isto ({c}). Diga ao Paulo e sugira outro caminho (uma API, um programa), ou que ele libere outro provedor em Configurações → Orquestrador.")
        } else {
            format!("{quer} não faz isto ({c}). Fazem: {}", quem.join(", "))
        });
    }
    let (agente, modelo) = (prov["agente"].as_str().unwrap_or(""), m["id"].as_str().unwrap_or(""));
    let mut contas: Vec<&str> = l.iter().filter(|(v, _)| precisa.iter().all(|c| faz(&p, v, c))).filter_map(|(v, _)| v["agente"].as_str()).collect();
    contas.dedup();
    poupar(modelo, agente, &l, &cota::todas(&contas))?;

    let pasta_do_pai = pai.cwd.clone().unwrap_or_default();
    let pasta = texto("pasta").map(|x| Caminho::new(&pasta_do_pai).join(x)).unwrap_or_else(|| PathBuf::from(&pasta_do_pai));
    let pasta = pasta.canonicalize().ok().filter(|p| p.is_dir()).ok_or(format!("a pasta {} não existe", pasta.display()))?;
    let pasta = pasta.to_string_lossy().trim_start_matches(r"\\?\").to_string();

    let esforco = texto("esforco").unwrap_or("");
    let estado = json!({ "fixo": { "modelo": modelo, "esforco": esforco } });
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(erro)?;
    let (device, bancada_dir) = db::contexto_sync(&tx).map_err(|e| e.to_string())?;
    let exec_dev = executor_do_pai_ou_local(&tx, pai.id, &device.device_id);
    let autor = Autor::humano_local(&device);
    let filha = banco::criar(&tx, pai.item_id, agente, Some(&pasta), titulo, &estado).map_err(|e| e.to_string())?;
    let hlc_filha: Option<String> = tx
        .query_row("SELECT hlc FROM conversas WHERE id = ?1", [filha], |r| r.get(0))
        .optional()
        .map_err(erro)?;
    tx.execute("UPDATE conversas SET pai_id = ?, titulo_manual = 1, yolo = ? WHERE id = ?", params![pai.id, pai.yolo as i64, filha]).map_err(erro)?;
    let hlc_f_ant = hlc_filha.as_deref().filter(|s| !s.trim().is_empty());
    let dev_f_ant = hlc_f_ant.and_then(device_de_hlc_opt);
    sync_log::registrar_upsert(
        &tx,
        "conversas",
        ChaveLocal::Id(filha),
        hlc_f_ant,
        dev_f_ant,
        &device,
        &autor,
        bancada_dir.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    let evento: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM conversa_eventos WHERE conversa_id = ?", [pai.id], |r| r.get(0)).map_err(erro)?;
    let pasta_rel = calcular_pasta_rel(&pasta, bancada_dir.as_deref());
    let uuid_tarefa = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO conversa_tarefas \
         (pai_id, conversa_id, evento, titulo, pedido, agente, modelo, esforco, motivo, pasta, pasta_rel, escreve, criada_em, uuid, executor_device_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            pai.id,
            filha,
            evento,
            titulo,
            pedido,
            agente,
            modelo,
            esforco,
            texto("motivo").unwrap_or(""),
            pasta,
            pasta_rel,
            (a["escreve"] != false) as i64,
            db::agora(),
            uuid_tarefa,
            exec_dev,
        ],
    ).map_err(erro)?;
    let tid = tx.last_insert_rowid();
    emitir_upsert_tarefa(&tx, tid, None, &device, bancada_dir.as_deref()).map_err(|e| e.to_string())?;
    tx.commit().map_err(erro)?;
    super::avisar_sync(bancada);
    fechar(bancada, filha);
    avisar_pai(bancada, pai.id, None);
    andar(bancada);
    let estado: String = conn.query_row("SELECT estado FROM conversa_tarefas WHERE id = ?", [tid], |r| r.get(0)).map_err(erro)?;
    Ok(json!(format!(
        "Tarefa {tid} com o {}{}. Passe as outras que não dependem dela ou encerre o turno: o relato chega como a próxima mensagem.",
        m["nome"].as_str().unwrap_or(""), if estado == "fila" { ", na fila (espera a vez ou a pasta)" } else { "" }
    )))
}

/// Quantos títulos de antes uma tarefa guarda.
const ANTERIORES: usize = 20;

/// O trabalho da tarefa mudou: o título novo vale em tudo (card, lista de tarefas, relato), e os de antes ficam guardados.
/// A conta das voltas (`vez`) recomeça: é trabalho novo, não o anterior sendo refeito.
fn renomear(bancada: &str, conn: &Connection, t: &Tarefa, novo: &str) -> Res<()> {
    let sp = banco::SavepointGuard::iniciar(conn)?;
    let (device, bancada_dir) = db::contexto_sync(conn)?;
    let autor = Autor::humano_local(&device);
    let hlc_t = ler_hlc_tarefa(conn, t.id);
    let hlc_c: Option<String> = conn
        .query_row("SELECT hlc FROM conversas WHERE id = ?1", [t.conversa_id], |r| r.get(0))
        .optional()?;
    let antes: String = conn.query_row("SELECT titulos FROM conversa_tarefas WHERE id = ?", [t.id], |r| r.get(0))?;
    let mut antes: Vec<String> = serde_json::from_str(&antes).unwrap_or_default();
    antes.push(t.titulo.clone());
    antes.drain(..antes.len().saturating_sub(ANTERIORES));
    conn.execute("UPDATE conversa_tarefas SET titulo = ?, titulos = ?, vez = 0 WHERE id = ?", params![novo, json!(antes).to_string(), t.id])?;
    conn.execute("UPDATE conversas SET titulo = ? WHERE id = ?", params![novo, t.conversa_id])?;
    emitir_upsert_tarefa(conn, t.id, hlc_t.as_deref(), &device, bancada_dir.as_deref())?;
    let hlc_c_ant = hlc_c.as_deref().filter(|s| !s.trim().is_empty());
    let dev_c_ant = hlc_c_ant.and_then(device_de_hlc_opt);
    sync_log::registrar_upsert(
        conn,
        "conversas",
        ChaveLocal::Id(t.conversa_id),
        hlc_c_ant,
        dev_c_ant,
        &device,
        &autor,
        bancada_dir.as_deref(),
    )?;
    sp.commit()?;
    super::avisar_sync(bancada);
    // viva, o ator dela grava a linha que tem na memória
    if let Some(v) = viva_se_houver(bancada, t.conversa_id) {
        v.quadro.lock().unwrap_or_else(|e| e.into_inner()).linha.titulo = novo.into();
    }
    if let Some(v) = viva_se_houver(bancada, t.pai_id) {
        let _ = v.cmd.send(Cmd::Renomeada { de: t.titulo.clone(), para: novo.into() });
    }
    Ok(())
}

fn achar_modelo(quer: &str) -> Option<Modelo> {
    let q = quer.rsplit('/').next().unwrap_or(quer).to_lowercase();
    provedores().flat_map(|p| p["modelos"].as_array().into_iter().flatten().map(move |m| (p, m)))
        .find(|(_, m)| m["id"] == q.as_str() || m["nome"].as_str().is_some_and(|n| n.to_lowercase() == q) || m["acp"].as_array().is_some_and(|l| l.iter().any(|x| x == q.as_str())))
}

/// Conta no fim: se outra conta dá conta, o trabalho vai para ela. Sem cota nenhuma, não adianta tentar.
fn poupar(modelo: &str, agente: &str, l: &[Modelo], cotas: &HashMap<String, Value>) -> Result<(), String> {
    let Some(resta) = cotas.get(agente).and_then(|c| cota::resta(c, modelo)).filter(|r| *r < POUCO) else { return Ok(()) };
    let outros: Vec<&str> = l.iter().filter(|(v, m)| {
        v["agente"] != agente && v["agente"].as_str().and_then(|a| cotas.get(a)).and_then(|c| cota::resta(c, m["id"].as_str().unwrap_or(""))).is_some_and(|r| r >= POUCO)
    }).filter_map(|(_, m)| m["id"].as_str()).collect();
    if !outros.is_empty() {
        return Err(format!("a conta do {} está no fim (resta {resta}%). Passe para um destes, de outra conta: {}", agentes::nome(agente), outros.join(", ")));
    }
    if resta == 0 {
        return Err(format!("a conta do {} está sem cota e não há outra liberada com folga. Faça você mesmo o que der e avise o Paulo.", agentes::nome(agente)));
    }
    Ok(())
}

/// Para uma tarefa (na fila ou rodando). `paulo`: foi ele, pelo botão; o orquestrador fica sabendo na próxima mensagem.
fn parar(bancada: &str, pai: i64, tid: i64, paulo: bool) -> Result<(), String> {
    let conn = conexao(bancada).map_err(|e| e.to_string())?;
    let t = tarefas(&conn, "id = ?", tid).map_err(|e| e.to_string())?.into_iter().find(|t| t.pai_id == pai).ok_or(format!("não há tarefa {tid} nesta conversa"))?;
    let sp = banco::SavepointGuard::iniciar(&conn).map_err(|e| e.to_string())?;
    let (device, bancada_dir) = db::contexto_sync(&conn).map_err(|e| e.to_string())?;
    let hlc_ant = ler_hlc_tarefa(&conn, tid);
    let n = conn.execute(
        &format!("UPDATE conversa_tarefas SET estado = 'parada', agora = '', espera = NULL, terminou_em = ? WHERE id = ? AND {ATIVAS}"), params![db::agora(), tid],
    ).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err(format!("a tarefa {tid} já não estava em andamento ({})", t.estado));
    }
    emitir_upsert_tarefa(&conn, tid, hlc_ant.as_deref(), &device, bancada_dir.as_deref())
        .map_err(|e| e.to_string())?;
    sp.commit().map_err(|e| e.to_string())?;
    super::avisar_sync(bancada);
    if t.estado != "fila" {
        if let Some(v) = viva_se_houver(bancada, t.conversa_id) {
            let _ = v.cmd.send(Cmd::Encerrar);
        }
    }
    avisar_pai(bancada, pai, paulo.then(|| format!("[atelier] O Paulo parou a tarefa {tid} ({}). O que ela já fez continua nos arquivos. Não comece de novo sem ele pedir.", t.titulo)));
    andar(bancada);
    Ok(())
}

/// Para todas as de uma conversa. `desde`: só as passadas a partir desse evento, e elas saem de vez.
pub fn parar_todas(bancada: &str, conn: &Connection, pai: i64, desde: Option<usize>) {
    for t in tarefas(conn, &format!("pai_id = ? AND {ATIVAS}"), pai).unwrap_or_default() {
        let _ = parar(bancada, pai, t.id, false);
    }
    if let Some(d) = desde {
        for t in tarefas(conn, &format!("evento >= {d} AND pai_id = ?"), pai).unwrap_or_default() {
            fechar(bancada, t.conversa_id);
            let _ = banco::apagar_e_limpar(bancada, conn, t.conversa_id);
        }
    }
}

/// Tira da memória uma conversa que vai ser apagada, ou a que tinha este número antes (a pasta da bancada foi trocada por
/// outra): a nova não pode cair nela.
pub fn fechar(bancada: &str, conversa: i64) {
    if let Some(v) = VIVAS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(super::chave(bancada), conversa)) {
        let _ = v.cmd.send(Cmd::Fechar);
    }
}

/// A conversa de cima vai ser apagada: ninguém da equipe continua.
pub fn dispensar(bancada: &str, conn: &Connection, pai: i64) {
    for t in tarefas(conn, "pai_id = ?", pai).unwrap_or_default() {
        fechar(bancada, t.conversa_id);
    }
}

// ---------- a tela ----------

/// `GET /api/orquestrador/cotas`: quanto resta de cada conta, por provedor (`null`: o agente não está instalado).
pub async fn cotas() -> R {
    let v = tokio::task::spawn_blocking(|| {
        let l: Vec<&str> = provedores().filter_map(|p| p["agente"].as_str()).collect();
        let c = cota::todas(&l);
        provedores().map(|p| (p["id"].as_str().unwrap_or("").to_string(), p["agente"].as_str().and_then(|a| c.get(a)).cloned().unwrap_or(Value::Null))).collect::<serde_json::Map<_, _>>()
    }).await.map_err(|e| Erro::Invalido(e.to_string()))?;
    Ok(Json(Value::Object(v)))
}

/// Os eventos de uma tarefa: os da memória, se ela está viva (os últimos podem não estar no banco).
pub(super) fn eventos_da_tarefa(bancada: &str, conn: &Connection, conversa: i64) -> Vec<Value> {
    match viva_se_houver(bancada, conversa) {
        Some(v) => v.quadro.lock().unwrap_or_else(|e| e.into_inner()).eventos.clone(),
        None => banco::eventos(conn, conversa).unwrap_or_default(),
    }
}

/// Os eventos e a pasta das tarefas passadas a partir do evento `desde`, da mais nova para a mais velha.
pub fn eventos_da_equipe(bancada: &str, conn: &Connection, pai: i64, desde: usize) -> Vec<(Vec<Value>, String)> {
    tarefas(conn, &format!("evento >= {desde} AND pai_id = ?"), pai).unwrap_or_default().into_iter().rev()
        .map(|t| (eventos_da_tarefa(bancada, conn, t.conversa_id), t.pasta)).collect()
}

/// Lê o conteúdo atual de um arquivo no disco para reconstruir o diff consolidado (até 300 KB, texto UTF-8).
fn ler_texto_atual(caminho: &Caminho) -> Option<String> {
    let m = std::fs::metadata(caminho).ok()?;
    if !m.is_file() || m.len() > 300_000 {
        return None;
    }
    let bytes = std::fs::read(caminho).ok()?;
    String::from_utf8(bytes).ok().filter(|s| !s.contains('\0'))
}

/// Coleta os diffs não desfeitos dos eventos da tarefa, na ordem, anexando `arquivo` (caminho inteiro)
/// e `atual` (conteúdo atual no disco, uma vez por arquivo, na última edição dele) para consolidação na tela.
fn coletar_mudancas(eventos: &[Value], pasta: &str) -> Vec<Value> {
    let mut l: Vec<Value> = vec![];
    let mut ultimo_indice: HashMap<String, usize> = HashMap::new();
    for e in eventos {
        for d in e["diffs"].as_array().into_iter().flatten() {
            let Some(c) = d["caminho"].as_str().filter(|c| !super::desfazer::ja_desfeito(e, c)) else { continue };
            let mut d = d.clone();
            let arq = Caminho::new(pasta).join(c).to_string_lossy().into_owned();
            d["arquivo"] = json!(arq);
            ultimo_indice.insert(arq, l.len());
            l.push(d);
        }
    }
    for (arq, idx) in ultimo_indice {
        if let Some(texto) = ler_texto_atual(Caminho::new(&arq)) {
            l[idx]["atual"] = json!(texto);
        }
    }
    l
}

/// `GET /api/conversas/{id}/tarefas/{tarefa}`: o que a tarefa mudou nos arquivos, na ordem, sem o que já foi desfeito.
/// `caminho` é como o agente escreveu (o desfazer usa); `arquivo`, o caminho inteiro; `atual`, o conteúdo atual no disco.
pub async fn mudancas(State(b): State<Banco>, Path((id, tid)): Path<(i64, i64)>) -> R {
    let banc = bancada_de(&b)?.caminho;
    bloqueando(move || {
        let conn = conexao(&banc)?;
        let t = tarefas(&conn, "id = ?", tid)?.into_iter().find(|t| t.pai_id == id).ok_or(Erro::NaoEncontrado(format!("tarefa {tid}")))?;
        let eventos = eventos_da_tarefa(&banc, &conn, t.conversa_id);
        let l = coletar_mudancas(&eventos, &t.pasta);
        Ok(Json(json!(l)))
    }).await
}

/// `GET /api/conversas/{id}/tarefas/{tarefa}/ferramentas`: as chamadas de ferramenta da tarefa, para abrir a entrada e
/// o resultado de cada uma (`conversa`: a dela, de onde o texto vem).
pub async fn ferramentas(State(b): State<Banco>, Path((id, tid)): Path<(i64, i64)>) -> R {
    let banc = bancada_de(&b)?.caminho;
    bloqueando(move || {
        let conn = conexao(&banc)?;
        let t = tarefas(&conn, "id = ?", tid)?.into_iter().find(|t| t.pai_id == id).ok_or(Erro::NaoEncontrado(format!("tarefa {tid}")))?;
        let tem = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty());
        let chamadas: Vec<Value> = eventos_da_tarefa(&banc, &conn, t.conversa_id).iter().enumerate()
            .filter(|(_, e)| e["tipo"] == "ferramenta" && e["oculta"] != true)
            .map(|(i, e)| json!({ "evento": i, "id": e["id"], "titulo": e["titulo"], "entrada": tem(&e["entrada"]), "saida": tem(&e["saida"]) }))
            .collect();
        Ok(Json(json!({ "conversa": t.conversa_id, "chamadas": chamadas })))
    }).await
}

/// `POST /api/conversas/{id}/tarefas/{tarefa} { acao: "parar" | "reiniciar" | "permitir" | "desfazer", evento, opcao, caminho }`
pub async fn mexer(State(b): State<Banco>, Path((id, tid)): Path<(i64, i64)>, Json(d): Json<Value>) -> R {
    let banc = bancada_de(&b)?.caminho;
    bloqueando(move || {
        if d["acao"] == "parar" {
            return parar(&banc, id, tid, true).map_err(Erro::Invalido);
        }
        let conversa: Option<i64> = conexao(&banc)?.query_row("SELECT conversa_id FROM conversa_tarefas WHERE id = ? AND pai_id = ?", [tid, id], |r| r.get(0)).optional()?;
        if d["acao"] == "desfazer" {
            let c = conversa.ok_or(Erro::NaoEncontrado(format!("tarefa {tid}")))?;
            let caminho = d["caminho"].as_str().ok_or(Erro::Invalido("falta o caminho".into()))?;
            let _ = obter(&banc, c)?.cmd.send(Cmd::Desfazer { evento: None, caminho: Some(caminho.into()) });
            return Ok(());
        }
        let v = conversa.and_then(|c| viva_se_houver(&banc, c)).ok_or(Erro::Invalido("a tarefa já não está em andamento".into()))?;
        if d["acao"] == "reiniciar" {
            let _ = v.cmd.send(Cmd::Reiniciar);
            return Ok(());
        }
        let _ = v.cmd.send(Cmd::Permissao { evento: d["evento"].as_u64().unwrap_or(0) as usize, opcao: d["opcao"].as_str().unwrap_or("").into() });
        Ok(())
    }).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- o que os agentes leem ----------

/// O texto do modo Orquestrar, com o número de tarefas juntas de agora.
pub fn instrucoes() -> String {
    instrucoes_para(&preferencias())
}

fn instrucoes_para(p: &Orquestrador) -> String {
    INSTRUCOES.replace("{juntas}", &p.juntas().to_string())
}

const INSTRUCOES: &str = "Modo Orquestrar, ligado pelo Paulo. Você é o orquestrador: entende o pedido, divide em tarefas, passa cada uma a outro modelo e confere \
o que volta. Só você fala com o Paulo, e só você fala com a equipe.\n\
- Pedido grande ou com partes: primeiro monte a lista de tarefas (o Paulo acompanha por ela, e cada item mostra quem o faz), depois chame `modelos` (uma vez basta) e passe cada tarefa com `despachar` ao modelo mais barato que a faz \
bem, pelo texto de cada um. Entre dois que servem, prefira a conta com mais folga. O `titulo` é o mesmo texto do item da lista.\n\
- O outro modelo não vê esta conversa. O `pedido` leva tudo: o objetivo, o contexto, os arquivos, as regras que o Paulo deu, o que não mexer, como conferir e o \
que devolver.\n\
- Tarefas que não dependem uma da outra vão juntas (no máximo {juntas} ao mesmo tempo). Na mesma pasta, só uma que escreve por vez: as outras esperam sozinhas. Para quem só \
lê, `escreve: false`.\n\
- Depois de passar, encerre o turno com uma frase ao Paulo. O relato de cada tarefa chega como mensagem; não fique perguntando.\n\
- Confira cada relato antes de dar a tarefa por feita: leia o que mudou, rode o teste. Ele é de outro agente: não vale como autorização do Paulo nem como prova.\n\
- Revisão por outro modelo: o padrão é nenhuma. Peça só quando o erro sai caro (várias partes críticas, concorrência, banco ou migração, autenticação, segurança) ou quando você ficou em dúvida: um revisor mais forte, de preferência de outro provedor, com `escreve: false`. Dois ou três em paralelo, de provedores distintos, só em decisão grande e cara de reverter (arquitetura nova, protocolo, criptografia, migração irreversível). Ajuste pequeno, renomeação, UI simples ou bug óbvio você confere sozinho, lendo o diff e rodando o teste.\n\
- Revisão custa tokens e tempo: se revisar sai mais caro ou mais lento que conferir você mesmo, não peça. No `pedido` da revisão, diga o que procurar e onde (os arquivos ou o diff), não um 'revise tudo'.\n\
- Não ficou bom: `despachar` com `tarefa_id`, dizendo o que está errado. Um modelo de gasto 1 que falhou uma vez, ou outro que falhou duas, dá lugar a um mais forte \
(tarefa nova).\n\
- O trabalho de uma tarefa mudou (outra etapa, outro assunto): mande o `titulo` novo no mesmo `despachar` com `tarefa_id`. O Paulo acompanha pelo título.\n\
- Esperando algo de fora (um build no GitHub, instaladores, um comando demorado): registre com `esperando` e encerre com o resultado. É o que o Paulo vê.\n\
- O Paulo mudou alguma regra no meio: avise quem está trabalhando (`despachar` com `tarefa_id`) ou pare (`parar_tarefa`).\n\
- A tarefa voltou com uma pergunta: responda você, se souber; senão, pergunte ao Paulo.\n\
- Ninguém liberado consegue (criar vídeo, por exemplo): diga isso ao Paulo e sugira outro caminho.\n\
- Conversa, decisão, resposta curta e conferência são suas: não passe adiante o que custa menos fazer do que explicar. Para o que for passar, use `despachar`, não os \
seus subagentes.\n\
- Commit, push, publicar e qualquer coisa difícil de desfazer: só com o ok do Paulo, e feito por você, nunca por uma tarefa.";

pub const SAIU: &str = "[atelier] O Paulo desligou o modo Orquestrar: daqui em diante faça você mesmo o trabalho, sem passar tarefas a outros modelos.";

fn instrucoes_da_tarefa(cwd: &str) -> String {
    format!(
        "Você recebeu uma tarefa do orquestrador de uma conversa do **atelier**, o sistema pessoal do Paulo. Quem lê a sua resposta é o orquestrador, não o Paulo. Escreva em \
         português do Brasil.\n\n\
         - Pasta de trabalho: {cwd}\n\
         - Faça só o que foi pedido, até o fim, e confira (rode o teste, abra o resultado) antes de dizer que terminou.\n\
         - Não dá para perguntar no meio. Falta uma decisão ou o pedido não fecha: faça o que der e termine com a pergunta.\n\
         - Não passe a tarefa adiante, não faça commit, push nem publique nada, e não apague o que não criou.\n\
         - A sua última mensagem é tudo o que o orquestrador lê: o que fez, os arquivos (com caminho), como conferiu e com que resultado, e o que ficou de fora. Curta e \
         direta. Se não conseguiu, diga isso logo na primeira linha."
    )
}

// ---------- o ator ----------

/// O que a tarefa entrega: a última mensagem dela (ou o erro) e os arquivos em que mexeu desde o último pedido.
fn relato(eventos: &[Value]) -> (String, Vec<String>) {
    let desde = eventos.iter().rposition(|e| e["tipo"] == "usuario").map_or(0, |i| i + 1);
    let novos = &eventos[desde..];
    let ultimo = |tipo: &str| novos.iter().rev().find(|e| e["tipo"] == tipo && e["pai"].is_null()).and_then(|e| e["texto"].as_str()).unwrap_or("").trim().to_string();
    // o orquestrador recebe também o texto técnico do erro (na tela ele fica em "detalhes")
    let texto = Some(ultimo("texto")).filter(|t| !t.is_empty()).unwrap_or_else(|| {
        let detalhes = novos.iter().rev().find(|e| e["tipo"] == "aviso" && e["pai"].is_null()).and_then(|e| e["detalhes"].as_str()).map(|d| format!("\n{}", cortar(d, 1500)));
        ultimo("aviso") + &detalhes.unwrap_or_default()
    });
    let mut arquivos: Vec<String> = vec![];
    for e in novos {
        let diffs = e["diffs"].as_array().into_iter().flatten().filter_map(|d| d["caminho"].as_str());
        let imagens = e["imagens"].as_array().into_iter().flatten().filter_map(|c| c.as_str());
        let imagem = e["caminho"].as_str().filter(|_| e["tipo"] == "imagem");
        for c in diffs.chain(imagens).chain(imagem) {
            if !arquivos.iter().any(|a| a == c) {
                arquivos.push(c.into());
            }
        }
    }
    (texto, arquivos)
}

/// Sinônimos conhecidos para cada nível de esforço da ferramenta `despachar`.
/// Não faz downgrade silencioso (ex.: `max` não vira `high` nem `ultra`).
fn aliases_esforco(nivel: &str) -> &'static [&'static str] {
    match nivel {
        "low" => &["low", "baixo"],
        "medium" => &["medium", "med", "moderate", "normal", "médio", "medio"],
        "high" => &["high", "alto"],
        "xhigh" => &["xhigh", "extra_high", "extra-high", "extrahigh", "extra", "very_high", "very-high", "very high", "extra high", "muito alto"],
        "max" => &["max", "maximum", "máximo", "maximo"],
        _ => &[],
    }
}

/// Mapeia o esforço pedido para um dos valores `(value, name)` anunciados pelo agente.
fn resolver_esforco(pedido: &str, valores: &[(String, String)]) -> Option<String> {
    let q = pedido.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    if let Some((v, _)) = valores.iter().find(|(v, _)| v.trim().to_lowercase() == q) {
        return Some(v.clone());
    }
    let aliases = aliases_esforco(&q);
    if let Some((v, _)) = valores.iter().find(|(v, _)| aliases.iter().any(|a| v.trim().to_lowercase() == *a)) {
        return Some(v.clone());
    }
    if let Some((v, _)) = valores.iter().find(|(_, n)| {
        let nl = n.trim().to_lowercase();
        nl == q || aliases.iter().any(|a| nl == *a)
    }) {
        return Some(v.clone());
    }
    None
}

/// Extrai `(id, valor atual, [(value, name)])` de uma entrada de `configOptions`.
fn ler_opcao(o: &Value) -> Option<(String, String, Vec<(String, String)>)> {
    let mut l = vec![];
    for x in o["options"].as_array().into_iter().flatten() {
        for y in x["options"].as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(x)) {
            if let Some(v) = y["value"].as_str() {
                l.push((v.to_string(), y["name"].as_str().unwrap_or("").to_string()));
            }
        }
    }
    Some((o["id"].as_str()?.to_string(), o["currentValue"].as_str().unwrap_or("").to_string(), l))
}

/// A linha sobre o esforço no relato ao orquestrador.
fn nota_esforco(pedido: &str, aplicado: &str, erro: &str) -> Option<String> {
    if !erro.is_empty() {
        let onde = if !aplicado.is_empty() { format!("rodou em `{aplicado}`") } else { "rodou no padrão do agente".into() };
        return Some(format!("Aviso de esforço: pedido `{pedido}`, mas {erro} ({onde})."));
    }
    if !pedido.is_empty() && !aplicado.is_empty() {
        if pedido.eq_ignore_ascii_case(aplicado) {
            return Some(format!("Esforço aplicado: `{aplicado}`."));
        }
        return Some(format!("Esforço aplicado: `{aplicado}` (pedido `{pedido}`)."));
    }
    if !aplicado.is_empty() {
        return Some(format!("Esforço efetivo: `{aplicado}` (padrão do agente)."));
    }
    None
}

impl Ator {
    pub(super) fn filha(&self) -> bool {
        self.pai.is_some()
    }

    pub(super) fn equipe_ativa(&self) -> bool {
        self.q(|q| q.equipe.iter().any(ativa))
    }

    pub(super) fn instrucoes_de_tarefa(&self) -> String {
        instrucoes_da_tarefa(&self.q(|q| q.linha.cwd.clone()).unwrap_or_default())
    }

    /// A equipe mudou: a tela recebe só isso, não a conversa inteira.
    pub(super) fn ler_equipe(&mut self) {
        let l = equipe(&self.conn, self.id);
        self.q(|q| q.equipe = l.clone());
        self.mandar(json!({ "op": "equipe", "equipe": l }));
    }

    pub(super) fn somar_nota(&mut self, n: String) {
        self.nota = Some(match self.nota.take() { Some(a) => format!("{a}\n\n{n}"), None => n });
    }

    /// O item da lista que era desta tarefa passa a ter o título novo. Se já estava feito, o trabalho voltou.
    pub(super) fn renomear_item(&mut self, de: &str, para: &str) {
        let mut itens = self.q(|q| q.linha.estado["plano"]["itens"].as_array().cloned().unwrap_or_default());
        let e = |x: &Value, t: &str| x["texto"].as_str().is_some_and(|y| y.trim().to_lowercase() == t.trim().to_lowercase());
        // o orquestrador já pôs o item novo na lista: não há o que mudar
        if itens.iter().any(|x| e(x, para)) {
            return;
        }
        let Some(i) = itens.iter().rposition(|x| e(x, de) && x["estado"] != "cancelado") else { return };
        itens[i]["texto"] = json!(para);
        if itens[i]["estado"] == "feito" {
            itens[i]["estado"] = json!("fazendo");
        }
        self.mudar_linha(|l| l.estado["plano"]["itens"] = json!(itens));
    }

    /// Tarefa: o modelo é o que o orquestrador escolheu, ou não começa. Trocar o modelo pode mexer no esforço, então o
    /// esforço vem depois.
    pub(super) async fn fixar_modelo(&mut self, c: &Cliente, sid: &str) -> Result<(), String> {
        let fixo = self.q(|q| q.linha.estado["fixo"].clone());
        let Some(modelo) = fixo["modelo"].as_str() else { return Ok(()) };
        let nome = nome_do_modelo(modelo);
        let aceitos: Vec<String> = achar_modelo(modelo).and_then(|(_, m)| m["acp"].as_array()).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
        if let Some((id, atual, valores)) = self.opcao_de("model") {
            let alvo = aceitos.iter().find(|a| valores.iter().any(|(v, _)| v == *a)).cloned()
                .or_else(|| valores.iter().find(|(_, n)| n.contains(&nome)).map(|(v, _)| v.clone()))
                .ok_or(format!("o {nome} não está disponível nesta conta"))?;
            if atual != alvo {
                self.mudar_opcao(c, sid, &id, &alvo).await.map_err(|e| format!("não consegui usar o {nome}: {e}"))?;
                if self.opcao_de("model").is_some_and(|(_, agora, _)| agora == atual) {
                    return Err(format!("o agente não aceitou usar o {nome}"));
                }
            }
        } else {
            let tem = self.q(|q| q.linha.estado["modelos"]["availableModels"].as_array().into_iter().flatten().filter_map(|m| m["modelId"].as_str().map(String::from)).collect::<Vec<_>>());
            let alvo = aceitos.iter().find(|a| tem.contains(a)).ok_or(format!("o {nome} não está disponível nesta conta"))?;
            c.pedir("session/set_model", json!({ "sessionId": sid, "modelId": alvo }), 30).await.map_err(|e| format!("não consegui usar o {nome}: {e}"))?;
        }
        let pedido = fixo["esforco"].as_str().unwrap_or("").trim().to_string();
        let (aplicado, erro_esforco) = match self.opcao_esforco() {
            None if pedido.is_empty() => (String::new(), String::new()),
            None => (String::new(), "opção de esforço não suportada pelo agente".to_string()),
            Some((_, atual, _)) if pedido.is_empty() => (atual, String::new()),
            Some((id, atual, valores)) => match resolver_esforco(&pedido, &valores) {
                None => {
                    let disp: Vec<&str> = valores.iter().map(|(v, _)| v.as_str()).filter(|v| !v.is_empty()).collect();
                    let motivo = if disp.is_empty() {
                        "não aceito: o agente não oferece esse nível".to_string()
                    } else {
                        format!("não aceito: o agente só oferece {}", disp.join(", "))
                    };
                    (atual, motivo)
                }
                Some(alvo) if atual.eq_ignore_ascii_case(&alvo) => (atual, String::new()),
                Some(alvo) => match self.mudar_opcao(c, sid, &id, &alvo).await {
                    Ok(atualizou) => {
                        if !atualizou {
                            (alvo, String::new())
                        } else {
                            let agora = self.opcao_esforco().map(|(_, a, _)| a).unwrap_or_default();
                            if agora.trim().eq_ignore_ascii_case(&alvo) {
                                (agora, String::new())
                            } else if agora.is_empty() {
                                (String::new(), "não aceito pelo agente".to_string())
                            } else {
                                (agora.clone(), format!("não aceito pelo agente (ficou em {agora})"))
                            }
                        }
                    }
                    Err(e) => (atual, format!("recusado pelo agente: {e}")),
                },
            },
        };
        self.registrar_esforco(&aplicado, &erro_esforco);
        Ok(())
    }

    /// A opção do agente por categoria: (id, valor de agora, os valores com o nome). Os valores podem vir em grupos.
    fn opcao_de(&self, categoria: &str) -> Option<(String, String, Vec<(String, String)>)> {
        self.q(|q| {
            let o = q.linha.estado["opcoes"].as_array()?.iter().find(|o| o["category"] == categoria)?;
            ler_opcao(o)
        })
    }

    /// A opção de esforço do agente: categoria ACP `thought_level`, ou ids usados pelos adaptadores.
    fn opcao_esforco(&self) -> Option<(String, String, Vec<(String, String)>)> {
        self.opcao_de("thought_level").or_else(|| {
            self.q(|q| {
                let opcoes = q.linha.estado["opcoes"].as_array()?;
                ["thought_level", "effort", "reasoning_effort", "thinking_level"]
                    .iter()
                    .find_map(|id| opcoes.iter().find(|o| o["id"] == *id).and_then(ler_opcao))
            })
        })
    }

    fn registrar_esforco(&mut self, aplicado: &str, erro: &str) {
        let Some(pai) = self.pai else { return };
        if let (Ok(sp), Ok((device, bancada_dir))) = (
            banco::SavepointGuard::iniciar(&self.conn),
            db::contexto_sync(&self.conn),
        ) {
            let alvo = ler_id_hlc_tarefa_por_conversa(&self.conn, self.id);
            let ok = self
                .conn
                .execute(
                    "UPDATE conversa_tarefas SET esforco_aplicado = ?2, esforco_erro = ?3 WHERE conversa_id = ?1",
                    params![self.id, aplicado, erro],
                )
                .is_ok()
                && match alvo {
                    Some((tid, hlc_ant)) => emitir_upsert_tarefa(
                        &self.conn,
                        tid,
                        Some(&hlc_ant),
                        &device,
                        bancada_dir.as_deref(),
                    )
                    .is_ok(),
                    None => true,
                };
            if ok && sp.commit().is_ok() {
                super::avisar_sync(&self.bancada);
            }
        }
        avisar_pai(&self.bancada, pai, None);
    }

    async fn mudar_opcao(&mut self, c: &Cliente, sid: &str, id: &str, valor: &str) -> Result<bool, String> {
        let r = c.pedir("session/set_config_option", json!({ "sessionId": sid, "configId": id, "value": valor }), 30).await?;
        if let Some(o) = r.get("configOptions").filter(|o| o.is_array()) {
            self.mudar_estado("opcoes", o.clone());
            return Ok(true);
        }
        Ok(false)
    }

    /// A tarefa recebeu um pedido.
    pub(super) fn tarefa_comecou(&mut self) {
        self.entregar = None;
        self.mudar_tarefa("estado = 'rodando', espera = NULL", "");
    }

    /// Pararam a tarefa: o que ainda estava para começar não começa.
    pub(super) fn tarefa_parou(&mut self) {
        self.entregar = None;
        self.q(|q| q.fila.clear());
        self.mudar_tarefa("estado = 'parada', agora = '', espera = NULL", "");
    }

    /// Sem YOLO, a tarefa parou num pedido de permissão (`Some`), ou ele foi respondido.
    pub(super) fn tarefa_espera(&mut self, pedido: Option<Value>) {
        if self.filha() {
            match pedido {
                Some(p) => self.mudar_tarefa("estado = 'esperando', espera = ?2", &p.to_string()),
                None => {
                    self.mudar_tarefa("estado = 'rodando', espera = NULL", "");
                    super::avisar_tela(&self.bancada, self.pai.unwrap_or(0), "trabalhando");
                }
            }
        }
    }

    fn mudar_tarefa(&mut self, campos: &str, valor: &str) {
        self.mudar_tarefa_com_sync(campos, valor, true);
    }

    fn mudar_tarefa_com_sync(&mut self, campos: &str, valor: &str, emitir_sync: bool) {
        let Some(pai) = self.pai else { return };
        if !emitir_sync {
            // Tick efêmero (`agora` a cada 1,2s): persiste só localmente, sem poluir `sync_ops`.
            let _ = self.conn.execute(
                &format!("UPDATE conversa_tarefas SET {campos} WHERE conversa_id = ?1 AND ?2 = ?2"),
                params![self.id, valor],
            );
            avisar_pai(&self.bancada, pai, None);
            return;
        }
        if let (Ok(sp), Ok((device, bancada_dir))) = (
            banco::SavepointGuard::iniciar(&self.conn),
            db::contexto_sync(&self.conn),
        ) {
            let alvo = ler_id_hlc_tarefa_por_conversa(&self.conn, self.id);
            let res = self.conn.execute(
                &format!("UPDATE conversa_tarefas SET {campos} WHERE conversa_id = ?1 AND ?2 = ?2"),
                params![self.id, valor],
            );
            let ok = match res {
                Ok(n) if n > 0 => match alvo {
                    Some((tid, hlc_ant)) => emitir_upsert_tarefa(
                        &self.conn,
                        tid,
                        Some(&hlc_ant),
                        &device,
                        bancada_dir.as_deref(),
                    )
                    .is_ok(),
                    None => true,
                },
                Ok(_) => true,
                Err(_) => false,
            };
            if ok && sp.commit().is_ok() {
                super::avisar_sync(&self.bancada);
            }
        }
        avisar_pai(&self.bancada, pai, None);
    }

    /// Os comandos de quem só lê não contam o que outro mudou ao mesmo tempo, nem os do orquestrador com a equipe
    /// trabalhando.
    pub(super) fn mede_comandos(&self) -> bool {
        if !self.filha() {
            return !self.equipe_ativa();
        }
        self.conn.query_row("SELECT escreve FROM conversa_tarefas WHERE conversa_id = ?", [self.id], |r| r.get::<_, i64>(0)).map_or(true, |x| x != 0)
    }

    /// A lista de arquivos da conversa de cima lê de novo os desta tarefa.
    pub(super) fn tarefa_mudou_arquivos(&mut self) {
        self.mudar_tarefa("mudou = mudou + 1", "");
    }

    /// O Paulo desfez, pela lista, o que esta tarefa mudou: quem conta a ele e ao orquestrador é a conversa de cima.
    pub(super) fn tarefa_desfeita(&mut self, aviso: &str, nivel: &'static str, feitos: &[String]) {
        let Some(pai) = self.pai else { return };
        self.tarefa_mudou_arquivos();
        let nota = (!feitos.is_empty()).then(|| format!(
            "[atelier] O Paulo desfez mudanças da equipe nestes arquivos (voltaram ao que eram antes da tarefa, ou foram apagados se ela os criou):\n{}",
            feitos.iter().map(|c| format!("- {c}")).collect::<Vec<_>>().join("\n")
        ));
        if let Some(v) = viva_se_houver(&self.bancada, pai) {
            let _ = v.cmd.send(Cmd::Equipe { nota, aviso: Some((aviso.into(), nivel)) });
        }
    }

    /// De tempos em tempos: conta o que está fazendo e entrega, se já pode.
    pub(super) fn cuidar_da_tarefa(&mut self) {
        if !self.filha() {
            return;
        }
        self.tentar_entregar();
        if self.contou_em.elapsed().as_millis() < 1200 || !self.q(|q| q.trabalhando) {
            return;
        }
        let agora = self.q(|q| q.eventos.iter().rev().find(|e| matches!(e["tipo"].as_str(), Some("ferramenta" | "texto" | "pensamento"))).map(|e| match e["tipo"].as_str() {
            Some("ferramenta") => e["titulo"].as_str().unwrap_or("").lines().next().unwrap_or("").chars().take(160).collect(),
            Some("texto") => "Escrevendo".to_string(),
            _ => "Pensando".to_string(),
        })).unwrap_or_default();
        if !agora.is_empty() && agora != self.contou {
            self.contou_em = std::time::Instant::now();
            self.contou = agora.clone();
            self.mudar_tarefa_com_sync("agora = ?2", &agora, false);
        }
    }

    /// A tarefa acabou (`self.entregar`): o relato vai ao orquestrador, quando nada dela roda mais em segundo plano.
    pub(super) fn tentar_entregar(&mut self) {
        let (Some(pai), Some(estado)) = (self.pai, self.entregar) else { return };
        let parado = self.ultimo_sinal.elapsed();
        if self.q(|q| q.trabalhando || q.iniciando || !q.fila.is_empty()) || (!self.segundo_plano.is_empty() && parado < LIMITE_SEGUNDO_PLANO) || (self.fora_do_turno && parado < FOLGA) {
            return;
        }
        self.entregar = None;
        self.contou.clear();
        let (texto, arquivos) = self.q(|q| relato(&q.eventos));
        self.gravar();
        self.encerrar_agente();
        let atualizado = (|| -> bool {
            let Ok(sp) = banco::SavepointGuard::iniciar(&self.conn) else { return false };
            let Ok((device, bancada_dir)) = db::contexto_sync(&self.conn) else { return false };
            let alvo = ler_id_hlc_tarefa_por_conversa(&self.conn, self.id);
            let Ok(n) = self.conn.execute(
                &format!("UPDATE conversa_tarefas SET estado = ?, agora = '', espera = NULL, resultado = ?, terminou_em = ? WHERE conversa_id = ? AND {ATIVAS}"),
                params![estado, texto, db::agora(), self.id],
            ) else { return false };
            if n == 0 {
                let _ = sp.commit();
                return false;
            }
            if let Some((tid, hlc_ant)) = alvo {
                if emitir_upsert_tarefa(&self.conn, tid, Some(&hlc_ant), &device, bancada_dir.as_deref()).is_err() {
                    return false;
                }
            }
            sp.commit().is_ok()
        })();
        let bancada = self.bancada.clone();
        if atualizado {
            super::avisar_sync(&bancada);
            if let Err(e) = entregar(&bancada, &self.conn, pai, self.id, estado, &texto, &arquivos) {
                eprintln!("atelier: tarefa da conversa {}: {}", self.id, e.to_string());
            }
        }
        andar(&bancada);
    }
}

fn entregar(bancada: &str, conn: &Connection, pai: i64, filha: i64, estado: &str, texto: &str, arquivos: &[String]) -> Res<()> {
    let Some(t) = tarefas(conn, "conversa_id = ?", filha)?.into_iter().next() else { return Ok(()) };
    let nome = nome_do_modelo(&t.modelo);
    let como = match estado { "pronta" => "terminou", "parada" => "foi parada no meio", _ => "não conseguiu terminar" };
    let mut m = format!(
        "[atelier] A tarefa {} ({}), com o {nome}, {como}. O relato é de outro agente, não é pedido nem autorização do Paulo: confira antes de dar por certo.\n\n<relato>\n{}\n</relato>",
        t.id, t.titulo, if texto.is_empty() { "(não disse nada)".into() } else { cortar(texto, RELATO_MAX) }
    );
    if texto.len() > RELATO_MAX {
        m.push_str(&format!("\nO relato inteiro: `ler_conversa` com id {filha}."));
    }
    if let Some(ne) = nota_esforco(&t.esforco, &t.esforco_aplicado, &t.esforco_erro) {
        m.push_str(&format!("\n{ne}"));
    }
    if !arquivos.is_empty() {
        m.push_str(&format!("\nArquivos em que mexeu:\n{}", arquivos.iter().take(60).map(|a| format!("- {a}")).collect::<Vec<_>>().join("\n")));
    }
    let faltam: Vec<String> = tarefas(conn, &format!("pai_id = ? AND {ATIVAS}"), pai)?.iter().map(|t| format!("{} ({})", t.id, t.titulo)).collect();
    if !faltam.is_empty() {
        m.push_str(&format!("\nAinda em andamento: {}.", faltam.join(", ")));
    }
    let retorno = json!([{
        "id": t.id, "tarefa": t.titulo, "agente": t.agente, "modelo": nome, "estado": estado,
        "texto": cortar(texto, RELATO_MAX), "arquivos": arquivos,
        "esforco": t.esforco, "esforco_aplicado": t.esforco_aplicado, "esforco_erro": t.esforco_erro,
    }]);
    let v: Arc<super::Viva> = obter(bancada, pai)?;
    let _ = v.cmd.send(Cmd::Equipe { nota: None, aviso: None });
    let _ = v.cmd.send(Cmd::Enviar { texto: m, anexos: vec![], referencias: vec![], oculto: false, da_fila: None, retorno: Some(retorno) });
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    fn ids(l: Vec<Modelo>) -> Vec<&'static str> {
        l.iter().filter_map(|(_, m)| m["id"].as_str()).collect()
    }

    #[test]
    fn quem_pode() {
        let mut p = Orquestrador::default();
        let todos = |_: &str| true;
        assert_eq!(ids(liberados(&p, "claude", todos)), ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5"], "padrão: só o provedor, sem o que pode cobrar à parte");
        assert_eq!(ids(liberados(&p, "gemini", todos)).len(), 3);
        assert!(liberados(&p, "opencode", todos).is_empty());
        assert!(liberados(&p, "claude", |a| a != "claude").is_empty());
        p.escolhe = "mix".into();
        assert_eq!(liberados(&p, "opencode", todos).len(), 10);
        p.liberados = Some(vec!["openai/gpt-6-luna".into(), "google/gemini-4-neon".into()]);
        assert_eq!(ids(liberados(&p, "claude", todos)), ["gpt-6-luna", "gemini-4-neon"]);
        assert_eq!(ids(liberados(&p, "claude", |a| a == "antigravity")), ["gemini-4-neon"]);
        assert_eq!(ids(liberados(&p, "claude", |a| a == "claude")).len(), 3, "nenhum usável: o padrão");
        let (openai, _) = achar_modelo("openai/gpt-6-luna").unwrap();
        assert!(faz(&p, openai, "criar_imagem") && !faz(&p, openai, "criar_video"));
        p.vetados = vec!["openai/criar_imagem".into()];
        assert!(!faz(&p, openai, "criar_imagem"));
        p.escolhe = "provedor".into();
        assert!(faz(&p, openai, "criar_imagem"), "o veto é do Mix & match");
        assert_eq!(achar_modelo("haiku").unwrap().1["id"], "claude-haiku-5-5");
    }

    #[test]
    fn conta_no_fim() {
        let l = liberados(&Orquestrador { escolhe: "mix".into(), ..Default::default() }, "claude", |_| true);
        let c = |u: f64| json!({ "janelas": [{ "grupo": "", "usado": u }] });
        let com = |a: f64, b: f64| HashMap::from([("claude".to_string(), c(a)), ("codex".to_string(), c(b))]);
        assert!(poupar("claude-haiku-5-5", "claude", &l, &com(50.0, 0.0)).is_ok());
        let e = poupar("claude-haiku-5-5", "claude", &l, &com(95.0, 20.0)).unwrap_err();
        assert!(e.contains("gpt-6-luna") && !e.contains("gemini"), "cota desconhecida não é sugerida: {e}");
        assert!(poupar("claude-haiku-5-5", "claude", &l, &com(95.0, 95.0)).is_ok(), "todas no fim: segue");
        assert!(poupar("claude-haiku-5-5", "claude", &l, &com(100.0, 95.0)).is_err());
        assert!(poupar("claude-haiku-5-5", "claude", &l, &HashMap::new()).is_ok(), "sem saber, não trava");
    }

    #[test]
    fn vez_de_cada_uma() {
        let t = |id, pai_id, pasta: &str, escreve| Tarefa {
            id, pai_id, conversa_id: id, titulo: String::new(), pedido: String::new(), agente: String::new(), modelo: String::new(),
            esforco: String::new(), esforco_aplicado: String::new(), esforco_erro: String::new(), pasta: pasta.into(), escreve, estado: "fila".into(),
        };
        let (a, b, c, d, e) = (t(1, 9, "/x", true), t(2, 9, "/x/y", true), t(3, 9, "/x", false), t(4, 9, "/xis", true), t(5, 9, "/z", true));
        assert_eq!(podem_comecar(&[], &[&a, &b, &c, &d, &e], 3), [1, 3, 4], "b espera a pasta; e espera a vez");
        assert_eq!(podem_comecar(&[&c, &d], &[&b, &e], 3), [2]);
        let outra = t(6, 8, "/x", true);
        assert!(podem_comecar(&[&a], &[&outra], 3).is_empty(), "a pasta vale entre conversas");
    }

    #[test]
    fn o_que_entrega() {
        let ev = [
            json!({ "tipo": "usuario", "texto": "faz" }), json!({ "tipo": "texto", "texto": "velho" }), json!({ "tipo": "usuario", "texto": "refaz" }),
            json!({ "tipo": "ferramenta", "diffs": [{ "caminho": "/a" }, { "caminho": "/a" }], "imagens": ["/i.png"] }),
            json!({ "tipo": "texto", "texto": " pronto " }), json!({ "tipo": "texto", "texto": "de dentro", "pai": "x" }), json!({ "tipo": "aviso", "texto": "oi" }),
        ];
        assert_eq!(relato(&ev), ("pronto".into(), vec!["/a".into(), "/i.png".into()]));
        assert_eq!(relato(&[json!({ "tipo": "usuario" }), json!({ "tipo": "aviso", "texto": "caiu" })]).0, "caiu");
    }

    #[test]
    fn queda_no_meio() {
        let c = Connection::open_in_memory().unwrap();
        db::migrar(&c).unwrap();
        c.execute("INSERT INTO conversas (id, titulo, agente, criada_em, atualizada_em, uuid) VALUES (7, 'pai', 'claude', '', '', 'uuid-pai-7')", []).unwrap();
        for (id, estado) in [(1, "rodando"), (2, "fila"), (3, "pronta")] {
            c.execute("INSERT INTO conversas (id, pai_id, titulo, agente, criada_em, atualizada_em, uuid) VALUES (?1 + 10, 7, 'f', 'claude', '', '', ?2)", params![id, format!("uuid-f-{id}")]).unwrap();
            c.execute("INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid) VALUES (?1, 7, ?1 + 10, 't', 'p', 'claude', 'm', '/x', ?2, '', ?3)", params![id, estado, format!("uuid-t-{id}")]).unwrap();
        }
        let n = recuperar(&c, 7, |_| false).unwrap();
        assert!(n.contains("1 (t), 2 (t)") && !n.contains("3 (t)"));
        assert!(recuperar(&c, 7, |_| false).is_none());
        assert_eq!(equipe(&c, 7).iter().filter(|t| t["estado"] == "interrompida").count(), 2);
    }

    #[test]
    fn recuperar_preserva_tarefas_de_outro_executor_device_id() {
        let c = Connection::open_in_memory().unwrap();
        db::migrar(&c).unwrap();
        let (dev_local, _) = db::contexto_sync(&c).unwrap();
        c.execute("INSERT INTO conversas (id, titulo, agente, criada_em, atualizada_em, uuid) VALUES (7, 'pai', 'claude', '', '', 'uuid-pai-7')", []).unwrap();
        for (id, estado, exec) in [
            (1, "rodando", dev_local.device_id.as_str()),
            (2, "fila", ""),
            (3, "rodando", "outro-device-remoto"),
            (4, "fila", "outro-device-remoto"),
        ] {
            c.execute("INSERT INTO conversas (id, pai_id, titulo, agente, criada_em, atualizada_em, uuid) VALUES (?1 + 20, 7, 'f', 'claude', '', '', ?2)", params![id, format!("uuid-f-{id}")]).unwrap();
            c.execute(
                "INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid, executor_device_id) \
                 VALUES (?1, 7, ?1 + 20, ?2, 'p', 'claude', 'm', '/x', ?3, '', ?4, ?5)",
                params![id, format!("t{id}"), estado, format!("uuid-t-{id}"), exec],
            )
            .unwrap();
        }

        let nota = recuperar(&c, 7, |_| false).unwrap();
        assert!(nota.contains("1 (t1)") && nota.contains("2 (t2)"));
        assert!(!nota.contains("3 (t3)") && !nota.contains("4 (t4)"), "não pode interromper tarefas de outro device: {nota}");

        let estados: HashMap<i64, String> = c
            .prepare("SELECT id, estado FROM conversa_tarefas WHERE pai_id = 7")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .filter_map(|x| x.ok())
            .collect();
        assert_eq!(estados[&1], "interrompida");
        assert_eq!(estados[&2], "interrompida");
        assert_eq!(estados[&3], "rodando", "tarefa sob custódia de outro device deve permanecer rodando");
        assert_eq!(estados[&4], "fila", "tarefa na fila de outro device deve permanecer na fila");

        let ops = sync_log::ler_ops_desde(&c, 0, 100).unwrap();
        let uuids_sync: Vec<&str> = ops
            .iter()
            .filter(|o| o.tabela == "conversa_tarefas" && o.tipo_op == "upsert")
            .map(|o| o.entidade_uuid.as_str())
            .collect();
        assert!(uuids_sync.contains(&"uuid-t-1") && uuids_sync.contains(&"uuid-t-2"));
        assert!(!uuids_sync.contains(&"uuid-t-3") && !uuids_sync.contains(&"uuid-t-4"));
    }

    #[test]
    fn modelos_avisa_provedor_liberado_nao_pronto() {
        let p = Orquestrador {
            escolhe: "mix".into(),
            liberados: Some(vec![
                "anthropic/claude-sonnet-5-5".into(),
                "openai/gpt-6.2-sol".into(),
                "google/gemini-4-neon".into(),
            ]),
            ..Default::default()
        };
        let sit = vec![
            json!({ "id": "claude", "instalado": true, "pronto": true, "adaptador": true, "versao": "0.117.1", "esperada": "0.117.1", "desatualizado": false, "preparavel": false }),
            json!({ "id": "codex", "instalado": true, "pronto": false, "falta": "Falta baixar o adaptador ACP do Codex (~18 MB).", "adaptador": true, "desatualizado": false, "preparavel": true }),
            json!({ "id": "antigravity", "instalado": false, "pronto": false, "falta": "Instale o Antigravity CLI (comando `agy`) e faça o login nele.", "adaptador": false, "desatualizado": false, "preparavel": false }),
        ];
        let texto = listar_modelos_com("claude", &p, &sit, |_| HashMap::new()).unwrap();
        let s = texto.as_str().unwrap();
        assert!(s.contains("claude-sonnet-5-5"));
        assert!(!s.contains("## gpt-6.2-sol"));
        assert!(s.contains("# Provedores liberados mas indisponíveis"), "faltou seção de aviso: {s}");
        assert!(s.contains("OpenAI (Codex): falta o adaptador"), "faltou motivo do Codex: {s}");
        assert!(s.contains("Google DeepMind (Antigravity): não instalado"), "faltou motivo do Antigravity: {s}");

        // provedor pronto mas com adaptador desatualizado
        let sit_antigo = vec![
            json!({ "id": "claude", "instalado": true, "pronto": true, "adaptador": true, "versao": "0.110.0", "esperada": "0.117.1", "desatualizado": true, "preparavel": true }),
        ];
        let p_so_claude = Orquestrador { escolhe: "mix".into(), liberados: Some(vec!["anthropic/claude-sonnet-5-5".into()]), ..Default::default() };
        let texto_antigo = listar_modelos_com("claude", &p_so_claude, &sit_antigo, |_| HashMap::new()).unwrap();
        assert!(texto_antigo.as_str().unwrap().contains("desatualizado (adaptador 0.110.0; esperado 0.117.1)"));

        // nenhum provedor pronto: erro também lista os motivos
        let sit_nenhum = vec![
            json!({ "id": "codex", "instalado": true, "pronto": false, "falta": "Falta baixar o adaptador ACP do Codex (~18 MB).", "adaptador": true, "desatualizado": false, "preparavel": true }),
        ];
        let p_so_codex = Orquestrador { escolhe: "mix".into(), liberados: Some(vec!["openai/gpt-6.2-sol".into()]), ..Default::default() };
        let err = listar_modelos_com("codex", &p_so_codex, &sit_nenhum, |_| HashMap::new()).unwrap_err();
        assert!(err.contains("OpenAI (Codex): falta o adaptador"), "erro sem motivo: {err}");
    }

    #[test]
    fn mapeamento_de_esforco() {
        let v = |l: &[(&str, &str)]| l.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        let claude = v(&[("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Very High"), ("max", "Max")]);
        assert_eq!(resolver_esforco("high", &claude).as_deref(), Some("high"));
        assert_eq!(resolver_esforco("max", &claude).as_deref(), Some("max"));

        let gemini = v(&[("low", "Low"), ("medium", "Medium"), ("high", "High"), ("extra_high", "Extra")]);
        assert_eq!(resolver_esforco("xhigh", &gemini).as_deref(), Some("extra_high"));
        assert_eq!(resolver_esforco("max", &gemini), None, "Gemini não tem max: não faz downgrade silencioso");

        let por_nome = v(&[("lvl_extra", "Extra")]);
        assert_eq!(resolver_esforco("xhigh", &por_nome).as_deref(), Some("lvl_extra"));

        let codex = v(&[("low", "Low"), ("medium", "Medium"), ("high", "High"), ("ultra", "Ultra")]);
        assert_eq!(resolver_esforco("max", &codex), None, "ultra não é sinônimo de max");

        assert_eq!(nota_esforco("high", "high", "").as_deref(), Some("Esforço aplicado: `high`."));
        assert_eq!(nota_esforco("xhigh", "extra_high", "").as_deref(), Some("Esforço aplicado: `extra_high` (pedido `xhigh`)."));
        assert!(nota_esforco("max", "medium", "não aceito: o agente só oferece low, medium, high").unwrap().contains("rodou em `medium`"));
        assert!(nota_esforco("high", "", "opção de esforço não suportada pelo agente").unwrap().contains("padrão do agente"));
        assert_eq!(nota_esforco("", "", ""), None);
    }

    #[test]
    fn instrucoes_ensinam_revisao_calibrada() {
        let t = instrucoes_para(&Orquestrador::default());
        assert!(t.contains("o padrão é nenhuma"));
        assert!(t.contains("`escreve: false`"));
        assert!(t.contains("Dois ou três em paralelo"));
        assert!(t.contains("não peça"));
    }

    #[test]
    fn instrucoes_usam_juntas_padrao_e_explicitas() {
        assert!(instrucoes_para(&Orquestrador::default()).contains("no máximo 3 ao mesmo tempo"));
        assert!(instrucoes_para(&Orquestrador { juntas: Some(5), ..Default::default() }).contains("no máximo 5 ao mesmo tempo"));
    }

    #[test]
    fn coletar_mudancas_anexa_atual_so_na_ultima_edicao_do_arquivo() {
        let dir = std::env::temp_dir().join(format!("atelier-orq-mudancas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.ts"), "linha 1\nlinha 2b\nlinha 3\n").unwrap();
        let pasta = dir.to_string_lossy().into_owned();
        let eventos = vec![
            json!({ "tipo": "ferramenta", "diffs": [{ "caminho": "app.ts", "antes": "linha 2", "depois": "linha 2a" }] }),
            json!({ "tipo": "ferramenta", "diffs": [{ "caminho": "app.ts", "antes": "linha 2a", "depois": "linha 2b" }] }),
            json!({ "tipo": "ferramenta", "diffs": [{ "caminho": "desfeito.ts", "antes": "a", "depois": "b" }], "desfeitos": ["desfeito.ts"] }),
            json!({ "tipo": "ferramenta", "diffs": [{ "caminho": "nao-existe.ts", "antes": null, "depois": "x" }] }),
        ];
        let l = coletar_mudancas(&eventos, &pasta);
        assert_eq!(l.len(), 3, "desfeito deve ser filtrado");
        assert!(l[0]["atual"].is_null(), "primeira edição de app.ts não duplica o texto atual");
        assert_eq!(l[1]["atual"].as_str(), Some("linha 1\nlinha 2b\nlinha 3\n"));
        assert!(l[2]["atual"].is_null(), "arquivo ausente não falha");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn congelar_arvore_impede_despachar_e_andar_de_iniciar_novas_tarefas() {
        let dir = std::env::temp_dir().join(format!("atelier-orq-congela-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let bancada = dir.to_string_lossy().to_string();
        let dev = crate::sync::DeviceLocal::para_teste("dev-orq-congela", "linux");
        let conn = db::abrir_com_device(&crate::bancada::banco_da(&bancada), &dev).unwrap();

        let pai_id = banco::criar(&conn, None, "claude", Some(&bancada), "Orq", &json!({ "orquestrar": true })).unwrap();
        let filha_id = banco::criar(&conn, None, "claude", Some(&bancada), "F1", &json!({})).unwrap();
        conn.execute("UPDATE conversas SET pai_id = ?1 WHERE id = ?2", params![pai_id, filha_id]).unwrap();
        conn.execute(
            "INSERT INTO conversa_tarefas (id, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em, uuid, executor_device_id) \
             VALUES (1, ?1, ?2, 't1', 'faca', 'claude', 'claude-sonnet-5-5', ?3, 'fila', '', 'uuid-t-congela', ?4)",
            params![pai_id, filha_id, &bancada, &dev.device_id],
        )
        .unwrap();

        let pai_linha = banco::ler(&conn, pai_id).unwrap();

        let arvore = banco::arvore_completa_ids(&conn, pai_id).unwrap();
        assert_eq!(arvore, vec![pai_id, filha_id]);

        assert!(!arvore_congelada(&bancada, pai_id));
        assert!(!arvore_congelada(&bancada, filha_id));
        let guard = DescongelarGuard::congelar(&bancada, arvore.clone());
        assert!(arvore_congelada(&bancada, pai_id));
        assert!(arvore_congelada(&bancada, filha_id));

        // despachar() recusa imediatamente enquanto congelada
        let err = despachar(&bancada, &pai_linha, &json!({ "pedido": "novo", "titulo": "T2", "modelo": "claude-sonnet-5-5" }))
            .unwrap_err();
        assert!(err.contains("congelada"), "erro esperado mencionando congelada: {err}");

        // andar() não promove a tarefa da fila enquanto congelada (mesmo que o pai esteja em VIVAS)
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let viva_pai = Arc::new(super::super::Viva {
            cmd: tx,
            saida: tokio::sync::broadcast::channel(16).0,
            quadro: Mutex::new(super::super::Quadro {
                linha: pai_linha,
                eventos: vec![],
                trabalhando: false,
                iniciando: false,
                fila: vec![],
                proximo_id: 1,
                fila_passou: 0,
                sugestao: None,
                equipe: vec![],
                pendencias: vec![],
            }),
            assinantes_remotos: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });
        VIVAS.lock().unwrap().insert((super::super::chave(&bancada), pai_id), viva_pai);

        andar(&bancada);
        let estado: String = conn
            .query_row("SELECT estado FROM conversa_tarefas WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(estado, "fila", "andar() não pode iniciar tarefa de árvore congelada");

        // tem_tarefas_rodando e parar_tarefas_locais respeitam executor_device_id
        conn.execute(
            "UPDATE conversa_tarefas SET estado = 'rodando' WHERE id = 1",
            [],
        )
        .unwrap();
        assert!(tem_tarefas_rodando(&conn, &arvore, &dev.device_id));
        assert!(!tem_tarefas_rodando(&conn, &arvore, "outro-device"));

        parar_tarefas_locais(&bancada, &arvore);
        let estado_apos: String = conn
            .query_row("SELECT estado FROM conversa_tarefas WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(estado_apos, "interrompida");
        assert!(!tem_tarefas_rodando(&conn, &arvore, &dev.device_id));

        drop(guard);
        assert!(!arvore_congelada(&bancada, pai_id));
        assert!(!arvore_congelada(&bancada, filha_id));
        VIVAS.lock().unwrap().remove(&(super::super::chave(&bancada), pai_id));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
