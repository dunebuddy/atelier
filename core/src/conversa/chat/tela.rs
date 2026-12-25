//! O que a tela do chat lê: os agentes, os canais e as mensagens, e cada mudança na hora.

use super::super::{conexao, viva_se_houver, Viva};
use super::banco::{self, Agente};
use super::chamar::{self, estado_rede, EstadoRedeChatSnapshot};
use super::sync;
use crate::db::{Erro, Res};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::sync::broadcast;

/// As mudanças, para as telas abertas (`rotas::ws`).
pub static SAIDA: LazyLock<broadcast::Sender<String>> = LazyLock::new(|| broadcast::channel(1024).0);

/// Manda uma mudança, se há tela aberta para ver.
fn mandar(f: impl FnOnce() -> Res<Value>) {
    if SAIDA.receiver_count() == 0 {
        return;
    }
    match f() {
        Ok(v) => { let _ = SAIDA.send(v.to_string()); }
        Err(e) => eprintln!("atelier: chat, tela: {e}"),
    }
}

pub fn canal_mudou(id: i64) {
    mandar(|| Ok(json!({ "op": "canal", "canal": banco::com(|c| canal(c, id))? })));
}

/// Uma mensagem nova, e o canal com ela.
pub fn disse(canal: i64, id: i64) {
    mandar(|| Ok(json!({ "op": "mensagem", "canal": canal, "mensagem": banco::com(|c| mensagens(c, &format!("m.id = {id}")))?.pop() })));
    canal_mudou(canal);
}

/// Um agente apareceu, ou mudou a situação, o título ou o papel dele.
pub fn agente_mudou(workspace: &str, conversa: i64) {
    mandar(|| {
        let c = do_workspace(&conexao(workspace)?, &format!("c.id = {conversa}"))?.pop().ok_or_else(|| Erro::NaoEncontrado(format!("conversa {conversa}")))?;
        let snap = estado_rede();
        let (a, ident, local) = banco::com(|b| {
            let a = c.conhecer(b, workspace)?;
            let ident = identidade(b, a.id)?;
            Ok((a, ident, sync::device_local(b)?.device_id))
        })?;
        Ok(json!({ "op": "agente", "agente": agente(&snap, &local, &banco::nome_do_workspace(workspace), &c, &a, &ident) }))
    });
}

/// O sync trouxe mudanças de outro computador nestes canais (uuids, ou `canal:<uuid>`; `diretorio`: os agentes): as telas abertas
/// já mostram, sem esperar a próxima batida. Canal que ainda não existe aqui, ou o diretório, pedem tudo de novo.
pub fn notificar_mudanca_remota(canais_afetados: &[String]) {
    if SAIDA.receiver_count() == 0 || canais_afetados.is_empty() {
        return;
    }
    let mut tudo = false;
    for escopo in canais_afetados {
        let uuid = escopo.strip_prefix("canal:").unwrap_or(escopo);
        if uuid == sync::ESCOPO_DIRETORIO {
            tudo = true;
            continue;
        }
        match banco::com_sem_sync(|c| Ok(c.query_row("SELECT id FROM canais WHERE uuid = ?", [uuid], |r| r.get::<_, i64>(0)).optional()?)) {
            Ok(Some(id)) => canal_mudou(id),
            _ => tudo = true,
        }
    }
    if tudo {
        workspaces_mudaram();
    }
}

/// As bancadas mudaram de nome, ou são outras: as telas pedem tudo de novo.
pub fn workspaces_mudaram() {
    mandar(|| Ok(json!({ "op": "atrasou" })));
}

/// A conversa foi apagada. `ficou`: quem já passou pelo chat continua na lista, sem conversa.
pub fn agente_saiu(a: &Agente) {
    mandar(|| {
        let uuid = banco::com_sem_sync(|c| Ok(identidade(c, a.id)?.uuid))?;
        Ok(json!({ "op": "saiu", "id": a.endereco, "ficou": a.passou.then(|| apagada(a, &banco::nome_do_workspace(&a.workspace), &uuid)) }))
    });
}

// ---------- a situação de uma conversa ----------

