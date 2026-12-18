//! Endpoints REST da Rede Pessoal do Atelier sob `/api/rede/*`.
//!
//! Montado em `core/src/api.rs` exclusivamente quando a feature `rede` está ativa.
//! Todas as rotas mutantes (`POST` / `PATCH` / `DELETE` / `PUT`) exigem o header
//! `x-atelier-rede-token` igual ao token CSPRNG de sessão do [`RedeGerente`]
//! (comparação em tempo constante; sem bypass por ausência de `Origin`).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::Estado;

use super::PORTA_PADRAO;
use super::gerente::{
    AtualizarConfigRede, ReqEntrarRede, ResultadoCriarRede, listar_interfaces_elegiveis,
};
use super::tipos::{ErroRede, PapelDispositivo};
use super::transporte::{decodificar_hex, igual_tempo_constante};

/// Cabeçalho HTTP obrigatório em todas as rotas mutantes sob `/api/rede/*`.
pub const HEADER_TOKEN_REDE: &str = "x-atelier-rede-token";

/// Wrapper de erro HTTP para [`ErroRede`], preservando o campo `"erro"` padrão da API do atelier
/// e acrescentando `"codigo"` estável para tratamento na interface.
pub struct ErroApiRede(pub ErroRede);

impl From<ErroRede> for ErroApiRede {
    fn from(e: ErroRede) -> Self {
        Self(e)
    }
}

impl IntoResponse for ErroApiRede {
    fn into_response(self) -> Response {
        let (status, codigo) = match &self.0 {
            ErroRede::ChaveiroIndisponivel(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, "chaveiro_indisponivel")
            }
            ErroRede::NaoAutorizado(_) => (StatusCode::FORBIDDEN, "nao_autorizado"),
            ErroRede::DispositivoRevogado(_) => (StatusCode::FORBIDDEN, "dispositivo_revogado"),
            ErroRede::AssinaturaInvalida(_) => (StatusCode::FORBIDDEN, "assinatura_invalida"),
            ErroRede::VigenciaInvalida(_) => (StatusCode::FORBIDDEN, "vigencia_invalida"),
            ErroRede::ConflitoLog(_) => (StatusCode::CONFLICT, "conflito_log"),
            ErroRede::Invalido(_) => (StatusCode::BAD_REQUEST, "invalido"),
            ErroRede::FormatoInvalido(_) => (StatusCode::BAD_REQUEST, "formato_invalido"),
            ErroRede::SementeInvalida(_) => (StatusCode::BAD_REQUEST, "semente_invalida"),
            ErroRede::Pareamento(_) => (StatusCode::BAD_REQUEST, "pareamento"),
            ErroRede::Timeout(_) => (StatusCode::GATEWAY_TIMEOUT, "timeout"),
            ErroRede::Transporte(_) => (StatusCode::BAD_GATEWAY, "transporte"),
            ErroRede::Cripto(_) => (StatusCode::INTERNAL_SERVER_ERROR, "cripto"),
            ErroRede::Banco(_) => (StatusCode::INTERNAL_SERVER_ERROR, "banco"),
            ErroRede::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "io"),
        };
        (
            status,
            Json(json!({
                "erro": self.0.to_string(),
                "codigo": codigo,
            })),
        )
            .into_response()
    }
}

type ResApi<T> = Result<Json<T>, ErroApiRede>;

