//! API HTTP local (só 127.0.0.1). A interface usa ela; o Claude e o MCP também.

use crate::workspace::{self, Workspace, Config};
use crate::db::{self, Erro, Filtro};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Extension, Json, Router,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use tower_http::cors::CorsLayer;

pub const PORTA: u16 = 7477;

/// A porta em uso: 7477, ou `ATELIER_PORTA` no teste sem janela (`bun run teste`), que roda ao lado do app aberto.
pub fn porta() -> u16 {
    std::env::var("ATELIER_PORTA").ok().and_then(|p| p.parse().ok()).unwrap_or(PORTA)
}

tokio::task_local! {
    /// O workspace deste pedido (cabeçalho `x-atelier-bancada` ou `?bancada=`): cada janela do app é de uma bancada, e
    /// cada agente fica preso à sua. Sem ela, vale o workspace ativo (a da janela principal).
    static WORKSPACE_DO_PEDIDO: Option<String>;
}

/// O workspace deste pedido (None: a ativa). O terminal usa para prender o agente à bancada da janela.
pub fn workspace_do_pedido() -> Option<String> {
    WORKSPACE_DO_PEDIDO.try_with(|b| b.clone()).ok().flatten()
}

/// O caminho do workspace para ir num cabeçalho HTTP (só ASCII visível): `%` + hexa no resto.
pub fn codificar_workspace(caminho: &str) -> String {
    caminho.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.:/\\".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn decodificar_workspace(s: &str) -> String {
    let b = s.as_bytes();
    let mut v = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(x) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                v.push(x);
                i += 3;
                continue;
            }
        }
        v.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&v).into_owned()
}

/// Estado do app: a conexão do workspace aberto e a lista de workspaces.
pub struct Estado {
    conn: Mutex<Connection>,
    /// serializa `ativar`: `conn` e `cfg.ativa` trocam juntos. Ordem de lock: `ativar_lock` -> `cfg.write()` -> `conn`
    ativar_lock: tokio::sync::Mutex<()>,
    /// conexões das outras bancadas abertas em outras janelas (ou presas a agentes), abertas quando pedidas
    outras: Mutex<std::collections::HashMap<String, Arc<Mutex<Connection>>>>,
    cfg: Arc<std::sync::RwLock<Config>>,
    /// pedidos para a tela (vindos do MCP e do Comando): veja ACOES_TELA
    tela: tokio::sync::broadcast::Sender<String>,
    /// o que cada janela está mostrando, em texto (ela manda a cada mudança), por bancada
    tela_estado: Mutex<std::collections::HashMap<String, String>>,
    /// cofre: os pedidos de valor do agente esperando a resposta na tela, e as permissões por tempo
    cofre: Cofre,
    /// Rede Pessoal P2P (v0.5.0): nasce desligada, zero socket até ativação explícita
    #[cfg(feature = "rede")]
    pub rede: Arc<crate::rede::gerente::RedeGerente>,
    /// Caminho do `config.toml` quando `rede` está desabilitado (em testes, aponta para `tempdir`).
    #[cfg(not(feature = "rede"))]
    caminho_config: std::path::PathBuf,
}

fn salvar_config(b: &Banco, cfg: &Config) -> db::Res<()> {
    #[cfg(feature = "rede")]
    {
        workspace::salvar_em(&b.rede.caminho_config(), cfg)
    }
    #[cfg(not(feature = "rede"))]
    {
        workspace::salvar_em(&b.caminho_config, cfg)
    }
}

/// Pedidos do agente ao cofre: cada um espera a pessoa responder na tela ("Permitir por 5 min", "Só desta vez",
/// "Negar"); a permissão por tempo vale para aquele segredo até vencer.
#[derive(Default)]
struct Cofre {
    proximo: std::sync::atomic::AtomicU64,
    esperando: Mutex<std::collections::HashMap<u64, tokio::sync::oneshot::Sender<(bool, u64)>>>,
    /// (bancada, id do segredo) → até quando o agente pode ler sem perguntar
    liberados: Mutex<std::collections::HashMap<(String, i64), std::time::Instant>>,
}

pub type Banco = Arc<Estado>;

impl Estado {
    /// Abre a bancada ativa (cria a "Principal" na primeira vez).
    pub fn iniciar() -> db::Res<Banco> {
        let mut cfg = workspace::carregar();
        let b = cfg.garantir_ativa()?;
        let conn = db::abrir(&workspace::banco_da(&b.caminho))?;
        workspace::salvar(&cfg)?;
        if let Err(e) = crate::temas::semear() {
            eprintln!("atelier: temas: {e}");
        }
        let tela = tokio::sync::broadcast::channel(512).0;
        crate::conversa::avisar_tela_por(tela.clone());
        let cfg = Arc::new(std::sync::RwLock::new(cfg));
        #[cfg(feature = "rede")]
        let rede = {
            let (tela_rede_tx, _) = tokio::sync::broadcast::channel(64);
            let r = Arc::new(
                crate::rede::gerente::RedeGerente::nativo(
                    workspace::pasta_atelier(),
                    cfg.clone(),
                    tela_rede_tx,
                )
                .com_tela_texto(tela.clone()),
            );
            r.configurar_estado_cfg(cfg.clone(), workspace::arquivo_config());
            let r_cb = r.clone();
            crate::conversa::avisar_sync_por(Arc::new(move |caminho: &str| {
                r_cb.notificar_workspace_sujo(caminho);
            }));
            crate::conversa::registrar_rede(r.clone());
            r
        };
        Ok(Arc::new(Estado {
            conn: Mutex::new(conn),
            ativar_lock: tokio::sync::Mutex::new(()),
            outras: Mutex::new(Default::default()),
            cfg,
            tela,
            tela_estado: Mutex::new(Default::default()),
            cofre: Cofre::default(),
            #[cfg(feature = "rede")]
            rede,
            #[cfg(not(feature = "rede"))]
            caminho_config: workspace::arquivo_config(),
        }))
    }

    /// Constrói um `Estado` com banco, `Config`, canal de tela e `RedeGerente` injetados
    /// (útil para testes de integração isolados em `tempdir`, sem tocar em `ATELIER_HOME`).
    #[cfg(feature = "rede")]
    pub fn com_rede_para_teste(
        conn: Connection,
        cfg: Arc<std::sync::RwLock<Config>>,
        tela: tokio::sync::broadcast::Sender<String>,
        rede: Arc<crate::rede::gerente::RedeGerente>,
    ) -> Banco {
        Arc::new(Estado {
            conn: Mutex::new(conn),
            ativar_lock: tokio::sync::Mutex::new(()),
            outras: Mutex::new(Default::default()),
            cfg,
            tela,
            tela_estado: Mutex::new(Default::default()),
            cofre: Cofre::default(),
            rede,
        })
    }

    /// Libera conexões SQLite abertas para `caminho` antes de uma remoção local via Selective Sync
    /// (remove de `outras` e, se for a ativa em `conn`, troca `conn` para `nova_ativa`).
    #[cfg(feature = "rede")]
    pub fn liberar_conexoes_workspace(&self, caminho: &str, nova_ativa: Option<&str>) {
        {
            let mut outras = self.outras.lock().unwrap_or_else(|e| e.into_inner());
            outras.retain(|k, _| !workspace::mesmo_caminho(k, caminho));
        }
        esquecer_foto_da_tela(caminho);
        if let Some(prox) = nova_ativa
            && let Ok(nova_conn) = db::abrir(&workspace::banco_da(prox))
        {
            *self.conn.lock().unwrap_or_else(|e| e.into_inner()) = nova_conn;
        }
    }

    /// O workspace correspondente ao seletor `pedida` (None: o ativo).
    pub fn workspace_para_pedida(&self, pedida: Option<&str>) -> Option<Workspace> {
        let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        match pedida {
            Some(c) => cfg.workspaces.iter().find(|b| workspace::mesmo_caminho(&b.caminho, c)).cloned(),
            None => cfg.ativa().cloned(),
        }
    }

    /// O workspace deste pedido: o da janela (ou do agente) que pediu. Sem ele, vale o ativo.
    pub fn workspace_ativo(&self) -> Option<Workspace> {
        let pedida = WORKSPACE_DO_PEDIDO.try_with(|b| b.clone()).ok().flatten();
        self.workspace_para_pedida(pedida.as_deref())
    }

    /// Preferência `orquestrador.guarda_comandos()` em memória (ultraleve, sem I/O).
    pub fn guarda_comandos_orquestrador(&self) -> bool {
        self.cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .preferencias
            .orquestrador
            .guarda_comandos()
    }

    /// Procura uma bancada configurada pelo caminho (case/separador tolerante) ou por `bancada_id`.
    pub(crate) fn encontrar_workspace(&self, chave: &str) -> Option<Workspace> {
        let chave = chave.trim();
        if chave.is_empty() {
            return None;
        }
        let lista = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        if let Some(b) = lista
            .iter()
            .find(|x| workspace::mesmo_caminho(&x.caminho, chave))
        {
            return Some(b.clone());
        }
        for b in lista {
            let bid = self
                .consultar_workspace(std::path::Path::new(&b.caminho), |c| {
                    Ok(c.query_row(
                        "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?)
                })
                .ok()
                .flatten();
            if bid.as_deref() == Some(chave) {
                return Some(b);
            }
        }
        None
    }

    /// Executa `f` na conexão SQLite associada a `caminho_bancada` (reutilizando `self.conn`
    /// quando coincidir com a bancada ativa ou o cache `self.outras`).
    pub(crate) fn consultar_workspace<T>(
        &self,
        caminho_workspace: &std::path::Path,
        f: impl FnOnce(&Connection) -> db::Res<T>,
    ) -> db::Res<T> {
        let cam_str = caminho_workspace.to_string_lossy();
        let ativa = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ativa()
            .map(|x| x.caminho.clone());
        if ativa
            .as_deref()
            .is_some_and(|a| workspace::mesmo_caminho(a, &cam_str))
        {
            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            return f(&conn);
        }
        let chave = cam_str.to_lowercase();
        let conn = {
            let mut outras = self.outras.lock().unwrap_or_else(|e| e.into_inner());
            match outras.get(&chave) {
                Some(c) => c.clone(),
                None => {
                    let c = Arc::new(Mutex::new(db::abrir(&workspace::banco_da(&cam_str))?));
                    outras.insert(chave, c.clone());
                    crate::conversa::esperas::iniciar_scheduler_workspace(cam_str.to_string());
                    c
                }
            }
        };
        let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&conn)
    }

    /// O caminho que marca os eventos e o estado da tela deste pedido.
    fn chave_da_tela(&self) -> String {
        self.workspace_ativo().map(|b| b.caminho.to_lowercase().replace('/', "\\")).unwrap_or_default()
    }
}

impl IntoResponse for Erro {
    fn into_response(self) -> Response {
        let status = match self {
            Erro::NaoEncontrado(_) => StatusCode::NOT_FOUND,
            Erro::Invalido(_) => StatusCode::BAD_REQUEST,
            Erro::Banco(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({ "erro": self.to_string() }))).into_response()
    }
}

type R = Result<Json<Value>, Erro>;

fn rotas_medicao(caminho: std::path::PathBuf) -> Router<Banco> {
    Router::new()
        .route("/api/orquestrador/qualidade", get(qualidade_orquestracao))
        .route("/api/orquestrador/medicoes/{id}", patch(avaliar_medicao))
        .route("/api/orquestrador/tarefas/{tarefa_id}/avaliacao", patch(avaliar_tarefa_orquestrada))
        .route("/api/orquestrador/sugestoes/dispensar", post(dispensar_sugestao))
        .layer(Extension(caminho))
}

#[derive(serde::Deserialize)]
struct PeriodoQualidade {
    dias: Option<u32>,
}

async fn com_medicao(
    caminho: std::path::PathBuf,
    f: impl FnOnce(&mut Connection) -> db::Res<Value> + Send + 'static,
) -> R {
    tokio::task::spawn_blocking(move || f(&mut crate::conversa::medicao::abrir_em(&caminho)?))
        .await.map_err(|e| Erro::Invalido(e.to_string()))?.map(Json)
}

async fn qualidade_orquestracao(
    State(b): State<Banco>, Query(q): Query<PeriodoQualidade>, Extension(caminho): Extension<std::path::PathBuf>,
) -> R {
    let liberados = {
        let cfg = b.cfg.read().unwrap_or_else(|e| e.into_inner());
        crate::conversa::orquestra::modelos_para_qualidade(&cfg.preferencias.orquestrador)
    };
    com_medicao(caminho, move |conn| {
        Ok(crate::conversa::medicao::qualidade(conn, q.dias.unwrap_or(30), &liberados)?)
    }).await
}

async fn avaliar_medicao(
    Path(id): Path<i64>, Extension(caminho): Extension<std::path::PathBuf>, Json(d): Json<Value>,
) -> R {
    salvar_avaliacao(caminho, id, None, d).await
}

async fn avaliar_tarefa_orquestrada(
    State(b): State<Banco>, Path(id): Path<i64>, Extension(caminho): Extension<std::path::PathBuf>, Json(d): Json<Value>,
) -> R {
    let workspace = b.workspace_ativo().ok_or_else(|| Erro::Invalido("sem workspace ativo".into()))?;
    salvar_avaliacao(caminho, id, Some(workspace.caminho), d).await
}

async fn salvar_avaliacao(caminho: std::path::PathBuf, id: i64, workspace: Option<String>, d: Value) -> R {
    if !d.is_object() {
        return Err(Erro::Invalido("informe os campos da avaliação em um objeto".into()));
    }
    com_medicao(caminho, move |conn| {
        let registro = crate::conversa::medicao::avaliar_paulo(conn, id, workspace.as_deref(), &d)?
            .ok_or_else(|| Erro::NaoEncontrado(format!("medição {id}")))?;
        crate::conversa::orquestra::avisar_pai(&registro.caminho, registro.pai, None);
        Ok(json!({"ok": true, "registro": registro}))
    }).await
}

async fn dispensar_sugestao(
    Extension(caminho): Extension<std::path::PathBuf>, Json(d): Json<Value>,
) -> R {
    let id = d["id"].as_str().filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Erro::Invalido("informe id da sugestão".into()))?.to_owned();
    let amostra = d["amostra"].as_u64().filter(|n| i64::try_from(*n).is_ok())
        .ok_or_else(|| Erro::Invalido("informe uma amostra inteira não negativa".into()))?;
    com_medicao(caminho, move |conn| {
        crate::conversa::medicao::dispensar(conn, &id, amostra)?;
        Ok(json!({"ok": true}))
    }).await
}


/// Roda `f` na conexão do workspace pedido (`None` = ativo), sem depender de `WORKSPACE_DO_PEDIDO`.
fn com_no_workspace<T>(
    b: &Banco,
    pedida: Option<String>,
    f: impl FnOnce(&Connection) -> db::Res<T>,
) -> db::Res<T> {
    let ativa = b.cfg.read().unwrap_or_else(|e| e.into_inner()).ativa().map(|x| x.caminho.clone());
    match pedida {
        Some(c) if !ativa.as_deref().is_some_and(|a| workspace::mesmo_caminho(a, &c)) => {
            let alvo = b
                .workspace_para_pedida(Some(&c))
                .ok_or_else(|| Erro::NaoEncontrado(format!("workspace {c}")))?;
            let chave = alvo.caminho.to_lowercase();
            let conn = {
                let mut outras = b.outras.lock().unwrap_or_else(|e| e.into_inner());
                match outras.get(&chave) {
                    Some(c) => c.clone(),
                    None => {
                        let c = Arc::new(Mutex::new(db::abrir(&workspace::banco_da(&alvo.caminho))?));
                        outras.insert(chave, c.clone());
                        crate::conversa::esperas::iniciar_scheduler_workspace(alvo.caminho.clone());
                        c
                    }
                }
            };
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            f(&conn)
        }
        _ => {
            let conn = b.conn.lock().unwrap_or_else(|e| e.into_inner());
            f(&conn)
        }
    }
}

/// Roda `f` no pool `spawn_blocking`, capturando `WORKSPACE_DO_PEDIDO` na task async antes de trocar de thread.
async fn com_async<T: Send + 'static>(
    b: &Banco,
    f: impl FnOnce(&Connection) -> db::Res<T> + Send + 'static,
) -> db::Res<T> {
    let pedida = WORKSPACE_DO_PEDIDO.try_with(|x| x.clone()).ok().flatten();
    let b = b.clone();
    tokio::task::spawn_blocking(move || com_no_workspace(&b, pedida, f))
        .await
        .map_err(|e| Erro::Invalido(format!("falha ao acessar o banco: {e}")))?
}

/// Seleciona o workspace antes de despachar o pedido HTTP ou o upgrade WebSocket.
async fn escolher_workspace(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let (workspace, legado) = {
        let selecionar = |header: &str, parametro: &str| {
            let cabecalho = req.headers().get(header).and_then(|v| v.to_str().ok())
                .map(decodificar_workspace).filter(|c| !c.trim().is_empty());
            cabecalho.or_else(|| {
                // A query recebe a codificação do caminho e, por cima, a da URL.
                let prefixo = format!("{parametro}=");
                req.uri().query()?.split('&')
                    .filter_map(|p| p.strip_prefix(&prefixo))
                    .map(|c| decodificar_workspace(&decodificar_workspace(c)))
                    .find(|c| !c.trim().is_empty())
            })
        };
        (selecionar("x-atelier-workspace", "workspace"), selecionar("x-atelier-bancada", "bancada"))
    };
    // No Windows o mesmo caminho vem com caixa e barras diferentes (`C:\\x` / `c:/x`): não é conflito
    let normal = |c: &str| if cfg!(windows) { c.replace('\\', "/").trim_end_matches('/').to_string() } else { c.to_string() };
    if let (Some(a), Some(b)) = (&workspace, &legado)
        && !workspace::mesmo_caminho(&normal(a), &normal(b))
    {
        return Erro::Invalido(
            "seletores de workspace conflitantes: x-atelier-workspace/?workspace= e x-atelier-bancada/?bancada= apontam para caminhos diferentes".into(),
        ).into_response();
    }
    WORKSPACE_DO_PEDIDO.scope(workspace.or(legado), next.run(req)).await
}

pub fn rotas(banco: Banco) -> Router {
    let origens: Vec<HeaderValue> = crate::terminal::ORIGENS
        .iter()
        .map(|o| o.to_string())
        .chain(std::env::var("ATELIER_ORIGEM").ok())
        .filter_map(|o| HeaderValue::from_str(&o).ok())
        .collect();
    let cors = CorsLayer::new()
        .expose_headers([header::ETAG, axum::http::HeaderName::from_static("x-atelier-workspace")])
        .allow_origin(origens)
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::PUT, Method::DELETE])
        // a janela de outra bancada manda qual é a dela; rotas mutantes de rede exigem o token de sessão da janela
        .allow_headers([
            header::CONTENT_TYPE,
            header::IF_NONE_MATCH,
            axum::http::HeaderName::from_static("x-atelier-workspace"),
            axum::http::HeaderName::from_static("x-atelier-bancada"),
            axum::http::HeaderName::from_static("x-atelier-rede-token"),
        ]);

    let app = Router::new()
        .route("/api/saude", get(|| async { Json(json!({ "ok": true, "app": "atelier", "versao": env!("CARGO_PKG_VERSION") })) }))
        .route("/api/esquema", get(esquema))
        .route("/api/tipos", post(criar_tipo))
        .route("/api/tipos/{id}", patch(atualizar_tipo).delete(apagar_tipo))
        .route("/api/tipos/{id}/propriedades/{pid}", axum::routing::put(tipo_poe_prop).delete(tipo_tira_prop))
        .route("/api/propriedades", post(criar_prop))
        .route("/api/propriedades/{id}", patch(atualizar_prop).delete(apagar_prop))
        .route("/api/propriedades/{id}/opcao", post(mudar_opcao))
        .route("/api/modelos", post(criar_modelo))
        .route("/api/modelos/{id}", patch(atualizar_modelo).delete(apagar_modelo))
        .route("/api/itens", get(listar).post(criar_item))
        .route("/api/linha", get(linha))
        .route("/api/visoes", get(visoes).post(criar_visao))
        .route("/api/visoes/contagens", get(contagens_das_visoes))
        .route("/api/visoes/{id}", patch(atualizar_visao).delete(apagar_visao))
        .route("/api/workspaces", get(listar_bancadas).put(salvar_bancada))
        .route("/api/v2/bancadas", get(listar_bancadas).put(salvar_bancada))
        .route("/api/workspaces/sincronizar", post(sincronizar_bancadas))
        .route("/api/v2/bancadas/sincronizar", post(sincronizar_bancadas))
        .route("/api/workspaces/{chave}", axum::routing::delete(esquecer_bancada))
        .route("/api/v2/bancadas/{chave}", axum::routing::delete(esquecer_bancada))
        .route("/api/itens/{id}", get(ler_item).patch(atualizar_item).delete(apagar_item))
        .route("/api/itens/{id}/notas", post(anotar))
        .route("/api/itens/{id}/pasta", post(criar_pasta))
        .route("/api/itens/{id}/aposentar", get(analisar_aposentar).post(aposentar))
        .route("/api/itens/{id}/restaurar-pasta", post(restaurar_pasta))
        .route("/api/aposentados/busca", get(buscar_aposentados))
        .route("/api/itens/{id}/arquivos", get(arquivos_do_item).post(trazer_arquivos))
        .route("/api/abrir-arquivo", post(abrir_arquivo))
        .route("/api/abrir-url", post(abrir_url))
        .route("/api/site/verificar", get(verificar_site))
        .route("/api/explorar", get(explorar_pasta))
        .route("/api/arquivo", get(crate::explorador::arquivo).put(crate::explorador::salvar))
        .route("/api/arquivo/miniatura", get(crate::explorador::miniatura))
        .route("/api/arquivo/info", get(crate::explorador::info))
        .route("/api/imagem", get(crate::explorador::imagem))
        .route("/api/midia", get(crate::explorador::midia))
        .route("/api/ver/{banc}/{*resto}", get(crate::explorador::ver))
        .route("/api/comentar.js", get(crate::explorador::comentar_js))
        .route("/api/comentarios", get(crate::explorador::comentarios).post(crate::explorador::mexer_comentarios))
        .route("/api/itens/{id}/colar", post(colar_arquivo))
        .route("/api/relatorios", post(salvar_relatorio))
        .route("/api/conversas", get(crate::conversa::listar).post(crate::conversa::criar))
        .route("/api/orquestrador/cotas", get(crate::conversa::orquestra::cotas))
        .merge(rotas_medicao(crate::conversa::medicao::caminho()))
        .route("/api/conversas/{id}/tarefas/{tarefa}", get(crate::conversa::orquestra::mudancas).post(crate::conversa::orquestra::mexer))
        .route("/api/conversas/{id}/tarefas/{tarefa}/ferramentas", get(crate::conversa::orquestra::ferramentas))
        .route("/api/conversas/{id}/eventos", get(crate::conversa::eventos_paginados))
        .route("/api/conversas/{id}/texto", get(crate::conversa::texto))
        .route(
            "/api/conversas/{id}/anexo",
            post(crate::conversa::salvar_anexo).layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route("/api/conversas/agentes", get(crate::conversa::agentes_situacao))
        .route("/api/conversas/agentes/{id}/preparar", post(crate::conversa::preparar))
        .route("/api/conversas/agentes/{id}/instalar", post(crate::conversa::instalar))
        .route("/api/conversas/codex/guardar-bancos", post(crate::conversa::guardar_bancos_codex))
        .route("/api/conversas/importaveis", get(crate::conversa::importaveis))
        .route("/api/conversas/importar", post(crate::conversa::importar))
        .route("/api/conversas/{id}", get(crate::conversa::detalhe).patch(crate::conversa::mudar).delete(crate::conversa::apagar))
        .route("/api/conversas/{id}/aposentar/analise", get(crate::conversa::analisar_aposentar))
        .route("/api/conversas/{id}/aposentar", post(crate::conversa::aposentar_rota))
        .route("/api/conversas/{id}/restaurar", post(crate::conversa::restaurar_rota))
        .route("/api/conversas/{id}/markdown", get(crate::conversa::markdown))
        .route("/api/conversas/{id}/encerrar", post(crate::conversa::encerrar))
        .route("/api/conversas/{id}/aba-fechada", post(crate::conversa::aba_fechada))
        .route("/api/conversas/{id}/ramo", post(crate::conversa::ramo))
        .route("/api/conversas/{id}/mencoes", get(crate::conversa::mencoes))
        .route("/api/conversas/{id}/orquestrando", get(crate::conversa::orquestrando))
        .route("/api/conversas/{id}/ferramenta", post(crate::conversa::ferramenta))
        .route("/api/conversas/{id}/ws", get(crate::conversa::ws))
        .route("/api/chat", get(crate::conversa::chat::rotas::ler))
        .route("/api/chat/canais", post(crate::conversa::chat::rotas::criar))
        .route("/api/chat/canais/{id}", post(crate::conversa::chat::rotas::mexer))
        .route("/api/chat/canais/{id}/mensagens", get(crate::conversa::chat::rotas::mensagens).post(crate::conversa::chat::rotas::falar))
        .route("/api/chat/agentes/{conversa}", patch(crate::conversa::chat::rotas::papel))
        .route("/api/chat/ws", get(crate::conversa::chat::rotas::ws))
        .route("/api/ditado/nativo", get(crate::ditado::situacao).delete(crate::ditado::api_apagar))
        .route("/api/ditado/nativo/placas", get(crate::ditado::api_placas))
        .route("/api/ditado/nativo/baixar", post(crate::ditado::api_baixar))
        .route("/api/ditado/nativo/inicio", post(crate::ditado::api_inicio))
        .route("/api/ditado/nativo/prazo", post(crate::ditado::api_prazo))
        .route("/api/ditado/nativo/audio", post(crate::ditado::api_audio))
        .route("/api/ditado/nativo/fim", post(crate::ditado::api_fim))
        .route("/api/ditado/nativo/descarregar", post(crate::ditado::api_descarregar))
        .route("/api/terminal", get(crate::terminal::terminal))
        .route("/api/terminal/programas", get(crate::terminal::programas))
        .route("/api/mcp-agentes", get(crate::mcp_agentes::agentes_instalados))
        .route("/api/mcp-agentes/{agente}", get(crate::mcp_agentes::servidores))
        .route("/api/mcp-agentes/{agente}/entrar", post(crate::mcp_agentes::comecar_entrada))
        .route("/api/mcp-agentes/entradas/{id}", get(crate::mcp_agentes::ver_entrada).delete(crate::mcp_agentes::cancelar_entrada))
        .route("/api/terminal/conpty", get(|| async { Json(serde_json::json!({ "conpty": crate::terminal::conpty() })) }))
        .route("/api/notas/{id}", patch(editar_nota).delete(apagar_nota))
        .route("/api/notas/{id}/restaurar", post(restaurar_nota))
        .route("/api/notas/{id}/versoes", get(versoes_nota))
        .route("/api/itens/{id}/restaurar", post(restaurar_item))
        .route("/api/itens/{id}/versoes", get(versoes_item))
        .route("/api/itens/{id}/ligar", post(ligar))
        .route("/api/itens/{id}/ramo", get(ramo))
        .route("/api/itens/{id}/tamanho", get(tamanho_item))
        .route("/api/bancadas/tamanho", get(tamanho_workspace).delete(esquecer_tamanhos))
        .route("/api/v2/workspaces/tamanho", get(tamanho_workspace).delete(esquecer_tamanhos))
        .route("/api/resumos", get(resumos))
        .route("/api/conflitos", get(listar_conflitos))
        .route("/api/versoes/{id}/restaurar", post(restaurar_versao))
        .route("/api/versoes/{id}/dispensar", post(dispensar_conflito))
        .route("/api/lixeira", get(lixeira).delete(esvaziar_lixeira))
        .route("/api/lixeira/itens/{id}", axum::routing::delete(apagar_de_vez))
        .route("/api/abrir-pasta", post(abrir_pasta))
        .route("/api/lista", post(lista_no_texto))
        .route("/api/consultas", get(listar_consultas).post(salvar_consulta))
        .route("/api/consultas/rodar", post(rodar_consulta))
        .route("/api/consultas/{id}", axum::routing::delete(apagar_consulta))
        .route("/api/agente/evento", post(evento_do_agente))
        .route("/api/hooks", get(|| async { Json(tokio::task::spawn_blocking(crate::hooks::listar).await.unwrap_or_default()) }))
        .route("/api/hooks/{id}", post(instalar_hooks).delete(remover_hooks))
        .route("/api/apps", get(|| async { Json(json!(tokio::task::spawn_blocking(crate::apps::listar).await.unwrap_or_default())) }))
        .route("/api/bancadas", get(workspaces_legados).post(criar_workspace).patch(renomear_workspace).delete(remover_workspace))
        .route("/api/v2/workspaces", get(workspaces).post(criar_workspace).patch(renomear_workspace).delete(remover_workspace))
        .route("/api/bancadas/ativar", post(ativar_workspace))
        .route("/api/v2/workspaces/ativar", post(ativar_workspace))
        .route("/api/v2/workspaces/abrir", post(abrir_workspace))
        .route("/api/v2/workspaces/renomear", patch(renomear_workspace))
        .route("/api/v2/workspaces/esquecer", axum::routing::delete(remover_workspace))
        .route("/api/config", get(config_info))
        .route("/api/preferencias", get(preferencias).patch(mudar_preferencias))
        .route("/api/preferencias/recarregar", post(recarregar_preferencias))
        .route("/api/atualizacao/canal", get(canal_atualizacao).patch(mudar_canal_atualizacao))
        .route("/api/backup", get(backups).post(backup_agora))
        .route("/api/integracoes", get(|| async { Json(crate::integracoes::listar()) }))
        .route("/api/agentes", get(agentes))
        .route("/api/tela", post(tela))
        .route("/api/sync/notificar", post(sync_notificar))
        .route("/api/sync/hidratar", post(sync_hidratar))
        .route("/api/cofre", get(cofre_listar).post(cofre_criar))
        .route("/api/cofre/pedir", post(cofre_pedir))
        .route("/api/cofre/resposta", post(cofre_resposta))
        .route("/api/cofre/chave/exportar", post(cofre_exportar_chave))
        .route("/api/cofre/chave/importar", post(cofre_importar_chave))
        .route("/api/cofre/{id}", get(cofre_ler).patch(cofre_mudar).delete(cofre_apagar))
        .route("/api/cofre/{id}/valor", get(cofre_valor))
        .route("/api/log", post(gravar_log))
        .route("/api/sistema", get(|| async { Json(tokio::task::spawn_blocking(crate::sistema::medir).await.unwrap_or_default()) }))
        .route("/api/sistema/placas", get(|| async { Json(json!(tokio::task::spawn_blocking(crate::sistema::placas_de_video).await.unwrap_or_default())) }))
        .route("/api/exportar", post(exportar))
        .route("/api/tela/eventos", get(tela_eventos))
        .route("/api/tela/estado", post(tela_estado))
        .route("/api/falta", post(falta).get(pedidos))
        .route("/api/falta/issue", post(pedido_vira_issue))
        .route("/api/agentes/{id}/testar", post(testar_agente))
        .route("/api/executar", post(executar))
        .route("/api/comando", post(comando))
        .route("/api/redigir", post(redigir))
        .route("/api/integracoes/{id}", post(instalar_integracao).delete(remover_integracao))
        .route("/api/temas", get(|| async { Json(json!({ "pasta": crate::temas::pasta(), "temas": crate::temas::listar() })) }))
        .route("/api/telemetria", get(crate::telemetria::geral))
        .route("/api/telemetria/etapa", get(crate::telemetria::etapa))
        .route("/api/telemetria/caso", get(crate::telemetria::caso))
        .route("/api/telemetria/eventos", post(crate::telemetria::eventos));

    #[cfg(feature = "rede")]
    let app = app
        .merge(crate::rede::api::rotas(banco.clone()))
        .merge(rotas_detector_tela(banco.clone()));

    app
        .layer(axum::middleware::from_fn(crate::telemetria::medir_rota))
        .layer(axum::middleware::from_fn(escolher_workspace))
        .layer(cors)
        .layer(axum::middleware::from_fn(guarda))
        .with_state(banco)
}

