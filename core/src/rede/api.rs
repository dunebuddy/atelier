//! Endpoints REST da Rede Pessoal do Atelier sob `/api/rede/*`.
//!
//! Montado em `core/src/api.rs` exclusivamente quando a feature `rede` está ativa.
//! Todas as rotas mutantes (`POST` / `PATCH` / `DELETE` / `PUT`) exigem o header
//! `x-atelier-rede-token` igual ao token CSPRNG de sessão do [`RedeGerente`]
//! (comparação em tempo constante; sem bypass por ausência de `Origin`).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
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
    AtualizarConfigRede, WorkspaceRedeUi, EstadoRedeUi, HandoffResolvidoUi, PreChecagemAssumirUi,
    ReqAbrirTela, ReqEntrarRede, ResultadoAssumir, ResultadoCriarRede, listar_interfaces_elegiveis,
};
use super::tela::QuadroTela;
use super::tela_seguranca::{AreaProtegida, ConfigTelaRemota, RetanguloProtegido};
use super::tela_servidor::{ComandoWsTela, SaidaClienteTela};
use super::rpc::{AcaoConversaRemota, ConversaCmdResp, HandoffTelaInfo};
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
            ErroRede::DonoDivergente(_) => (StatusCode::FORBIDDEN, "dono_divergente"),
            ErroRede::AutenticacaoRecusada(_) => (StatusCode::FORBIDDEN, "autenticacao_recusada"),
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
/// Camada das rotas mutantes: qualquer `POST`/`PATCH` autorizado descarta o cache curto de
/// `GET /api/rede/estado` antes **e** depois do handler (o "depois" cobre um `GET` que tenha
/// cacheado um estado intermediário no meio da mutação). O diagnóstico do chaveiro é descartado
/// só pelas ações que realmente tentam iniciar/retomar/criar/entrar/parear/reconfigurar a rede
/// (dentro de `RedeGerente`), não por qualquer mutação. Fica **depois** da checagem do token:
/// requisição sem token válido não invalida nada.
async fn invalidar_cache_estado_apos_mutacao(
    State(estado): State<Arc<Estado>>,
    req: Request,
    next: Next,
) -> Response {
    estado.rede.invalidar_cache_estado();
    let resp = next.run(req).await;
    estado.rede.invalidar_cache_estado();
    resp
}