/// O que ficou sem resposta desde que o turno de agora começou.
fn esperando<'a>(eventos: &'a [Value], tipos: &'a [&str]) -> impl Iterator<Item = (usize, &'a Value)> {
    eventos.iter().enumerate().rev()
        .take_while(|(_, e)| !matches!(e["tipo"].as_str(), Some("usuario" | "chamado" | "retorno")))
        .filter(|(_, e)| e["tipo"].as_str().is_some_and(|t| tipos.contains(&t)) && e["resposta"].is_null())
}

/// O agente perguntou ao Paulo (`perguntar`), e ele ainda não respondeu, ignorou nem falou com ele depois.
pub fn pergunta_aberta(eventos: &[Value]) -> bool {
    eventos.iter().rev().take_while(|e| e["tipo"] != "usuario").any(|e| e["tipo"] == "pergunta" && e["resposta"].is_null() && e["ignorada"] != true)
}

/// "trabalhando", "esperando" (o Paulo), "parado" ou "fechada" (sem aba: acorda se for chamada).
pub fn situacao(v: &Viva) -> &'static str {
    let q = v.quadro.lock().unwrap_or_else(|e| e.into_inner());
    if q.trabalhando || q.iniciando {
        return if esperando(&q.eventos, &["permissao", "formulario"]).next().is_some() { "esperando" } else { "trabalhando" };
    }
    if pergunta_aberta(&q.eventos) {
        "esperando"
    } else if v.tem_assinantes() {
        "parado"
    } else {
        "fechada"
    }
}

/// A conversa tem aba aberta, ou trabalha, ou espera o Paulo.
pub fn conectado(a: &Agente) -> bool {
    a.conversa.and_then(|n| viva_se_houver(&a.workspace, n)).is_some_and(|v| situacao(&v) != "fechada")
}

pub fn ocupado(workspace: &str, conversa: i64) -> bool {
    viva_se_houver(workspace, conversa).is_some_and(|v| { let q = v.quadro.lock().unwrap_or_else(|e| e.into_inner()); q.trabalhando || q.iniciando })
}

/// O turno que ele faz agora é por causa deste canal: foi chamado nele, ou lê as respostas do que perguntou nele.
pub fn trabalha_em(a: &Agente, canal: i64) -> bool {
    let Some(v) = a.conversa.and_then(|n| viva_se_houver(&a.workspace, n)) else { return false };
    let q = v.quadro.lock().unwrap_or_else(|e| e.into_inner());
    (q.trabalhando || q.iniciando)
        && q.eventos.iter().rev().find(|e| matches!(e["tipo"].as_str(), Some("usuario" | "chamado" | "retorno"))).is_some_and(|e| e["tipo"] == "chamado" && (e["canal"] == canal || e["destino"] == canal))
}

// ---------- o que a tela recebe ----------

/// O que o chat mostra de uma conversa.
struct Conversa {
    id: i64,
    nascida: String,
    agente: String,
    titulo: String,
    arquivada: bool,
    documento: Value,
    /// o computador que tem o Bastão da conversa; vazio: este
    mandatario: String,
}

impl Conversa {
    fn conhecer(&self, c: &Connection, workspace: &str) -> Res<Agente> {
        banco::conhecer(c, workspace, self.id, &self.nascida, &banco::titulo_ou_numero(&self.titulo, self.id), &self.agente)
    }
}

/// As conversas da bancada, a mais recente primeiro. `onde`: filtro sobre `c`. As tarefas do orquestrador ficam de fora.
fn do_workspace(conn: &Connection, onde: &str) -> Res<Vec<Conversa>> {
    let mut st = conn.prepare(&format!(
        "SELECT c.id, c.agente, c.titulo, c.arquivada, i.id, i.codigo, i.titulo, c.criada_em, COALESCE(c.mandatario_device_id, '') FROM conversas c LEFT JOIN itens i ON i.id = c.item_id \
         WHERE c.pai_id IS NULL AND c.aposentada_em IS NULL AND {onde} ORDER BY c.atualizada_em DESC"
    ))?;
    Ok(st.query_map([], |r| Ok(Conversa {
        id: r.get(0)?, nascida: r.get(7)?, agente: r.get(1)?, titulo: r.get(2)?, arquivada: r.get::<_, i64>(3)? != 0,
        documento: json!({ "id": r.get::<_, Option<i64>>(4)?, "codigo": r.get::<_, Option<String>>(5)?, "titulo": r.get::<_, Option<String>>(6)? }),
        mandatario: r.get(8)?,
    }))?.collect::<Result<_, _>>()?)
}