fn validar_token_cabecalho(
    headers: &axum::http::HeaderMap,
    esperado: &str,
) -> Result<(), ErroApiRede> {
    let recebido = headers
        .get(HEADER_TOKEN_REDE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let valido =
        recebido.is_some_and(|tok| igual_tempo_constante(tok.as_bytes(), esperado.as_bytes()));
    if !valido {
        return Err(ErroApiRede(ErroRede::NaoAutorizado(
            "token de sessão da janela (x-atelier-rede-token) ausente ou inválido".into(),
        )));
    }
    Ok(())
}

async fn exigir_token_janela(
    State(estado): State<Arc<Estado>>,
    req: Request,
    next: Next,
) -> Response {
    if let Err(err) = validar_token_cabecalho(req.headers(), estado.rede.token_sessao_janela()) {
        return err.into_response();
    }
    next.run(req).await
}

/// Monta os 12 endpoints REST da Rede Pessoal sob `/api/rede/*`.
///
/// - Rotas `GET` (`/estado`, `/interfaces`): leitura não-secreta sem necessidade do token de janela;
/// - Todas as rotas mutantes (`POST` / `PATCH`): exigem o header `x-atelier-rede-token`.
pub fn rotas(estado: Arc<Estado>) -> Router<Arc<Estado>> {
    let leitura = Router::new()
        .route("/api/rede/estado", get(obter_estado))
        .route("/api/rede/interfaces", get(obter_interfaces));

    let mutantes = Router::new()
        .route("/api/rede/config", patch(atualizar_config))
        .route("/api/rede/criar", post(criar_rede))
        .route("/api/rede/pausar", post(pausar_rede))
        .route("/api/rede/retomar", post(retomar_rede))
        .route("/api/rede/pareamento/iniciar", post(iniciar_pareamento))
        .route("/api/rede/pareamento/confirmar-sas", post(confirmar_sas))
        .route("/api/rede/pareamento/cancelar", post(cancelar_pareamento))
        .route("/api/rede/entrar", post(entrar_rede))
        .route(
            "/api/rede/bancadas/resolver-conflito",
            post(resolver_conflito_bancada),
        )
        .route(
            "/api/rede/dispositivos/{id}/revogar",
            post(revogar_dispositivo),
        )
        .route("/api/rede/arbitrar-fork", post(arbitrar_fork))
        .route_layer(middleware::from_fn_with_state(estado, exigir_token_janela));

    leitura.merge(mutantes)
}

#[derive(Deserialize)]
struct ReqCriarRede {
    nick: String,
    #[serde(default)]
    interfaces: Vec<String>,
    #[serde(default = "porta_padrao")]
    porta: u16,
}

fn porta_padrao() -> u16 {
    PORTA_PADRAO
}

#[derive(Deserialize, Default)]
struct ReqIniciarPareamento {
    #[serde(default)]
    papel_autorizado: Option<PapelDispositivo>,
    #[serde(default)]
    bancadas_autorizadas: Vec<String>,
}

#[derive(Deserialize)]
struct ReqConfirmarSas {
    sessao_id: String,
    aceito: bool,
}

#[derive(Deserialize)]
struct ReqResolverConflito {
    bancada_id: String,
    #[serde(default)]
    nome_rede: String,
    escolha: String,
}

#[derive(Deserialize, Default)]
struct ReqRevogar {
    #[serde(default)]
    motivo: Option<String>,
}

#[derive(Deserialize)]
struct ReqArbitrarFork {
    codigo_semente: String,
    #[serde(default)]
    dispositivo_revogado_pub_hex: Option<String>,
    justificativa: String,
}

async fn obter_estado(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || rede.estado_atual())
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao consultar estado da rede: {e}")))??;
    Ok(Json(json!(res)))
}

async fn obter_interfaces() -> ResApi<Value> {
    let lista = tokio::task::spawn_blocking(listar_interfaces_elegiveis)
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao listar interfaces: {e}")))??;
    Ok(Json(json!({ "interfaces": lista })))
}

async fn atualizar_config(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<AtualizarConfigRede>,
) -> ResApi<Value> {
    let cfg = estado.rede.atualizar_config(req).await?;
    Ok(Json(json!(cfg)))
}

async fn criar_rede(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqCriarRede>,
) -> ResApi<ResultadoCriarRede> {
    let res = estado
        .rede
        .criar_rede_pessoal(req.nick, req.interfaces, req.porta)
        .await?;
    Ok(Json(res))
}