pub fn rotas(estado: Arc<Estado>) -> Router<Arc<Estado>> {
    let leitura = Router::new()
        .route("/api/rede/estado", get(obter_estado))
        .route("/api/rede/interfaces", get(obter_interfaces));

    let mutantes = Router::new()
        .route("/api/rede/config", patch(atualizar_config))
        .route("/api/rede/criar", post(criar_rede))
        .route("/api/rede/pausar", post(pausar_rede))
        .route("/api/rede/sair", post(sair_da_rede))
        .route("/api/rede/retomar", post(retomar_rede))
        .route("/api/rede/pareamento/iniciar", post(iniciar_pareamento))
        .route("/api/rede/pareamento/confirmar-sas", post(confirmar_sas))
        .route("/api/rede/pareamento/cancelar", post(cancelar_pareamento))
        .route("/api/rede/entrar", post(entrar_rede))
        .route(
            "/api/rede/bancadas/resolver-conflito",
            post(resolver_conflito_workspace),
        )
        .route("/api/rede/bancadas/publicar", post(publicar_workspace_local))
        .route(
            "/api/rede/bancadas/sincronizacao",
            post(alterar_sincronizacao_workspace),
        )
        .route("/api/rede/bancadas/ocultar", post(ocultar_workspace_local))
        .route(
            "/api/rede/dispositivos/{id}/revogar",
            post(revogar_dispositivo),
        )
        .route(
            "/api/rede/dispositivos/{id}/bancadas",
            post(atualizar_workspaces_companion),
        )
        .route(
            "/api/rede/dispositivos/{id}/somente-leitura",
            post(definir_companion_somente_leitura),
        )
        .route("/api/rede/arbitrar-fork", post(arbitrar_fork))
        .route(
            "/api/rede/reautorizar-com-semente",
            post(reautorizar_com_semente),
        )
        .route(
            "/api/rede/conversas/{id}/pre-checar-assumir",
            post(pre_checar_assumir),
        )
        .route("/api/rede/conversas/{id}/assumir", post(assumir_conversa))
        .route(
            "/api/rede/conversas/{id}/cmd-remoto",
            post(cmd_remoto_conversa),
        )
        .route("/api/rede/conversas/{id}/assinar", post(assinar_conversa))
        .route(
            "/api/rede/conversas/{id}/desassinar",
            post(desassinar_conversa),
        )
        .route(
            "/api/rede/conversas/{id}/companion-optin",
            post(definir_companion_optin),
        )
        .route("/api/rede/handoff", post(enviar_handoff))
        .route("/api/rede/handoff/resolver", post(resolver_handoff))
        .route("/api/v2/rede/workspaces/resolver-conflito", post(resolver_conflito_workspace))
        .route("/api/v2/rede/workspaces/publicar", post(publicar_workspace_local))
        .route("/api/v2/rede/workspaces/sincronizacao", post(alterar_sincronizacao_workspace))
        .route("/api/v2/rede/workspaces/ocultar", post(ocultar_workspace_local))
        .route("/api/v2/rede/dispositivos/{id}/workspaces", post(atualizar_workspaces_companion))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&estado),
            invalidar_cache_estado_apos_mutacao,
        ))
        .route_layer(middleware::from_fn_with_state(Arc::clone(&estado), exigir_token_janela));

    // Portal Remoto de Tela (#150): TODAS as rotas (inclusive as de leitura) exigem `x-atelier-rede-token`, que só a
    // janela do app conhece (nunca o MCP nem agentes). O WebSocket de quadros não leva cabeçalho (o navegador não
    // deixa): autentica pelo `ws_token` efêmero de uso único devolvido por `POST /api/rede/tela/abrir`.
    let tela = Router::new()
        .route("/api/rede/tela/config", get(tela_obter_config).post(tela_salvar_config))
        .route("/api/rede/tela/sessoes", get(tela_sessoes))
        .route("/api/rede/tela/desconectar", post(tela_desconectar))
        .route("/api/rede/tela/pilula_bounds", post(tela_pilula_bounds))
        .route("/api/rede/tela/abrir", post(tela_abrir))
        .route_layer(middleware::from_fn_with_state(estado, exigir_token_janela));
    let tela_ws = Router::new().route("/api/rede/tela/ws/{ponte_id}", get(tela_ws));

    leitura.merge(mutantes).merge(tela).merge(tela_ws)
}

#[derive(Deserialize)]
struct ReqCriarRede {
    nick: String,
    #[serde(default)]
    interfaces: Vec<String>,
    #[serde(default = "porta_padrao")]
    porta: u16,
    #[serde(default)]
    #[serde(rename = "bancadas_iniciais", alias = "workspaces_iniciais")]
    workspaces_iniciais: Option<Vec<String>>,
}

fn porta_padrao() -> u16 {
    PORTA_PADRAO
}

#[derive(Deserialize, Default)]
struct ReqIniciarPareamento {
    #[serde(default)]
    papel_autorizado: Option<PapelDispositivo>,
    #[serde(default)]
    #[serde(rename = "bancadas_autorizadas", alias = "workspaces_autorizados")]
    workspaces_autorizados: Vec<String>,
}

#[derive(Deserialize)]
struct ReqWorkspacesCompanion {
    #[serde(default)]
    #[serde(rename = "bancadas_autorizadas", alias = "workspaces_autorizados")]
    workspaces_autorizados: Vec<String>,
}

#[derive(Deserialize)]
struct ReqSomenteLeituraCompanion {
    somente_leitura: bool,
}

#[derive(Deserialize)]
struct ReqConfirmarSas {
    sessao_id: String,
    aceito: bool,
}

#[derive(Deserialize)]
struct ReqResolverConflito {
    #[serde(rename = "bancada_id", alias = "workspace_id")]
    workspace_id: String,
    #[serde(default)]
    nome_rede: String,
    escolha: String,
}

#[derive(Deserialize)]
struct ReqPublicarWorkspace {
    caminho: String,
}

#[derive(Deserialize)]
struct ReqSincronizacaoWorkspace {
    #[serde(rename = "bancada_id", alias = "workspace_id")]
    workspace_id: String,
    sincronizar: bool,
    #[serde(default)]
    remover_local: Option<bool>,
}

#[derive(Deserialize)]
struct ReqOcultarWorkspace {
    #[serde(rename = "bancada_id", alias = "workspace_id")]
    workspace_id: String,
    oculta: bool,
}