/// Só quem está nesta máquina fala com a API. O CORS barra *ler* a resposta, não *mandar* o pedido; então:
/// - `Host` tem de ser o próprio computador (barra o "DNS rebinding": um site de fora que passa a apontar para
///   127.0.0.1 e chega aqui com o nome dele no `Host`);
/// - pedido com `Origin` (vindo de navegador) só da tela do app. Sem `Origin` (MCP, curl) passa.
pub fn pedido_permitido(host: Option<&str>, origem: Option<&str>) -> bool {
    let host_ok = host.is_none_or(|h| {
        let nome = match h.strip_prefix('[') {
            Some(resto) => resto.split(']').next().map(|n| format!("[{n}]")).unwrap_or_default(),
            None => h.split(':').next().unwrap_or("").to_string(),
        };
        let porta = h.rsplit_once(':').filter(|(antes, _)| !antes.is_empty() && !h.ends_with(']')).map(|(_, p)| p);
        matches!(nome.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "[::1]")
            && porta.is_none_or(|p| p == crate::api::porta().to_string())
    });
    host_ok && origem.is_none_or(crate::terminal::origem_permitida)
}

async fn guarda(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let permitido = {
        let cab = |k: &str| req.headers().get(k).and_then(|v| v.to_str().ok());
        pedido_permitido(cab("host"), cab("origin"))
    };
    if !permitido {
        return (StatusCode::FORBIDDEN, "pedido de fora do atelier").into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod testes_guarda {
    use super::pedido_permitido as ok;

    #[test]
    fn so_a_maquina_e_a_tela() {
        // a tela, o MCP (Host sem porta) e o curl
        assert!(ok(Some("127.0.0.1:7477"), Some("http://tauri.localhost")));
        assert!(ok(Some("127.0.0.1:7477"), Some("http://localhost:1420")));
        assert!(ok(Some("127.0.0.1"), None));
        assert!(ok(Some("localhost:7477"), None));
        assert!(ok(Some("[::1]:7477"), None));
        assert!(ok(None, None));
        // DNS rebinding: nome de fora no Host
        assert!(!ok(Some("ataque.exemplo.com:7477"), None));
        assert!(!ok(Some("127.0.0.1.exemplo.com:7477"), None));
        assert!(!ok(Some("127.0.0.1:9999"), None));
        // página aberta no navegador mandando POST para cá
        assert!(!ok(Some("127.0.0.1:7477"), Some("https://ataque.exemplo.com")));
        // HTML aberto no explorador (iframe isolado tem origem "null")
        assert!(!ok(Some("127.0.0.1:7477"), Some("null")));
    }
}

/// A cada 10 minutos: backup, limpeza da lixeira (se ligados) e poda de miniaturas ociosas.
async fn manutencao(b: Banco) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        let _ = tokio::task::spawn_blocking(crate::miniatura::limpar_ociosas).await;
        if let Some(banc) = b.workspace_ativo() {
            let caminho = banc.caminho;
            let r = com_async(&b, move |c| crate::manutencao::rodada(c, std::path::Path::new(&caminho))).await;
            match r {
                Ok(feito) if !feito.is_empty() => eprintln!("atelier: {}", feito.join(" · ")),
                Err(e) => eprintln!("atelier: manutenção falhou: {e}"),
                _ => {}
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(600 - 20)).await;
    }
}

/// Consulta a revisão de domínio só quando outra conexão escreveu no SQLite.
async fn vigiar_banco(b: Banco) {
    let mut ultimos = std::collections::HashMap::<String, (i64, i64)>::new();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let mut caminhos = vec![None];
        caminhos.extend(b.outras.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().map(Some));
        for cam in caminhos {
            WORKSPACE_DO_PEDIDO.scope(cam, async {
                let chave = b.chave_da_tela();
                let anterior = ultimos.get(&chave).copied();
                let res = com_async(&b, move |c| {
                    let dados = c.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))?;
                    if anterior.is_some_and(|(d, _)| d == dados) {
                        return Ok(None);
                    }
                    let dominio = db::dominio_versao(c);
                    Ok((dominio != 0).then_some((dados, dominio)))
                }).await;
                if let Ok(Some((dados, dominio))) = res {
                    if anterior.is_some_and(|(_, v)| v != dominio) {
                        let _ = b.tela.send(json!({ "acao": "mudou", "bancada": chave }).to_string());
                    }
                    ultimos.insert(chave, (dados, dominio));
                }
            }).await;
        }
    }
}

pub async fn servir(banco: Banco) {
    if let Some(ws) = banco.workspace_ativo() {
        crate::conversa::esperas::iniciar_scheduler_workspace(ws.caminho);
    }
    tokio::spawn(manutencao(banco.clone()));
    tokio::spawn(vigiar_banco(banco.clone()));
    #[cfg(feature = "rede")]
    {
        let rede = banco.rede.clone();
        tokio::spawn(async move {
            rede.inicializar_se_ativa_com_retry().await;
        });
    }
    let endereco = format!("127.0.0.1:{}", porta());
    match tokio::net::TcpListener::bind(&endereco).await {
        Ok(l) => {
            if let Err(e) = axum::serve(l, rotas(banco)).await {
                eprintln!("atelier: API caiu: {e}");
            }
        }
        Err(e) => eprintln!("atelier: não consegui abrir {endereco}: {e}"),
    }
}

/// Quanto o workspace do item ocupa no disco: só a pasta dele e com a dos descendentes (Pai → Filhos).
async fn tamanho_item(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    let (pasta, filhos, n) = com_async(&b, move |c| db::pastas_da_arvore(c, id)).await?;
    let r = tokio::task::spawn_blocking(move || {
        let proprio = pasta.as_ref().map(|p| crate::disco::somar_pastas([std::path::PathBuf::from(p)])).unwrap_or(0);
        let todos = crate::disco::somar_pastas(pasta.into_iter().chain(filhos).map(std::path::PathBuf::from));
        json!({ "proprio": proprio, "com_filhos": todos, "filhos": n })
    })
    .await
    .map_err(|e| Erro::Invalido(e.to_string()))?;
    Ok(Json(r))
}

/// Joga fora as medidas guardadas: a tela chama antes de medir de novo na hora.
async fn esquecer_tamanhos() -> R {
    crate::disco::esquecer();
    Ok(Json(json!({ "ok": true })))
}

/// Quanto o workspace aberto ocupa no disco (a pasta inteira: itens, banco, anexos).
async fn tamanho_workspace(State(b): State<Banco>) -> R {
    let Some(banc) = b.workspace_ativo() else { return Err(Erro::Invalido("nenhum workspace aberto".into())) };
    let n = tokio::task::spawn_blocking(move || crate::disco::somar_pastas([std::path::PathBuf::from(banc.caminho)]))
        .await
        .map_err(|e| Erro::Invalido(e.to_string()))?;
    Ok(Json(json!({ "bytes": n })))
}

pub(crate) fn notificar_sync_workspace(b: &Banco) {
    #[cfg(feature = "rede")]
    if let Some(banc) = b.workspace_ativo() {
        b.rede.notificar_workspace_sujo(&banc.caminho);
    }
    #[cfg(not(feature = "rede"))]
    let _ = b;
}

pub(crate) fn notificar_sync_caminho(b: &Banco, caminho: &str) {
    #[cfg(feature = "rede")]
    b.rede.notificar_workspace_sujo(caminho);
    #[cfg(not(feature = "rede"))]
    let _ = (b, caminho);
}

#[cfg(feature = "rede")]
fn rotas_detector_tela(estado: Banco) -> Router<Banco> {
    async fn exigir_token_detector(
        State(b): State<Banco>,
        req: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> Response {
        let recebido = req
            .headers()
            .get(crate::rede::api::HEADER_TOKEN_REDE)
            .and_then(|v| v.to_str().ok())
            .map(str::trim);
        let esperado = b.rede.token_sessao_janela();
        let valido = recebido.is_some_and(|tok| {
            crate::rede::transporte::igual_tempo_constante(tok.as_bytes(), esperado.as_bytes())
        });
        if !valido {
            return crate::rede::api::ErroApiRede(crate::rede::tipos::ErroRede::NaoAutorizado(
                "token de sessão da janela (x-atelier-rede-token) ausente ou inválido".into(),
            ))
            .into_response();
        }
        next.run(req).await
    }

    async fn obter_detector_tela(
        State(b): State<Banco>,
    ) -> Result<Json<crate::rede::tela_detector::ConfigDetectorTela>, crate::rede::api::ErroApiRede> {
        let rede = Arc::clone(&b.rede);
        let cfg = tokio::task::spawn_blocking(move || rede.config_detector_tela())
            .await
            .map_err(|e| crate::rede::tipos::ErroRede::Io(format!("falha ao ler detector de tela: {e}")))?;
        Ok(Json(cfg))
    }

    async fn salvar_detector_tela(
        State(b): State<Banco>,
        Json(cfg): Json<crate::rede::tela_detector::ConfigDetectorTela>,
    ) -> Result<Json<crate::rede::tela_detector::ConfigDetectorTela>, crate::rede::api::ErroApiRede> {
        let rede = Arc::clone(&b.rede);
        let salva = tokio::task::spawn_blocking(move || rede.salvar_config_detector_tela(cfg))
            .await
            .map_err(|e| crate::rede::tipos::ErroRede::Io(format!("falha ao salvar detector de tela: {e}")))?
            .map_err(crate::rede::tipos::ErroRede::Invalido)?;
        Ok(Json(salva))
    }

    Router::new()
        .route(
            "/api/rede/tela/detector",
            get(obter_detector_tela).put(salvar_detector_tela),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            estado,
            exigir_token_detector,
        ))
}

fn notificar_sync_novo_workspace(b: &Banco, caminho: &str, banco_novo: bool) {
    #[cfg(feature = "rede")]
    {
        if banco_novo {
            b.rede.notificar_workspace_criado_na_rede(caminho);
        } else {
            b.rede.marcar_workspace_local_existente(caminho);
        }
    }
    #[cfg(not(feature = "rede"))]
    let _ = (b, caminho, banco_novo);
}

fn notificar_sync_renomeacao_workspace(b: &Banco) {
    #[cfg(feature = "rede")]
    b.rede.notificar_renomeacao_workspace();
    #[cfg(not(feature = "rede"))]
    let _ = b;
}

/// Dispara em background (sem bloquear a resposta HTTP) a priorização P0 de todos os arquivos
/// remotos/baixando sob `prefixo_rel` (`itens/<pasta>` ou `conversas/<uuid>`).
pub(crate) fn priorizar_pasta_p0_em_background(b: &Banco, workspace_caminho: &str, prefixo_rel: &str) {
    #[cfg(feature = "rede")]
    {
        let pref = prefixo_rel.trim().replace('\\', "/");
        let pref = pref.trim_matches('/').to_string();
        if pref.is_empty() || !b.rede.esta_ativa() {
            return;
        }
        let rede = b.rede.clone();
        let banc = workspace_caminho.to_string();
        tokio::task::spawn_blocking(move || {
            let _ = rede.enfileirar_pasta_p0(&banc, &pref);
        });
    }
    #[cfg(not(feature = "rede"))]
    let _ = (b, workspace_caminho, prefixo_rel);
}

fn prefixo_relativo_no_workspace(raiz: &std::path::Path, pasta: &std::path::Path) -> Option<String> {
    let raiz_c = raiz.canonicalize().unwrap_or_else(|_| raiz.to_path_buf());
    let pasta_c = if pasta.exists() {
        pasta.canonicalize().unwrap_or_else(|_| pasta.to_path_buf())
    } else {
        pasta.to_path_buf()
    };
    let rel = pasta_c
        .strip_prefix(&raiz_c)
        .or_else(|_| pasta.strip_prefix(raiz))
        .ok()?;
    let partes: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if partes.is_empty() {
        None
    } else {
        Some(partes.join("/"))
    }
}

