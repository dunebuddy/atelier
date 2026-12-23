//! Os servidores MCP que cada agente usa e o login (OAuth) deles, sem o Paulo ir ao terminal.
//!
//! O atelier não lê, não guarda e não mostra token nenhum: a lista e o estado vêm do comando do próprio agente
//! (`claude mcp list`, `codex mcp list --json`...), e quem faz o login e guarda o que recebe é ele. Ver
//! `docs/MCP-LOGIN.md`.

pub mod comandos;
mod entrar;
mod lista;
mod memoria;

use crate::conversa::agentes;
use axum::{extract::Path, http::StatusCode, Json};
use serde::Serialize;
use serde_json::{json, Value};

pub use lista::conferir;

/// Os servidores do agente que pedem login agora.
pub async fn sem_login(agente: &str, cwd: &std::path::Path) -> Vec<String> {
    let l = lista::listar(agente, cwd).await.unwrap_or_default();
    l.into_iter().filter(|s| matches!(s.estado, Estado::Precisa | Estado::Venceu)).map(|s| s.nome).collect()
}

/// O atelier já viu este servidor conectado: se pede login agora, é porque venceu.
pub fn ja_conectou(agente: &str, nome: &str) -> bool {
    memoria::quando(agente, nome).is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Estado {
    Conectado,
    Precisa,
    /// já esteve conectado e agora pede login de novo
    Venceu,
    Falhou,
    SemLogin,
    Desligado,
    NaoSei,
}

/// Por onde dá para entrar: pelo atelier (ele roda o comando de login) ou só pelo terminal do agente.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Entrar {
    App,
    Terminal,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Servidor {
    pub nome: String,
    /// só o domínio: o resto do endereço (e os argumentos de um comando) pode levar segredo
    pub dominio: Option<String>,
    pub estado: Estado,
    pub detalhe: Option<String>,
    /// a última vez que o atelier o viu conectado (`AAAA-MM-DD`), quando o login venceu
    pub desde: Option<String>,
    pub entrar: Option<Entrar>,
}

type Resposta = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn recusa(e: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!({ "erro": e.to_string() })))
}

fn conhecido(agente: &str) -> Result<(), (StatusCode, Json<Value>)> {
    agentes::AGENTES.iter().any(|a| a.0 == agente).then_some(()).ok_or_else(|| recusa("agente desconhecido"))
}

/// A pasta onde os comandos rodam: a da bancada da janela (os MCP "do projeto" dependem dela).
fn pasta() -> std::path::PathBuf {
    crate::api::workspace_do_pedido()
        .or_else(|| crate::workspace::carregar().ativa().map(|b| b.caminho.clone()))
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(crate::workspace::pasta_atelier)
}

/// `GET /api/mcp-agentes`: os agentes instalados (rápido; a lista de cada um vem separada).
pub async fn agentes_instalados() -> Json<Value> {
    let l = tokio::task::spawn_blocking(|| {
        agentes::AGENTES
            .iter()
            .filter(|a| comandos::cli(a.0).is_some())
            .map(|(id, nome)| json!({ "id": id, "nome": nome, "lista": comandos::sabe_listar(id) }))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    Json(json!(l))
}

/// `GET /api/mcp-agentes/{agente}`: os MCP dele, com o estado (roda o comando do agente; leva alguns segundos).
pub async fn servidores(Path(agente): Path<String>) -> Resposta {
    conhecido(&agente)?;
    if !comandos::sabe_listar(&agente) {
        return Ok(Json(json!({ "servidores": null })));
    }
    let l = lista::listar(&agente, &pasta()).await.map_err(recusa)?;
    Ok(Json(json!({ "servidores": l })))
}

/// `POST /api/mcp-agentes/{agente}/entrar` `{nome}`: começa o login; a tela acompanha pelo número devolvido.
pub async fn comecar_entrada(Path(agente): Path<String>, Json(d): Json<Value>) -> Resposta {
    conhecido(&agente)?;
    let nome = d["nome"].as_str().unwrap_or("");
    let id = entrar::comecar(&agente, nome, &pasta()).map_err(recusa)?;
    Ok(Json(json!({ "id": id })))
}

/// `GET /api/mcp-agentes/entradas/{id}`
pub async fn ver_entrada(Path(id): Path<u64>) -> Resposta {
    entrar::situacao(id).map(Json).ok_or_else(|| recusa("esse login não existe mais"))
}

/// `DELETE /api/mcp-agentes/entradas/{id}`
pub async fn cancelar_entrada(Path(id): Path<u64>) -> Json<Value> {
    entrar::cancelar(id);
    Json(json!({}))
}