#[derive(Deserialize, Default)]
struct ReqRevogar {
    #[serde(default)]
    motivo: Option<String>,
    /// Chave pública (hex, 64 chars) do dispositivo: tem precedência sobre o `{id}` do caminho e
    /// desambigua um aparelho re-pareado que voltou com o mesmo `device_id`.
    #[serde(default)]
    device_pub_hex: Option<String>,
}

/// Corpo de `POST /api/rede/sair`.
#[derive(Deserialize, Default)]
struct ReqSair {
    /// Precisa ser `true`: a ação é uma saída deliberada do Warp neste aparelho.
    #[serde(default)]
    confirmar: bool,
    /// Padrão `true`. O catálogo da rede sempre é arquivado (nunca apagado); `false` é recusado.
    #[serde(default = "verdadeiro")]
    arquivar_catalogo: bool,
}

fn verdadeiro() -> bool {
    true
}

#[derive(Deserialize)]
struct ReqArbitrarFork {
    codigo_semente: String,
    #[serde(default)]
    dispositivo_revogado_pub_hex: Option<String>,
    justificativa: String,
}

#[derive(Deserialize)]
struct ReqReautorizarComSemente {
    codigo_semente: String,
}

#[derive(Deserialize, Default)]
struct ReqAssumirConversa {
    #[serde(default)]
    cwd_local: Option<String>,
    #[serde(default)]
    forcar_parar: bool,
    #[serde(default)]
    forcar_offline: bool,
}

#[derive(Deserialize)]
struct ReqCmdRemoto {
    acao: AcaoConversaRemota,
    #[serde(default)]
    request_uuid: Option<String>,
}

#[derive(Deserialize)]
struct ReqCompanionOptin {
    permitido: bool,
}

#[derive(Deserialize, Default)]
struct ReqEnviarHandoff {
    #[serde(default)]
    item_id: Option<i64>,
    #[serde(default)]
    conversa_id: Option<i64>,
}

#[derive(Deserialize)]
struct ReqResolverHandoff {
    #[serde(rename = "bancada_id", alias = "workspace_id")]
    workspace_id: String,
    #[serde(default)]
    item_uuid: Option<String>,
    #[serde(default)]
    conversa_uuid: Option<String>,
}

fn workspace_ativo_ou_erro(estado: &Estado) -> Result<String, ErroApiRede> {
    estado
        .workspace_ativo()
        .map(|b| b.caminho)
        .ok_or_else(|| ErroApiRede(ErroRede::Invalido("nenhum workspace ativo".into())))
}

async fn obter_estado(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || rede.estado_atual_cacheado())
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
        .criar_rede_pessoal_com_workspaces(req.nick, req.interfaces, req.porta, req.workspaces_iniciais)
        .await?;
    Ok(Json(res))
}

async fn pausar_rede(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    estado.rede.pausar_rede().await?;
    Ok(Json(json!({ "ok": true, "estado": "pausada" })))
}

/// `POST /api/rede/sair`: sai do Warp neste aparelho (arquiva o catálogo, apaga só o anel no chaveiro,
/// não toca em nenhum documento/nota/conversa/cofre). Mutante: exige `x-atelier-rede-token`.
async fn sair_da_rede(State(estado): State<Arc<Estado>>, body: Bytes) -> ResApi<Value> {
    let req: ReqSair = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReqSair::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ErroRede::FormatoInvalido(format!("corpo JSON inválido: {e}")))?
    };
    if !req.confirmar {
        return Err(ErroRede::Invalido(
            "confirmação ausente: envie {\"confirmar\": true} para sair do Warp neste aparelho".into(),
        )
        .into());
    }
    if !req.arquivar_catalogo {
        return Err(ErroRede::Invalido(
            "o catálogo da rede sempre é arquivado ao sair do Warp (arquivar_catalogo não pode ser false)".into(),
        )
        .into());
    }
    let res = estado.rede.sair_da_rede().await?;
    Ok(Json(json!(res)))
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
        .iniciar_pareamento(papel, req.workspaces_autorizados)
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

async fn resolver_conflito_workspace(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqResolverConflito>,
) -> ResApi<Value> {
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || {
        rede.resolver_conflito_workspace(&req.workspace_id, &req.nome_rede, &req.escolha)
    })
    .await
    .map_err(|e| ErroRede::Io(format!("falha ao resolver conflito de workspace: {e}")))??;
    Ok(Json(json!(res)))
}