/// Acorda o motor de sync P1 / Cofre / Chat após gravação externa em `atelier.db`, `cofre.db` ou `chat.db` (ex.: `atelier-mcp`).
/// `escopo`: `bancada` (padrão), `cofre`, `chat` (aceita `canal_uuid` opcional e dispensa bancada) ou `todos`.
/// Protegida pela `guarda` global de loopback e validação contra `cfg.bancadas`.
async fn sync_notificar(State(b): State<Banco>, body: Option<Json<Value>>) -> R {
    let pedido = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let caminho_explicito = pedido
        .get("bancada")
        .or_else(|| pedido.get("caminho"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let escopo = pedido
        .get("escopo")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("bancada");
    if !matches!(escopo, "bancada" | "cofre" | "chat" | "todos") {
        return Err(Erro::Invalido(format!("escopo inválido: {escopo}")));
    }

    // o chat vive em `chat.db`, fora de qualquer bancada: não exige bancada ativa
    let notifica_chat = matches!(escopo, "chat" | "todos");
    if notifica_chat {
        let canal_uuid = pedido
            .get("canal_uuid")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        #[cfg(feature = "rede")]
        b.rede.notificar_chat_sujo(canal_uuid);
        #[cfg(not(feature = "rede"))]
        let _ = canal_uuid;
    }
    if escopo == "chat" {
        return Ok(Json(json!({ "ok": true, "ativo": cfg!(feature = "rede") })));
    }

    let alvo = match caminho_explicito {
        Some(c) => {
            let cfg = b.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces
                .iter()
                .find(|x| workspace::mesmo_caminho(&x.caminho, c))
                .cloned()
                .ok_or_else(|| Erro::NaoEncontrado(format!("workspace {c}")))?
        }
        None => b
            .workspace_ativo()
            .ok_or_else(|| Erro::NaoEncontrado("workspace".into()))?,
    };

    let notifica_workspace = matches!(escopo, "bancada" | "todos");
    let notifica_cofre = matches!(escopo, "cofre" | "todos");

    if notifica_cofre {
        avisar_cofre(&b);
    }

    #[cfg(feature = "rede")]
    {
        if notifica_workspace {
            b.rede.notificar_workspace_sujo(&alvo.caminho);
        }
        if notifica_cofre {
            b.rede
                .notificar_cofre_sujo(std::path::Path::new(&alvo.caminho));
        }
        Ok(Json(json!({ "ok": true, "ativo": true })))
    }
    #[cfg(not(feature = "rede"))]
    {
        let _ = (alvo, notifica_workspace);
        Ok(Json(json!({ "ok": true, "ativo": false })))
    }
}

/// `POST /api/sync/hidratar { bancada?: String, caminho_relativo: String, esperar_ms?: u64 }`:
/// hidratação P0 sob demanda para a UI e para o binário leve `atelier-mcp` (loopback-only, sem exigir
/// `x-atelier-rede-token`, compilando com e sem `feature = "rede"`).
async fn sync_hidratar(State(b): State<Banco>, Json(d): Json<Value>) -> Response {
    let workspace_chave = d
        .get("bancada")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let alvo = match workspace_chave {
        Some(c) => match b.encontrar_workspace(c) {
            Some(bc) => bc,
            None => return Erro::NaoEncontrado(format!("workspace {c}")).into_response(),
        },
        None => match b.workspace_ativo() {
            Some(bc) => bc,
            None => return Erro::NaoEncontrado("workspace".into()).into_response(),
        },
    };

    let caminho_rel = match d
        .get("caminho_relativo")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => c,
        None => return Erro::Invalido("informe caminho_relativo".into()).into_response(),
    };

    if let Err(msg) = crate::sync::arquivos::validar_caminho_relativo_arquivo(caminho_rel) {
        return Erro::Invalido(msg).into_response();
    }
    if !crate::sync::arquivos::caminho_no_escopo_manifesto(caminho_rel) {
        return Erro::Invalido(format!(
            "caminho fora do escopo do manifesto: '{caminho_rel}'"
        ))
        .into_response();
    }

    let esperar_ms = d
        .get("esperar_ms")
        .and_then(|v| v.as_u64())
        .map(|ms| ms.min(crate::explorador::TIMEOUT_ESPERA_LAZY_SEGS * 1000));

    let raiz = std::path::PathBuf::from(&alvo.caminho);
    match crate::explorador::hidratar_relativo_lazy(&b, &raiz, caminho_rel, esperar_ms).await {
        Ok(crate::explorador::ResultadoLazy::Local(caminho_abs)) => Json(json!({
            "status": "local",
            "caminho": caminho_abs,
            "caminho_relativo": caminho_rel,
        }))
        .into_response(),
        Ok(crate::explorador::ResultadoLazy::Aceito202(payload)) => {
            crate::explorador::resposta_202(payload)
        }
        Err(e) => e.into_response(),
    }
}

/// Renomear (os itens acompanham), mudar cor ou histórico, ou apagar uma opção: `{ tipo_id?, opcao, nome?, cor?,
/// historico?, apagar? }`.
async fn mudar_opcao(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    let opcao = d.get("opcao").and_then(|v| v.as_str()).unwrap_or("").to_string();
    com_async(&b, move |c| db::mudar_opcao(c, d.get("tipo_id").and_then(|v| v.as_i64()), id, &opcao, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

/// Versão zero = leitura da revisão indisponível: sem ETag, para nunca servir um `"d0"` constante.
fn etag_do_dominio(versao: i64, sufixo: &str) -> Option<String> {
    (versao != 0).then(|| format!(r#""d{versao}{sufixo}""#))
}

fn if_none_match_coincide(headers: &HeaderMap, etag: Option<&str>) -> bool {
    let Some(etag) = etag else { return false };
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(','))
        .map(str::trim)
        .any(|h| h == "*" || etag == h.strip_prefix("W/").unwrap_or(h))
}

fn resposta_com_etag(
    conn: &Connection,
    headers: &HeaderMap,
    etag: Option<String>,
    carregar: impl FnOnce() -> db::Res<Value>,
) -> db::Res<Response> {
    let coincide = if_none_match_coincide(headers, etag.as_deref());
    let mut resposta = if coincide {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Json(carregar()?).into_response()
    };
    let h = resposta.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    if let Some(etag) = etag {
        h.insert(header::ETAG, HeaderValue::from_str(&etag).expect("ETag local"));
    }
    // Dois bancos podem ter a mesma revisão. O cliente confere a origem mesmo no 304.
    if let Some(caminho) = conn.path()
        && let Ok(valor) = HeaderValue::from_str(&codificar_workspace(caminho))
    {
        h.insert("x-atelier-workspace", valor);
    }
    Ok(resposta)
}

async fn esquema(State(b): State<Banco>, headers: HeaderMap) -> Result<Response, Erro> {
    com_async(&b, move |c| {
        let tx = c.unchecked_transaction()?;
        let versao = db::dominio_versao(&tx);
        resposta_com_etag(&tx, &headers, etag_do_dominio(versao, ""), || db::esquema(&tx))
    }).await
}

async fn criar_tipo(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let id = com_async(&b, move |c| db::criar_tipo(c, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "id": id })))
}

async fn atualizar_tipo(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    com_async(&b, move |c| db::atualizar_tipo(c, id, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn apagar_tipo(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::apagar_tipo(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn tipo_poe_prop(State(b): State<Banco>, Path((id, pid)): Path<(i64, i64)>, Json(d): Json<Value>) -> R {
    com_async(&b, move |c| db::tipo_por_propriedade(c, id, pid, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn tipo_tira_prop(State(b): State<Banco>, Path((id, pid)): Path<(i64, i64)>) -> R {
    com_async(&b, move |c| db::tipo_tira_propriedade(c, id, pid)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn criar_prop(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let id = com_async(&b, move |c| db::criar_propriedade(c, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "id": id })))
}

async fn atualizar_prop(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    com_async(&b, move |c| db::atualizar_propriedade(c, id, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn apagar_prop(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::apagar_propriedade(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn criar_modelo(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let id = com_async(&b, move |c| db::criar_modelo(c, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "id": id })))
}

async fn atualizar_modelo(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    com_async(&b, move |c| db::atualizar_modelo(c, id, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn apagar_modelo(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::apagar_modelo(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

/// Filtro pela query string, o mesmo para itens e linha do tempo:
/// `tipo=1` · `tipos=1,2` · `sem_tipo=1` · `q=texto` · `p.6=F2&p.6=F3` (valores da mesma propriedade = OU)
/// · `de=AAAA-MM-DD&ate=AAAA-MM-DD` (período de atividade) · `formulas=todas|nenhuma|12,15`
fn filtro_de(q: &[(String, String)]) -> Filtro {
    let um = |k: &str| q.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    let mut props: Vec<(i64, Vec<String>)> = vec![];
    for (k, v) in q {
        if let Some(pid) = k.strip_prefix("p.").and_then(|id| id.parse::<i64>().ok()) {
            match props.iter_mut().find(|(p, _)| *p == pid) {
                Some((_, l)) => l.push(v.clone()),
                None => props.push((pid, vec![v.clone()])),
            }
        }
    }
    let formulas = match um("formulas").as_deref().map(str::trim) {
        None | Some("") | Some("todas") => None,
        Some("nenhuma") => Some(vec![]),
        Some(csv) => Some(
            csv.split(',')
                .filter_map(|x| x.trim().parse::<i64>().ok())
                .collect(),
        ),
    };
    Filtro {
        tipo_id: um("tipo").and_then(|s| s.parse().ok()),
        tipos: um("tipos").map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default(),
        sem_tipo: um("sem_tipo").is_some_and(|s| s == "1" || s == "true"),
        favoritos: um("favoritos").is_some_and(|s| s == "1" || s == "true"),
        texto: um("q"),
        props,
        periodo: um("de").zip(um("ate")),
        // d.<id>=AAAA-MM-DD..AAAA-MM-DD (pontas opcionais) ou d.<id>=vazio
        datas: q
            .iter()
            .filter_map(|(k, v)| {
                let pid = k.strip_prefix("d.")?.parse::<i64>().ok()?;
                if v == "vazio" {
                    return Some((pid, None));
                }
                let (de, ate) = v.split_once("..").unwrap_or((v.as_str(), v.as_str()));
                let opc = |s: &str| (!s.is_empty()).then(|| s.to_string());
                Some((pid, Some((opc(de), opc(ate)))))
            })
            .collect(),
        // livre=<id>,<id>: relações em que tudo o que está ligado já foi concluído (ou não há nada)
        livres: um("livre").map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default(),
        sql: um("sql"),
        formulas,
        ..Default::default()
    }
}

/// Hash determinístico dos parâmetros normalizados de `GET /api/itens` + data local (`hoje`).
fn hash_filtro_itens(f: &Filtro, hoje: chrono::NaiveDate) -> String {
    let mut tipos = f.tipos.clone();
    tipos.sort_unstable();
    tipos.dedup();
    let mut props: Vec<(i64, Vec<String>)> = f
        .props
        .iter()
        .map(|(pid, vs)| {
            let mut v = vs.clone();
            v.sort();
            v.dedup();
            (*pid, v)
        })
        .collect();
    props.sort_by_key(|(pid, _)| *pid);
    let mut datas = f.datas.clone();
    datas.sort_by_key(|(pid, _)| *pid);
    let mut livres = f.livres.clone();
    livres.sort_unstable();
    livres.dedup();
    let formulas = f.formulas.as_ref().map(|ids| {
        let mut v = ids.clone();
        v.sort_unstable();
        v.dedup();
        v
    });
    let canonico = json!({
        "hoje": hoje.format("%Y-%m-%d").to_string(),
        "tipo_id": f.tipo_id,
        "tipos": tipos,
        "sem_tipo": f.sem_tipo,
        "favoritos": f.favoritos,
        "texto": f.texto,
        "props": props,
        "periodo": f.periodo,
        "datas": datas,
        "livres": livres,
        "formulas": formulas,
    });
    blake3::hash(canonico.to_string().as_bytes()).to_hex()[..16].to_string()
}

async fn listar(
    State(b): State<Banco>,
    headers: HeaderMap,
    Query(q): Query<Vec<(String, String)>>,
) -> Result<Response, Erro> {
    let filtro = filtro_de(&q);
    let hoje = chrono::Local::now().date_naive();
    let sufixo = if filtro.sql.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        None
    } else {
        Some(format!("-i-{}", hash_filtro_itens(&filtro, hoje)))
    };
    com_async(&b, move |c| {
        let tx = c.unchecked_transaction()?;
        let versao = db::dominio_versao(&tx);
        let etag = sufixo.as_deref().and_then(|s| etag_do_dominio(versao, s));
        resposta_com_etag(&tx, &headers, etag, || Ok(json!(db::listar_itens(&tx, &filtro)?)))
    }).await
}

/// Linha do tempo: `de` e `ate` (AAAA-MM-DD; padrão = hoje) + o mesmo filtro dos itens.
async fn linha(State(b): State<Banco>, Query(q): Query<Vec<(String, String)>>) -> R {
    let hoje = chrono::Local::now().format("%Y-%m-%d").to_string();
    let um = |k: &str| q.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    let de = um("de").unwrap_or(hoje.clone());
    let ate = um("ate").unwrap_or(de.clone());
    let filtro = Filtro { periodo: None, ..filtro_de(&q) };
    let ev = com_async(&b, move |c| db::linha_do_tempo(c, &de, &ate, &filtro)).await?;
    Ok(Json(json!(ev)))
}

async fn visoes(State(b): State<Banco>, headers: HeaderMap) -> Result<Response, Erro> {
    com_async(&b, move |c| {
        let tx = c.unchecked_transaction()?;
        let versao = db::dominio_versao(&tx);
        resposta_com_etag(&tx, &headers, etag_do_dominio(versao, ""), || Ok(json!(db::listar_visoes(&tx)?)))
    }).await
}

async fn contagens_das_visoes(
    State(b): State<Banco>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Response, Erro> {
    let hoje = q.get("hoje")
        .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()
            .filter(|data| data.format("%Y-%m-%d").to_string() == *d && d.len() == 10))
        .unwrap_or_else(|| chrono::Local::now().date_naive());
    com_async(&b, move |c| {
        let tx = c.unchecked_transaction()?;
        let versao = db::dominio_versao(&tx);
        let filtros = db::filtros_das_contagens(&tx)?;
        let etag = if db::contagens_dependem_do_instante(&filtros) {
            None
        } else {
            etag_do_dominio(versao, &format!("-{hoje}"))
        };
        resposta_com_etag(&tx, &headers, etag, || Ok(json!(db::contar_visoes(&tx, &filtros, hoje)?)))
    }).await
}

async fn criar_visao(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let id = com_async(&b, move |c| db::criar_visao(c, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "id": id })))
}

async fn atualizar_visao(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    com_async(&b, move |c| db::atualizar_visao(c, id, &d)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn apagar_visao(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::apagar_visao(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn listar_bancadas(State(b): State<Banco>, headers: HeaderMap) -> Result<Response, Erro> {
    com_async(&b, move |c| {
        let tx = c.unchecked_transaction()?;
        let versao = db::dominio_versao(&tx);
        resposta_com_etag(&tx, &headers, etag_do_dominio(versao, "-b"), || Ok(json!(db::listar_bancadas(&tx)?)))
    }).await
}

async fn salvar_bancada(State(b): State<Banco>, Json(entrada): Json<db::EntradaBancadaLocal>) -> R {
    let mudou = com_async(&b, move |c| db::upsert_bancada(c, &entrada)).await?;
    if mudou {
        notificar_sync_workspace(&b);
    }
    Ok(Json(json!({ "ok": true, "mudou": mudou })))
}

async fn sincronizar_bancadas(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let lista_val = if d.is_array() {
        d
    } else if let Some(arr) = d.get("bancadas").or_else(|| d.get("workspaces")).or_else(|| d.get("itens")) {
        arr.clone()
    } else {
        Value::Array(Vec::new())
    };
    let entradas: Vec<db::EntradaBancadaLocal> = serde_json::from_value(lista_val)
        .map_err(|e| Erro::Invalido(format!("bancadas inválidas: {e}")))?;
    let (lista, ops_emitidas) = com_async(&b, move |c| db::sincronizar_bancadas_lote(c, &entradas)).await?;
    if ops_emitidas > 0 {
        notificar_sync_workspace(&b);
    }
    Ok(Json(json!(lista)))
}

async fn esquecer_bancada(State(b): State<Banco>, Path(chave): Path<String>) -> R {
    let removeu = com_async(&b, move |c| db::esquecer_bancada(c, &chave)).await?;
    if removeu {
        notificar_sync_workspace(&b);
    }
    Ok(Json(json!({ "ok": true, "removido": removeu })))
}

async fn criar_item(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let item = com_async(&b, move |c| {
        let id = db::criar_item(c, &d)?;
        db::ler_item(c, id)
    }).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!(item)))
}

async fn ler_item(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    let item = com_async(&b, move |c| db::ler_item(c, id)).await?;
    if let Some(pasta) = item.pasta.as_deref().filter(|p| !p.trim().is_empty())
        && let Some(banc) = b.workspace_ativo()
        && let Some(pref) = prefixo_relativo_no_workspace(
            std::path::Path::new(&banc.caminho),
            std::path::Path::new(pasta),
        )
        && pref.starts_with("itens/")
    {
        priorizar_pasta_p0_em_background(&b, &banc.caminho, &pref);
    }
    Ok(Json(json!(item)))
}

async fn atualizar_item(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    let item = com_async(&b, move |c| {
        db::atualizar_item(c, id, &d)?;
        db::ler_item(c, id)
    }).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!(item)))
}

async fn apagar_item(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::apagar_item(c, id, "Paulo")).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn anotar(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    let texto = d.get("texto").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if texto.is_empty() {
        return Err(Erro::Invalido("nota vazia".into()));
    }
    let autor = d.get("autor").and_then(|v| v.as_str()).unwrap_or("Paulo").to_string();
    let nid = com_async(&b, move |c| db::anotar(c, id, &texto, &autor)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "id": nid })))
}

async fn editar_nota(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    let texto = d.get("texto").and_then(|v| v.as_str()).unwrap_or("").to_string();
    com_async(&b, move |c| db::editar_nota(c, id, &texto, "Paulo")).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

/// Liga (ou desliga, com `"desligar": true`) um item numa propriedade de relação:
/// `{ "prop": <id> ou "Bloqueado por", "para": <id> ou "a3f9c21" }`
async fn ligar(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    com_async(&b, move |c| {
        let prop = db::prop_por_nome_ou_id(c, d.get("prop").unwrap_or(&Value::Null))?;
        let para = match d.get("para") {
            Some(Value::Number(n)) => db::id_por_numero(c, n.as_i64().ok_or(Erro::Invalido("para inválido".into()))?)?,
            Some(Value::String(s)) => db::id_por_codigo(c, s)?,
            _ => return Err(Erro::Invalido("informe `para` (o outro documento)".into())),
        };
        let autor = d.get("autor").and_then(|v| v.as_str()).unwrap_or("Paulo");
        db::ligar(c, id, prop, para, d.get("desligar").and_then(|v| v.as_bool()).unwrap_or(false), autor)
    }).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

/// Um nível da árvore: `?prop=<id>&sentido=aponta|apontado`.
async fn ramo(State(b): State<Banco>, Path(id): Path<i64>, Query(q): Query<Vec<(String, String)>>) -> R {
    let um = |k: &str| q.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    let prop: i64 = um("prop").and_then(|s| s.parse().ok()).ok_or(Erro::Invalido("informe prop".into()))?;
    let sentido = um("sentido").unwrap_or("aponta".into());
    Ok(Json(json!(com_async(&b, move |c| db::ramo(c, id, prop, &sentido)).await?)))
}

/// Resumo (título, tipo, se está na lixeira) dos itens: `?codigos=a3f9c21,b0c1d2e`.
async fn resumos(State(b): State<Banco>, Query(q): Query<Vec<(String, String)>>) -> R {
    let cods: Vec<String> = q
        .iter()
        .filter(|(k, _)| k == "codigos")
        .flat_map(|(_, v)| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        .collect();
    Ok(Json(json!(com_async(&b, move |c| db::resumos(c, &cods)).await?)))
}

async fn restaurar_nota(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::restaurar_nota(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn versoes_nota(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    Ok(Json(json!(com_async(&b, move |c| db::versoes(c, "nota", id)).await?)))
}

async fn versoes_item(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    Ok(Json(json!(com_async(&b, move |c| db::versoes(c, "item", id)).await?)))
}

async fn listar_conflitos(State(b): State<Banco>) -> R {
    Ok(Json(json!(com_async(&b, db::listar_conflitos_texto).await?)))
}

async fn dispensar_conflito(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::dispensar_conflito_versao(c, id)).await?;
    notificar_sync_workspace(&b);
    let _ = b.tela.send(json!({ "acao": "mudou", "bancada": b.chave_da_tela() }).to_string());
    let _ = b.tela.send(json!({ "acao": "rede", "evento": "sync_p1" }).to_string());
    Ok(Json(json!({ "ok": true })))
}

async fn restaurar_versao(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    let era_conflito = com_async(&b, move |c| {
        let era: bool = c
            .query_row("SELECT conflito != 0 FROM versoes WHERE id = ?", [id], |r| r.get(0))
            .optional()?
            .unwrap_or(false);
        db::restaurar_versao(c, id, "Paulo")?;
        Ok(era)
    }).await?;
    notificar_sync_workspace(&b);
    if era_conflito {
        let _ = b.tela.send(json!({ "acao": "mudou", "bancada": b.chave_da_tela() }).to_string());
        let _ = b.tela.send(json!({ "acao": "rede", "evento": "sync_p1" }).to_string());
    }
    Ok(Json(json!({ "ok": true })))
}

async fn restaurar_item(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::restaurar_item(c, id, "Paulo")).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn lixeira(State(b): State<Banco>) -> R {
    Ok(Json(com_async(&b, db::lixeira).await?))
}

async fn esvaziar_lixeira(State(b): State<Banco>) -> R {
    let (itens, notas) = com_async(&b, db::esvaziar_lixeira).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "itens": itens, "notas": notas })))
}

async fn apagar_de_vez(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::apagar_de_vez(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn apagar_nota(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| db::apagar_nota(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn arquivos_do_item(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    let pasta = com_async(&b, move |c| db::ler_item(c, id)).await?.pasta;
    Ok(Json(json!(pasta.map(|p| crate::pastas::listar_arquivos(std::path::Path::new(&p))).unwrap_or_default())))
}

/// Copia arquivos para a pasta do item (`destino`: insumos, artefatos ou rascunho; padrão insumos).
/// Cria a pasta no padrão se o item ainda não tiver. Fica nota na linha do tempo.
async fn trazer_arquivos(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let destino = d.get("destino").and_then(|v| v.as_str()).unwrap_or("insumos").to_string();
    let origens: Vec<String> = d
        .get("caminhos")
        .and_then(|v| v.as_array())
        .map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if origens.is_empty() {
        return Err(Erro::Invalido("nenhum arquivo".into()));
    }
    let banc_caminho = banc.caminho.clone();
    let banc_nome = banc.nome.clone();
    let (nomes, pasta) = com_async(&b, move |c| {
        let pasta = crate::pastas::criar(c, std::path::Path::new(&banc_caminho), &banc_nome, id, "Paulo")?;
        let nomes = crate::pastas::copiar_para(std::path::Path::new(&pasta), &destino, &origens)?;
        db::anotar(c, id, &format!("Arquivos em {destino}/: {}", nomes.join(", ")), "Paulo")?;
        Ok((nomes, pasta))
    }).await?;
    notificar_sync_caminho(&b, &banc.caminho);
    Ok(Json(json!({ "copiados": nomes, "pasta": pasta })))
}

/// Imagem (ou arquivo) colada no texto: `{ "nome": "print.png", "base64": "..." }` → `insumos/` do item.
async fn colar_arquivo(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    use base64::Engine;
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let nome = d.get("nome").and_then(|v| v.as_str()).unwrap_or("colado.png").to_string();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(d.get("base64").and_then(|v| v.as_str()).unwrap_or(""))
        .map_err(|e| Erro::Invalido(format!("conteúdo inválido: {e}")))?;
    if bytes.len() > 50 * 1024 * 1024 {
        return Err(Erro::Invalido("arquivo grande demais para colar (máx. 50 MB): arraste para a página".into()));
    }
    let banc_caminho = banc.caminho.clone();
    let banc_nome = banc.nome.clone();
    let caminho = com_async(&b, move |c| {
        let pasta = crate::pastas::criar(c, std::path::Path::new(&banc_caminho), &banc_nome, id, "Paulo")?;
        let alvo = crate::pastas::gravar_em_insumos(std::path::Path::new(&pasta), &nome, &bytes)?;
        db::anotar(c, id, &format!("Arquivos em insumos/: {}", alvo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), "Paulo")?;
        Ok(alvo)
    }).await?;
    notificar_sync_caminho(&b, &banc.caminho);
    Ok(Json(json!({ "caminho": caminho })))
}

/// Grava um relatório em markdown em `<bancada>/relatorios/<nome>.md` (sem sobrescrever).
async fn salvar_relatorio(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let nome = d.get("nome").and_then(|v| v.as_str()).unwrap_or("relatorio");
    let limpo: String = nome.chars().map(|c| if c.is_alphanumeric() || "-_".contains(c) { c } else { '-' }).collect();
    let dir = std::path::Path::new(&banc.caminho).join("relatorios");
    std::fs::create_dir_all(&dir).map_err(|e| Erro::Invalido(e.to_string()))?;
    let mut alvo = dir.join(format!("{limpo}.md"));
    let mut n = 2;
    while alvo.exists() {
        alvo = dir.join(format!("{limpo} ({n}).md"));
        n += 1;
    }
    std::fs::write(&alvo, d.get("conteudo").and_then(|v| v.as_str()).unwrap_or("")).map_err(|e| Erro::Invalido(e.to_string()))?;
    Ok(Json(json!({ "caminho": alvo })))
}

/// O hook de um agente avisou (`atelier-mcp hook <evento>`): a tela acende o status do workspace daquele terminal.
async fn evento_do_agente(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let sessao = d.get("sessao").and_then(|v| v.as_u64()).ok_or(Erro::Invalido("falta a sessao".into()))?;
    let estado = d.get("estado").and_then(|v| v.as_str()).unwrap_or("");
    if !["trabalhando", "esperando", "terminou"].contains(&estado) {
        return Err(Erro::Invalido("estado: trabalhando, esperando ou terminou".into()));
    }
    let _ = b.tela.send(json!({ "acao": "agente", "sessao": sessao, "estado": estado }).to_string());
    Ok(Json(json!({ "ok": true })))
}

async fn instalar_hooks(Path(id): Path<String>) -> R {
    Ok(Json(tokio::task::spawn_blocking(move || crate::hooks::aplicar(&id, true)).await.map_err(|e| Erro::Invalido(e.to_string()))??))
}

async fn remover_hooks(Path(id): Path<String>) -> R {
    Ok(Json(tokio::task::spawn_blocking(move || crate::hooks::aplicar(&id, false)).await.map_err(|e| Erro::Invalido(e.to_string()))??))
}

async fn listar_consultas(State(b): State<Banco>) -> R {
    Ok(Json(json!(com_async(&b, crate::consultas::listar).await?)))
}

/// Salva (com `id`, atualiza) uma consulta: `{ id?, nome, sql }`.
async fn salvar_consulta(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let id = d.get("id").and_then(|v| v.as_i64());
    let nome = d.get("nome").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let sql = d.get("sql").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let id = com_async(&b, move |c| crate::consultas::salvar(c, id, &nome, &sql)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "id": id })))
}

async fn apagar_consulta(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    com_async(&b, move |c| crate::consultas::apagar(c, id)).await?;
    notificar_sync_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

/// Roda um SQL só de leitura: `{ sql }` → colunas e linhas.
async fn rodar_consulta(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let sql = d.get("sql").and_then(|v| v.as_str()).unwrap_or("").to_string();
    Ok(Json(com_async(&b, move |c| crate::consultas::rodar(c, &sql)).await?))
}

/// A lista ao vivo de dentro do texto (bloco `atelier-lista`): `codigo` é o documento onde ela está ("este") e
/// `config` vem com nomes (tipos, relacao, ordenar), como o bloco escreve. O mesmo motor da lista dinâmica.
async fn lista_no_texto(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let codigo = d.get("codigo").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let config = d.get("config").cloned().unwrap_or(json!({}));
    let itens = com_async(&b, move |c| {
        let cfg = db::config_de_lista(c, &config)?;
        db::lista_dinamica(c, &codigo, &cfg)
    }).await?;
    Ok(Json(json!(itens)))
}

/// Abre um arquivo no programa padrão do sistema.
async fn abrir_arquivo(Json(d): Json<Value>) -> R {
    let caminho = d.get("caminho").and_then(|v| v.as_str()).unwrap_or("");
    let p = std::path::Path::new(caminho);
    if !p.is_absolute() || !p.exists() {
        return Err(Erro::Invalido("arquivo não encontrado".into()));
    }
    let r = if cfg!(windows) {
        std::process::Command::new("explorer").arg(p).spawn()
    } else {
        crate::sistema::ambiente_limpo(&mut std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" })).arg(p).spawn()
    };
    r.map_err(|e| Erro::Invalido(format!("não consegui abrir: {e}")))?;
    Ok(Json(json!({ "ok": true })))
}

/// Abre um endereço (http, https, mailto) no navegador do sistema. Pelo núcleo, e não pelo plugin do Tauri, porque
/// no AppImage o `xdg-open` precisa do ambiente do sistema (com o da imagem, ele não abria nada: ver
/// `sistema::ajustes_de_ambiente`).
async fn abrir_url(Json(d): Json<Value>) -> R {
    let url = d.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
    let minusc = url.to_lowercase();
    if !["http://", "https://", "mailto:"].iter().any(|p| minusc.starts_with(p)) || url.chars().any(|c| c.is_control()) {
        return Err(Erro::Invalido("só abro endereço http, https ou mailto".into()));
    }
    let r = if cfg!(windows) {
        std::process::Command::new("explorer").arg(url).spawn()
    } else {
        crate::sistema::ambiente_limpo(&mut std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" })).arg(url).spawn()
    };
    r.map_err(|e| Erro::Invalido(format!("não consegui abrir o navegador: {e}")))?;
    Ok(Json(json!({ "ok": true })))
}

/// Aba de site: o endereço proíbe ser aberto num `<iframe>`? (`site.rs`; erro de rede nunca bloqueia)
async fn verificar_site(Query(q): Query<std::collections::HashMap<String, String>>) -> R {
    let url = q.get("url").map(|u| u.trim().to_string()).unwrap_or_default();
    if !crate::site::url_valida(&url) {
        return Err(Erro::Invalido("só verifico endereço http ou https".into()));
    }
    let r = tokio::task::spawn_blocking(move || crate::site::verificar(&url))
        .await
        .unwrap_or_else(|_| json!({ "bloqueado": false, "motivo": null, "url_final": null }));
    Ok(Json(r))
}

/// Cria a pasta de trabalho do item dentro da bancada aberta.
async fn criar_pasta(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let banc_caminho = banc.caminho.clone();
    let banc_nome = banc.nome.clone();
    let caminho = com_async(&b, move |c| crate::pastas::criar(c, std::path::Path::new(&banc_caminho), &banc_nome, id, "Paulo")).await?;
    notificar_sync_caminho(&b, &banc.caminho);
    Ok(Json(json!({ "pasta": caminho })))
}

/// Cold storage (ver `aposentar`): o que a tela mostra antes de arquivar o workspace (tamanho, arquivos grandes).
async fn analisar_aposentar(State(b): State<Banco>, Path(id): Path<i64>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let banc_caminho = banc.caminho.clone();
    let r = com_async(&b, move |c| crate::aposentar::analisar(c, std::path::Path::new(&banc_caminho), id)).await?;
    Ok(Json(r))
}

/// Compacta a pasta do documento em `<bancada>/aposentados/`; `remover` vai para a Lixeira.
async fn aposentar(State(b): State<Banco>, Path(id): Path<i64>, Json(d): Json<Value>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let remover: Vec<String> = d.get("remover").and_then(|v| v.as_array()).map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let banc_caminho = banc.caminho.clone();
    let r = com_async(&b, move |c| crate::aposentar::aposentar(c, std::path::Path::new(&banc_caminho), id, &remover, "Paulo")).await?;
    notificar_sync_caminho(&b, &banc.caminho);
    Ok(Json(r))
}

/// Descompacta a pasta de volta (ao reabrir o workspace), hidratando `aposentados/<nome>.zip`
/// via Lazy Load P0 quando ainda estiver apenas remoto/baixando em `sync_arquivos`.
async fn restaurar_pasta(State(b): State<Banco>, Path(id): Path<i64>) -> Response {
    let banc = match b.workspace_ativo() {
        Some(bc) => bc,
        None => return Erro::Invalido("nenhum workspace aberto".into()).into_response(),
    };
    let raiz = std::path::PathBuf::from(&banc.caminho);

    let raiz_zip = raiz.clone();
    let zip_info = match com_async(&b, move |c| crate::aposentar::zip_relativo_do_item(c, &raiz_zip, id)).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    if let Some((zip_abs, zip_rel)) = zip_info
        && !zip_abs.is_file()
    {
        let zip_rel_consulta = zip_rel.clone();
        let no_manifesto = com_async(&b, move |c| {
            crate::sync::arquivos::buscar_ativo_por_caminho(c, &zip_rel_consulta)
        })
        .await
        .ok()
        .flatten()
        .is_some();
        if no_manifesto {
            match crate::explorador::hidratar_relativo_lazy(&b, &raiz, &zip_rel, None).await {
                Ok(crate::explorador::ResultadoLazy::Local(_)) => {}
                Ok(crate::explorador::ResultadoLazy::Aceito202(payload)) => {
                    return crate::explorador::resposta_202(payload);
                }
                Err(e) => return e.into_response(),
            }
        }
    }

    let raiz_rest = raiz.clone();
    match com_async(&b, move |c| crate::aposentar::restaurar(c, &raiz_rest, id, "Paulo")).await {
        Ok(r) => {
            notificar_sync_caminho(&b, &banc.caminho);
            Json(r).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// Procura texto no conteúdo aposentado (nome e dentro dos arquivos de texto), sem descompactar.
async fn buscar_aposentados(State(b): State<Banco>, Query(q): Query<std::collections::HashMap<String, String>>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let texto = q.get("q").cloned().unwrap_or_default();
    let limite = q.get("limite").and_then(|l| l.parse().ok()).unwrap_or(100);
    let r = tokio::task::spawn_blocking(move || crate::aposentar::buscar(std::path::Path::new(&banc.caminho), &texto, limite))
        .await
        .map_err(|e| Erro::Invalido(e.to_string()))??;
    Ok(Json(r))
}

/// `GET /api/explorar?caminho=<pasta>` → entradas da pasta mescladas com o manifesto `sync_arquivos`.
async fn explorar_pasta(
    State(b): State<Banco>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> R {
    let raiz = crate::explorador::raiz(&b)?;
    let caminho = q
        .get("caminho")
        .filter(|c| !c.trim().is_empty())
        .cloned()
        .ok_or_else(|| Erro::Invalido("informe o caminho".into()))?;
    let raiz_exp = raiz.clone();
    let r = com_async(&b, move |c| crate::explorador::explorar_com_manifesto(&raiz_exp, &caminho, Some(c))).await?;
    if let Some(dir_resolvido) = r.get("caminho").and_then(|v| v.as_str())
        && let Some(pref) =
            prefixo_relativo_no_workspace(&raiz, std::path::Path::new(dir_resolvido))
        && (pref.starts_with("itens/") || pref.starts_with("conversas/"))
    {
        priorizar_pasta_p0_em_background(&b, &raiz.to_string_lossy(), &pref);
    }
    Ok(Json(r))
}

/// Abre a pasta no gerenciador de arquivos (Explorer no Windows, xdg-open no Linux); cria se não existir.
async fn abrir_pasta(Json(d): Json<Value>) -> R {
    let caminho = d.get("caminho").and_then(|v| v.as_str()).unwrap_or("").trim();
    if caminho.is_empty() {
        return Err(Erro::Invalido("caminho vazio".into()));
    }
    let p = std::path::Path::new(caminho);
    if !p.is_absolute() {
        return Err(Erro::Invalido("use um caminho absoluto".into()));
    }
    std::fs::create_dir_all(p).map_err(|e| Erro::Invalido(format!("não consegui criar a pasta: {e}")))?;
    let com = d.get("com").and_then(|v| v.as_str()).unwrap_or("arquivos");
    // "app:claude", "app:codex"...: um agente com janela própria, fora do atelier (ver `apps`)
    if let Some(app) = com.strip_prefix("app:") {
        let foi = crate::apps::abrir(app, p).map_err(|e| Erro::Invalido(format!("não consegui abrir ({app}): {e}")))?;
        return Ok(Json(json!({ "ok": true, "pasta": foi })));
    }
    abrir_com(com, p).map_err(|e| Erro::Invalido(format!("não consegui abrir ({com}): {e}")))?;
    Ok(Json(json!({ "ok": true })))
}

/// Abre a pasta no gerenciador de arquivos, no VS Code ou num terminal do sistema.
fn abrir_com(com: &str, p: &std::path::Path) -> std::io::Result<()> {
    use std::process::Command;
    let tem = crate::integracoes::no_path;
    let mut c = match (com, cfg!(windows)) {
        ("vscode", true) => {
            let mut c = Command::new("cmd");
            c.args(["/C", "code"]).arg(p);
            c
        }
        ("vscode", false) => {
            let mut c = Command::new("code");
            c.arg(p);
            c
        }
        ("terminal", true) if tem("wt") => {
            let mut c = Command::new("wt");
            c.arg("-d").arg(p);
            c
        }
        ("terminal", true) => {
            let shell = if tem("pwsh") { "pwsh" } else { "powershell" };
            let mut c = Command::new("cmd");
            c.args(["/C", "start", "", shell, "-NoExit"]);
            c
        }
        ("terminal", false) => {
            let candidatos: [(&str, &[&str]); 6] = [
                ("x-terminal-emulator", &[]),
                ("gnome-terminal", &[]),
                ("konsole", &[]),
                ("xfce4-terminal", &[]),
                ("kitty", &[]),
                ("alacritty", &[]),
            ];
            let (bin, args) = candidatos.iter().find(|(b, _)| tem(b)).copied().unwrap_or(("xterm", &[]));
            let mut c = Command::new(bin);
            c.args(args);
            c
        }
        _ => {
            let abridor = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            let mut c = Command::new(abridor);
            c.arg(p);
            c
        }
    };
    c.current_dir(p);
    crate::sistema::ambiente_limpo(&mut c);
    #[cfg(windows)]
    if com == "vscode" {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // sem janela de console piscando
    }
    c.spawn().map(|_| ())
}

// ---------- workspaces ----------

fn cfg_de(b: &Banco) -> std::sync::RwLockWriteGuard<'_, Config> {
    b.cfg.write().unwrap_or_else(|e| e.into_inner())
}

fn caminho_de(d: &Value) -> db::Res<String> {
    d.get("caminho")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or(Erro::Invalido("informe o caminho do workspace".into()))
}

async fn workspaces(State(b): State<Banco>, headers: HeaderMap) -> Response {
    resposta_workspaces(&b, &headers, "workspaces")
}

async fn workspaces_legados(State(b): State<Banco>, headers: HeaderMap) -> Response {
    resposta_workspaces(&b, &headers, "bancadas")
}

fn resposta_workspaces(b: &Banco, headers: &HeaderMap, chave: &str) -> Response {
    let valor = lista_workspaces(b, chave);
    let hash = blake3::hash(valor.to_string().as_bytes()).to_hex();
    let etag = format!(r#""w-{}""#, &hash[..16]);
    let mut resposta = if if_none_match_coincide(headers, Some(&etag)) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Json(valor).into_response()
    };
    let h = resposta.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    h.insert(header::ETAG, HeaderValue::from_str(&etag).expect("ETag local"));
    let ws_header = b
        .workspace_ativo()
        .map(|w| codificar_workspace(&w.caminho))
        .unwrap_or_else(|| "global".into());
    if let Ok(v) = HeaderValue::from_str(&ws_header) {
        h.insert("x-atelier-workspace", v);
    }
    resposta
}

fn lista_workspaces(b: &Banco, chave: &str) -> Value {
    let cfg = b.cfg.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "ativa": cfg.ativa(),
        (chave): cfg.workspaces,
        "sugestao": workspace::raiz_sugerida(),
        "pasta_atelier": workspace::pasta_atelier(),
        "separador": std::path::MAIN_SEPARATOR.to_string(),
    })
}

// a CLI do Claude e a escrita de arquivos bloqueiam: fora do runtime assíncrono
async fn instalar_integracao(Path(id): Path<String>) -> R {
    let r = tokio::task::spawn_blocking(move || crate::integracoes::aplicar(&id, true))
        .await
        .map_err(|e| Erro::Invalido(e.to_string()))??;
    Ok(Json(r))
}

async fn remover_integracao(Path(id): Path<String>) -> R {
    let r = tokio::task::spawn_blocking(move || crate::integracoes::aplicar(&id, false))
        .await
        .map_err(|e| Erro::Invalido(e.to_string()))??;
    Ok(Json(r))
}

/// Grava um relatório exportado: `{ "nome": "...", "ext": "md|html|csv|xlsx|json", "texto": "..." | "planilha": {...},
/// "destino": "<caminho escolhido>" }`. Sem destino, vai para `<bancada>/relatorios/` (sem sobrescrever).
async fn exportar(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let ext = d.get("ext").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let alvo = match d.get("destino").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            let p = std::path::PathBuf::from(p);
            if !p.is_absolute() {
                return Err(Erro::Invalido("destino precisa ser um caminho completo".into()));
            }
            p
        }
        None => {
            let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
            let nome = d.get("nome").and_then(|v| v.as_str()).unwrap_or("relatorio");
            crate::exportar::livre_em(&std::path::Path::new(&banc.caminho).join("relatorios"), nome, &ext)
        }
    };
    let a = alvo.clone();
    tokio::task::spawn_blocking(move || crate::exportar::gravar(&a, &d)).await.map_err(|e| Erro::Invalido(e.to_string()))??;
    Ok(Json(json!({ "caminho": alvo })))
}

/// Ações que a tela entende (o MCP `tela` e o Comando do app usam esta lista).
pub const ACOES_TELA: &str = "abrir (codigo | visao | pasta | arquivo | url | lixeira | tipo | lista), bancada, fechar_bancada, renomear_bancada, pedir_workspace, \
visao_geral, dividir, esconder_direita, mostrar_direita, juntar, modo, fechar, fixar, desafixar, expandir, focar, terminal, explorador_sistema, barra_lateral, tema, zoom, configuracoes, \
busca, recarregar, filtrar, destacar, estado";

/// Pedido para a tela do app. `lado: "esquerda" | "direita"` escolhe a metade do painel (a direita nasce se o painel
/// não está dividido); `ao_lado: true` abre numa janela nova em vez de trocar a atual. A tela faz; aqui só se confere
/// e se traduz (código → id, nome → id, item → pasta).
/// Erros da interface (a tela que quebrou), em `~/atelier/erros.log`: para achar a causa depois. Passando de 1 MB, o
/// arquivo recomeça (o antigo vira `erros.log.1`).
async fn gravar_log(Json(d): Json<Value>) -> R {
    use std::io::Write;
    let caminho = crate::workspace::pasta_atelier().join("erros.log");
    if std::fs::metadata(&caminho).map(|m| m.len() > 1_048_576).unwrap_or(false) {
        let _ = std::fs::rename(&caminho, caminho.with_extension("log.1"));
    }
    let agora = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let txt = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let linha = format!("[{agora}] {} ({})
{}
{}

", txt("erro"), txt("onde"), txt("pilha"), txt("componentes"));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&caminho) {
        let _ = f.write_all(linha.as_bytes());
    }
    Ok(Json(json!({ "ok": true, "arquivo": caminho })))
}

async fn tela(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let acao = match d.get("acao").and_then(Value::as_str).unwrap_or("") {
        "workspace" => "bancada",
        "fechar_workspace" => "fechar_bancada",
        "renomear_workspace" => "renomear_bancada",
        "pedir_bancada" => "pedir_workspace",
        acao => acao,
    };
    let txt = |k: &str| d.get(k).and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let sim = |k: &str| d.get(k).and_then(|v| v.as_bool());
    let mut ev = json!({ "acao": acao, "ao_lado": sim("ao_lado").unwrap_or(false) });
    // o terminal do agente que pediu (o MCP manda o seu): a tela faz na bancada dele, não no que está à vista
    if let Some(s) = d.get("sessao").and_then(|v| v.as_u64()) {
        ev["sessao"] = json!(s);
    }
    match txt("lado").as_deref() {
        Some("esquerda") => ev["metade"] = json!(0),
        Some("direita") => ev["metade"] = json!(1),
        Some(outro) => return Err(Erro::Invalido(format!("lado: esquerda ou direita (veio {outro})"))),
        None => {}
    }
    // painel: 0, 1... (o mesmo número que o "estado" mostra); vale mais que o lado
    if let Some(n) = d.get("painel").and_then(|v| v.as_u64()) {
        if n > 1 {
            return Err(Erro::Invalido(format!("painel: 0 ou 1 (veio {n}); por enquanto o painel se divide em dois")));
        }
        ev["metade"] = json!(n);
    }
    let banc = || b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()));
    match acao {
        "abrir" => {
            if let Some(c) = txt("pasta") {
                let (raiz, titulo) = pasta_do_item(&b, &c).await?;
                ev["rota"] = json!({ "v": "pastas", "raiz": raiz, "titulo": titulo });
            } else if let Some(u) = txt("url") {
                // site: aba dentro do atelier (com botão para o navegador do sistema); arquivo local vai como arquivo
                let u = u.trim().to_string();
                if !(u.starts_with("http://") || u.starts_with("https://")) {
                    return Err(Erro::Invalido(format!("url precisa começar com http:// ou https:// (arquivo do computador: use `arquivo`): {u}")));
                }
                ev["rota"] = json!({ "v": "site", "url": u });
            } else if let Some(arq) = txt("arquivo") {
                let p = std::path::Path::new(&arq);
                if !p.is_absolute() || !p.is_file() {
                    return Err(Erro::Invalido(format!("arquivo não encontrado: {arq}")));
                }
                // a tela só mostra arquivo da bancada aberta: recusa aqui, com o motivo, em vez de "ok" e erro na tela
                let raiz = crate::explorador::raiz(&b)?;
                if crate::explorador::dentro(&raiz, p).is_err() {
                    return Err(Erro::Invalido(format!(
                        "o atelier só abre arquivos de dentro do workspace aberto ({}). Traga o arquivo para a pasta de um documento (trazer_arquivos) e abra de lá: {arq}",
                        raiz.display()
                    )));
                }
                let raiz = p.parent().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                let nome = p.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                ev["rota"] = json!({ "v": "arquivos", "raiz": raiz, "arquivo": arq, "titulo": nome });
            } else if let Some(c) = txt("codigo") {
                let id = com_async(&b, move |c2| db::id_por_codigo(c2, &c)).await?;
                ev["rota"] = json!({ "v": "item", "id": id });
            } else if let Some(nome) = txt("visao") {
                let vs = com_async(&b, db::listar_visoes).await?;
                let v = vs
                    .iter()
                    .find(|v| v.nome.to_lowercase() == nome.to_lowercase())
                    .ok_or_else(|| Erro::NaoEncontrado(format!("visão \"{nome}\" (visões: {})", vs.iter().map(|v| v.nome.as_str()).collect::<Vec<_>>().join(", "))))?;
                ev["rota"] = json!({ "v": "visao", "id": v.id });
            } else if let Some(nome) = txt("tipo") {
                let esq = com_async(&b, db::esquema).await?;
                let t = esq["tipos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|t| t["nome"].as_str().is_some_and(|n| n.to_lowercase() == nome.to_lowercase()))
                    .ok_or_else(|| Erro::NaoEncontrado(format!("tipo \"{nome}\"")))?;
                ev["rota"] = json!({ "v": "tipo", "id": t["id"] });
            } else if sim("lixeira") == Some(true) {
                ev["rota"] = json!({ "v": "lixeira" });
            } else if let Some(l) = d.get("lista").filter(|v| v.is_object()) {
                // lista avulsa: abre como visão sem salvar (o MCP já traduziu nomes para ids)
                ev["rota"] = json!({ "v": "consulta", "titulo": l.get("titulo").and_then(|v| v.as_str()).unwrap_or("Lista"),
                    "icone": l.get("icone").and_then(|v| v.as_str()).unwrap_or("🔗"), "filtro": l.get("filtro").cloned().unwrap_or(json!({})), "config": l.get("config").cloned().unwrap_or(json!({})),
                    "layout": l.get("layout").and_then(|v| v.as_str()).unwrap_or("tabela") });
            } else {
                return Err(Erro::Invalido("abrir: informe codigo (documento), visao, tipo (a configuração dele), pasta (código do documento), arquivo (caminho), lista (temporária) ou lixeira: true".into()));
            }
        }
        // Bancada do documento (codigo) ou geral (sem codigo). Fechar suspende os terminais.
        "bancada" | "fechar_bancada" | "renomear_bancada" => {
            if let Some(c) = txt("codigo") {
                let it = com_async(&b, move |c2| db::id_por_codigo(c2, &c).and_then(|id| db::ler_item(c2, id))).await?;
                ev["item"] = json!({ "id": it.id, "titulo": it.titulo });
            }
            // renomear: nome vazio volta ao título do documento
            if acao == "renomear_bancada" {
                ev["nome"] = json!(d.get("nome").and_then(|v| v.as_str()).unwrap_or("").trim());
            }
        }
        "modo" => {
            let m = txt("modo").unwrap_or_default();
            if !["abas", "tile", "fita"].contains(&m.as_str()) {
                return Err(Erro::Invalido("modo: abas, tile ou fita".into()));
            }
            ev["modo"] = json!(m);
        }
        // fechar: "atual" (padrão), "todas" ou parte do título da janela
        "fechar" => ev["janela"] = json!(txt("janela").unwrap_or("atual".into())),
        // fixar/desafixar (alfinete) e expandir: a janela pelo id do "estado" ou a atual
        "fixar" | "desafixar" | "expandir" => ev["janela"] = json!(txt("janela").unwrap_or("atual".into())),
        // focar: a janela pelo id (do "estado") ou o painel/lado
        "focar" => {
            if let Some(j) = txt("janela") {
                ev["janela"] = json!(j);
            } else if ev.get("metade").is_none() {
                return Err(Erro::Invalido("focar: informe janela (id do estado), painel (0, 1) ou lado".into()));
            }
        }
        // Terminal ou agente: na pasta do documento, na raiz do workspace ou na pasta da bancada aberta.
        "terminal" => {
            if let Some(c) = txt("codigo") {
                let (raiz, titulo) = pasta_do_item(&b, &c).await?;
                ev["cwd"] = json!(raiz);
                ev["titulo"] = json!(titulo);
            } else if sim("raiz") == Some(true) || sim("bancada") == Some(true) {
                ev["cwd"] = json!(banc()?.caminho);
            }
            ev["programa"] = json!(txt("programa"));
            ev["shell"] = json!(txt("shell"));
        }
        // o Explorer do Windows (ou o gerenciador do Linux) na pasta do item ou da bancada: feito aqui mesmo
        "explorador_sistema" => {
            let pasta = match txt("codigo") {
                Some(c) => pasta_do_item(&b, &c).await?.0,
                None => banc()?.caminho,
            };
            let p = std::path::Path::new(&pasta);
            // app = claude|codex|deepseek|cursor|goose|opencode: abre o agente com janela própria na pasta, em vez do Explorer
            if let Some(app) = txt("app") {
                let foi = crate::apps::abrir(&app, p).map_err(Erro::Invalido)?;
                return Ok(Json(json!({ "ok": true, "pasta": pasta, "app": app, "pasta_foi_junto": foi })));
            }
            abrir_com("arquivos", p).map_err(|e| Erro::Invalido(e.to_string()))?;
            return Ok(Json(json!({ "ok": true, "pasta": pasta })));
        }
        "barra_lateral" => ev["mostrar"] = json!(sim("mostrar").unwrap_or(true)),
        "tema" => {
            let t = txt("tema").unwrap_or_default();
            if !crate::temas::existe(&t) {
                let nomes: Vec<String> = crate::temas::listar().iter().filter_map(|x| x["id"].as_str().map(String::from)).collect();
                return Err(Erro::Invalido(format!("tema \"{t}\" não existe (claro, escuro, nord, {})", nomes.join(", "))));
            }
            ev["tema"] = json!(t);
        }
        "zoom" => ev["zoom"] = json!(d.get("zoom").and_then(|v| v.as_u64()).unwrap_or(100).clamp(80, 160)),
        // aparencia, geral, bancadas, integracoes, editor, atalhos, automacao (do app) · bancada, tipos (da bancada)
        "configuracoes" => ev["secao"] = json!(txt("secao").unwrap_or("aparencia".into())),
        "busca" => ev["texto"] = json!(txt("texto").unwrap_or_default()),
        "destacar" => ev["codigo"] = json!(txt("codigo").ok_or(Erro::Invalido("destacar: informe codigo".into()))?.trim_start_matches('#').to_lowercase()),
        "filtrar" => ev["texto"] = json!(txt("texto").unwrap_or_default()),
        // o que está na tela agora (a tela manda a cada mudança)
        "estado" => {
            let e = b.tela_estado.lock().unwrap_or_else(|e| e.into_inner()).get(&b.chave_da_tela()).cloned().unwrap_or_default();
            if e.is_empty() {
                return Ok(Json(json!({ "ok": false, "estado": "o app não informou a tela (está aberto?)" })));
            }
            // a tela só conhece o id do documento; o agente usa o código
            let e_cl = e.clone();
            let e = com_async(&b, move |c| Ok(codigos_no_estado(c, &e_cl))).await.unwrap_or(e);
            return Ok(Json(json!({ "ok": true, "estado": e })));
        }
        // o agente pediu para trocar de bancada: a tela pergunta ao Paulo
        "pedir_workspace" => {
            ev["caminho"] = json!(txt("caminho").ok_or(Erro::Invalido("pedir_workspace: informe o caminho".into()))?);
            ev["nome"] = json!(txt("nome").unwrap_or_default());
        }
        "recarregar" | "dividir" | "esconder_direita" | "mostrar_direita" | "juntar" | "visao_geral" => {}
        outro => return Err(Erro::Invalido(format!("ação desconhecida: {outro} (ações: {ACOES_TELA}). Se for algo que a tela devia saber fazer, registre com nao_consigo."))),
    }
    // só a janela desta bancada faz (as outras ignoram)
    ev["bancada"] = json!(b.chave_da_tela());
    let telas = b.tela.send(ev.to_string()).unwrap_or(0);
    Ok(Json(json!({ "ok": telas > 0, "telas": telas })))
}

/// Pasta do item (criada no padrão, se ainda não tem), com o título dele.
async fn pasta_do_item(b: &Banco, codigo: &str) -> Result<(String, String), Erro> {
    let bc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let codigo = codigo.to_string();
    com_async(b, move |c2| {
        let id = db::id_por_codigo(c2, &codigo)?;
        let raiz = crate::pastas::criar(c2, std::path::Path::new(&bc.caminho), &bc.nome, id, "Agente")?;
        Ok((raiz, db::ler_item(c2, id)?.titulo))
    }).await
}

/// "documento (id 54)" vira "documento #a3f9c21" no estado da tela.
fn codigos_no_estado(c: &rusqlite::Connection, e: &str) -> String {
    let mut saida = String::with_capacity(e.len());
    let mut resto = e;
    while let Some(i) = resto.find("documento (id ") {
        saida.push_str(&resto[..i]);
        let depois = &resto[i + "documento (id ".len()..];
        let fim = depois.find(')').unwrap_or(0);
        let codigo: Option<String> = depois[..fim].parse::<i64>().ok().and_then(|id| {
            c.query_row("SELECT codigo FROM itens WHERE id = ?", [id], |r| r.get::<_, Option<String>>(0)).ok().flatten()
        });
        match codigo {
            Some(cod) => {
                saida.push_str(&format!("documento #{cod}"));
                resto = &depois[fim + 1..];
            }
            None => {
                saida.push_str("documento (id ");
                resto = depois;
            }
        }
    }
    saida.push_str(resto);
    saida
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TipoAbaTela {
    Documento,
    Conversa,
    Terminal,
    Visao,
    Mapa,
    Arquivo,
    Outro,
}

impl TipoAbaTela {
    /// O nome do fio (`snake_case`), usado em `aba_id` (`"{tipo}:{ref_id}"`).
    pub fn nome_fio(self) -> &'static str {
        match self {
            Self::Documento => "documento",
            Self::Conversa => "conversa",
            Self::Terminal => "terminal",
            Self::Visao => "visao",
            Self::Mapa => "mapa",
            Self::Arquivo => "arquivo",
            Self::Outro => "outro",
        }
    }
}

fn zero_u32(n: &u32) -> bool {
    *n == 0
}

/// Uma aba da bancada. Os campos depois de `ativa` são aditivos (`mesas_v2`): a tela do Desktop não os manda e o
/// servidor os preenche ao listar; ausentes no fio quando vazios, para o APK antigo não ver diferença.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct AbaAbertaTela {
    pub tipo: TipoAbaTela,
    pub titulo: String,
    pub ref_id: String,
    pub ativa: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aba_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_codigo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversa_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agente: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub em_andamento: bool,
    #[serde(default, skip_serializing_if = "zero_u32")]
    pub pendencias: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arquivo_caminho: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arquivo_legivel: Option<bool>,
    /// Caminho real local da aba de arquivo enviado pelo Desktop em `POST /api/tela`.
    /// Mantido apenas em memória no servidor para `origem = "aba_bancada"` e nunca serializado no fio.
    #[serde(default, skip_serializing)]
    pub arquivo_real: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct MesaAbertaTela {
    pub chave: String,
    pub titulo: String,
    pub doc_codigo: Option<String>,
    pub ativa: bool,
    pub abas: Vec<AbaAbertaTela>,
}

#[derive(Default)]
struct TelaEstruturada {
    janelas: std::collections::HashSet<uuid::Uuid>,
    por_workspace: std::collections::HashMap<String, (Option<uuid::Uuid>, Vec<MesaAbertaTela>)>,
    /// A última foto não vazia de cada Workspace (RFC 3339 + bancadas). Sobrevive ao fechar a janela e ao trocar
    /// de Workspace: o Companion a mostra como "última foto" quando a tela não está ao vivo.
    #[cfg_attr(not(feature = "rede"), allow(dead_code))]
    ultima_foto: std::collections::HashMap<String, (String, Vec<MesaAbertaTela>)>,
}

fn tela_estruturado() -> &'static Mutex<TelaEstruturada> {
    static TELA: OnceLock<Mutex<TelaEstruturada>> = OnceLock::new();
    TELA.get_or_init(Mutex::default)
}

#[cfg(feature = "rede")]
pub(crate) fn mesas_abertas_na_tela(caminho: &str) -> Vec<MesaAbertaTela> {
    let Some(raiz) = crate::terminal::caminho_canonico(caminho) else { return Vec::new() };
    tela_estruturado().lock().unwrap_or_else(|e| e.into_inner())
        .por_workspace.get(&raiz).map(|(_, mesas)| mesas.clone()).unwrap_or_default()
}

/// A foto ao vivo da tela deste Workspace (`None` = nenhuma janela mostrando) com a hora em que foi tirada.
#[cfg(feature = "rede")]
pub(crate) fn foto_viva_da_tela(caminho: &str) -> Option<(String, Vec<MesaAbertaTela>)> {
    let raiz = crate::terminal::caminho_canonico(caminho)?;
    let tela = tela_estruturado().lock().unwrap_or_else(|e| e.into_inner());
    let (_, mesas) = tela.por_workspace.get(&raiz)?;
    let em = tela
        .ultima_foto
        .get(&raiz)
        .map_or_else(agora_rfc3339, |(em, _)| em.clone());
    Some((em, mesas.clone()))
}

/// A última foto não vazia que a tela mandou deste Workspace, mesmo depois de a janela fechar.
#[cfg(feature = "rede")]
pub(crate) fn ultima_foto_da_tela(caminho: &str) -> Option<(String, Vec<MesaAbertaTela>)> {
    let raiz = crate::terminal::caminho_canonico(caminho)?;
    tela_estruturado()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ultima_foto
        .get(&raiz)
        .cloned()
}

/// Esquece a foto da tela (viva e a última) de um Workspace removido ou esquecido neste PC: o Companion não deve
/// mais ver bancadas de um Workspace que já não existe aqui.
#[cfg(feature = "rede")]
pub(crate) fn esquecer_foto_da_tela(caminho: &str) {
    let raiz = crate::terminal::caminho_canonico(caminho);
    let mut tela = tela_estruturado().lock().unwrap_or_else(|e| e.into_inner());
    let casa = |k: &String| {
        raiz.as_deref() == Some(k.as_str()) || workspace::mesmo_caminho(k, caminho)
    };
    tela.ultima_foto.retain(|k, _| !casa(k));
    tela.por_workspace.retain(|k, _| !casa(k));
}

#[cfg(all(test, feature = "rede"))]
pub(crate) fn registrar_foto_tela_para_teste(caminho: &str, mesas: Vec<MesaAbertaTela>) {
    let Some(raiz) = crate::terminal::caminho_canonico(caminho) else { return };
    let mut tela = tela_estruturado().lock().unwrap_or_else(|e| e.into_inner());
    tela.ultima_foto.insert(raiz.clone(), (agora_rfc3339(), mesas.clone()));
    tela.por_workspace.insert(raiz, (None, mesas));
}

fn agora_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// O snapshot de uma janela sai junto com o WebSocket de eventos dela.
struct JanelaTela(uuid::Uuid);

impl Drop for JanelaTela {
    fn drop(&mut self) {
        let mut tela = tela_estruturado().lock().unwrap_or_else(|e| e.into_inner());
        tela.janelas.remove(&self.0);
        tela.por_workspace.retain(|_, (janela, _)| *janela != Some(self.0));
    }
}

/// A tela conta o que está mostrando para o agente e para o Companion.
async fn tela_estado(State(b): State<Banco>, Json(mut d): Json<Value>) -> R {
    if let Some(estruturado) = d.as_object_mut().and_then(|d| d.remove("estruturado"))
        && let Some(raiz) = b.workspace_ativo().and_then(|w| crate::terminal::caminho_canonico(&w.caminho))
    {
        let mesas: Vec<MesaAbertaTela> = serde_json::from_value(estruturado)
            .map_err(|e| Erro::Invalido(format!("estado estruturado da tela inválido: {e}")))?;
        let janela = d["janela"].as_str().and_then(|id| uuid::Uuid::parse_str(id).ok());
        let mut tela = tela_estruturado().lock().unwrap_or_else(|e| e.into_inner());
        if janela.is_none_or(|id| tela.janelas.contains(&id)) {
            if janela.is_some() {
                // A janela principal pode trocar de Workspace mantendo o mesmo WebSocket.
                tela.por_workspace.retain(|_, (dona, _)| *dona != janela);
            }
            if !mesas.is_empty() {
                tela.ultima_foto.insert(raiz.clone(), (agora_rfc3339(), mesas.clone()));
            }
            tela.por_workspace.insert(raiz, (janela, mesas));
        }
    }
    let chave = b.chave_da_tela();
    b.tela_estado.lock().unwrap_or_else(|e| e.into_inner()).insert(chave, d.get("texto").and_then(|v| v.as_str()).unwrap_or("").to_string());
    Ok(Json(json!({ "ok": true })))
}

/// Onde estão os pedidos anotados e quais ainda estão em aberto (`- [ ]`).
async fn pedidos() -> R {
    let (arq, itens) = workspace::pedidos_abertos();
    Ok(Json(json!({ "arquivo": arq, "existe": arq.exists(), "abertos": itens.len(), "itens": itens })))
}

/// O repositório do atelier, público: para onde vão os pedidos que o usuário manda como issue.
const REPO: &str = "dunebuddy/atelier";

/// Um pedido anotado vira issue, com o `gh` da máquina. Só pela tela: o repositório é público e o texto passa pelo
/// usuário antes. Sem `gh` ou sem rede, o pedido continua no arquivo.
async fn pedido_vira_issue(headers: axum::http::HeaderMap, Json(d): Json<Value>) -> R {
    use tokio::io::AsyncWriteExt;
    if !crate::terminal::origem_permitida(headers.get("origin").and_then(|v| v.to_str().ok()).unwrap_or("")) {
        return Err(Erro::Invalido("só o usuário manda um pedido para o GitHub, pela tela do atelier".into()));
    }
    let campo = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let (linha, titulo, corpo) = (campo("linha"), campo("titulo"), campo("corpo"));
    if titulo.is_empty() || corpo.is_empty() {
        return Err(Erro::Invalido("a issue precisa de título e de descrição".into()));
    }
    let gh = crate::conversa::agentes::achar("gh").ok_or(Erro::Invalido("não achei o `gh` (GitHub CLI) nesta máquina. O pedido continua anotado.".into()))?;
    let mut c = tokio::process::Command::new(gh);
    crate::sistema::ambiente_limpo_tokio(&mut c);
    c.args(["issue", "create", "--repo", REPO, "--body-file", "-"]).arg(format!("--title={titulo}"));
    c.env("GH_PROMPT_DISABLED", "1").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // sem janela de console piscando
    let mandar = async {
        let mut f = c.spawn()?;
        if let Some(mut e) = f.stdin.take() {
            e.write_all(corpo.as_bytes()).await?;
        }
        f.wait_with_output().await
    };
    let o = tokio::time::timeout(std::time::Duration::from_secs(40), mandar)
        .await
        .map_err(|_| Erro::Invalido("o GitHub não respondeu em 40 s. Antes de mandar de novo, confira se a issue não foi criada.".into()))?
        .map_err(|e| Erro::Invalido(format!("não consegui rodar o gh: {e}")))?;
    let saida = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if !o.status.success() {
        return Err(Erro::Invalido(format!("o GitHub não aceitou: {}. O pedido continua anotado.", String::from_utf8_lossy(&o.stderr).trim())));
    }
    let url = saida.lines().rev().find(|l| l.starts_with("https://")).unwrap_or("").to_string();
    // a issue já existe: não conseguir marcar o arquivo não pode parecer que o envio falhou
    let marcado = workspace::fechar_pedido(&linha, &url).is_ok();
    Ok(Json(json!({ "ok": true, "url": url, "marcado": marcado })))
}

/// O agente não soube fazer algo pelo atelier: anota em `~/atelier/pedidos-ao-atelier.md` e avisa na tela.
async fn falta(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let pedido = d.get("pedido").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let motivo = d.get("motivo").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let agente = d.get("agente").and_then(|v| v.as_str()).unwrap_or("Agente").to_string();
    let arquivo = workspace::anotar_pedido(&pedido, &motivo, &agente)?;
    let _ = b.tela.send(json!({ "acao": "falta", "texto": pedido, "motivo": motivo, "arquivo": arquivo, "agente": agente, "bancada": b.chave_da_tela() }).to_string());
    Ok(Json(json!({ "ok": true, "arquivo": arquivo })))
}

// ---------- cofre de segredos ----------
//
// A tela (Origin do app) lê, cria e mostra valores. O agente (MCP, sem Origin) lista e cria pelo núcleo, e o VALOR
// só por `/api/cofre/pedir`, que pergunta na tela. É um corrimão, não uma muralha: um programa rodando com o seu
// usuário pode, com esforço, ler o que você lê; o que se evita é o agente usar segredo sem você ver e permitir.

fn so_da_tela(headers: &axum::http::HeaderMap) -> Result<(), Erro> {
    let origem = headers.get("origin").and_then(|v| v.to_str().ok()).unwrap_or("");
    if crate::terminal::origem_permitida(origem) {
        Ok(())
    } else {
        Err(Erro::Invalido("o valor de um segredo só sai pela tela do atelier; o agente pede com a ferramenta `segredo` (o Paulo permite na tela)".into()))
    }
}

fn pasta_do_workspace(b: &Banco) -> Result<String, Erro> {
    b.workspace_ativo().map(|x| x.caminho).ok_or(Erro::Invalido("nenhum workspace aberto".into()))
}

fn falhou_tarefa(e: tokio::task::JoinError) -> Erro {
    Erro::Invalido(e.to_string())
}

/// Anota na linha do tempo do documento do segredo (sem o valor, nunca).
async fn anotar_no_documento(b: &Banco, documento: Option<&str>, texto: &str, autor: &str) {
    if let Some(c) = documento {
        let (c, texto, autor) = (c.to_string(), texto.to_string(), autor.to_string());
        let _ = com_async(b, move |conn| db::anotar(conn, db::id_por_codigo(conn, &c)?, &texto, &autor)).await;
    }
}

fn avisar_cofre(b: &Banco) {
    let _ = b.tela.send(json!({ "acao": "cofre-mudou", "bancada": b.chave_da_tela() }).to_string());
}

async fn cofre_listar(State(b): State<Banco>, Query(q): Query<std::collections::HashMap<String, String>>) -> R {
    let banc = pasta_do_workspace(&b)?;
    let mut docs: Option<Vec<String>> = q.get("documentos").map(|d| d.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect());
    // `de=<código>`: os segredos do documento e dos descendentes dele (a cadeia toda)
    if let Some(c) = q.get("de") {
        let c = c.trim().trim_start_matches('#').to_lowercase();
        let c_cl = c.clone();
        let mut l = com_async(&b, move |conn| db::codigos_descendentes(conn, db::id_por_codigo(conn, &c_cl)?)).await?;
        l.insert(0, c);
        docs = Some(l);
    }
    // `familia=<código>`: sobe até o primeiro pai e pega a árvore inteira dele (a família do workspace atual)
    if let Some(c) = q.get("familia") {
        let c_cl = c.clone();
        let l = com_async(&b, move |conn| {
            let raiz = db::raiz_da_familia(conn, db::id_por_codigo(conn, &c_cl)?)?;
            let mut l = db::codigos_descendentes(conn, raiz)?;
            l.insert(0, db::resumo_item(conn, raiz)?.0);
            Ok(l)
        }).await?;
        docs = Some(l);
    }
    let busca = q.get("q").cloned();
    let l = tokio::task::spawn_blocking(move || crate::cofre::listar(&banc, docs.as_deref(), busca.as_deref())).await.map_err(falhou_tarefa)??;
    Ok(Json(json!(l)))
}

/// Ação humana explícita na tela (revelar, criar, trocar valor, apagar): se o Paulo já destrancou o chaveiro do
/// sistema, a tentativa roda na hora, sem esperar o backoff do disjuntor. **Nunca** chamar de rota de polling
/// (listar/ler são recarregados no foco da janela e a cada `cofre-mudou`) nem de chamadas vindas do agente.
fn destravar_cofre_por_acao_humana(headers: &axum::http::HeaderMap) {
    if so_da_tela(headers).is_ok() {
        crate::cofre::liberar_disjuntor_chaveiro();
    }
}

async fn cofre_criar(State(b): State<Banco>, headers: axum::http::HeaderMap, Json(d): Json<Value>) -> R {
    destravar_cofre_por_acao_humana(&headers);
    let banc = pasta_do_workspace(&b)?;
    let banc_sync = banc.clone();
    let t = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let (nome, descricao, chave, valor) = (t("nome"), t("descricao"), t("chave"), t("valor"));
    let doc = Some(t("documento")).filter(|x| !x.trim().is_empty());
    let autor = d.get("autor").and_then(|v| v.as_str()).unwrap_or("Paulo").to_string();
    let (n2, doc2) = (nome.clone(), doc.clone());
    let seg = tokio::task::spawn_blocking(move || {
        let id = crate::cofre::criar(&banc, &n2, &descricao, &chave, &valor, doc2.as_deref())?;
        crate::cofre::ler(&banc, id)
    })
    .await
    .map_err(falhou_tarefa)??;
    anotar_no_documento(&b, doc.as_deref(), "🔒 Segredo guardado no cofre.", &autor).await;
    avisar_cofre(&b);
    #[cfg(feature = "rede")]
    b.rede.notificar_cofre_sujo(std::path::Path::new(&banc_sync));
    #[cfg(not(feature = "rede"))]
    let _ = banc_sync;
    Ok(Json(json!({ "ok": true, "id": seg.id, "uuid": seg.uuid })))
}

/// Exporta a chave do cofre num arquivo protegido por senha (para abrir esta bancada noutro computador). Só pela tela.
async fn cofre_exportar_chave(State(b): State<Banco>, headers: axum::http::HeaderMap, Json(d): Json<Value>) -> R {
    so_da_tela(&headers)?;
    let banc = pasta_do_workspace(&b)?;
    let senha = d.get("senha").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let destino = match d.get("destino").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let nome = b.workspace_ativo().map(|x| x.nome).unwrap_or_else(|| "workspace".into());
            dirs::download_dir().unwrap_or_else(crate::workspace::pasta_atelier).join(format!("cofre-{nome}.chave-atelier"))
        }
    };
    let d2 = destino.clone();
    tokio::task::spawn_blocking(move || crate::cofre::exportar_chave(&banc, &senha, &d2)).await.map_err(falhou_tarefa)??;
    Ok(Json(json!({ "caminho": destino.to_string_lossy() })))
}

/// Passa a usar, no cofre desta bancada, a chave de um arquivo exportado (com a senha dele). Só pela tela.
async fn cofre_importar_chave(State(b): State<Banco>, headers: axum::http::HeaderMap, Json(d): Json<Value>) -> R {
    so_da_tela(&headers)?;
    let banc = pasta_do_workspace(&b)?;
    let senha = d.get("senha").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let origem = std::path::PathBuf::from(d.get("origem").and_then(|v| v.as_str()).unwrap_or(""));
    tokio::task::spawn_blocking(move || crate::cofre::importar_chave(&banc, &senha, &origem)).await.map_err(falhou_tarefa)??;
    avisar_cofre(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn cofre_ler(State(b): State<Banco>, Path(referencia): Path<String>) -> R {
    let banc = pasta_do_workspace(&b)?;
    let s = tokio::task::spawn_blocking(move || crate::cofre::ler_ref(&banc, &referencia)).await.map_err(falhou_tarefa)??;
    Ok(Json(json!(s)))
}

async fn cofre_valor(State(b): State<Banco>, headers: axum::http::HeaderMap, Path(referencia): Path<String>) -> R {
    so_da_tela(&headers)?;
    destravar_cofre_por_acao_humana(&headers);
    let banc = pasta_do_workspace(&b)?;
    let v = tokio::task::spawn_blocking(move || crate::cofre::valor_ref(&banc, &referencia)).await.map_err(falhou_tarefa)??;
    Ok(Json(json!({ "valor": v })))
}

async fn cofre_mudar(State(b): State<Banco>, headers: axum::http::HeaderMap, Path(referencia): Path<String>, Json(d): Json<Value>) -> R {
    // trocar o valor é só pela tela
    let trocou_valor = d.get("valor").is_some();
    if trocou_valor {
        so_da_tela(&headers)?;
        destravar_cofre_por_acao_humana(&headers);
    }
    let banc = pasta_do_workspace(&b)?;
    let banc_sync = banc.clone();
    let (b2, ref2, d2) = (banc.clone(), referencia.clone(), d.clone());
    tokio::task::spawn_blocking(move || crate::cofre::atualizar_ref(&b2, &ref2, &d2)).await.map_err(falhou_tarefa)??;
    if trocou_valor {
        let s = tokio::task::spawn_blocking(move || crate::cofre::ler_ref(&banc, &referencia)).await.map_err(falhou_tarefa)??;
        anotar_no_documento(&b, s.documento.as_deref(), "🔒 Segredo atualizado no cofre.", "Paulo").await;
    }
    avisar_cofre(&b);
    #[cfg(feature = "rede")]
    b.rede.notificar_cofre_sujo(std::path::Path::new(&banc_sync));
    #[cfg(not(feature = "rede"))]
    let _ = banc_sync;
    Ok(Json(json!({ "ok": true })))
}

async fn cofre_apagar(State(b): State<Banco>, headers: axum::http::HeaderMap, Path(referencia): Path<String>) -> R {
    so_da_tela(&headers)?;
    destravar_cofre_por_acao_humana(&headers);
    let banc = pasta_do_workspace(&b)?;
    let banc_sync = banc.clone();
    let (b2, ref2) = (banc.clone(), referencia.clone());
    let s = tokio::task::spawn_blocking(move || crate::cofre::ler_ref(&b2, &ref2)).await.map_err(falhou_tarefa)??;
    tokio::task::spawn_blocking(move || crate::cofre::apagar_ref(&banc, &referencia)).await.map_err(falhou_tarefa)??;
    anotar_no_documento(&b, s.documento.as_deref(), "🔒 Segredo removido do cofre.", "Paulo").await;
    avisar_cofre(&b);
    #[cfg(feature = "rede")]
    b.rede.notificar_cofre_sujo(std::path::Path::new(&banc_sync));
    #[cfg(not(feature = "rede"))]
    let _ = banc_sync;
    Ok(Json(json!({ "ok": true })))
}

fn conta_workspace(c: &str) -> String {
    c.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase()
}

/// O agente pede o valor: se ainda vale uma permissão por tempo para aquele segredo, sai na hora; senão a tela
/// pergunta e este pedido espera a resposta (até 2 minutos). Toda leitura vai para a linha do tempo do documento
/// com texto neutro (jamais grava nome ou valor do segredo em `atelier.db`).
async fn cofre_pedir(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let banc = pasta_do_workspace(&b)?;
    let alvo = d.get("segredo").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let ref_explicita: Option<String> = d
        .get("uuid")
        .and_then(|v| v.as_str())
        .or_else(|| d.get("referencia").and_then(|v| v.as_str()))
        .or_else(|| d.get("id").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let id_num = d.get("id").and_then(|v| v.as_i64());
    let agente = d.get("agente").and_then(|v| v.as_str()).unwrap_or("Agente").to_string();
    let motivo = d.get("motivo").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let b2 = banc.clone();
    let s = tokio::task::spawn_blocking(move || match (ref_explicita, id_num) {
        (Some(r), _) => crate::cofre::ler_ref(&b2, &r),
        (None, Some(i)) => crate::cofre::ler(&b2, i),
        (None, None) => crate::cofre::achar(&b2, &alvo),
    })
    .await
    .map_err(falhou_tarefa)??;
    let chave = (conta_workspace(&banc), s.id);
    let liberado = b.cofre.liberados.lock().unwrap_or_else(|e| e.into_inner()).get(&chave).is_some_and(|ate| *ate > std::time::Instant::now());
    if !liberado {
        let n = b.cofre.proximo.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let (tx, rx) = tokio::sync::oneshot::channel();
        b.cofre.esperando.lock().unwrap_or_else(|e| e.into_inner()).insert(n, tx);
        let ev = json!({
            "acao": "cofre-pedido", "pedido": n, "agente": agente, "motivo": motivo, "bancada": b.chave_da_tela(),
            "segredo": { "id": s.id, "uuid": s.uuid, "nome": s.nome, "descricao": s.descricao, "chave": s.chave, "documento": s.documento },
        });
        if b.tela.send(ev.to_string()).unwrap_or(0) == 0 {
            b.cofre.esperando.lock().unwrap_or_else(|e| e.into_inner()).remove(&n);
            return Err(Erro::Invalido("a tela do atelier não está aberta para o Paulo permitir; peça a ele para abrir o app".into()));
        }
        let resposta = tokio::time::timeout(std::time::Duration::from_secs(120), rx).await;
        b.cofre.esperando.lock().unwrap_or_else(|e| e.into_inner()).remove(&n);
        let (permitiu, minutos) = match resposta {
            Ok(Ok(r)) => r,
            _ => {
                let _ = b.tela.send(json!({ "acao": "cofre-pedido-fim", "pedido": n, "bancada": b.chave_da_tela() }).to_string());
                return Err(Erro::Invalido("o Paulo não respondeu em 2 minutos; peça de novo quando ele estiver na tela".into()));
            }
        };
        if !permitiu {
            anotar_no_documento(&b, s.documento.as_deref(), &format!("🔒 Acesso de {agente} ao cofre negado."), "Paulo").await;
            return Err(Erro::Invalido("o Paulo negou o acesso ao segredo do cofre".into()));
        }
        if minutos > 0 {
            let ate = std::time::Instant::now() + std::time::Duration::from_secs(minutos * 60);
            b.cofre.liberados.lock().unwrap_or_else(|e| e.into_inner()).insert(chave, ate);
        }
    }
    let (b3, id) = (banc.clone(), s.id);
    let valor = tokio::task::spawn_blocking(move || crate::cofre::valor(&b3, id)).await.map_err(falhou_tarefa)??;
    anotar_no_documento(&b, s.documento.as_deref(), "🔒 Segredo consultado no cofre.", &agente).await;
    Ok(Json(json!({ "id": s.id, "uuid": s.uuid, "nome": s.nome, "chave": s.chave, "valor": valor })))
}

/// A tela responde a um pedido do agente: permitir (por `minutos`; 0 = só desta vez) ou negar.
async fn cofre_resposta(State(b): State<Banco>, headers: axum::http::HeaderMap, Json(d): Json<Value>) -> R {
    so_da_tela(&headers)?;
    let n = d.get("pedido").and_then(|v| v.as_u64()).ok_or(Erro::Invalido("qual pedido?".into()))?;
    let permitir = d.get("permitir").and_then(|v| v.as_bool()).unwrap_or(false);
    let minutos = d.get("minutos").and_then(|v| v.as_u64()).unwrap_or(0).min(24 * 60);
    let tx = b.cofre.esperando.lock().unwrap_or_else(|e| e.into_inner()).remove(&n);
    match tx {
        Some(tx) => {
            let _ = tx.send((permitir, minutos));
            Ok(Json(json!({ "ok": true })))
        }
        None => Err(Erro::Invalido("esse pedido já venceu".into())),
    }
}

/// Websocket por onde a tela recebe os pedidos acima (só da janela do atelier).
async fn tela_eventos(State(b): State<Banco>, Query(q): Query<std::collections::HashMap<String, String>>, ws: axum::extract::WebSocketUpgrade, headers: axum::http::HeaderMap) -> axum::response::Response {
    let origem = headers.get("origin").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !crate::terminal::origem_permitida(origem) {
        return (StatusCode::FORBIDDEN, "origem não permitida").into_response();
    }
    let mut rx = b.tela.subscribe();
    let janela = q.get("janela").and_then(|id| uuid::Uuid::parse_str(id).ok());
    ws.on_upgrade(move |mut s| async move {
        use axum::extract::ws::Message;
        let _janela = janela.map(|id| {
            tela_estruturado().lock().unwrap_or_else(|e| e.into_inner()).janelas.insert(id);
            JanelaTela(id)
        });
        if janela.is_some() && s.send(Message::Text(r#"{"acao":"foto_da_tela_pronta"}"#.into())).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Ok(t) => if s.send(Message::Text(t.into())).await.is_err() { break },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                },
                m = s.recv() => if !matches!(m, Some(Ok(_))) { break },
            }
        }
    })
}

async fn agentes(State(b): State<Banco>) -> R {
    let prefs = cfg_de(&b).preferencias.clone();
    let lista = tokio::task::spawn_blocking(move || crate::agentes::listar(&prefs)).await.map_err(|e| Erro::Invalido(e.to_string()))?;
    let shells: Vec<Value> = crate::agentes::shells().into_iter().map(|(id, nome, p)| json!({ "id": id, "nome": nome, "caminho": p })).collect();
    Ok(Json(json!({ "agentes": lista, "shells": shells })))
}

async fn testar_agente(Path(id): Path<String>) -> R {
    tokio::task::spawn_blocking(move || Ok(Json(crate::agentes::testar(&id)))).await.map_err(|e| Erro::Invalido(e.to_string()))?
}

/// Chama um agente sem terminal: `{ "agente": "claude-code", "prompt": "...", "uso": "prompt" | "executor",
/// "item": <id> (roda na pasta do item, se tiver) }`. Responde quando ele termina (até 10 min).
async fn executar(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let id = d.get("agente").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let uso = d.get("uso").and_then(|v| v.as_str()).unwrap_or("executor").to_string();
    if uso != "prompt" && uso != "executor" {
        return Err(Erro::Invalido("uso: prompt ou executor".into()));
    }
    let prompt = d.get("prompt").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if prompt.trim().is_empty() {
        return Err(Erro::Invalido("pedido vazio".into()));
    }
    let prefs = cfg_de(&b).preferencias.clone();
    let (_, exe, modelo) = tokio::task::spawn_blocking(move || {
        crate::agentes::habilitado(&prefs, &id, &uso).map(|(c, e, m)| (c.id, e, m))
    })
    .await
    .map_err(|e| Erro::Invalido(e.to_string()))??;
    let cwd = match d.get("item").and_then(|v| v.as_i64()) {
        Some(i) => com_async(&b, move |c| db::ler_item(c, i)).await?.pasta.map(std::path::PathBuf::from),
        None => None,
    };
    let r = crate::agentes::executar(exe, &modelo, &prompt, cwd, std::time::Duration::from_secs(600)).await?;
    Ok(Json(r))
}

/// O que o agente do Comando sabe de saída (o pedido e o estado da tela vêm junto, da tela).
const COMANDO_INSTRUCOES: &str = "Você é o agente do app atelier (gestão pessoal do usuário: documentos com propriedades, visões, \
workspaces e bancadas). O usuário fala com você por uma caixa de comando do app, muitas vezes ditando por voz (pode vir com erros de \
transcrição). Faça o que ele pede usando SÓ as ferramentas do MCP `atelier`: `workspaces`/`trocar_workspace` para mudar de \
workspace; `buscar`/`ler_documento`/`esquema` para achar as coisas; `criar_documento`/`atualizar_documento`/`anotar` para mudar; `tela` para \
mostrar (abrir documento, visão, a pasta do documento em árvore, um arquivo; `lado: direita|esquerda` escolhe a metade do painel; \
a ação `bancada` abre a bancada, a mesa interna de abas, de um documento ou do workspace; o nome antigo `workspace` da ação ainda é aceito). Quando ele disser \"abre\", \"mostra\", \"me dá uma olhada\", \
abra na tela. Não mexa em arquivos fora das pastas dos documentos e não rode comandos no computador. Não peça confirmação para \
coisas simples e reversíveis; para apagar, pergunte. Responda em português, curto (uma ou duas frases dizendo o que fez \
ou o que não achou).";

/// Comando do app: `{ "agente": "claude-code", "pedido": "...", "contexto": "estado da tela", "conversa":
/// [{"pedido", "resposta"}...] }`. Chama o agente (uso "comando") com tudo junto e responde quando ele termina.
async fn comando(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let id = d.get("agente").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let pedido = d.get("pedido").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if pedido.is_empty() {
        return Err(Erro::Invalido("pedido vazio".into()));
    }
    let prefs = cfg_de(&b).preferencias.clone();
    let (_, exe, modelo) = tokio::task::spawn_blocking(move || {
        crate::agentes::habilitado(&prefs, &id, "comando").map(|(c, e, m)| (c.id, e, m))
    })
    .await
    .map_err(|e| Erro::Invalido(e.to_string()))??;
    let mut prompt = format!("{COMANDO_INSTRUCOES}\n\n## Agora na tela\n{}\n", d.get("contexto").and_then(|v| v.as_str()).unwrap_or("(sem informação)"));
    if let Some(l) = d.get("conversa").and_then(|v| v.as_array()).filter(|l| !l.is_empty()) {
        prompt.push_str("\n## Conversa até aqui\n");
        for t in l {
            prompt.push_str(&format!(
                "- Usuário: {}\n  Você: {}\n",
                t.get("pedido").and_then(|v| v.as_str()).unwrap_or(""),
                t.get("resposta").and_then(|v| v.as_str()).unwrap_or("")
            ));
        }
    }
    prompt.push_str(&format!("\n## Pedido\n{pedido}\n"));
    // roda na pasta do atelier (fora de qualquer projeto): o agente só tem o MCP para trabalhar
    let cwd = Some(workspace::pasta_atelier());
    let r = crate::agentes::executar(exe, &modelo, &prompt, cwd, std::time::Duration::from_secs(600)).await?;
    Ok(Json(r))
}

const REDIGIR_INSTRUCOES: &str = "Você é o redator de relatórios do atelier, o sistema de gestão pessoal do Paulo. \
Faça só o que a instrução pede com o conteúdo entre <conteudo> e </conteudo>. Não use ferramentas, não leia nem grave arquivos \
e não comente o que fez: responda SÓ com o resultado, em português do Brasil, pronto para entrar no relatório. Não invente \
fatos que não estão no conteúdo.";

/// Redigir com um agente (relatório): `{ "agente": "claude-code", "modelo": "haiku", "instrucao": "...", "texto": "...",
/// "html": false }`. Só texto entra e sai; com `html: true` o conteúdo é um relatório HTML inteiro e a resposta também.
async fn redigir(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let txt = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let (id, modelo, instrucao, texto) = (txt("agente"), txt("modelo"), txt("instrucao"), txt("texto"));
    if instrucao.trim().is_empty() || texto.trim().is_empty() {
        return Err(Erro::Invalido("redigir: informe instrucao e texto".into()));
    }
    let html = d.get("html").and_then(|v| v.as_bool()).unwrap_or(false);
    let prefs = cfg_de(&b).preferencias.clone();
    let (exe, args) = tokio::task::spawn_blocking(move || crate::agentes::para_texto(&prefs, &id, Some(&modelo)))
        .await
        .map_err(|e| Erro::Invalido(e.to_string()))??;
    let formato = if html {
        "O conteúdo é um relatório em HTML (um arquivo inteiro, com <style>). Devolva o HTML INTEIRO ajustado, de <!doctype html> \
até </html>, sem cercas de código e sem texto antes ou depois. Mantenha todos os dados; mude o que a instrução pedir \
(texto, ordem, destaque, estilo). Sem scripts e sem recursos de fora (fontes, imagens da web)."
    } else {
        "Responda em markdown simples (parágrafos, listas, **negrito**), sem título e sem cercas de código."
    };
    let prompt = format!("{REDIGIR_INSTRUCOES}\n{formato}\n\n## Instrução\n{instrucao}\n\n<conteudo>\n{texto}\n</conteudo>\n");
    let cwd = Some(workspace::pasta_atelier());
    let r = crate::agentes::executar(exe, &args, &prompt, cwd, std::time::Duration::from_secs(if html { 900 } else { 300 })).await?;
    Ok(Json(r))
}

async fn backups(State(b): State<Banco>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let p = std::path::Path::new(&banc.caminho);
    Ok(Json(json!({ "pasta": crate::manutencao::pasta_backups(p), "copias": crate::manutencao::listar(p) })))
}

async fn backup_agora(State(b): State<Banco>) -> R {
    let banc = b.workspace_ativo().ok_or(Erro::Invalido("nenhum workspace aberto".into()))?;
    let manter = cfg_de(&b).preferencias.backup.manter;
    let caminho = banc.caminho;
    let p = com_async(&b, move |c| crate::manutencao::fazer_backup(c, std::path::Path::new(&caminho), manter)).await?;
    Ok(Json(json!({ "caminho": p })))
}

async fn config_info() -> R {
    let arq = workspace::arquivo_config();
    Ok(Json(json!({ "caminho": arq, "existe": arq.exists() })))
}

/// O canal de atualização desta instalação e o catálogo de canais (issue #152). Local: não sincroniza com outros PCs.
fn resposta_canal(atual: &str) -> Value {
    json!({ "canal": atual, "canais": crate::atualizacao::canais(), "padrao": crate::atualizacao::CANAL_PADRAO })
}

async fn canal_atualizacao(State(b): State<Banco>) -> R {
    let atual = cfg_de(&b).local.canal_atualizacao.clone();
    Ok(Json(resposta_canal(&atual)))
}

/// `PATCH /api/atualizacao/canal` com `{ "canal": "rc" }`. Canal fora do catálogo é recusado (a tela só oferece os do catálogo);
/// os apelidos antigos (`estavel`) valem. Grava só `[local]` do `config.toml`: não vai para o sync P1.
async fn mudar_canal_atualizacao(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let pedido = d.get("canal").and_then(|v| v.as_str()).ok_or_else(|| Erro::Invalido("informe o canal".into()))?;
    // canal desconhecido é erro (não vira Estável em silêncio); os apelidos antigos (`estavel`) valem
    let novo = crate::atualizacao::resolver_canal(pedido).ok_or_else(|| Erro::Invalido(format!("canal de atualização desconhecido: {pedido}")))?;
    let mut cfg = cfg_de(&b);
    if cfg.local.canal_atualizacao != novo {
        cfg.local.canal_atualizacao = novo.clone();
        salvar_config(&b, &cfg)?;
    }
    Ok(Json(resposta_canal(&novo)))
}

async fn preferencias(State(b): State<Banco>) -> R {
    Ok(Json(json!(cfg_de(&b).preferencias)))
}

async fn recarregar_preferencias(State(b): State<Banco>) -> R {
    let novo = workspace::carregar_estrito()?;
    let (preferencias, tel_mudou, orq_mudou, workspaces) = {
        let mut cfg = cfg_de(&b);
        let j_antes = cfg.preferencias.janela.clone();
        let j_depois = &novo.preferencias.janela;
        if (j_depois.iniciar_com_sistema, j_depois.iniciar_escondido) != (j_antes.iniciar_com_sistema, j_antes.iniciar_escondido) {
            crate::arvore::iniciar_com_sistema(j_depois.iniciar_com_sistema, j_depois.iniciar_escondido).map_err(Erro::Invalido)?;
        }
        let tel_mudou = serde_json::to_value(&cfg.preferencias.telemetria).ok() != serde_json::to_value(&novo.preferencias.telemetria).ok();
        let orq_mudou = serde_json::to_value(&cfg.preferencias.orquestrador).ok() != serde_json::to_value(&novo.preferencias.orquestrador).ok();
        let bancs_mudaram = cfg.workspaces.len() != novo.workspaces.len()
            || cfg.workspaces.iter().zip(&novo.workspaces).any(|(a, b)| a.nome != b.nome || a.caminho != b.caminho);
        *cfg = novo;
        if bancs_mudaram {
            crate::conversa::chat::workspaces_mudaram();
        }
        let workspaces: Vec<String> = cfg.workspaces.iter().map(|x| x.caminho.clone()).collect();
        (cfg.preferencias.clone(), tel_mudou, orq_mudou, workspaces)
    };
    if tel_mudou {
        let t = preferencias.telemetria.clone();
        let _ = tokio::task::spawn_blocking(move || crate::telemetria::configurar(&t)).await;
    }
    if orq_mudou {
        tokio::task::spawn_blocking(move || crate::conversa::orquestra::reavaliar(&workspaces));
    }
    #[cfg(feature = "rede")]
    if let Err(e) = b.rede.notificar_preferencias_globais(&preferencias) {
        eprintln!("atelier: sync de preferências globais: {e}");
    }
    Ok(Json(json!({ "preferencias": preferencias, "caminho": workspace::arquivo_config() })))
}

async fn mudar_preferencias(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let preferencias = gravar_preferencias(&b, &d)?;
    // a retenção da telemetria mexe em arquivos: fora do trinco da configuração
    if d.get("telemetria").is_some() {
        let t = preferencias.telemetria.clone();
        let _ = tokio::task::spawn_blocking(move || crate::telemetria::configurar(&t)).await;
    }
    Ok(Json(json!(preferencias)))
}

fn gravar_preferencias(b: &Banco, d: &Value) -> db::Res<workspace::Preferencias> {
    let mut cfg = cfg_de(b);
    if let Some(t) = d.get("tema").and_then(|v| v.as_str()) {
        if !crate::temas::existe(t) {
            return Err(Erro::Invalido(format!("tema desconhecido: {t}")));
        }
        cfg.preferencias.tema = t.into();
    }
    if let Some(i) = d.get("idioma").and_then(|v| v.as_str()) {
        cfg.preferencias.idioma = i.into();
    }
    // Mescla apenas os campos enviados, inclusive os dois limites independentes de orquestrador.
    let mut atual = serde_json::to_value(&cfg.preferencias).map_err(|e| Erro::Invalido(e.to_string()))?;
    for chave in ["zoom", "painel_padrao", "conversa_agente", "backup", "captura", "lixeira", "editor", "agentes", "atualizacao", "atalhos", "janela", "orquestrador", "telemetria", "graficos", "mcp_code_mode"] {
        match (d.get(chave), atual.get_mut(chave)) {
            (Some(Value::Object(novo)), Some(Value::Object(velho))) => velho.extend(novo.clone()),
            (Some(v), Some(velho)) if !v.is_object() => *velho = v.clone(),
            _ => {}
        }
    }
    let antes = cfg.preferencias.janela.clone();
    cfg.preferencias = serde_json::from_value(atual).map_err(|e| Erro::Invalido(format!("preferência inválida: {e}")))?;
    let j = &cfg.preferencias.janela;
    if (j.iniciar_com_sistema, j.iniciar_escondido) != (antes.iniciar_com_sistema, antes.iniciar_escondido) {
        crate::arvore::iniciar_com_sistema(j.iniciar_com_sistema, j.iniciar_escondido).map_err(Erro::Invalido)?;
    }
    salvar_config(b, &cfg)?;
    if d.get("orquestrador").is_some() {
        let workspaces: Vec<String> = cfg.workspaces.iter().map(|x| x.caminho.clone()).collect();
        tokio::task::spawn_blocking(move || crate::conversa::orquestra::reavaliar(&workspaces));
    }
    let prefs = cfg.preferencias.clone();
    drop(cfg);
    #[cfg(feature = "rede")]
    if let Err(e) = b.rede.notificar_preferencias_globais(&prefs) {
        eprintln!("atelier: sync de preferências globais: {e}");
    }
    Ok(prefs)
}

/// Cria um workspace ou cadastra uma pasta que já contém um. `"ativar": true` já abre.
///
/// Sem `caminho` (o Desktop só pediu o nome), o núcleo escolhe a pasta livre em `~/atelier/workspaces/`, conferindo também
/// `bancadas/` e o `config.toml`. Com `caminho` explícito, abre exatamente essa pasta.
async fn criar_workspace(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    criar_ou_abrir_workspace(&b, &d, true).await
}

/// `POST /api/v2/workspaces/abrir`: cadastra uma pasta que já existe; o `caminho` é obrigatório.
async fn abrir_workspace(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    criar_ou_abrir_workspace(&b, &d, false).await
}

/// A pasta de um workspace novo sem `caminho` explícito: a primeira livre em `<pasta_atelier>/workspaces/`, sem colidir
/// com `bancadas/<nome>` nem com um destino já cadastrado.
fn caminho_novo_workspace(pasta_atelier: &std::path::Path, nome: &str, cfg: &workspace::Config) -> String {
    workspace::proximo_caminho_livre_em(pasta_atelier, &workspace::slug_pasta(nome), cfg).to_string_lossy().into_owned()
}

async fn criar_ou_abrir_workspace(b: &Banco, d: &Value, alocar: bool) -> R {
    let explicito = d.get("caminho").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    if explicito.is_none() && !alocar {
        return Err(Erro::Invalido("informe o caminho do workspace".into()));
    }
    let nome = d.get("nome").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let b2 = b.clone();
    let (nova, banco_novo) = tokio::task::spawn_blocking(move || -> db::Res<(Workspace, bool)> {
        let mut cfg = cfg_de(&b2);
        // a escolha da pasta e o cadastro acontecem sob a mesma trava: dois pedidos seguidos não pegam o mesmo destino
        let caminho = explicito.unwrap_or_else(|| caminho_novo_workspace(&workspace::pasta_atelier(), &nome, &cfg));
        let nova = cfg.acrescentar(&nome, &caminho)?;
        let banco_novo = !workspace::banco_da(&nova.caminho).exists();
        // garante o banco criado e migrado já agora (nasce limpo: só a visão Todos os itens)
        let conn = db::abrir(&workspace::banco_da(&nova.caminho))?;
        if banco_novo {
            documento_do_workspace(&conn, &nova)?;
        }
        salvar_config(&b2, &cfg)?;
        crate::conversa::chat::workspaces_mudaram();
        Ok((nova, banco_novo))
    })
    .await
    .map_err(|e| Erro::Invalido(format!("criar workspace: {e}")))??;
    crate::conversa::esperas::iniciar_scheduler_workspace(nova.caminho.clone());
    if d.get("ativar").and_then(|v| v.as_bool()).unwrap_or(false) {
        ativar(b, &nova.caminho).await?;
    }
    notificar_sync_novo_workspace(b, &nova.caminho, banco_novo);
    if banco_novo {
        notificar_sync_caminho(b, &nova.caminho);
    }
    Ok(Json(json!(nova)))
}

/// O workspace novo nasce com um documento do tipo Workspace, com o nome dele e a pasta no padrão (insumos, artefatos,
/// CLAUDE.md): um lugar para começar a trabalhar sem ter de inventar um "projeto" antes. Não é pai de nada à força;
/// usa quem quiser. Os workspaces que já existiam não ganham (pedido do Paulo, 2026-11-21).
fn documento_do_workspace(conn: &Connection, b: &Workspace) -> db::Res<i64> {
    let tipo: Option<i64> = conn.query_row("SELECT id FROM tipos WHERE nome = 'Workspace'", [], |r| r.get(0)).optional()?;
    let tipo = match tipo {
        Some(t) => t,
        None => db::criar_tipo(conn, &json!({ "nome": "Workspace", "icone": "🗂️" }))?,
    };
    let id = db::criar_item(conn, &json!({ "titulo": b.nome, "tipo_id": tipo }))?;
    crate::pastas::criar(conn, std::path::Path::new(&b.caminho), &b.nome, id, "atelier")?;
    Ok(id)
}

/// Troca a bancada ativa sem segurar `cfg`/`conn` enquanto o banco novo abre (PRAGMAs, migração, escrita): durante um
/// sync pesado isso travava o executor e disputava `cfg` com o próprio sync.
async fn ativar(b: &Banco, caminho: &str) -> db::Res<Workspace> {
    let _guard_ativar = b.ativar_lock.lock().await;
    let alvo = {
        let cfg = b.cfg.read().unwrap_or_else(|e| e.into_inner());
        cfg.workspaces
            .iter()
            .find(|x| workspace::mesmo_caminho(&x.caminho, caminho.trim()))
            .cloned()
            .ok_or(Erro::NaoEncontrado("workspace".into()))?
    };
    let banco = workspace::banco_da(&alvo.caminho);
    let b2 = b.clone();
    let alvo_caminho = alvo.caminho.clone();
    tokio::task::spawn_blocking(move || -> db::Res<()> {
        let nova = db::abrir(&banco)?;
        // conn e cfg.ativa trocam juntos sob cfg.write(): `com_no_workspace()` nunca vê a ativa antiga com a conexão nova
        let mut cfg = cfg_de(&b2);
        *b2.conn.lock().unwrap_or_else(|e| e.into_inner()) = nova;
        cfg.ativa = Some(alvo_caminho);
        salvar_config(&b2, &cfg)?;
        Ok(())
    })
    .await
    .map_err(|e| Erro::Invalido(format!("abrir workspace: {e}")))??;
    crate::conversa::esperas::iniciar_scheduler_workspace(alvo.caminho.clone());
    let _ = b.tela.send(json!({ "acao": "workspace_ativo", "caminho": alvo.caminho }).to_string());
    Ok(alvo)
}

async fn ativar_workspace(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let nova = ativar(&b, &caminho_de(&d)?).await?;
    Ok(Json(json!(nova)))
}

async fn renomear_workspace(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let mut cfg = cfg_de(&b);
    cfg.renomear(&caminho_de(&d)?, d.get("nome").and_then(|v| v.as_str()).unwrap_or(""))?;
    salvar_config(&b, &cfg)?;
    crate::conversa::chat::workspaces_mudaram();
    notificar_sync_renomeacao_workspace(&b);
    Ok(Json(json!({ "ok": true })))
}

async fn remover_workspace(State(b): State<Banco>, Json(d): Json<Value>) -> R {
    let caminho = caminho_de(&d)?;
    {
        let mut cfg = cfg_de(&b);
        cfg.remover(&caminho)?;
        salvar_config(&b, &cfg)?;
    }
    #[cfg(feature = "rede")]
    {
        b.outras
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| !workspace::mesmo_caminho(k, &caminho));
        b.rede.desativar_workspace_se_ativo(&caminho);
        esquecer_foto_da_tela(&caminho);
    }
    crate::conversa::chat::workspaces_mudaram();
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod testes_workspace_novo {
    #[test]
    fn sem_caminho_o_nucleo_escolhe_pasta_livre_nas_duas_raizes() {
        let dir = std::env::temp_dir().join(format!("atelier-caminho-novo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("bancadas").join("loja")).unwrap();
        std::fs::create_dir_all(dir.join("workspaces").join("loja-2")).unwrap();
        let mut cfg = crate::workspace::Config::default();
        // um destino já cadastrado (de outra máquina, barras invertidas) também conta como ocupado
        cfg.workspaces.push(crate::workspace::Workspace { nome: "Loja 3".into(), caminho: "C:\\atelier\\workspaces\\loja-3".into() });
        let c = super::caminho_novo_workspace(&dir, "Loja", &cfg);
        assert_eq!(std::path::PathBuf::from(&c), dir.join("workspaces").join("loja-4"), "{c}");
        // nome livre: a raiz nova, sem sufixo
        let livre = super::caminho_novo_workspace(&dir, "Café Novo", &cfg);
        assert_eq!(std::path::PathBuf::from(&livre), dir.join("workspaces").join("caf-novo"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_novo_nasce_com_o_documento_dele() {
        let dir = std::env::temp_dir().join(format!("atelier-bancada-nova-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let b = crate::workspace::Workspace { nome: "ponty".into(), caminho: dir.to_string_lossy().to_string() };
        let dev = crate::sync::DeviceLocal::para_teste(
            "teste-api-bancada",
            crate::sync::identidade::os_normalizado(),
        );
        let conn = crate::db::abrir_com_device(&crate::workspace::banco_da(&b.caminho), &dev).unwrap();
        let id = super::documento_do_workspace(&conn, &b).unwrap();
        let it = crate::db::ler_item(&conn, id).unwrap();
        assert_eq!(it.titulo, "ponty");
        let tipo: String = conn.query_row("SELECT nome FROM tipos WHERE id = ?", [it.tipo_id.unwrap()], |r| r.get(0)).unwrap();
        assert_eq!(tipo, "Workspace");
        let pasta = std::path::PathBuf::from(it.pasta.expect("nasce com pasta"));
        assert!(pasta.join("insumos").is_dir());
        let instrucoes = std::fs::read_to_string(pasta.join("CLAUDE.md")).unwrap();
        assert!(instrucoes.contains("tipo Workspace, workspace ponty"));
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Um `Estado` mínimo em pasta temporária (sem workspace aberto de verdade) para testar rotas de configuração.
    fn estado_de_config_para_teste(dir: &std::path::Path) -> super::Banco {
        let caminho = dir.to_string_lossy().to_string();
        let dev = crate::sync::DeviceLocal::para_teste("teste-canal-atualizacao", crate::sync::identidade::os_normalizado());
        let conn = crate::db::abrir_com_device(&crate::workspace::banco_da(&caminho), &dev).unwrap();
        let mut cfg = crate::workspace::Config::default();
        cfg.workspaces.push(crate::workspace::Workspace { nome: "Principal".into(), caminho: caminho.clone() });
        cfg.ativa = Some(caminho);
        let cfg = std::sync::Arc::new(std::sync::RwLock::new(cfg));
        #[cfg(feature = "rede")]
        let rede = {
            let (tx_rede, _) = tokio::sync::broadcast::channel(16);
            std::sync::Arc::new(crate::rede::gerente::RedeGerente::novo(
                dir.to_path_buf(),
                std::sync::Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()),
                cfg.clone(),
                tx_rede,
            ))
        };
        std::sync::Arc::new(super::Estado {
            conn: std::sync::Mutex::new(conn),
            ativar_lock: tokio::sync::Mutex::new(()),
            outras: std::sync::Mutex::new(Default::default()),
            cfg,
            tela: tokio::sync::broadcast::channel(16).0,
            tela_estado: std::sync::Mutex::new(Default::default()),
            cofre: super::Cofre::default(),
            #[cfg(feature = "rede")]
            rede,
            #[cfg(not(feature = "rede"))]
            caminho_config: dir.join("config.toml"),
        })
    }

    #[tokio::test]
    async fn canal_de_atualizacao_lista_troca_grava_so_no_local_e_recusa_desconhecido() {
        let dir = std::env::temp_dir().join(format!("atelier-canal-atualizacao-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let b = estado_de_config_para_teste(&dir);
        let estado = |r: axum::Json<serde_json::Value>| r.0;

        // padrão: Estável, e o catálogo traz os dois canais com nome e descrição para a tela
        let r = estado(super::canal_atualizacao(axum::extract::State(b.clone())).await.unwrap());
        assert_eq!(r["canal"], "release");
        assert_eq!(r["padrao"], "release");
        let ids: Vec<_> = r["canais"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids, ["release", "rc"]);
        assert_eq!(r["canais"][1]["nome"], "Release Candidate (RC)");
        assert_eq!(r["canais"][1]["prerelease"], true);

        // trocar para o RC grava em [local] do config.toml da instalação
        let r = estado(super::mudar_canal_atualizacao(axum::extract::State(b.clone()), axum::Json(serde_json::json!({ "canal": "RC" }))).await.unwrap());
        assert_eq!(r["canal"], "rc");
        let arquivo = std::fs::read_to_string(dir.join("config.toml")).unwrap_or_else(|e| panic!("config.toml não gravado em {dir:?}: {e}"));
        let gravado: crate::workspace::Config = toml::from_str(&arquivo).unwrap();
        assert_eq!(gravado.local.canal_atualizacao, "rc");
        let secao_local = arquivo.split("[local]").nth(1).expect("seção [local]");
        assert!(secao_local.contains("canal_atualizacao = \"rc\""), "{arquivo}");
        // nunca nas preferências (que sincronizam)
        assert!(!arquivo.split("[local]").next().unwrap().contains("canal_atualizacao"), "{arquivo}");

        // canal desconhecido é erro e não muda nada; o apelido antigo do Estável volta para release
        let ruim = super::mudar_canal_atualizacao(axum::extract::State(b.clone()), axum::Json(serde_json::json!({ "canal": "canary" }))).await;
        assert!(ruim.is_err());
        let sem = super::mudar_canal_atualizacao(axum::extract::State(b.clone()), axum::Json(serde_json::json!({}))).await;
        assert!(sem.is_err());
        assert_eq!(estado(super::canal_atualizacao(axum::extract::State(b.clone())).await.unwrap())["canal"], "rc");
        let r = estado(super::mudar_canal_atualizacao(axum::extract::State(b.clone()), axum::Json(serde_json::json!({ "canal": "estavel" }))).await.unwrap());
        assert_eq!(r["canal"], "release");
        // no Estável o campo nem fica no arquivo
        assert!(!std::fs::read_to_string(dir.join("config.toml")).unwrap().contains("canal_atualizacao"));
        drop(b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn http_eventos_paginados_e_texto_leem_por_seq_sem_carregar_tudo() {
        let dir = std::env::temp_dir().join(format!("atelier-http-eventos-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let b = estado_de_config_para_teste(&dir);

        let cid = {
            let conn = b.conn.lock().unwrap();
            let id = crate::conversa::banco::criar(&conn, None, "claude", None, "HTTP", &serde_json::json!({})).unwrap();
            for i in 0..35 {
                let ev = if i == 12 {
                    serde_json::json!({
                        "tipo": "ferramenta",
                        "id": "call-12",
                        "nome": "Bash",
                        "entrada": "echo ok",
                        "saida": "saida-da-ferramenta-12",
                        "hora": "2026-12-25T10:00:00Z",
                    })
                } else {
                    serde_json::json!({ "tipo": "texto", "texto": format!("msg-{i}"), "hora": "2026-12-25T10:00:00Z" })
                };
                crate::conversa::banco::gravar_evento(&conn, id, i, &ev).unwrap();
            }
            id
        };

        // GET /api/conversas/{id}/eventos?antes_de=30&limite=10 -> seq 20..29
        let mut q1 = std::collections::HashMap::new();
        q1.insert("antes_de".into(), "30".into());
        q1.insert("limite".into(), "10".into());
        let p1 = crate::conversa::eventos_paginados(
            axum::extract::State(b.clone()),
            axum::extract::Path(cid),
            axum::extract::Query(q1),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(p1["primeiro_seq"], 20);
        assert_eq!(p1["tem_mais"], true);
        assert_eq!(p1["total"], 35);
        assert_eq!(p1["eventos"].as_array().unwrap().len(), 10);
        assert_eq!(p1["eventos"][0]["texto"], "msg-20");
        assert_eq!(p1["eventos"][9]["texto"], "msg-29");

        // ?antes_de inválido (não-inteiro ou negativo) devolve Erro::Invalido (400 Bad Request) em vez de cair na cauda
        let mut q_inv = std::collections::HashMap::new();
        q_inv.insert("antes_de".into(), "abc".into());
        let err_inv = crate::conversa::eventos_paginados(
            axum::extract::State(b.clone()),
            axum::extract::Path(cid),
            axum::extract::Query(q_inv),
        )
        .await
        .unwrap_err();
        assert!(matches!(err_inv, crate::db::Erro::Invalido(_)), "esperava Erro::Invalido: {err_inv:?}");

        let mut q_neg = std::collections::HashMap::new();
        q_neg.insert("antes_de".into(), "-1".into());
        let err_neg = crate::conversa::eventos_paginados(
            axum::extract::State(b.clone()),
            axum::extract::Path(cid),
            axum::extract::Query(q_neg),
        )
        .await
        .unwrap_err();
        assert!(matches!(err_neg, crate::db::Erro::Invalido(_)), "esperava Erro::Invalido: {err_neg:?}");

        // GET /api/conversas/{id}/texto?evento=12&ferramenta=call-12&campo=saida -> leitura direta por seq
        let mut qt = std::collections::HashMap::new();
        qt.insert("evento".into(), "12".into());
        qt.insert("ferramenta".into(), "call-12".into());
        qt.insert("campo".into(), "saida".into());
        let txt = crate::conversa::texto(
            axum::extract::State(b.clone()),
            axum::extract::Path(cid),
            axum::extract::Query(qt),
        )
        .await
        .unwrap();
        assert_eq!(txt, "saida-da-ferramenta-12");

        drop(b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sync_notificar_valido_workspace_e_responde_ativo_conforme_feature() {
        let dir = std::env::temp_dir().join(format!("atelier-sync-notif-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let caminho = dir.to_string_lossy().to_string();
        let dev = crate::sync::DeviceLocal::para_teste("teste-sync-notif", crate::sync::identidade::os_normalizado());
        let conn = crate::db::abrir_com_device(&crate::workspace::banco_da(&caminho), &dev).unwrap();
        let mut cfg = crate::workspace::Config::default();
        cfg.workspaces.push(crate::workspace::Workspace { nome: "Principal".into(), caminho: caminho.clone() });
        cfg.ativa = Some(caminho.clone());
        let cfg = std::sync::Arc::new(std::sync::RwLock::new(cfg));
        let tela = tokio::sync::broadcast::channel(16).0;
        #[cfg(feature = "rede")]
        let rede = {
            let (tx_rede, _) = tokio::sync::broadcast::channel(16);
            std::sync::Arc::new(crate::rede::gerente::RedeGerente::novo(
                dir.clone(),
                std::sync::Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()),
                cfg.clone(),
                tx_rede,
            ))
        };
        let banco = std::sync::Arc::new(super::Estado {
            conn: std::sync::Mutex::new(conn),
            ativar_lock: tokio::sync::Mutex::new(()),
            outras: std::sync::Mutex::new(Default::default()),
            cfg,
            tela,
            tela_estado: std::sync::Mutex::new(Default::default()),
            cofre: super::Cofre::default(),
            #[cfg(feature = "rede")]
            rede,
            #[cfg(not(feature = "rede"))]
            caminho_config: dir.join("config.toml"),
        });

        let ok = super::sync_notificar(
            axum::extract::State(banco.clone()),
            Some(axum::Json(serde_json::json!({ "origem": "mcp" }))),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(ok["ok"], serde_json::json!(true));
        assert_eq!(ok["ativo"], serde_json::json!(cfg!(feature = "rede")));

        let mut rx_tela = banco.tela.subscribe();
        let ok_cofre = super::sync_notificar(
            axum::extract::State(banco.clone()),
            Some(axum::Json(serde_json::json!({ "origem": "mcp", "escopo": "cofre" }))),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(ok_cofre["ok"], serde_json::json!(true));
        assert_eq!(ok_cofre["ativo"], serde_json::json!(cfg!(feature = "rede")));
        let msg_ws: serde_json::Value = serde_json::from_str(&rx_tela.try_recv().unwrap()).unwrap();
        assert_eq!(msg_ws["acao"], serde_json::json!("cofre-mudou"));

        let ok_todos = super::sync_notificar(
            axum::extract::State(banco.clone()),
            Some(axum::Json(serde_json::json!({ "origem": "mcp", "escopo": "todos" }))),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(ok_todos["ok"], serde_json::json!(true));
        assert_eq!(ok_todos["ativo"], serde_json::json!(cfg!(feature = "rede")));

        let err_escopo = super::sync_notificar(
            axum::extract::State(banco.clone()),
            Some(axum::Json(serde_json::json!({ "escopo": "desconhecido" }))),
        )
        .await
        .unwrap_err();
        assert!(matches!(err_escopo, crate::db::Erro::Invalido(_)));

        let err = super::sync_notificar(
            axum::extract::State(banco),
            Some(axum::Json(serde_json::json!({ "bancada": "/caminho/inexistente" }))),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, crate::db::Erro::NaoEncontrado(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn ler_resposta_json(resp: axum::response::Response) -> (axum::http::StatusCode, serde_json::Value) {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, v)
    }

    #[tokio::test]
    async fn lazy_load_rotas_202_miniatura_vagas_restaurar_pasta_e_sync_hidratar() {
        let dir = std::env::temp_dir().join(format!("atelier-lazy-rotas-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("itens/proj")).unwrap();
        let caminho = dir.to_string_lossy().to_string();
        let dev = crate::sync::DeviceLocal::para_teste(
            "teste-lazy-rotas",
            crate::sync::identidade::os_normalizado(),
        );
        let conn = crate::db::abrir_com_device(&crate::workspace::banco_da(&caminho), &dev).unwrap();

        // Arquivo local presente em disco
        let local_path = dir.join("itens/proj/local.md");
        std::fs::write(&local_path, b"conteudo local ok").unwrap();

        // Documento com pasta aposentada cujo `.zip` está apenas no manifesto (`6 MiB`)
        let item_id = crate::db::criar_item(&conn, &serde_json::json!({ "titulo": "Projeto Remoto" })).unwrap();
        let pasta_item = crate::pastas::criar(&conn, &dir, "Principal", item_id, "Paulo").unwrap();
        let zip_abs = crate::aposentar::zip_de(&dir, std::path::Path::new(&pasta_item));
        let zip_nome = zip_abs.file_name().unwrap().to_string_lossy().to_string();
        let zip_rel = format!("aposentados/{zip_nome}");
        // Remove a pasta para simular workspace aposentado
        std::fs::remove_dir_all(&pasta_item).unwrap();

        let sha_big = "a".repeat(64);
        let b3 = "b".repeat(64);
        let tam_big: i64 = (crate::explorador::LIMITE_ESPERA_LAZY_BYTES + 1024 * 1024) as i64;
        let chunks_json = format!(
            "[{{\"indice\":0,\"blake3\":\"{b3}\",\"tamanho\":524288}},{{\"indice\":1,\"blake3\":\"{b3}\",\"tamanho\":524288}}]"
        );

        // Insere imagem grande remota (> 5 MiB) e `.zip` aposentado remoto (> 5 MiB) em `sync_arquivos`
        conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
              hlc, device_id, modificado_em, apagado_em, estado_local, staging_baixados) \
             VALUES \
               ('uuid-img-big', 'itens/proj/grande.png', ?1, ?2, ?3, 0, 'h1', 'dev-rem', NULL, NULL, 'baixando', 1), \
               ('uuid-zip-big', ?4, ?1, ?2, ?3, 0, 'h2', 'dev-rem', NULL, NULL, 'remoto', 0)",
            rusqlite::params![tam_big, sha_big, chunks_json, zip_rel],
        )
        .unwrap();

        let mut cfg = crate::workspace::Config::default();
        cfg.workspaces.push(crate::workspace::Workspace {
            nome: "Principal".into(),
            caminho: caminho.clone(),
        });
        cfg.ativa = Some(caminho.clone());
        let cfg = std::sync::Arc::new(std::sync::RwLock::new(cfg));
        let tela = tokio::sync::broadcast::channel(16).0;
        #[cfg(feature = "rede")]
        let rede = {
            let (tx_rede, _) = tokio::sync::broadcast::channel(16);
            std::sync::Arc::new(crate::rede::gerente::RedeGerente::novo(
                dir.clone(),
                std::sync::Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()),
                cfg.clone(),
                tx_rede,
            ))
        };
        let banco = std::sync::Arc::new(super::Estado {
            conn: std::sync::Mutex::new(conn),
            ativar_lock: tokio::sync::Mutex::new(()),
            outras: std::sync::Mutex::new(Default::default()),
            cfg,
            tela,
            tela_estado: std::sync::Mutex::new(Default::default()),
            cofre: super::Cofre::default(),
            #[cfg(feature = "rede")]
            rede,
            #[cfg(not(feature = "rede"))]
            caminho_config: dir.join("config.toml"),
        });

        let caminho_grande_abs = dir.join("itens/proj/grande.png").to_string_lossy().to_string();
        let validar_payload_202 = |v: &serde_json::Value, uuid_esp: &str, rel_esp: &str| {
            assert_eq!(v["status"], "rede_inativa", "{v}");
            assert_eq!(v["arquivo_uuid"], uuid_esp, "{v}");
            assert_eq!(v["caminho_relativo"], rel_esp, "{v}");
            assert_eq!(v["tamanho_bytes"], tam_big as u64, "{v}");
            assert_eq!(v["par_online"], false, "{v}");
            assert!(v.get("bancada_id").and_then(|x| x.as_str()).is_some(), "{v}");
            assert!(v.get("bytes_baixados").and_then(|x| x.as_u64()).is_some(), "{v}");
            assert!(v.get("progresso_pct").and_then(|x| x.as_u64()).is_some(), "{v}");
        };

        // 1. GET /api/arquivo → 200 OK para local, 202 Accepted para remoto
        let q_loc = std::collections::HashMap::from([("caminho".into(), local_path.to_string_lossy().to_string())]);
        let resp_loc = crate::explorador::arquivo(
            axum::extract::State(banco.clone()),
            axum::extract::Query(q_loc),
        )
        .await;
        assert_eq!(resp_loc.status(), axum::http::StatusCode::OK);

        let q_big = std::collections::HashMap::from([("caminho".into(), caminho_grande_abs.clone())]);
        let (st, body) = ler_resposta_json(
            crate::explorador::arquivo(
                axum::extract::State(banco.clone()),
                axum::extract::Query(q_big.clone()),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::ACCEPTED);
        validar_payload_202(&body, "uuid-img-big", "itens/proj/grande.png");

        // 2. GET /api/arquivo/info → 202 Accepted para remoto
        let (st, body) = ler_resposta_json(
            crate::explorador::info(
                axum::extract::State(banco.clone()),
                axum::extract::Query(q_big.clone()),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::ACCEPTED);
        validar_payload_202(&body, "uuid-img-big", "itens/proj/grande.png");

        // 3. GET /api/ver/{banc_hex}/{*resto} → 202 Accepted para remoto
        let banc_hex: String = caminho.bytes().map(|b| format!("{b:02x}")).collect();
        let (st, body) = ler_resposta_json(
            crate::explorador::ver(
                axum::extract::State(banco.clone()),
                axum::extract::Path((banc_hex, "itens/proj/grande.png".into())),
                axum::extract::Query(std::collections::HashMap::new()),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::ACCEPTED);
        validar_payload_202(&body, "uuid-img-big", "itens/proj/grande.png");

        // 4. GET /api/arquivo/miniatura NÃO pode adquirir `miniatura::VAGAS` ao devolver 202 Accepted!
        // Ocupamos TODAS as 2 vagas de `miniatura::VAGAS` antes da chamada: se o handler tentasse
        // adquirir a vaga antes de checar o manifesto, daria timeout!
        {
            let _v1 = crate::miniatura::VAGAS.acquire().await.unwrap();
            let _v2 = crate::miniatura::VAGAS.acquire().await.unwrap();
            assert_eq!(crate::miniatura::VAGAS.available_permits(), 0);

            let resp_mini = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                crate::explorador::miniatura(
                    axum::extract::State(banco.clone()),
                    axum::extract::Query(q_big),
                ),
            )
            .await
            .expect("miniatura não pode bloquear esperando miniatura::VAGAS para arquivo remoto");
            let (st, body) = ler_resposta_json(resp_mini).await;
            assert_eq!(st, axum::http::StatusCode::ACCEPTED);
            validar_payload_202(&body, "uuid-img-big", "itens/proj/grande.png");
            assert_eq!(crate::miniatura::VAGAS.available_permits(), 0);
        }
        assert_eq!(crate::miniatura::VAGAS.available_permits(), 2);

        // 5. POST /api/itens/{id}/restaurar-pasta → 202 Accepted quando .zip está remoto
        let (st, body) = ler_resposta_json(
            super::restaurar_pasta(
                axum::extract::State(banco.clone()),
                axum::extract::Path(item_id),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::ACCEPTED);
        validar_payload_202(&body, "uuid-zip-big", &zip_rel);

        // 6. POST /api/sync/hidratar: validações (400 traversal / escopo, 404 ausente, 200 local, 202 remoto)
        let (st, _) = ler_resposta_json(
            super::sync_hidratar(
                axum::extract::State(banco.clone()),
                axum::Json(serde_json::json!({ "caminho_relativo": "itens/../segredo.txt" })),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::BAD_REQUEST);

        let (st, _) = ler_resposta_json(
            super::sync_hidratar(
                axum::extract::State(banco.clone()),
                axum::Json(serde_json::json!({ "caminho_relativo": "atelier.db" })),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::BAD_REQUEST);

        let (st, _) = ler_resposta_json(
            super::sync_hidratar(
                axum::extract::State(banco.clone()),
                axum::Json(serde_json::json!({ "caminho_relativo": "itens/proj/nao-existe.md" })),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::NOT_FOUND);

        let (st, body) = ler_resposta_json(
            super::sync_hidratar(
                axum::extract::State(banco.clone()),
                axum::Json(serde_json::json!({ "caminho_relativo": "itens/proj/local.md" })),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::OK);
        assert_eq!(body["status"], "local");
        assert_eq!(body["caminho_relativo"], "itens/proj/local.md");

        let (st, body) = ler_resposta_json(
            super::sync_hidratar(
                axum::extract::State(banco.clone()),
                axum::Json(serde_json::json!({
                    "bancada": caminho,
                    "caminho_relativo": "itens/proj/grande.png",
                    "esperar_ms": 1000
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::ACCEPTED);
        validar_payload_202(&body, "uuid-img-big", "itens/proj/grande.png");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn com_async_respeita_workspace_do_pedido_secundario() {
        let dir = std::env::temp_dir().join(format!("atelier-com-async-{}", uuid::Uuid::new_v4()));
        let dir_a = dir.join("principal");
        let dir_b = dir.join("secundario");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let cam_a = dir_a.to_string_lossy().to_string();
        let cam_b = dir_b.to_string_lossy().to_string();

        let dev = crate::sync::DeviceLocal::para_teste("teste-com-async", crate::sync::identidade::os_normalizado());
        let conn_a = crate::db::abrir_com_device(&crate::workspace::banco_da(&cam_a), &dev).unwrap();
        let conn_b = crate::db::abrir_com_device(&crate::workspace::banco_da(&cam_b), &dev).unwrap();
        crate::db::criar_item(&conn_a, &serde_json::json!({ "titulo": "Doc Principal" })).unwrap();
        crate::db::criar_item(&conn_b, &serde_json::json!({ "titulo": "Doc Secundário" })).unwrap();
        drop(conn_b);

        let mut cfg = crate::workspace::Config::default();
        cfg.workspaces.push(crate::workspace::Workspace { nome: "Principal".into(), caminho: cam_a.clone() });
        cfg.workspaces.push(crate::workspace::Workspace { nome: "Secundário".into(), caminho: cam_b.clone() });
        cfg.ativa = Some(cam_a.clone());
        let cfg = std::sync::Arc::new(std::sync::RwLock::new(cfg));
        #[cfg(feature = "rede")]
        let rede = {
            let (tx_rede, _) = tokio::sync::broadcast::channel(16);
            std::sync::Arc::new(crate::rede::gerente::RedeGerente::novo(
                dir.clone(),
                std::sync::Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()),
                cfg.clone(),
                tx_rede,
            ))
        };
        let banco = std::sync::Arc::new(super::Estado {
            conn: std::sync::Mutex::new(conn_a),
            ativar_lock: tokio::sync::Mutex::new(()),
            outras: std::sync::Mutex::new(Default::default()),
            cfg,
            tela: tokio::sync::broadcast::channel(16).0,
            tela_estado: std::sync::Mutex::new(Default::default()),
            cofre: super::Cofre::default(),
            #[cfg(feature = "rede")]
            rede,
            #[cfg(not(feature = "rede"))]
            caminho_config: dir.join("config.toml"),
        });

        // Sem WORKSPACE_DO_PEDIDO: lê o workspace ativo ("Principal")
        let titulos_a: Vec<String> = super::com_async(&banco, |c| {
            Ok(crate::db::listar_itens(c, &crate::db::Filtro::default())?.into_iter().map(|i| i.titulo).collect())
        }).await.unwrap();
        assert_eq!(titulos_a, vec!["Doc Principal"]);

        // Com WORKSPACE_DO_PEDIDO apontando para o secundário: spawn_blocking preserva o seletor!
        let titulos_b: Vec<String> = super::WORKSPACE_DO_PEDIDO
            .scope(Some(cam_b.clone()), async {
                super::com_async(&banco, |c| {
                    Ok(crate::db::listar_itens(c, &crate::db::Filtro::default())?.into_iter().map(|i| i.titulo).collect())
                }).await
            })
            .await
            .unwrap();
        assert_eq!(titulos_b, vec!["Doc Secundário"]);

        drop(banco);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn etag_304_em_itens_formulas_e_workspaces() {
        let dir = std::env::temp_dir().join(format!("atelier-etag-itens-ws-{}", uuid::Uuid::new_v4()));
        let dir_a = dir.join("principal");
        let dir_b = dir.join("extra");
        std::fs::create_dir_all(&dir_a).unwrap();
        let cam_a = dir_a.to_string_lossy().to_string();
        let cam_b = dir_b.to_string_lossy().to_string();

        let b = estado_de_config_para_teste(&dir_a);
        // cria tipo, propriedades, fórmulas e item no workspace principal
        let (tipo, f1, f2) = super::com_async(&b, |c| {
            let tipo = crate::db::criar_tipo(c, &serde_json::json!({ "nome": "Tarefa" }))?;
            let num = crate::db::criar_propriedade(c, &serde_json::json!({ "nome": "Qtd", "especie": "numero" }))?;
            let f1 = crate::db::criar_propriedade(c, &serde_json::json!({ "nome": "F1", "especie": "formula", "config": { "expressao": "{Qtd} * 10" } }))?;
            let f2 = crate::db::criar_propriedade(c, &serde_json::json!({ "nome": "F2", "especie": "formula", "config": { "expressao": "{Qtd} + 5" } }))?;
            for p in [num, f1, f2] {
                crate::db::tipo_por_propriedade(c, tipo, p, &serde_json::json!({}))?;
            }
            crate::db::criar_item(c, &serde_json::json!({
                "titulo": "Item A",
                "tipo_id": tipo,
                "props": { num.to_string(): 4 }
            }))?;
            Ok((tipo, f1, f2))
        }).await.unwrap();

        // 1. GET /api/itens com queries distintas gera ETags distintos e responde 304 com x-atelier-workspace
        let r_nenhuma = super::listar(
            axum::extract::State(b.clone()),
            axum::http::HeaderMap::new(),
            axum::extract::Query(vec![("formulas".into(), "nenhuma".into())]),
        ).await.unwrap();
        let etag_nenhuma = r_nenhuma.headers().get(axum::http::header::ETAG).unwrap().to_str().unwrap().to_string();
        let ws_hdr = r_nenhuma.headers().get("x-atelier-workspace").unwrap().to_str().unwrap().to_string();
        let (st, lista_nenhuma) = ler_resposta_json(r_nenhuma).await;
        assert_eq!(st, axum::http::StatusCode::OK);
        assert!(lista_nenhuma[0]["props"].get(f1.to_string()).is_none());
        assert!(lista_nenhuma[0]["props"].get(f2.to_string()).is_none());

        let r_so_f1 = super::listar(
            axum::extract::State(b.clone()),
            axum::http::HeaderMap::new(),
            axum::extract::Query(vec![("formulas".into(), f1.to_string())]),
        ).await.unwrap();
        let etag_f1 = r_so_f1.headers().get(axum::http::header::ETAG).unwrap().to_str().unwrap().to_string();
        assert_ne!(etag_nenhuma, etag_f1);
        let (st, lista_f1) = ler_resposta_json(r_so_f1).await;
        assert_eq!(st, axum::http::StatusCode::OK);
        assert_eq!(lista_f1[0]["props"][f1.to_string()], serde_json::json!(40.0));
        assert!(lista_f1[0]["props"].get(f2.to_string()).is_none());

        // 304 com If-None-Match para `formulas=<f1>`, mantendo x-atelier-workspace
        let mut h_inm = axum::http::HeaderMap::new();
        h_inm.insert(axum::http::header::IF_NONE_MATCH, etag_f1.parse().unwrap());
        let r_304 = super::listar(
            axum::extract::State(b.clone()),
            h_inm.clone(),
            axum::extract::Query(vec![("formulas".into(), f1.to_string())]),
        ).await.unwrap();
        assert_eq!(r_304.status(), axum::http::StatusCode::NOT_MODIFIED);
        assert_eq!(r_304.headers().get("x-atelier-workspace").unwrap().to_str().unwrap(), ws_hdr);

        // Enviar o ETag de `formulas=<f1>` numa query diferente (`formulas=nenhuma`) NÃO devolve 304
        let r_outra = super::listar(
            axum::extract::State(b.clone()),
            h_inm.clone(),
            axum::extract::Query(vec![("formulas".into(), "nenhuma".into())]),
        ).await.unwrap();
        assert_eq!(r_outra.status(), axum::http::StatusCode::OK);

        // Criar novo item invalida o ETag de `formulas=<f1>`
        super::com_async(&b, move |c| {
            crate::db::criar_item(c, &serde_json::json!({ "titulo": "Item B", "tipo_id": tipo }))?;
            Ok(())
        }).await.unwrap();
        let r_novo = super::listar(
            axum::extract::State(b.clone()),
            h_inm,
            axum::extract::Query(vec![("formulas".into(), f1.to_string())]),
        ).await.unwrap();
        assert_eq!(r_novo.status(), axum::http::StatusCode::OK);
        assert_ne!(r_novo.headers().get(axum::http::header::ETAG).unwrap().to_str().unwrap(), etag_f1);

        // 2. GET /api/v2/workspaces: 200 -> 304 -> mutação na config -> 200 com novo ETag
        let r_ws1 = super::workspaces(axum::extract::State(b.clone()), axum::http::HeaderMap::new()).await;
        assert_eq!(r_ws1.status(), axum::http::StatusCode::OK);
        let etag_ws1 = r_ws1.headers().get(axum::http::header::ETAG).unwrap().to_str().unwrap().to_string();
        let ws_hdr1 = r_ws1.headers().get("x-atelier-workspace").unwrap().to_str().unwrap().to_string();
        assert!(!ws_hdr1.is_empty());

        let mut h_ws = axum::http::HeaderMap::new();
        h_ws.insert(axum::http::header::IF_NONE_MATCH, etag_ws1.parse().unwrap());
        let r_ws_304 = super::workspaces(axum::extract::State(b.clone()), h_ws.clone()).await;
        assert_eq!(r_ws_304.status(), axum::http::StatusCode::NOT_MODIFIED);
        assert_eq!(r_ws_304.headers().get("x-atelier-workspace").unwrap().to_str().unwrap(), ws_hdr1);

        // Acrescenta segundo workspace (sem tocar no config.toml global quando sem feature `rede`)
        #[cfg(feature = "rede")]
        let _ = super::criar_workspace(
            axum::extract::State(b.clone()),
            axum::Json(serde_json::json!({ "nome": "Extra", "caminho": cam_b })),
        ).await.unwrap();
        #[cfg(not(feature = "rede"))]
        {
            let mut cfg = b.cfg.write().unwrap();
            cfg.acrescentar("Extra", &cam_b).unwrap();
        }
        let r_ws2 = super::workspaces(axum::extract::State(b.clone()), h_ws).await;
        assert_eq!(r_ws2.status(), axum::http::StatusCode::OK);
        let etag_ws2 = r_ws2.headers().get(axum::http::header::ETAG).unwrap().to_str().unwrap().to_string();
        assert_ne!(etag_ws1, etag_ws2);

        // Renomear invalida também
        let mut h_ws2 = axum::http::HeaderMap::new();
        h_ws2.insert(axum::http::header::IF_NONE_MATCH, etag_ws2.parse().unwrap());
        #[cfg(feature = "rede")]
        let _ = super::renomear_workspace(
            axum::extract::State(b.clone()),
            axum::Json(serde_json::json!({ "caminho": cam_a, "nome": "Principal Renomeado" })),
        ).await.unwrap();
        #[cfg(not(feature = "rede"))]
        {
            let mut cfg = b.cfg.write().unwrap();
            cfg.renomear(&cam_a, "Principal Renomeado").unwrap();
        }
        let r_ws3 = super::workspaces(axum::extract::State(b.clone()), h_ws2).await;
        assert_eq!(r_ws3.status(), axum::http::StatusCode::OK);

        drop(b);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, feature = "rede"))]
mod testes_rotas_v2 {
    use super::*;
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    async fn pedir(addr: std::net::SocketAddr, metodo: &str, rota: &str, headers: &str, corpo: Value) -> (u16, String, Value) {
        let corpo = corpo.to_string();
        let pedido = format!(
            "{metodo} {rota} HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}",
            corpo.len()
        );
        let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tcp.write_all(pedido.as_bytes()).await.unwrap();
        let mut resposta = String::new();
        tcp.read_to_string(&mut resposta).await.unwrap();
        let (cab, corpo) = resposta.split_once("\r\n\r\n").unwrap();
        (cab[9..12].parse().unwrap(), cab.to_lowercase(), serde_json::from_str(corpo).unwrap_or_default())
    }

    #[tokio::test]
    async fn rotas_de_qualidade_e_avaliacao_da_orquestracao() {
        let dir = std::env::temp_dir().join(format!("atelier-qualidade-{}", uuid::Uuid::new_v4()));
        let caminho = dir.to_string_lossy().to_string();
        let arquivo = dir.join("telemetria").join("orquestracao.db");
        let medidas = crate::conversa::medicao::abrir_em(&arquivo).unwrap();
        let journal: String = medidas.pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
        assert_eq!(journal, "wal");

        let mut cfg = Config::default();
        cfg.acrescentar("Oficina", &caminho).unwrap();
        cfg.ativa = Some(caminho.clone());
        let cfg = Arc::new(std::sync::RwLock::new(cfg));
        let tela = tokio::sync::broadcast::channel(16).0;
        let rede = Arc::new(crate::rede::gerente::RedeGerente::novo(
            dir.clone(), Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()), cfg.clone(), tokio::sync::broadcast::channel(16).0,
        ));
        let banco = Estado::com_rede_para_teste(Connection::open_in_memory().unwrap(), cfg.clone(), tela, rede);
        let router = rotas_medicao(arquivo).with_state(banco);
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let servidor = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        let rota = "/api/orquestrador/qualidade";
        let (http, _, vazio) = pedir(addr, "GET", rota, "", Value::Null).await;
        assert_eq!(http, 200, "{vazio}");
        assert_eq!(vazio, json!({
            "dias":30,"precos_atualizados_em":"2026-12-23",
            "tipos":["correcao","funcionalidade","tela","teste","revisao","pesquisa","documento","edicao","outro"],
            "resumo":{"total_tarefas":0,"avaliadas":0,"taxa_primeira_pct":null,"voltas_medias":null,
                "custo_equiv_total_usd":null,"custo_efetivo_medio_usd":null,
                "tarefas_com_custo":0,"tarefas_sem_tokens":0,"retornos_depois":0},
            "matriz":[],"sugestoes":[],"retestes":[],"recentes":[],
        }));
        for (p, dia, t, tokens) in [("/outro", "2020-01-01T00:00:00Z".to_string(), 1, None),
            (caminho.as_str(), chrono::Utc::now().to_rfc3339(), 1, Some(10)),
            ("/outro", chrono::Utc::now().to_rfc3339(), 317, None)]
        {
            medidas.execute(
                "INSERT INTO tarefas_medidas (workspace,workspace_caminho,conversa_pai,tarefa_id,titulo,tipo,
                 modelo,provedor,estado,criada_em,tokens_entrada,aceita_primeira,aceita_orquestrador)
                 VALUES ('Oficina',?1,7,?2,'A tarefa','teste','claude-sonnet-5-5','anthropic','pronta',?3,?4,1,1)",
                rusqlite::params![p,t,dia,tokens],
            ).unwrap();
        }
        let (http, _, painel) = pedir(addr, "GET", rota, "", Value::Null).await;
        assert_eq!(http, 200, "{painel}");
        assert_eq!(painel["resumo"]["total_tarefas"], 2);
        assert_eq!(painel["matriz"][0]["tokens_entrada_medio"], 10.0);
        assert_eq!(painel["matriz"][0]["tokens_saida_medio"], Value::Null);
        assert_eq!(painel["matriz"][0]["tokens_cache_medio"], Value::Null);
        let (http, _, todos) = pedir(addr, "GET", &format!("{rota}?dias=0"), "", Value::Null).await;
        assert_eq!(http, 200, "{todos}");
        assert_eq!(todos["resumo"]["total_tarefas"], 3);

        let tarefa = "/api/orquestrador/tarefas/1/avaliacao";
        let (http, _, patch) = pedir(addr, "PATCH", tarefa, "", json!({
            "nota_paulo":2,"motivo_paulo":"Voltou no CI.","voltou_depois":true,"motivo_retorno":"Quebrou."
        })).await;
        assert_eq!(http, 200, "{patch}");
        assert_eq!(patch["registro"]["id"], 2);
        assert_eq!(patch["registro"]["aceita_primeira"],false);
        assert_eq!(patch["registro"]["nota_paulo"],2);
        let (http, _, atualizado) = pedir(addr, "GET", rota, "", Value::Null).await;
        assert_eq!(http,200);
        assert_eq!(atualizado["recentes"].as_array().unwrap().iter().find(|r|r["id"]==2).unwrap(), &patch["registro"]);
        let (http, _, ausente) = pedir(addr, "PATCH", "/api/orquestrador/tarefas/3/avaliacao", "", json!({"nota_paulo":5})).await;
        assert_eq!(http, 404, "{ausente}");
        let nota: Option<i64> = medidas.query_row(
            "SELECT nota_paulo FROM tarefas_medidas WHERE workspace_caminho = '/outro' AND tarefa_id = 317",
            [],
            |r| r.get(0),
        ).unwrap();
        assert_eq!(nota, None);
        cfg.write().unwrap().ativa = None;
        assert_eq!(pedir(addr, "PATCH", tarefa, "", json!({"nota_paulo":5})).await.0, 400);
        let id = "/api/orquestrador/medicoes/2";
        let (http, _, limpo) = pedir(addr, "PATCH", id, "", json!({"nota_paulo":null,"motivo_paulo":null})).await;
        assert_eq!(http, 200, "{limpo}");
        assert_eq!(limpo["registro"]["nota_paulo"],Value::Null);
        assert_eq!(limpo["registro"]["motivo_paulo"],Value::Null);
        assert_eq!(limpo["registro"]["voltou_depois"],true);
        assert_eq!(pedir(addr,"PATCH",id,"",json!({"nota_paulo":6})).await.0,400);
        assert_eq!(pedir(addr,"PATCH","/api/orquestrador/medicoes/999","",json!({})).await.0,404);

        let (http, _, resposta) = pedir(addr,"POST","/api/orquestrador/sugestoes/dispensar","",
            json!({"id":"subir:claude-sonnet-5-5:teste","amostra":5})).await;
        assert_eq!((http,resposta),(200,json!({"ok":true})));
        assert_eq!(medidas.query_row("SELECT amostra_dispensada FROM sugestoes_dispensadas",[],|r|r.get::<_, i64>(0)).unwrap(),5);
        servidor.abort();
        let _ = servidor.await;
        drop(medidas);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn contagens_das_visoes_e_etags_refletem_o_dominio() {
        let dir = std::env::temp_dir().join(format!("atelier-contagens-{}", uuid::Uuid::new_v4()));
        let caminho = dir.to_string_lossy();
        let mut cfg = Config::default();
        cfg.acrescentar("Contagens", &caminho).unwrap();
        cfg.ativa = Some(caminho.to_string());
        let db_path = workspace::banco_da(&caminho);
        let device = crate::sync::DeviceLocal::para_teste("teste-contagens", crate::sync::identidade::os_normalizado());
        let conn = db::abrir_com_device(&db_path, &device).unwrap();
        let tipo = db::criar_tipo(&conn, &json!({"nome": "Caso"})).unwrap();
        let status = db::criar_propriedade(&conn, &json!({
            "nome": "Situação teste", "especie": "status",
            "opcoes": [{"nome": "Aberto"}, {"nome": "Feito", "historico": true}]
        })).unwrap();
        db::tipo_por_propriedade(&conn, tipo, status, &json!({
            "opcoes": [{"nome": "Aberto"}, {"nome": "Feito", "historico": true}]
        })).unwrap();
        let prazo = db::criar_propriedade(&conn, &json!({"nome": "Prazo teste", "especie": "data"})).unwrap();
        db::tipo_por_propriedade(&conn, tipo, prazo, &json!({})).unwrap();
        for (titulo, tipo_id, situacao, dia, lixeira) in [
            ("Caso ativo", Some(tipo), "Aberto", "2026-12-23", false),
            ("Caso concluído", Some(tipo), "Feito", "2026-12-22", false),
            ("Caso na lixeira", Some(tipo), "Aberto", "2026-12-23", true),
            ("Outro assunto", Some(tipo), "Aberto", "2026-12-01", false),
            ("Caso avulso", None, "", "", false),
        ] {
            let id = db::criar_item(&conn, &json!({"titulo": titulo, "tipo_id": tipo_id, "props": {
                status.to_string(): situacao, prazo.to_string(): dia
            }})).unwrap();
            conn.execute("UPDATE notas SET criado_em = ? WHERE item_id = ?", rusqlite::params![dia, id]).unwrap();
            let nota = db::anotar(&conn, id, "atividade", "Paulo").unwrap();
            conn.execute("UPDATE notas SET criado_em = ? WHERE id = ?", rusqlite::params![dia, nota]).unwrap();
            if lixeira {
                db::apagar_item(&conn, id, "Paulo").unwrap();
            }
        }

        let casos = [
            (json!({"tipos":[tipo], "texto":"Caso", "esconder_historico":true}),
                format!("tipos={tipo}&q=Caso"), vec!["Caso ativo"]),
            (json!({"props":{status.to_string():["Feito"]}, "esconder_historico":true}),
                format!("p.{status}=Feito"), vec!["Caso concluído"]),
            (json!({"props":{status.to_string():["Feito"]}, "abertos":true}),
                format!("p.{status}=Feito"), vec![]),
            (json!({"sem_tipo":true, "texto":"Caso"}), "sem_tipo=1&q=Caso".into(), vec!["Caso avulso"]),
            (json!({"tipos":[tipo], "periodo":"hoje"}), format!("tipos={tipo}&de=2026-12-23&ate=2026-12-23"), vec!["Caso ativo"]),
            (json!({"tipos":[tipo], "periodo":"semana"}), format!("tipos={tipo}&de=2026-12-21&ate=2026-12-27"), vec!["Caso ativo", "Caso concluído"]),
            (json!({"tipos":[tipo], "periodo":"mes"}), format!("tipos={tipo}&de=2026-12-01&ate=2026-12-31"), vec!["Caso ativo", "Caso concluído", "Outro assunto"]),
            (json!({"tipos":[tipo], "datas":{prazo.to_string():{"modo":"vencidos"}}}),
                format!("tipos={tipo}&d.{prazo}=..2026-12-22"), vec!["Caso concluído", "Outro assunto"]),
            (json!({"tipos":[tipo], "datas":{prazo.to_string():{"modo":"hoje"}}}),
                format!("tipos={tipo}&d.{prazo}=2026-12-23..2026-12-23"), vec!["Caso ativo"]),
        ];
        let visoes: Vec<_> = casos.into_iter().enumerate().map(|(i, (filtro, query, titulos))| {
            let id = db::criar_visao(&conn, &json!({"nome":format!("Visão {i}"), "filtro":filtro})).unwrap();
            (id, query, titulos)
        }).collect();
        let linha = db::criar_visao(&conn, &json!({"nome":"Linha", "layout":"linha"})).unwrap();
        let versao = db::dominio_versao(&conn);
        let cfg = Arc::new(std::sync::RwLock::new(cfg));
        let tela = tokio::sync::broadcast::channel(16).0;
        let rede = Arc::new(crate::rede::gerente::RedeGerente::novo(
            dir.clone(), Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()), cfg.clone(), tokio::sync::broadcast::channel(16).0,
        ));
        let router = rotas(Estado::com_rede_para_teste(conn, cfg, tela, rede));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let servidor = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });

        let contagens = "/api/visoes/contagens?hoje=2026-12-23";
        let (http, _, corpo) = pedir(addr, "GET", contagens, "", Value::Null).await;
        assert_eq!(http, 200, "{corpo}");
        assert!(corpo.get(linha.to_string()).is_none());
        for (id, query, titulos) in visoes {
            let (http, _, lista) = pedir(addr, "GET", &format!("/api/itens?{query}"), "", Value::Null).await;
            assert_eq!(http, 200, "{lista}");
            let esperados = lista.as_array().unwrap().iter()
                .filter(|item| titulos.contains(&item["titulo"].as_str().unwrap())).count();
            assert_eq!(esperados, titulos.len(), "{query}");
            assert_eq!(corpo[id.to_string()], esperados, "{query}");
        }

        let escritora = db::abrir_conexao(&db_path).unwrap();
        crate::conversa::banco::criar(&escritora, None, "claude", None, "Teste", &json!({})).unwrap();
        assert_eq!(db::dominio_versao(&escritora), versao);
        let rotas = [("/api/esquema", ""), ("/api/visoes", ""), (contagens, "-2026-12-23")];
        for (rota, sufixo) in rotas {
            let etag = format!(r#""d{versao}{sufixo}""#);
            let (http, cab, _) = pedir(addr, "GET", rota, "Origin: http://localhost:1420\r\n", Value::Null).await;
            assert_eq!(http, 200);
            assert!(cab.contains(&format!("etag: {etag}\r\n")));
            assert!(cab.contains("access-control-expose-headers: etag"));
            let (http, cab, corpo) = pedir(addr, "GET", rota, &format!("If-None-Match: W/{etag}\r\n"), Value::Null).await;
            assert_eq!(http, 304);
            assert!(cab.contains(&format!("etag: {etag}\r\n")));
            assert_eq!(corpo, Value::Null);
        }
        let (http, cab, _) = pedir(addr, "GET", "/api/visoes/contagens?hoje=2026-12-24",
            &format!("If-None-Match: \"d{versao}-2026-12-23\"\r\n"), Value::Null).await;
        assert_eq!(http, 200);
        assert!(cab.contains(&format!("etag: \"d{versao}-2026-12-24\"\r\n")));

        db::criar_item(&escritora, &json!({"titulo":"Caso novo"})).unwrap();
        let nova = db::dominio_versao(&escritora);
        assert!(nova > versao);
        for (rota, sufixo) in rotas {
            let headers = format!("If-None-Match: \"d{versao}{sufixo}\"\r\n");
            let (http, cab, _) = pedir(addr, "GET", rota, &headers, Value::Null).await;
            assert_eq!(http, 200);
            assert!(cab.contains(&format!("etag: \"d{nova}{sufixo}\"\r\n")));
        }
        let (http, cab, _) = pedir(addr, "OPTIONS", contagens,
            "Origin: http://localhost:1420\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Headers: if-none-match\r\n",
            Value::Null).await;
        assert_eq!(http, 200);
        assert!(cab.lines().any(|l| l.starts_with("access-control-allow-headers:") && l.contains("if-none-match")));

        let recentes = db::criar_visao(&escritora, &json!({"nome":"Recentes", "filtro":{"recentes_dias":1}})).unwrap();
        let consulta = db::criar_visao(&escritora, &json!({"nome":"Consulta", "filtro":{
            "sql":"SELECT codigo FROM documentos WHERE titulo = 'Caso novo'"
        }})).unwrap();
        let (http, cab, corpo) = pedir(addr, "GET", contagens, &format!("If-None-Match: \"d{nova}-2026-12-23\"\r\n"), Value::Null).await;
        assert_eq!(http, 200, "{corpo}");
        assert!(!cab.lines().any(|l| l.starts_with("etag:")));
        assert_eq!(corpo[recentes.to_string()], 5);
        assert_eq!(corpo[consulta.to_string()], 1);
        servidor.abort();
        let _ = servidor.await;
        drop(escritora);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn workspaces_bancadas_e_tela_mantem_os_contratos() {
        let dir = std::env::temp_dir().join(format!("atelier-api-v2-{}", uuid::Uuid::new_v4()));
        let principal = dir.join("principal").to_string_lossy().into_owned();
        let oficina = dir.join("Oficina São Paulo").to_string_lossy().into_owned();
        let mut cfg = Config::default();
        cfg.acrescentar("Principal", &principal).unwrap();
        cfg.ativa = Some(principal.clone());
        let conn = db::abrir(&workspace::banco_da(&principal)).unwrap();
        let cfg = Arc::new(std::sync::RwLock::new(cfg));
        let tela = tokio::sync::broadcast::channel(16).0;
        let rede = Arc::new(crate::rede::gerente::RedeGerente::novo(
            dir.clone(),
            Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()),
            cfg.clone(),
            tokio::sync::broadcast::channel(16).0,
        ));
        let router = rotas(Estado::com_rede_para_teste(conn, cfg, tela, rede));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let servidor = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });

        let (_, _, nova) = pedir(addr, "GET", "/api/v2/workspaces", "", Value::Null).await;
        let (_, _, antiga) = pedir(addr, "GET", "/api/bancadas", "", Value::Null).await;
        assert_eq!(nova["workspaces"][0]["nome"], "Principal");
        assert_eq!(nova["workspaces"], antiga["bancadas"]);

        let (status, _, _) = pedir(addr, "POST", "/api/v2/workspaces/abrir", "", json!({"nome": "Oficina", "caminho": oficina})).await;
        assert_eq!(status, 200);
        let (status, _, _) = pedir(addr, "PUT", "/api/v2/bancadas", "", json!({"chave": "geral", "nome": "Mesa", "usado_em": 42})).await;
        assert_eq!(status, 200);
        for rota in ["/api/v2/bancadas", "/api/workspaces"] {
            let (status, _, lista) = pedir(addr, "GET", rota, "", Value::Null).await;
            assert_eq!(status, 200);
            assert_eq!(lista[0]["nome"], "Mesa");
        }

        let seletor = codificar_workspace(&oficina);
        let query = seletor.replace('%', "%25").replace('\\', "%255C");
        let (status, _, lista) = pedir(addr, "GET", &format!("/api/v2/bancadas?workspace={query}"), &format!("x-atelier-bancada: {seletor}\r\n"), Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(lista, json!([]));

        let (status, _, erro) = pedir(addr, "GET", "/api/v2/bancadas", "x-atelier-workspace: /um\r\nx-atelier-bancada: /outro\r\n", Value::Null).await;
        assert_eq!(status, 400);
        assert!(erro["erro"].as_str().unwrap().contains("conflitantes"));

        let (status, _, erro) = pedir(addr, "GET", "/api/v2/bancadas?bancada=C%253A%255CProjetos%255CS%25C3%25A3o", "", Value::Null).await;
        assert_eq!(status, 404);
        assert!(erro["erro"].as_str().unwrap().contains(r"C:\Projetos\São"));

        let (status, cab, _) = pedir(addr, "OPTIONS", "/api/v2/bancadas", "Origin: http://localhost:1420\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Headers: x-atelier-workspace,x-atelier-bancada\r\n", Value::Null).await;
        assert_eq!(status, 200);
        let permitidos = cab.lines().find(|l| l.starts_with("access-control-allow-headers:")).unwrap();
        assert!(permitidos.contains("x-atelier-workspace") && permitidos.contains("x-atelier-bancada"));

        for rota in ["/api/v2/rede/workspaces/ocultar", "/api/rede/bancadas/ocultar"] {
            let (status, _, erro) = pedir(addr, "POST", rota, "", Value::Null).await;
            assert_eq!(status, 403);
            assert_eq!(erro["codigo"], "nao_autorizado");
        }

        let mut pedido = format!("ws://{addr}/api/tela/eventos?workspace={query}").into_client_request().unwrap();
        pedido.headers_mut().insert("host", "127.0.0.1".parse().unwrap());
        pedido.headers_mut().insert("origin", "http://localhost:1420".parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(pedido).await.unwrap();
        let (status, _, _) = pedir(addr, "POST", "/api/v2/workspaces/ativar", "", json!({"caminho": oficina})).await;
        assert_eq!(status, 200);
        let evento = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
        let evento: Value = serde_json::from_str(evento.to_text().unwrap()).unwrap();
        assert_eq!(evento, json!({"acao": "workspace_ativo", "caminho": oficina}));

        for chave in ["raiz", "bancada"] {
            let (status, _, _) = pedir(addr, "POST", "/api/tela", "", json!({"acao": "terminal", (chave): true})).await;
            assert_eq!(status, 200);
            let evento = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
            let evento: Value = serde_json::from_str(evento.to_text().unwrap()).unwrap();
            assert_eq!(evento["cwd"], oficina);
        }

        for (nova, antiga) in [
            ("bancada", "workspace"), ("fechar_bancada", "fechar_workspace"),
            ("renomear_bancada", "renomear_workspace"), ("pedir_workspace", "pedir_bancada"),
        ] {
            for acao in [nova, antiga] {
                let (status, _, _) = pedir(addr, "POST", "/api/tela", "", json!({"acao": acao, "nome": "Mesa", "caminho": oficina})).await;
                assert_eq!(status, 200);
                let evento = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
                let evento: Value = serde_json::from_str(evento.to_text().unwrap()).unwrap();
                assert_eq!(evento["acao"], nova);
            }
        }

        drop(ws);
        servidor.abort();
        let _ = servidor.await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn rotas_aposentar_conversa_ler_conversa_assunto_e_detector_tela() {
        let dir = std::env::temp_dir().join(format!("atelier-api-wt8-{}", uuid::Uuid::new_v4()));
        let principal = dir.join("principal").to_string_lossy().into_owned();
        let mut cfg = Config::default();
        cfg.acrescentar("Principal", &principal).unwrap();
        cfg.ativa = Some(principal.clone());
        let conn = db::abrir(&workspace::banco_da(&principal)).unwrap();

        // Cria conversa com eventos em 2 assuntos + arquivo na pasta da conversa
        let cid = crate::conversa::banco::criar(&conn, None, "claude", Some(&principal), "Conversa WT8", &json!({})).unwrap();
        let cuuid = crate::conversa::banco::uuid_da_conversa(&conn, cid).unwrap();
        crate::conversa::banco::gravar_evento(&conn, cid, 0, &json!({ "tipo": "usuario", "texto": "assunto um msg", "hora": "2026-12-25T10:00:00Z" })).unwrap();
        crate::conversa::banco::gravar_evento(&conn, cid, 1, &json!({ "tipo": "texto", "agente": "claude", "texto": "resposta um", "hora": "2026-12-25T10:00:05Z" })).unwrap();
        crate::conversa::banco::gravar_evento(&conn, cid, 2, &json!({ "tipo": "assunto", "nome": "Frente B", "hora": "2026-12-25T10:05:00Z", "desfeito": false })).unwrap();
        crate::conversa::banco::gravar_evento(&conn, cid, 3, &json!({ "tipo": "usuario", "texto": "assunto dois msg", "hora": "2026-12-25T10:06:00Z" })).unwrap();

        let pasta_conv = std::path::Path::new(&principal).join("conversas").join(&cuuid);
        std::fs::create_dir_all(&pasta_conv).unwrap();
        std::fs::write(pasta_conv.join("nota.txt"), b"conteudo importante").unwrap();

        let cfg = Arc::new(std::sync::RwLock::new(cfg));
        let tela = tokio::sync::broadcast::channel(16).0;
        let rede = Arc::new(crate::rede::gerente::RedeGerente::novo(
            dir.clone(),
            Arc::new(crate::rede::chaveiro::ChaveiroMemoria::novo()),
            cfg.clone(),
            tokio::sync::broadcast::channel(16).0,
        ));
        let token = rede.token_sessao_janela().to_string();
        let router = rotas(Estado::com_rede_para_teste(conn, cfg, tela, rede));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let servidor = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });

        // 1) ler_conversa com listar_assuntos e filtro por assunto
        let (st, _, lista_as) = pedir(
            addr,
            "POST",
            &format!("/api/conversas/{cid}/ferramenta"),
            "",
            json!({ "nome": "ler_conversa", "args": { "id": cid, "listar_assuntos": true } }),
        )
        .await;
        assert_eq!(st, 200, "{lista_as}");
        assert_eq!(lista_as["ok"], true);
        assert_eq!(lista_as["resultado"]["assuntos"].as_array().unwrap().len(), 2);
        assert_eq!(lista_as["resultado"]["assuntos"][1]["nome"], "Frente B");

        let (st, _, ler_b) = pedir(
            addr,
            "POST",
            &format!("/api/conversas/{cid}/ferramenta"),
            "",
            json!({ "nome": "ler_conversa", "args": { "id": cid, "assunto": "Frente B" } }),
        )
        .await;
        assert_eq!(st, 200, "{ler_b}");
        let txt_b = ler_b["resultado"].as_str().unwrap();
        assert!(txt_b.contains("assunto dois msg"), "{txt_b}");
        assert!(!txt_b.contains("assunto um msg"), "{txt_b}");

        // 2) Rotas HTTP #76: abre WS real na conversa ociosa -> /aposentar/analise (200) -> /aposentar (200)
        //    -> WS recebe meta aposentada -> GET /api/conversas/{cid} (200 com aposentada_em) -> novo WS 400 -> /restaurar
        let mut req_ws_aberto = format!("ws://{addr}/api/conversas/{cid}/ws").into_client_request().unwrap();
        req_ws_aberto.headers_mut().insert("host", "127.0.0.1".parse().unwrap());
        req_ws_aberto.headers_mut().insert("origin", "http://localhost:1420".parse().unwrap());
        let (mut ws_stream, _) = tokio_tungstenite::connect_async(req_ws_aberto)
            .await
            .expect("WS inicial na conversa ativa deve conectar");
        use futures_util::StreamExt;
        let foto_inicial = tokio::time::timeout(std::time::Duration::from_secs(3), ws_stream.next())
            .await
            .expect("timeout esperando foto inicial")
            .expect("stream fechou")
            .expect("erro lendo foto inicial");
        assert!(foto_inicial.to_text().unwrap().contains("\"op\":\"tudo\""));

        let (st, _, analise) = pedir(addr, "GET", &format!("/api/conversas/{cid}/aposentar/analise"), "", Value::Null).await;
        assert_eq!(st, 200, "analise deve responder 200 mesmo com WS aberto na aba ociosa: {analise}");
        assert_eq!(analise["total_eventos"], 4);
        assert_eq!(analise["arquivos"], 1);

        let (st, _, apos) = pedir(
            addr,
            "POST",
            &format!("/api/conversas/{cid}/aposentar"),
            "",
            json!({ "descartar_saidas_ferramentas": false, "lixeira_arquivos": [] }),
        )
        .await;
        assert_eq!(st, 200, "aposentar deve responder 200 mesmo com WS aberto na aba ociosa: {apos}");
        assert_eq!(apos["aposentada"], true);
        let zip_rel = apos["zip"].as_str().unwrap();
        assert!(std::path::Path::new(&principal).join(zip_rel).is_file());

        // WS aberto recebe broadcast `op: "meta"` com `aposentada_em` preenchido
        let mut recebeu_meta_aposentada = false;
        while let Ok(Some(Ok(msg))) = tokio::time::timeout(std::time::Duration::from_secs(2), ws_stream.next()).await {
            if let Ok(txt) = msg.to_text()
                && let Ok(v) = serde_json::from_str::<Value>(txt)
                && v["op"] == "meta"
                && v["conversa"]["aposentada_em"].is_string()
            {
                recebeu_meta_aposentada = true;
                break;
            }
        }
        assert!(recebeu_meta_aposentada, "WS aberto deveria receber op: meta com aposentada_em");
        drop(ws_stream);

        // GET /api/conversas/{cid} retorna 200 com aposentada_em preenchido (sem subir Ator), e 404 para ID inexistente
        let (st, _, det) = pedir(addr, "GET", &format!("/api/conversas/{cid}"), "", Value::Null).await;
        assert_eq!(st, 200, "{det}");
        assert_eq!(det["id"], cid);
        assert!(det["aposentada_em"].is_string(), "{det}");
        assert_eq!(det["aposentada_zip"], json!(zip_rel));
        let (st_404, _, _) = pedir(addr, "GET", "/api/conversas/999999", "", Value::Null).await;
        assert_eq!(st_404, 404);

        // Listagem padrão (`arquivadas=0`) oculta conversa aposentada; `arquivadas=1` mantém visível para restaurar
        let (st, _, lista_ativas) = pedir(addr, "GET", "/api/conversas", "", Value::Null).await;
        assert_eq!(st, 200);
        assert!(
            !lista_ativas.as_array().unwrap().iter().any(|c| c["id"] == cid),
            "listagem ativa não deve incluir conversa aposentada: {lista_ativas}"
        );
        let (st, _, lista_arq) = pedir(addr, "GET", "/api/conversas?arquivadas=1", "", Value::Null).await;
        assert_eq!(st, 200);
        assert!(
            lista_arq.as_array().unwrap().iter().any(|c| c["id"] == cid),
            "listagem arquivadas=1 deve incluir conversa aposentada para restauração: {lista_arq}"
        );

        // Abertura de WS em conversa aposentada retorna 400 orientando restaurar (sem travar)
        let mut req_ws = format!("ws://{addr}/api/conversas/{cid}/ws").into_client_request().unwrap();
        req_ws.headers_mut().insert("host", "127.0.0.1".parse().unwrap());
        req_ws.headers_mut().insert("origin", "http://localhost:1420".parse().unwrap());
        let err_ws = tokio_tungstenite::connect_async(req_ws).await.expect_err("WS em conversa aposentada deve falhar");
        match err_ws {
            tokio_tungstenite::tungstenite::Error::Http(resp) => {
                assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
                let corpo = String::from_utf8_lossy(resp.body().as_deref().unwrap_or_default()).to_string();
                assert!(corpo.contains("restaure"), "{corpo}");
            }
            outro => panic!("esperava HTTP 400 no WS da conversa aposentada, veio: {outro:?}"),
        }

        // Restaurar conversa traz eventos e arquivo de volta
        let (st, _, rest) = pedir(addr, "POST", &format!("/api/conversas/{cid}/restaurar"), "", Value::Null).await;
        assert_eq!(st, 200, "{rest}");
        assert_eq!(rest["restaurada"], true);
        assert_eq!(rest["total_eventos"], 4);
        assert!(pasta_conv.join("nota.txt").is_file());

        let (st, _, det_rest) = pedir(addr, "GET", &format!("/api/conversas/{cid}"), "", Value::Null).await;
        assert_eq!(st, 200, "{det_rest}");
        assert!(det_rest["aposentada_em"].is_null(), "{det_rest}");

        // 3) Rotas HTTP #150 Detector: exigem x-atelier-rede-token
        let (st, _, sem_tok) = pedir(addr, "GET", "/api/rede/tela/detector", "", Value::Null).await;
        assert_eq!(st, 403, "{sem_tok}");
        assert_eq!(sem_tok["codigo"], "nao_autorizado");

        let (st, _, tok_errado) = pedir(
            addr,
            "PUT",
            "/api/rede/tela/detector",
            "x-atelier-rede-token: invalido\r\n",
            json!({ "habilitado": false, "silencio_agente_segs": 20, "detectar_urgencia_so": true, "incluir_titulo_janela": false, "regras": [] }),
        )
        .await;
        assert_eq!(st, 403, "{tok_errado}");

        let cab_tok = format!("x-atelier-rede-token: {token}\r\n");
        let (st, _, cfg_ini) = pedir(addr, "GET", "/api/rede/tela/detector", &cab_tok, Value::Null).await;
        assert_eq!(st, 200, "{cfg_ini}");
        assert_eq!(cfg_ini["habilitado"], true);
        assert_eq!(cfg_ini["silencio_agente_segs"], 12);
        assert_eq!(cfg_ini["incluir_titulo_janela"], false);

        let (st, _, cfg_salva) = pedir(
            addr,
            "PUT",
            "/api/rede/tela/detector",
            &cab_tok,
            json!({
                "habilitado": true,
                "silencio_agente_segs": 25,
                "detectar_urgencia_so": false,
                "incluir_titulo_janela": false,
                "regras": [{ "nome": "Dialogo", "app_contem": "pinentry", "so_durante_turno_ativo": true }]
            }),
        )
        .await;
        assert_eq!(st, 200, "{cfg_salva}");
        assert_eq!(cfg_salva["silencio_agente_segs"], 25);
        assert_eq!(cfg_salva["detectar_urgencia_so"], false);
        assert_eq!(cfg_salva["regras"].as_array().unwrap().len(), 1);

        let (st, _, cfg_lida) = pedir(addr, "GET", "/api/rede/tela/detector", &cab_tok, Value::Null).await;
        assert_eq!(st, 200, "{cfg_lida}");
        assert_eq!(cfg_lida, cfg_salva);

        servidor.abort();
        let _ = servidor.await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(all(test, feature = "rede"))]
mod testes_foto_da_tela {
    use super::*;

    #[test]
    fn esquecer_workspace_limpa_a_ultima_foto_e_a_foto_viva() {
        let dir = std::env::temp_dir().join(format!("atelier-foto-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let caminho = dir.to_string_lossy().into_owned();
        let raiz = crate::terminal::caminho_canonico(&caminho).unwrap();
        let mesa = MesaAbertaTela {
            chave: "geral".into(),
            titulo: "Geral".into(),
            doc_codigo: None,
            ativa: true,
            abas: Vec::new(),
        };
        {
            let mut tela = tela_estruturado().lock().unwrap();
            tela.ultima_foto.insert(raiz.clone(), (agora_rfc3339(), vec![mesa.clone()]));
            tela.por_workspace.insert(raiz, (None, vec![mesa]));
        }
        assert!(ultima_foto_da_tela(&caminho).is_some() && foto_viva_da_tela(&caminho).is_some());
        esquecer_foto_da_tela(&caminho);
        assert!(ultima_foto_da_tela(&caminho).is_none(), "a última foto não sobrevive ao workspace removido");
        assert!(foto_viva_da_tela(&caminho).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