/// O que só o `chat.db` sabe de um agente: quem ele é entre máquinas e como este computador o chama.
struct Identidade {
    uuid: String,
    /// o computador de onde ele veio; vazio: ainda sem dono registrado (é daqui)
    device_id: String,
    /// a conversa dele foi apagada de verdade (e não é só uma bancada que não está aqui)
    apagado: bool,
    conflito: bool,
    apelido: Option<String>,
}

fn identidade(c: &Connection, id: i64) -> Res<Identidade> {
    let (uuid, device_id, apagado, conflito): (String, String, bool, bool) = c.query_row(
        "SELECT uuid, device_id, apagado_hlc <> '', conflito_endereco <> 0 FROM agentes WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let apelido = c.query_row("SELECT endereco FROM chat_apelidos_locais WHERE agente_uuid = ? ORDER BY criado_em LIMIT 1", [&uuid], |r| r.get(0)).optional()?;
    Ok(Identidade { uuid, device_id, apagado, conflito, apelido })
}

/// O nome da bancada de um agente: o que a rede diz dela, ou o nome de agora (a daqui), ou o curto dos endereços (a que não está aqui).
pub(super) fn nome_do_workspace_de(c: &Connection, snap: &EstadoRedeChatSnapshot, a: &Agente) -> String {
    let id: String = c.query_row("SELECT bancada_id FROM agentes WHERE id = ?", [a.id], |r| r.get(0)).unwrap_or_default();
    if let Some(n) = snap.nomes_workspaces.get(&id).filter(|n| !n.is_empty()) {
        return n.clone();
    }
    if a.workspace.starts_with("chat-remota:") {
        let curto = c.query_row("SELECT curto FROM bancadas WHERE caminho = ?", [&a.workspace], |r| r.get::<_, String>(0)).optional().ok().flatten();
        return curto.unwrap_or_else(|| a.endereco.split('/').next().unwrap_or("").to_string());
    }
    banco::nome_do_workspace(&a.workspace)
}

/// Onde o agente roda e como chegar nele: o nome do computador, se está no ar e se deixa controlar. Daqui, nada disso.
fn onde_roda(v: &mut Value, snap: &EstadoRedeChatSnapshot, local: &str, executor: &str) {
    v["executor_device_id"] = json!(executor);
    if executor.is_empty() || executor == local {
        v["executor_nome"] = Value::Null;
        v["executor_online"] = json!(false);
        v["controle_remoto_bloqueado"] = json!(false);
        return;
    }
    let par = snap.pares_online.get(executor);
    v["executor_nome"] = json!(par.map_or_else(|| executor.chars().take(8).collect::<String>(), |(nome, _)| nome.clone()));
    v["executor_online"] = json!(par.is_some());
    v["controle_remoto_bloqueado"] = json!(par.is_some_and(|(_, bloqueado)| *bloqueado));
}

/// `bancada`: o nome dela agora.
fn agente(snap: &EstadoRedeChatSnapshot, local: &str, workspace: &str, c: &Conversa, a: &Agente, ident: &Identidade) -> Value {
    let viva = viva_se_houver(&a.workspace, c.id);
    // o que a conversa aberta tem de novo chega ao banco um instante depois
    let (agente, titulo, arquivada) = match &viva {
        Some(v) => { let q = v.quadro.lock().unwrap_or_else(|e| e.into_inner()); (q.linha.agente.clone(), q.linha.titulo.clone(), q.linha.arquivada) }
        None => (c.agente.clone(), c.titulo.clone(), c.arquivada),
    };
    let mut v = json!({
        "id": a.endereco, "conversa": c.id, "bancada": { "nome": workspace, "caminho": a.workspace },
        "agente": agente, "papel": Some(&a.papel).filter(|p| !p.is_empty()), "titulo": banco::titulo_ou_numero(&titulo, c.id),
        "situacao": if arquivada { "arquivada" } else { viva.map_or("fechada", |v| situacao(&v)) }, "documento": c.documento,
        "uuid": ident.uuid, "apelido_local": ident.apelido, "conflito_endereco": ident.conflito,
    });
    onde_roda(&mut v, snap, local, if c.mandatario.trim().is_empty() { local } else { c.mandatario.trim() });
    v
}

/// A conversa foi apagada de verdade.
fn apagada(a: &Agente, workspace: &str, uuid: &str) -> Value {
    json!({
        "id": a.endereco, "conversa": null, "bancada": { "nome": workspace, "caminho": a.workspace },
        "agente": a.agente, "papel": null, "titulo": a.nome, "situacao": "apagada", "documento": null, "uuid": uuid,
    })
}

/// A conversa roda em outro computador e a bancada dela não está aqui (o Selective Sync não a trouxe): não foi apagada.
/// Conserva o papel, o nome e o uuid, e diz onde ela roda.
fn remota(snap: &EstadoRedeChatSnapshot, local: &str, a: &Agente, workspace: &str, ident: &Identidade) -> Value {
    let mut v = json!({
        "id": a.endereco, "conversa": null, "bancada": { "nome": workspace, "caminho": a.workspace },
        "agente": a.agente, "papel": Some(&a.papel).filter(|p| !p.is_empty()), "titulo": a.nome, "situacao": "remota", "documento": null,
        "uuid": ident.uuid, "apelido_local": ident.apelido, "conflito_endereco": ident.conflito,
    });
    onde_roda(&mut v, snap, local, &ident.device_id);
    v
}

/// O banco de uma bancada que pode não existir mais: abrir criaria uma vazia no lugar.
pub fn da_pasta(workspace: &str) -> Res<Connection> {
    if !crate::workspace::banco_da(workspace).exists() {
        return Err(Erro::Invalido(format!("o workspace que ficava em {workspace} não está mais lá")));
    }
    conexao(workspace)
}

/// Dá endereço às conversas da bancada que ainda não têm.
pub fn conhecer_todas(c: &Connection, workspace: &str) -> Res<()> {
    do_workspace(&conexao(workspace)?, "c.arquivada = 0")?.iter().try_for_each(|x| x.conhecer(c, workspace).map(drop))
}

/// As conversas da bancada, que podem ser chamadas, e quem mais já passou pelo chat (de outra bancada, arquivada ou apagada).
pub fn agentes(workspace: &str) -> Res<Vec<Value>> {
    let cfg = crate::workspace::carregar();
    let daqui = do_workspace(&conexao(workspace)?, "c.arquivada = 0")?;
    let snap = estado_rede();
    let (conhecidas, outros, idents, nomes_remotos, local) = banco::com(|c| {
        let conhecidas = daqui.iter().map(|x| x.conhecer(c, workspace)).collect::<Res<Vec<_>>>()?;
        // o papel já vem resolvido: dois agentes da mesma bancada não ficam com o mesmo
        let outros: Vec<Agente> = banco::agentes_com_papel_resolvido(c)?.into_iter().filter(|a| a.passou).collect();
        let mut idents = HashMap::new();
        for a in conhecidas.iter().chain(&outros) {
            if !idents.contains_key(&a.id) {
                idents.insert(a.id, identidade(c, a.id)?);
            }
        }
        let nomes_remotos: HashMap<i64, String> = outros.iter().filter(|a| a.conversa.is_none()).map(|a| (a.id, nome_do_workspace_de(c, &snap, a))).collect();
        Ok((conhecidas, outros, idents, nomes_remotos, sync::device_local(c)?.device_id))
    })?;
    let nome = banco::nome_em(&cfg, workspace);
    let mut l: Vec<Value> = daqui.iter().zip(&conhecidas).map(|(c, a)| agente(&snap, &local, &nome, c, a, &idents[&a.id])).collect();
    let aqui: std::collections::HashSet<i64> = conhecidas.iter().map(|a| a.id).collect();
    for a in outros.iter().filter(|a| !aqui.contains(&a.id)) {
        let nome = banco::nome_em(&cfg, &a.workspace);
        let ident = &idents[&a.id];
        let c = a.conversa.and_then(|n| do_workspace(&da_pasta(&a.workspace).ok()?, &format!("c.id = {n}")).ok()?.pop()).filter(|c| c.nascida == a.nascida);
        l.push(match c {
            Some(c) => agente(&snap, &local, &nome, &c, a, ident),
            // de outro computador, e não apagada: só não está aqui. Apagada de verdade, ou daqui que sumiu, é "apagada"
            None if !ident.apagado && !ident.device_id.is_empty() && ident.device_id != local => remota(&snap, &local, a, nomes_remotos.get(&a.id).unwrap_or(&nome), ident),
            None => apagada(a, &nome, &ident.uuid),
        });
    }
    Ok(l)
}

pub fn canais(c: &Connection) -> Res<Vec<Value>> {
    banco::canais(c)?.into_iter().map(|id| canal(c, id)).collect()
}

pub fn canal(c: &Connection, id: i64) -> Res<Value> {
    let k = banco::canal(c, id)?;
    let quem = |a: Option<i64>| -> Res<String> { Ok(match a { Some(a) => banco::agente(c, a)?.endereco, None => "paulo".into() }) };
    let membros = banco::membros(c, id)?;
    let com_chamado = |estado: &str| banco::agentes(c, "WHERE a.id IN (SELECT h.agente FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE m.canal = ? AND h.estado = ?)", rusqlite::params![id, estado]);
    let mut lendo = com_chamado("lendo")?;
    lendo.extend(membros.iter().filter(|a| !lendo.contains(a) && trabalha_em(a, id)).cloned().collect::<Vec<_>>());
    let (total, novas, primeira, ultima): (i64, i64, i64, i64) = c.query_row(
        "SELECT COUNT(*) FILTER (WHERE especie <> 'aviso'), COUNT(*) FILTER (WHERE autor IS NOT NULL AND id > ?2), COALESCE(MIN(id), 0), COALESCE(MAX(id), 0) FROM mensagens WHERE canal = ?1",
        [id, k.visto], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut permissoes = vec![];
    for a in &lendo {
        let Some(v) = a.conversa.and_then(|n| viva_se_houver(&a.workspace, n)) else { continue };
        let q = v.quadro.lock().unwrap_or_else(|e| e.into_inner());
        permissoes.extend(esperando(&q.eventos, &["permissao"]).map(|(i, e)| json!({ "agente": a.endereco, "evento": i, "titulo": e["titulo"], "comando": e["comando"], "plano": e["plano"], "opcoes": e["opcoes"], "fechada": !v.tem_assinantes() })));
    }
    let geral = k.especie == "geral";
    // sem @, quem a mensagem do Paulo chama: quem abriu o canal ou, se foi ele, o primeiro que entrou
    let sem_citar = if geral { None } else { membros.iter().find(|a| Some(a.id) == k.criado_por).or(membros.first()).map(|a| a.endereco.clone()) };
    let encerrado = match &k.encerrado_em {
        Some(em) => Some(json!({ "por": quem(k.encerrado_por)?, "em": em, "texto": k.conclusao })),
        None => None,
    };
    let uuid: String = c.query_row("SELECT uuid FROM canais WHERE id = ?", [id], |r| r.get(0))?;
    let mut v = json!({
        "id": k.id, "uuid": uuid, "privado_local": chamar::canal_privado_local(c, &k),
        "especie": k.especie, "nome": k.titulo(), "assunto": k.assunto, "criador": quem(k.criado_por)?, "criado_em": k.criado_em,
        // no geral estão todos: aqui, só os que já foram chamados lá
        "membros": membros.iter().map(|a| a.endereco.clone()).collect::<Vec<_>>(),
        "trabalhando": lendo.iter().map(|a| a.endereco.clone()).collect::<Vec<_>>(),
        "na_fila": com_chamado("fila")?.iter().map(|a| a.endereco.clone()).collect::<Vec<_>>(),
        // `ultima`: a tela que não a tem (um aviso dito junto de outra mudança) busca o que falta. `primeira`: até onde há o que ler
        "total": total, "novas": novas, "primeira": primeira, "ultima": ultima, "sem_citar": sem_citar, "permissoes": permissoes, "encerrado": encerrado,
    });
    // só quando há: os pedidos de ajuda que esperam o Paulo, e a troca comprida que ele ainda não viu
    let ajudas = banco::ajudas(c, id)?.into_iter().map(|(m, a)| Ok(json!({ "mensagem": m, "agente": banco::agente(c, a)?.endereco }))).collect::<Res<Vec<_>>>()?;
    if !ajudas.is_empty() {
        v["ajudas"] = json!(ajudas);
    }
    if k.encerrado_em.is_none() && k.vezes / banco::MUITAS > k.vezes_vistas / banco::MUITAS {
        v["longa"] = json!(true);
    }
    Ok(v)
}

/// Quantas mensagens a tela recebe de cada vez (a mesma conta está em `estado.ts`).
const PAGINA: i64 = 200;

/// Um pedaço do canal: as últimas mensagens, as anteriores a `antes`, ou tudo a partir de `de`.
pub fn trecho(c: &Connection, canal: i64, antes: Option<i64>, de: Option<i64>) -> Res<Vec<Value>> {
    let de = match de {
        Some(de) => de,
        None => c.query_row(
            "SELECT COALESCE(MIN(id), 0) FROM (SELECT id FROM mensagens WHERE canal = ? AND id < ? ORDER BY id DESC LIMIT ?)",
            [canal, antes.unwrap_or(i64::MAX), PAGINA], |r| r.get(0),
        )?,
    };
    mensagens(c, &format!("m.canal = {canal} AND m.id >= {de} AND m.id < {}", antes.unwrap_or(i64::MAX)))
}

/// `onde`: filtro sobre `m` (mensagens).
pub fn mensagens(c: &Connection, onde: &str) -> Res<Vec<Value>> {
    type Linha = (i64, String, Option<i64>, String, String, Option<String>, String, String, String);
    let l: Vec<Linha> = c
        .prepare(&format!("SELECT m.id, m.especie, m.autor, m.texto, m.criada_em, m.opcoes, m.uuid, m.autor_json, m.citacoes_json FROM mensagens m WHERE {onde} ORDER BY m.id"))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?.collect::<Result<_, _>>()?;
    let local = sync::device_local(c)?.device_id;
    l.into_iter().map(|(id, especie, autor, texto, hora, opcoes, uuid, autor_json, citacoes)| {
        let para = banco::agentes(c, "JOIN chamados h ON h.agente = a.id WHERE h.mensagem = ? ORDER BY h.id", [id])?;
        let mut v = json!({
            "id": id, "uuid": uuid, "tipo": especie, "autor": match autor { Some(a) => banco::agente(c, a)?.endereco, None => "paulo".into() },
            "hora": hora, "texto": texto, "para": para.iter().map(|a| a.endereco.clone()).collect::<Vec<_>>(),
            "autor_info": autor_info(c, &local, &autor_json)?,
            "citacoes": serde_json::from_str::<Value>(&citacoes).ok().filter(Value::is_array).unwrap_or_else(|| json!([])),
        });
        if especie == "ajuda" {
            v["opcoes"] = opcoes.and_then(|o| serde_json::from_str(&o).ok()).unwrap_or(json!([]));
        }
        if especie == "aviso" && banco::da_para_repetir(c, id)? {
            v["de_novo"] = json!(true);
        }
        Ok(v)
    }).collect()
}

/// Quem disse, como o diário o guardou, e se é daqui: um humano é daqui quando o computador dele é este; um agente, quando a
/// conversa dele roda aqui. Sem autor gravado (mensagem antiga), None.
fn autor_info(c: &Connection, local: &str, autor_json: &str) -> Res<Value> {
    let Ok(mut a) = serde_json::from_str::<Value>(autor_json) else { return Ok(Value::Null) };
    if !a.is_object() {
        return Ok(Value::Null);
    }
    let id = a["id"].as_str().unwrap_or("");
    let daqui = if a["tipo"] == "agente" {
        c.query_row("SELECT device_id FROM agentes WHERE uuid = ?", [id], |r| r.get::<_, String>(0)).optional()?.is_none_or(|d| d.is_empty() || d == local)
    } else {
        id == local
    };
    a["local"] = json!(daqui);
    Ok(a)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn espera_o_paulo() {
        let e = |t: &str, r: Value| json!({ "tipo": t, "resposta": r });
        let aberta = [e("usuario", Value::Null), e("pergunta", Value::Null), json!({ "tipo": "texto" }), e("chamado", Value::Null)];
        assert!(pergunta_aberta(&aberta), "o chamado não responde a pergunta");
        assert!(!pergunta_aberta(&[e("pergunta", json!("a"))]));
        assert!(!pergunta_aberta(&[e("pergunta", Value::Null), e("usuario", Value::Null)]), "ele escreveu em vez de responder");
        let l = [e("permissao", Value::Null), e("chamado", Value::Null), e("permissao", json!("sim")), e("permissao", Value::Null)];
        assert_eq!(esperando(&l, &["permissao"]).map(|(i, _)| i).collect::<Vec<_>>(), [3], "só a do turno de agora");
    }
}