async fn pausar_rede(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    estado.rede.pausar_rede().await?;
    Ok(Json(json!({ "ok": true, "estado": "pausada" })))
}

async fn retomar_rede(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    estado.rede.retomar_rede().await?;
    Ok(Json(json!({ "ok": true, "estado": "ativa" })))
}

async fn iniciar_pareamento(
    State(estado): State<Arc<Estado>>,
    body: Bytes,
) -> ResApi<Value> {
    let req: ReqIniciarPareamento = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReqIniciarPareamento::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ErroRede::FormatoInvalido(format!("corpo JSON inválido: {e}")))?
    };
    let papel = req.papel_autorizado.unwrap_or(PapelDispositivo::Par);
    let dados = estado
        .rede
        .iniciar_pareamento(papel, req.bancadas_autorizadas)
        .await?;
    Ok(Json(json!(dados)))
}

async fn confirmar_sas(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqConfirmarSas>,
) -> ResApi<Value> {
    let res = estado.rede.confirmar_sas(&req.sessao_id, req.aceito)?;
    Ok(Json(json!(res)))
}

async fn cancelar_pareamento(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    estado.rede.cancelar_pareamento();
    Ok(Json(json!({ "ok": true })))
}

async fn entrar_rede(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqEntrarRede>,
) -> ResApi<Value> {
    let res = estado.rede.entrar_na_rede(req).await?;
    Ok(Json(json!(res)))
}

async fn resolver_conflito_bancada(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqResolverConflito>,
) -> ResApi<Value> {
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || {
        rede.resolver_conflito_bancada(&req.bancada_id, &req.nome_rede, &req.escolha)
    })
    .await
    .map_err(|e| ErroRede::Io(format!("falha ao resolver conflito de bancada: {e}")))??;
    Ok(Json(json!(res)))
}

async fn revogar_dispositivo(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ResApi<Value> {
    let req: ReqRevogar = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReqRevogar::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ErroRede::FormatoInvalido(format!("corpo JSON inválido: {e}")))?
    };
    let res = estado.rede.revogar_dispositivo(&id, req.motivo).await?;
    Ok(Json(json!(res)))
}

async fn arbitrar_fork(
    State(estado): State<Arc<Estado>>,
    Json(mut req): Json<ReqArbitrarFork>,
) -> ResApi<Value> {
    use zeroize::Zeroize;

    let dispositivo_revogado_pub = match req
        .dispositivo_revogado_pub_hex
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(hex_str) => {
            let bytes = decodificar_hex(hex_str)?;
            let arr: [u8; 32] = bytes.try_into().map_err(|_| {
                ErroRede::FormatoInvalido(
                    "dispositivo_revogado_pub_hex deve ter exatamente 32 bytes (64 hex)".into(),
                )
            })?;
            Some(arr)
        }
        None => None,
    };

    let res = estado
        .rede
        .arbitrar_fork_com_semente(&req.codigo_semente, dispositivo_revogado_pub, &req.justificativa)
        .await;
    req.codigo_semente.zeroize();
    res?;

    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod testes {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn token_janela_rejeita_ausente_ou_invalido_com_403_nao_autorizado() {
        let esperado = "a".repeat(64);

        // Ausente -> 403 nao_autorizado
        let vazio = HeaderMap::new();
        let err = validar_token_cabecalho(&vazio, &esperado).unwrap_err();
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Inválido -> 403 nao_autorizado
        let mut errado = HeaderMap::new();
        errado.insert(HEADER_TOKEN_REDE, HeaderValue::from_static("errado"));
        let err2 = validar_token_cabecalho(&errado, &esperado).unwrap_err();
        assert_eq!(err2.into_response().status(), StatusCode::FORBIDDEN);

        // Correto -> Ok
        let mut ok = HeaderMap::new();
        ok.insert(HEADER_TOKEN_REDE, HeaderValue::from_str(&esperado).unwrap());
        assert!(validar_token_cabecalho(&ok, &esperado).is_ok());
    }
}