async fn publicar_workspace_local(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqPublicarWorkspace>,
) -> ResApi<WorkspaceRedeUi> {
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || rede.publicar_workspace_local(&req.caminho))
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao publicar workspace local: {e}")))??;
    Ok(Json(res))
}

async fn alterar_sincronizacao_workspace(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqSincronizacaoWorkspace>,
) -> ResApi<EstadoRedeUi> {
    let remover_local = req.remover_local.unwrap_or(false);
    if !req.sincronizar
        && remover_local
        && let Some((cam, nova_ativa)) = estado.rede.alvo_remocao_local(&req.workspace_id)
    {
        estado.liberar_conexoes_workspace(&cam, nova_ativa.as_deref());
    }
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || {
        rede.alterar_sincronizacao_workspace(&req.workspace_id, req.sincronizar, remover_local)
    })
    .await
    .map_err(|e| ErroRede::Io(format!("falha ao alterar sincronização do workspace: {e}")))??;
    Ok(Json(res))
}

async fn ocultar_workspace_local(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqOcultarWorkspace>,
) -> ResApi<EstadoRedeUi> {
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || {
        rede.definir_workspace_oculto(&req.workspace_id, req.oculta)
    })
    .await
    .map_err(|e| ErroRede::Io(format!("falha ao ocultar/exibir workspace local: {e}")))??;
    Ok(Json(res))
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
    let alvo = req
        .device_pub_hex
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id);
    let res = estado.rede.revogar_dispositivo(alvo, req.motivo).await?;
    Ok(Json(json!(res)))
}

/// `POST /api/rede/dispositivos/{id}/bancadas`: troca os workspaces liberados a um Companion já pareado.
/// Mutante (exige `x-atelier-rede-token`) e restrita ao admin local pelo próprio gerente.
async fn atualizar_workspaces_companion(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<String>,
    Json(req): Json<ReqWorkspacesCompanion>,
) -> ResApi<Value> {
    let lista = estado
        .rede
        .atualizar_workspaces_companion(&id, req.workspaces_autorizados)
        .await?;
    Ok(Json(json!({ "ok": true, "bancadas_autorizadas": lista })))
}

/// `POST /api/rede/dispositivos/{id}/somente-leitura`: restringe (ou libera) um Companion a somente leitura.
/// Mutante (exige `x-atelier-rede-token`) e restrita ao admin local pelo próprio gerente.
async fn definir_companion_somente_leitura(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<String>,
    Json(req): Json<ReqSomenteLeituraCompanion>,
) -> ResApi<Value> {
    let somente_leitura = estado
        .rede
        .definir_companion_somente_leitura(&id, req.somente_leitura)
        .await?;
    Ok(Json(json!({ "ok": true, "somente_leitura": somente_leitura })))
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

async fn reautorizar_com_semente(
    State(estado): State<Arc<Estado>>,
    Json(mut req): Json<ReqReautorizarComSemente>,
) -> ResApi<Value> {
    use zeroize::Zeroize;

    let res = estado
        .rede
        .reautorizar_com_semente(&req.codigo_semente)
        .await;
    req.codigo_semente.zeroize();
    let atestado = res?;

    Ok(Json(json!({
        "ok": true,
        "emitido_em": atestado.emitido_em,
        "expira_em": atestado.expira_em,
    })))
}

async fn pre_checar_assumir(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<i64>,
) -> ResApi<PreChecagemAssumirUi> {
    let workspace = workspace_ativo_ou_erro(&estado)?;
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || rede.pre_checar_assumir(&workspace, id))
        .await
        .map_err(|e| ErroRede::Io(format!("falha na pré-checagem de Assumir aqui: {e}")))??;
    Ok(Json(res))
}

async fn assumir_conversa(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<i64>,
    body: Bytes,
) -> ResApi<ResultadoAssumir> {
    let workspace = workspace_ativo_ou_erro(&estado)?;
    let req: ReqAssumirConversa = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReqAssumirConversa::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ErroRede::FormatoInvalido(format!("corpo JSON inválido: {e}")))?
    };
    let res = estado
        .rede
        .assumir_conversa_aqui(
            &workspace,
            id,
            req.cwd_local,
            req.forcar_parar,
            req.forcar_offline,
        )
        .await?;
    Ok(Json(res))
}

async fn cmd_remoto_conversa(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<i64>,
    Json(req): Json<ReqCmdRemoto>,
) -> ResApi<ConversaCmdResp> {
    let workspace = workspace_ativo_ou_erro(&estado)?;
    let res = estado
        .rede
        .enviar_cmd_conversa_remota(&workspace, id, req.acao, req.request_uuid)
        .await?;
    Ok(Json(res))
}

