//! HTTP e WebSocket do chat, para a tela.

use super::super::{workspace_de, bloqueando, conexao, viva_se_houver, Cmd, R};
use super::{banco, chamar, falar as falar_ferramenta, tela};
use crate::api::Banco;
use crate::db::Erro;
use axum::{
    extract::{ws::{Message, WebSocket, WebSocketUpgrade}, FromRequestParts, Path, Query, State},
    http::{request::Parts, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;

/// Quem escreve por aqui é o Paulo, então o pedido tem de vir da tela do app. Sem `Origin` (o MCP de um agente, o curl), não passa.
pub struct Paulo;

impl<S: Sync> FromRequestParts<S> for Paulo {
    type Rejection = (StatusCode, &'static str);

    async fn from_request_parts(p: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let origem = p.headers.get("origin").and_then(|v| v.to_str().ok()).unwrap_or("");
        if crate::terminal::origem_permitida(origem) { Ok(Paulo) } else { Err((StatusCode::FORBIDDEN, "só pela tela do atelier")) }
    }
}

fn textos(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// A porta do domínio do chat para quem está fora de `chat/` (a rede e os testes): o que não tem outra entrada pública.
pub mod dominio {
    pub use super::super::chamar::{
        assumiu_bastao_arvore, assumiu_bastao_conversa, estado_rede, executar_chamado_remoto_autorizado, licenca_do_chamado, licenca_efetiva,
        registrar_despachante_chamado_remoto, registrar_provedor_estado_rede, EstadoRedeChatSnapshot, Licenca, LicencaRemota, PedidoChamadoRemoto,
    };
    pub use super::super::falar::ambiguidade;
    pub use super::super::tela::{agentes, canal, mensagens, notificar_mudanca_remota};
    pub use super::super::texto::{proxima, Entrega};
}

/// Um endereço que serve a mais de um agente não escolhe ninguém: 409, com os candidatos para a tela perguntar qual.
async fn ambiguos(enderecos: Vec<String>) -> Result<Option<Response>, Erro> {
    let achou = bloqueando(move || falar_ferramenta::ambiguidade(enderecos.iter().map(String::as_str))).await?;
    Ok(achou.map(|corpo| (StatusCode::CONFLICT, Json(corpo)).into_response()))
}

fn tudo(workspace: &str) -> Result<Value, Erro> {
    Ok(json!({ "bancada": workspace, "agentes": tela::agentes(workspace)?, "canais": banco::com(tela::canais)? }))
}

/// `GET /api/chat`: a bancada aberta, os agentes e os canais.
pub async fn ler(State(b): State<Banco>) -> R {
    let banc = workspace_de(&b)?.caminho;
    Ok(Json(bloqueando(move || tudo(&banc)).await?))
}

#[derive(serde::Deserialize)]
pub struct Trecho { antes: Option<i64>, de: Option<i64> }

/// `GET /api/chat/canais/{id}/mensagens`: as últimas (`tela::PAGINA`); `?antes=`: as anteriores a esta mensagem; `?de=`: desta em
/// diante, todas.
pub async fn mensagens(Path(id): Path<i64>, Query(t): Query<Trecho>) -> R {
    let l = bloqueando(move || banco::com(|c| { banco::canal(c, id)?; tela::trecho(c, id, t.antes, t.de) })).await?;
    Ok(Json(json!(l)))
}

/// `POST /api/chat/canais { nome, assunto, membros }` (os endereços)
pub async fn criar(_: Paulo, State(b): State<Banco>, Json(d): Json<Value>) -> Result<Response, Erro> {
    let banc = workspace_de(&b)?.caminho;
    if let Some(r) = ambiguos(textos(&d["membros"])).await? {
        return Ok(r);
    }
    let id = bloqueando(move || chamar::criar(&banc, d["nome"].as_str().unwrap_or(""), d["assunto"].as_str().unwrap_or(""), &textos(&d["membros"]))).await?;
    Ok(Json(json!({ "id": id })).into_response())
}

/// `POST /api/chat/canais/{id}/mensagens { texto, para, todos, responde }`. `para`: os endereços de quem a mensagem chama, os
/// mesmos que a tela mostrou antes de enviar; sem ninguém, fica como aviso. `todos`: a mensagem tem @todos, e quem não foi
/// citado pelo nome só acorda conectado. `responde`: a mensagem do pedido de ajuda cuja opção foi clicada.
pub async fn falar(_: Paulo, State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> Result<Response, Erro> {
    let banc = workspace_de(&b)?.caminho;
    // o @ do texto e os de `para`: o que serve a duas máquinas não sai no chute
    let citados: Vec<String> = banco::enderecos(d["texto"].as_str().unwrap_or("")).into_iter().map(|(e, _)| e.to_string()).chain(textos(&d["para"])).collect();
    if let Some(r) = ambiguos(citados).await? {
        return Ok(r);
    }
    let m = bloqueando(move || chamar::falar(&banc, id, d["texto"].as_str().unwrap_or(""), &textos(&d["para"]), d["todos"] == true, d["responde"].as_i64())).await?;
    Ok(Json(json!({ "id": m })).into_response())
}

/// `POST /api/chat/canais/{id} { acao }`: "convidar" (`quem`: endereços), "tirar" (`quem`: um endereço), "encerrar" (`texto`:
/// a conclusão), "parar", "de_novo" (`mensagem`: o aviso de que o app fechou antes da resposta), "lido" ou "permitir" (`quem`, `evento`, `opcao`: um dos `permissoes` do canal).
pub async fn mexer(_: Paulo, State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> Result<Response, Erro> {
    let banc = workspace_de(&b)?.caminho;
    if d["acao"] == "convidar" {
        if let Some(r) = ambiguos(textos(&d["quem"])).await? {
            return Ok(r);
        }
    }
    bloqueando(move || {
        let quem = d["quem"].as_str().unwrap_or("");
        match d["acao"].as_str().unwrap_or("") {
            "convidar" => chamar::convidar(&banc, id, &textos(&d["quem"])),
            "tirar" => chamar::tirar(id, quem),
            "encerrar" => chamar::encerrar(id, d["texto"].as_str().unwrap_or("")),
            "parar" => chamar::parar(id),
            "de_novo" => chamar::de_novo(&banc, id, d["mensagem"].as_i64().unwrap_or(0)),
            "lido" => {
                banco::com(|c| Ok(c.execute("UPDATE canais SET vezes_vistas = vezes, visto = (SELECT COALESCE(MAX(id), 0) FROM mensagens WHERE canal = ?1) WHERE id = ?1", [id])?))?;
                tela::canal_mudou(id);
                Ok(())
            }
            "permitir" => {
                let a = banco::com(|c| banco::membros(c, id))?.into_iter().find(|a| a.endereco == quem);
                let v = a.and_then(|a| viva_se_houver(&a.workspace, a.conversa?)).ok_or_else(|| Erro::Invalido(format!("{quem} já não espera por isto")))?;
                let _ = v.cmd.send(Cmd::Permissao { evento: d["evento"].as_u64().unwrap_or(0) as usize, opcao: d["opcao"].as_str().unwrap_or("").into() });
                Ok(())
            }
            outra => Err(Erro::Invalido(format!("ação desconhecida: {outra}"))),
        }
    }).await?;
    Ok(Json(json!({ "ok": true })).into_response())
}

/// `PATCH /api/chat/agentes/{conversa} { papel }`: vazio tira o papel.
pub async fn papel(_: Paulo, State(b): State<Banco>, Path(conversa): Path<i64>, Json(d): Json<Value>) -> R {
    let banc = workspace_de(&b)?.caminho;
    bloqueando(move || {
        chamar::papel(&banc, &super::super::banco::ler(&conexao(&banc)?, conversa)?, d["papel"].as_str().unwrap_or(""))?;
        Ok(())
    }).await?;
    Ok(Json(json!({ "ok": true })))
}

/// `GET /api/chat/ws`: ao conectar, `{op: "tudo", bancada, agentes, canais}`; depois, cada mudança, de qualquer bancada:
/// `{op: "agente", agente}` (apareceu ou mudou), `{op: "saiu", id, ficou}` (a conversa foi apagada), `{op: "canal", canal}`,
/// `{op: "mensagem", canal, mensagem}`. `{op: "atrasou"}`: a tela pede tudo de novo.
pub async fn ws(_: Paulo, State(b): State<Banco>, ws: WebSocketUpgrade) -> Result<Response, Erro> {
    let banc = workspace_de(&b)?.caminho;
    Ok(ws.on_upgrade(move |s| ligar(s, banc)))
}

async fn ligar(socket: WebSocket, workspace: String) {
    let (mut tx, mut rx) = socket.split();
    // inscrito antes da foto: o que mudar no meio chega de novo, e nada se perde
    let mut sub = tela::SAIDA.subscribe();
    let Ok(mut foto) = bloqueando(move || tudo(&workspace)).await else { return };
    foto["op"] = json!("tudo");
    if tx.send(Message::Text(foto.to_string().into())).await.is_err() {
        return;
    }
    loop {
        let m = tokio::select! {
            m = sub.recv() => match m {
                Ok(m) => m,
                Err(RecvError::Lagged(_)) => json!({ "op": "atrasou" }).to_string(),
                Err(RecvError::Closed) => return,
            },
            r = rx.next() => match r { Some(Ok(_)) => continue, _ => return },
        };
        if tx.send(Message::Text(m.into())).await.is_err() {
            return;
        }
    }
}