async fn assinar_conversa(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<i64>,
) -> ResApi<Value> {
    let workspace = workspace_ativo_ou_erro(&estado)?;
    estado.rede.assinar_conversa_remota(&workspace, id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn desassinar_conversa(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<i64>,
) -> ResApi<Value> {
    let workspace = workspace_ativo_ou_erro(&estado)?;
    estado.rede.desassinar_conversa_remota(&workspace, id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn definir_companion_optin(
    State(estado): State<Arc<Estado>>,
    Path(id): Path<i64>,
    Json(req): Json<ReqCompanionOptin>,
) -> ResApi<Value> {
    let workspace = workspace_ativo_ou_erro(&estado)?;
    let rede = Arc::clone(&estado.rede);
    let (conversa_uuid, permitido) = tokio::task::spawn_blocking(move || {
        rede.definir_companion_optin(&workspace, id, req.permitido)
    })
    .await
    .map_err(|e| ErroRede::Io(format!("falha ao atualizar companion-optin: {e}")))??;
    Ok(Json(json!({
        "ok": true,
        "conversa_uuid": conversa_uuid,
        "permitido": permitido,
    })))
}

async fn enviar_handoff(
    State(estado): State<Arc<Estado>>,
    body: Bytes,
) -> ResApi<HandoffTelaInfo> {
    let workspace = workspace_ativo_ou_erro(&estado)?;
    let req: ReqEnviarHandoff = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReqEnviarHandoff::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ErroRede::FormatoInvalido(format!("corpo JSON inválido: {e}")))?
    };
    let info = estado
        .rede
        .enviar_handoff(&workspace, req.item_id, req.conversa_id)
        .await?;
    Ok(Json(info))
}

async fn resolver_handoff(
    State(estado): State<Arc<Estado>>,
    Json(req): Json<ReqResolverHandoff>,
) -> ResApi<HandoffResolvidoUi> {
    let rede = Arc::clone(&estado.rede);
    let res = tokio::task::spawn_blocking(move || {
        rede.resolver_handoff(
            &req.workspace_id,
            req.item_uuid.as_deref(),
            req.conversa_uuid.as_deref(),
        )
    })
    .await
    .map_err(|e| ErroRede::Io(format!("falha ao resolver handoff: {e}")))??;
    Ok(Json(res))
}

// ---------- Portal Remoto de Tela (#150) ----------

async fn tela_obter_config(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    let rede = Arc::clone(&estado.rede);
    let v = tokio::task::spawn_blocking(move || rede.tela_config())
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao ler a configuração de tela: {e}")))?;
    Ok(Json(serde_json::to_value(v).unwrap_or_default()))
}

async fn tela_salvar_config(State(estado): State<Arc<Estado>>, Json(req): Json<ConfigTelaRemota>) -> ResApi<Value> {
    let rede = Arc::clone(&estado.rede);
    let v = tokio::task::spawn_blocking(move || rede.tela_salvar_config(req))
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao salvar a configuração de tela: {e}")))??;
    Ok(Json(serde_json::to_value(v).unwrap_or_default()))
}

async fn tela_sessoes(State(estado): State<Arc<Estado>>) -> ResApi<Value> {
    let portal = estado.rede.portal_tela();
    Ok(Json(json!({
        "sessoes": portal.sessoes(),
        "clientes": portal.sessoes_cliente(),
    })))
}

#[derive(Deserialize, Default)]
struct ReqDesconectarTela {
    /// Sessão de hospedeiro (pílula).
    #[serde(default)]
    sessao_id: Option<String>,
    /// Ponte de cliente local (visor), o `ponte_id` de `POST /api/rede/tela/abrir`.
    #[serde(default)]
    ponte_id: Option<String>,
}

async fn tela_desconectar(State(estado): State<Arc<Estado>>, body: Bytes) -> ResApi<Value> {
    let req: ReqDesconectarTela = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReqDesconectarTela::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ErroRede::FormatoInvalido(format!("corpo JSON inválido: {e}")))?
    };
    let portal = estado.rede.portal_tela();
    let limpo = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let derrubadas = match (limpo(&req.sessao_id), limpo(&req.ponte_id)) {
        (None, Some(p)) => usize::from(portal.cliente_fechar(&p)),
        (Some(id), p) => {
            let mut n = usize::from(portal.derrubar(&id, "desconectada_no_hospedeiro"));
            n += usize::from(portal.cliente_fechar(p.as_deref().unwrap_or(&id)));
            n
        }
        (None, None) => portal.derrubar_todas("desconectada_no_hospedeiro"),
    };
    Ok(Json(json!({ "ok": true, "derrubadas": derrubadas })))
}

#[derive(Deserialize)]
struct ReqPilulaTela {
    #[serde(default)]
    limpar: bool,
    #[serde(default)]
    x0: Option<f32>,
    #[serde(default)]
    y0: Option<f32>,
    #[serde(default)]
    x1: Option<f32>,
    #[serde(default)]
    y1: Option<f32>,
    #[serde(default)]
    monitor_id: Option<String>,
}

async fn tela_pilula_bounds(State(estado): State<Arc<Estado>>, Json(req): Json<ReqPilulaTela>) -> ResApi<Value> {
    let area = if req.limpar {
        None
    } else {
        let (Some(x0), Some(y0), Some(x1), Some(y1)) = (req.x0, req.y0, req.x1, req.y1) else {
            return Err(ErroRede::Invalido("informe x0, y0, x1 e y1 (ou limpar: true)".into()).into());
        };
        Some(AreaProtegida { retangulo: RetanguloProtegido { x0, y0, x1, y1 }, monitor_id: req.monitor_id })
    };
    estado.rede.portal_tela().definir_area_protegida(area)?;
    Ok(Json(json!({ "ok": true, "area": estado.rede.portal_tela().area_protegida() })))
}

async fn tela_abrir(State(estado): State<Arc<Estado>>, Json(req): Json<ReqAbrirTela>) -> ResApi<Value> {
    let r = estado.rede.tela_abrir_cliente(req).await?;
    Ok(Json(serde_json::to_value(r).unwrap_or_default()))
}

#[derive(Deserialize)]
struct QueryWsTela {
    token: String,
}

async fn tela_ws(
    State(estado): State<Arc<Estado>>,
    Path(ponte_id): Path<String>,
    Query(q): Query<QueryWsTela>,
    ws: WebSocketUpgrade,
) -> Response {
    let portal = Arc::clone(estado.rede.portal_tela());
    // o `ponte_id` é o id LOCAL da ponte (nunca o `sessao_id` que o hospedeiro escolheu)
    let canais = match portal.cliente_tomar_canal(&ponte_id, &q.token) {
        Ok(c) => c,
        Err(e) => return ErroApiRede(e).into_response(),
    };
    ws.max_message_size(super::tela::MAX_COLAR_TEXTO_BYTES * 2)
        .on_upgrade(move |socket| ponte_ws_tela(socket, canais, portal, ponte_id))
}

/// Ponte WebSocket local ↔ canal de tela: quadros binários (já validados) para o Canvas e comandos JSON
/// ([`ComandoWsTela`]) de volta. O `Ack` de cada quadro vem do **visor**, depois de desenhar (`{"tipo":"ack"}`): é o
/// backpressure de ponta a ponta (o hospedeiro nunca tem mais que 2 quadros em voo, nem o navegador na fila).
async fn ponte_ws_tela(
    mut socket: WebSocket,
    (tx, mut rx): (tokio::sync::mpsc::Sender<QuadroTela>, tokio::sync::mpsc::Receiver<SaidaClienteTela>),
    portal: Arc<super::tela_servidor::ServidorTela>,
    ponte_id: String,
) {
    loop {
        tokio::select! {
            saida = rx.recv() => match saida {
                Some(SaidaClienteTela::Binario(b)) => {
                    if socket.send(Message::Binary(b.into())).await.is_err() {
                        break;
                    }
                }
                Some(SaidaClienteTela::Texto(v)) => {
                    let fim = v["tipo"] == "encerrada";
                    if socket.send(Message::Text(v.to_string().into())).await.is_err() || fim {
                        break;
                    }
                }
                None => break,
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<ComandoWsTela>(t.as_str()) {
                    Ok(c) => {
                        let fechar = c == ComandoWsTela::Fechar;
                        if tx.send(c.para_quadro()).await.is_err() || fechar {
                            break;
                        }
                    }
                    Err(e) => {
                        let v = json!({ "tipo": "erro", "codigo": "comando_invalido", "mensagem": e.to_string() });
                        if socket.send(Message::Text(v.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    portal.cliente_fechar(&ponte_id);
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
