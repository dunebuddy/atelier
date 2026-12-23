//! Suíte E2E dedicada da Fatia 6 da v0.5.0:
//! sincronização cifrada do Cofre (`cofre:<bancada_id>`, `K_cofre_sync_vN`, `Compressao::Nenhuma`),
//! bootstrap sem `cofre.db` prévio, LWW preservando `id` local, zero texto claro em `atelier.db`,
//! recusa estrita para `Companion` e `Librarian`, rotação de `K_cofre_sync` pós-revogação + relay
//! multi-hop `A → B → C`, escrita externa MCP via `POST /api/sync/notificar` (`escopo: "cofre"`),
//! preferências globais vs. locais (allowlist anti-RCE, lock atômico e broadcast WS) e contratos
//! v0.5.1/v0.6.0 (`objeto_tag`, `sinal_atencao` autenticado pelo AEAD e `Par > Librarian`).
//!
//! Usa exclusivamente `ChaveiroMemoria`, pastas temporárias isoladas em `std::env::temp_dir()`,
//! isolamento de chave local SQLite3MC em memória por pasta (`cofre::registrar_pasta_isolada`),
//! `DeviceLocal::carregar_ou_criar_em` e portas efêmeras em `127.0.0.1:0`
//! (`com_loopback_teste(true)`), sem jamais tocar `~/atelier`, o chaveiro real ou `ATELIER_HOME`.
#![cfg(feature = "rede")]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use atelier_core::api::{Estado, rotas};
use atelier_core::workspace::{self, Workspace, Config, UsoAgente};
use atelier_core::cofre::{self, OpCofre, ResultadoAplicacaoCofre};
use atelier_core::db;
use atelier_core::rede::catalogo::{CatalogoDono, PreferenciaGlobalSync};
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::cripto::{
    ChaveSimetrica, calcular_objeto_tag, derivar_chave_dedup, desserializar_cabecalho,
};
use atelier_core::rede::gerente::{
    MensagemControleRede, RedeGerente, ReqEntrarRede, ResultadoEntrarRede,
};
use atelier_core::rede::protocolo_p1::{
    MensagemP1, OpCifradaP1, abrir_e_validar_op_p1, selar_op_p1,
};
use atelier_core::rede::sync_catalogo::{
    aplicar_payload_catalogo_sync, montar_payload_catalogo_sync,
};
use atelier_core::rede::sync_cofre::{
    abrir_e_validar_op_cofre, ler_lote_cofre_para_peer, selar_op_cofre,
};
use atelier_core::rede::tipos::{
    CanalTransporte, Compressao, ErroRede, EventoSinalAtencao, FonteSync, PapelDispositivo,
    TipoChave, TipoSinalAtencao, ordenar_fontes_sync, ordenar_fontes_sync_cofre,
};
use atelier_core::rede::transporte::{ConexaoAutenticada, QuadroTransporte};
use atelier_core::sync::identidade::{Autor, DeviceLocal, Hlc, agora_ms};
use atelier_core::sync::log::SyncOp;
use ed25519_dalek::SigningKey;
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use uuid::Uuid;

// ---------- Helpers de infraestrutura isolada ----------

struct PastaTemp(PathBuf);

impl PastaTemp {
    fn nova(nome: &str) -> Self {
        let p = std::env::temp_dir().join(format!("atelier-f6p5-{nome}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        cofre::registrar_pasta_isolada(&p);
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PastaTemp {
    fn drop(&mut self) {
        cofre::desregistrar_pasta_isolada(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn escrever_device_local(pasta: &Path, device_id: &str, nome: &str, os: &str) -> DeviceLocal {
    let dev = DeviceLocal {
        device_id: device_id.to_string(),
        encarnacao_id: Uuid::new_v4().to_string(),
        nome: nome.to_string(),
        os: os.to_string(),
    };
    let conteudo = toml::to_string_pretty(&dev).unwrap();
    std::fs::write(pasta.join("device.toml"), conteudo).unwrap();
    dev
}

struct NoTeste {
    tmp: PastaTemp,
    chaveiro: Arc<ChaveiroMemoria>,
    cfg: Arc<RwLock<Config>>,
    gerente: Arc<RedeGerente>,
    rx_tela: broadcast::Receiver<Value>,
    rx_tela_texto: broadcast::Receiver<String>,
    tx_tela_texto: broadcast::Sender<String>,
}

impl NoTeste {
    fn novo(nome: &str, os: Option<&str>) -> Self {
        Self::novo_com_autoconexao(nome, os, true)
    }

    fn novo_sem_autoconexao(nome: &str, os: Option<&str>) -> Self {
        Self::novo_com_autoconexao(nome, os, false)
    }

    fn novo_com_autoconexao(nome: &str, os: Option<&str>, reconexao_auto: bool) -> Self {
        let tmp = PastaTemp::nova(nome);
        if let Some(os_str) = os {
            let dev_id = format!("dev-{nome}-{}", Uuid::new_v4().simple());
            let _ = escrever_device_local(tmp.path(), &dev_id, nome, os_str);
        }
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let cfg = Arc::new(RwLock::new(Config::default()));
        let (tx_tela, rx_tela) = broadcast::channel(512);
        let (tx_tela_texto, rx_tela_texto) = broadcast::channel(512);
        let gerente = Arc::new(
            RedeGerente::novo(
                tmp.path().to_path_buf(),
                chaveiro.clone(),
                cfg.clone(),
                tx_tela,
            )
            .com_tela_texto(tx_tela_texto.clone())
            .com_loopback_teste(true)
            .com_watcher_habilitado_teste(false)
            .com_reconexao_automatica_teste(reconexao_auto),
        );
        gerente.configurar_estado_cfg(cfg.clone(), tmp.path().join("config.toml"));
        Self {
            tmp,
            chaveiro,
            cfg,
            gerente,
            rx_tela,
            rx_tela_texto,
            tx_tela_texto,
        }
    }

    fn device(&self) -> DeviceLocal {
        DeviceLocal::carregar_ou_criar_em(self.tmp.path()).unwrap()
    }

    fn pub_ed25519(&self, dono_id: &str) -> [u8; 32] {
        self.chaveiro
            .carregar_anel(dono_id)
            .unwrap()
            .unwrap()
            .device_ed25519_pub()
    }

    fn pub_x25519(&self, dono_id: &str) -> [u8; 32] {
        self.chaveiro
            .carregar_anel(dono_id)
            .unwrap()
            .unwrap()
            .device_x25519_pub()
    }

    fn signing_key(&self, dono_id: &str) -> SigningKey {
        let anel = self.chaveiro.carregar_anel(dono_id).unwrap().unwrap();
        SigningKey::from_bytes(&anel.device_ed25519_priv)
    }

    fn addr(&self) -> SocketAddr {
        self.gerente.enderecos_ouvintes()[0]
    }

    fn caminho_workspace(&self, nome: &str) -> Option<String> {
        self.cfg
            .read()
            .unwrap()
            .workspaces
            .iter()
            .find(|b| b.nome == nome)
            .map(|b| b.caminho.clone())
    }

    fn abrir_banco(&self, caminho_workspace: &str) -> Connection {
        let dev = self.device();
        db::abrir_com_device(&workspace::banco_da(caminho_workspace), &dev).unwrap()
    }
}

fn criar_workspace_com_item(
    pasta_atelier: &Path,
    nome: &str,
    slug: &str,
    titulo_inicial: &str,
) -> (Workspace, String) {
    let dir = pasta_atelier.join("bancadas").join(slug);
    std::fs::create_dir_all(dir.join("itens")).unwrap();
    let caminho = dir.to_string_lossy().to_string();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    let conn = db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap();
    let tipo_id = db::criar_tipo(&conn, &json!({ "nome": "Nota", "icone": "📝" })).unwrap();
    db::criar_item(
        &conn,
        &json!({
            "titulo": titulo_inicial,
            "tipo_id": tipo_id,
            "corpo": format!("Corpo inicial de {nome}"),
        }),
    )
    .unwrap();
    let workspace_id: String = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    (
        Workspace {
            nome: nome.to_string(),
            caminho,
        },
        workspace_id,
    )
}

fn chave_da_tela(caminho: &str) -> String {
    caminho.to_lowercase().replace('/', "\\")
}

fn contar_ocorrencias_bytes(palheiro: &[u8], agulha: &[u8]) -> usize {
    if agulha.is_empty() || palheiro.len() < agulha.len() {
        return 0;
    }
    palheiro.windows(agulha.len()).filter(|w| *w == agulha).count()
}

fn assert_zero_bytes_em_arquivo(caminho: &Path, agulha: &[u8]) {
    if !caminho.exists() {
        return;
    }
    let conteudo = std::fs::read(caminho)
        .unwrap_or_else(|e| panic!("falha lendo '{}' para auditoria: {e}", caminho.display()));
    let ocorrencias = contar_ocorrencias_bytes(&conteudo, agulha);
    assert_eq!(
        ocorrencias,
        0,
        "VAZAMENTO EM TEXTO CLARO: encontrados {ocorrencias} byte-matches em '{}'",
        caminho.display()
    );
}

fn auditar_arquivos_disco_sem_segredo(
    pasta_atelier: &Path,
    pasta_workspace: &Path,
    agulha: &[u8],
) {
    let alvos = [
        pasta_workspace.join("atelier.db"),
        pasta_workspace.join("atelier.db-wal"),
        pasta_workspace.join("atelier.db-shm"),
        pasta_atelier.join("catalogo_dono.db"),
        pasta_atelier.join("catalogo_dono.db-wal"),
        pasta_workspace.join(cofre::ARQUIVO),
        pasta_workspace.join(format!("{}-wal", cofre::ARQUIVO)),
    ];
    for alvo in &alvos {
        assert_zero_bytes_em_arquivo(alvo, agulha);
    }
}

async fn aguardar_ate<F>(prazo: Duration, mut cond: F, descricao: &str)
where
    F: FnMut() -> bool,
{
    let inicio = Instant::now();
    loop {
        if cond() {
            return;
        }
        assert!(
            inicio.elapsed() < prazo,
            "timeout ({prazo:?}) aguardando condição: {descricao}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn drenar_eventos_json(rx: &mut broadcast::Receiver<Value>) -> Vec<Value> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(v) => out.push(v),
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
    out
}

fn drenar_eventos_texto(rx: &mut broadcast::Receiver<String>) -> Vec<Value> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(s) => {
                if let Ok(v) = serde_json::from_str::<Value>(&s) {
                    out.push(v);
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
    out
}

async fn esperar_aprovacao_servidor(rx: &mut broadcast::Receiver<Value>) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if ev.get("acao").and_then(Value::as_str) == Some("rede")
                        && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                        && ev.get("lado").and_then(Value::as_str) == Some("servidor")
                    {
                        return ev["sessao_id"].as_str().unwrap().to_string();
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("canal tela fechou aguardando aprovação no servidor: {e}"),
            }
        }
    })
    .await
    .expect("timeout aguardando pedido de aprovação no servidor")
}

async fn parear_por_qr_com_aprovacao(
    servidor: &mut NoTeste,
    cliente: &NoTeste,
    papel: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
    nome_dispositivo: &str,
    cliente_ouve_loopback: bool,
) -> ResultadoEntrarRede {
    let dados_qr = servidor
        .gerente
        .iniciar_pareamento(papel, workspaces_autorizados)
        .await
        .unwrap();
    let cli_g = Arc::clone(&cliente.gerente);
    let nome = nome_dispositivo.to_string();
    let qr_payload = dados_qr.qr_payload.clone();
    let h = tokio::spawn(async move {
        cli_g
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(qr_payload),
                papel: Some(papel),
                nome_dispositivo: Some(nome),
                interfaces: cliente_ouve_loopback.then(|| vec!["127.0.0.1".into()]),
                porta: cliente_ouve_loopback.then_some(0),
                ..Default::default()
            })
            .await
    });

    let sessao_id = esperar_aprovacao_servidor(&mut servidor.rx_tela).await;
    servidor.gerente.confirmar_sas(&sessao_id, true).unwrap();

    h.await.unwrap().unwrap()
}

/// Faz uma requisição HTTP/1.1 real contra `127.0.0.1:<porta>` com `Origin` opcional
/// (quando `Some("http://tauri.localhost")`, passa na guarda `so_da_tela`).
async fn http_req_com_origem(
    porta: u16,
    metodo: &str,
    caminho: &str,
    corpo: Option<&Value>,
    origem: Option<&str>,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", porta)).await.unwrap();
    let header_origem = origem
        .map(|o| format!("Origin: {o}\r\n"))
        .unwrap_or_default();
    let req = match corpo {
        Some(v) => {
            let b = v.to_string();
            format!(
                "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\n{header_origem}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                b.len()
            )
        }
        None => format!(
            "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\n{header_origem}Connection: close\r\n\r\n"
        ),
    };
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();

    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let resp_str = String::from_utf8(resp).unwrap();
    let (cab, body) = resp_str
        .split_once("\r\n\r\n")
        .expect("resposta HTTP sem separador CRLFCRLF");
    let status: u16 = cab
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let parsed: Value = serde_json::from_str(body.trim())
        .unwrap_or_else(|e| panic!("corpo JSON inválido ({e}) [status {status}]: {body}"));
    (status, parsed)
}

/// Faz uma requisição HTTP/1.1 real contra `127.0.0.1:<porta>` enviando `Host: 127.0.0.1`
/// sem `Origin` e sem `x-atelier-rede-token` (exatamente como `atelier-mcp` chama).
async fn http_req_mcp(
    porta: u16,
    metodo: &str,
    caminho: &str,
    corpo: Option<&Value>,
) -> (u16, Value) {
    http_req_com_origem(porta, metodo, caminho, corpo, None).await
}

async fn esperar_erro_controle(
    conn: &mut ConexaoAutenticada<tokio_rustls::client::TlsStream<TcpStream>>,
) -> String {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            match conn.receber_quadro().await.unwrap() {
                QuadroTransporte::Dados(bytes) => {
                    if let Ok(MensagemControleRede::ErroControle { mensagem }) =
                        serde_json::from_slice::<MensagemControleRede>(&bytes)
                    {
                        return mensagem;
                    }
                }
                QuadroTransporte::Ping(_) | QuadroTransporte::Pong(_) => continue,
            }
        }
    })
    .await
    .expect("timeout aguardando ErroControle do nó receptor")
}

/// Monta um par (A, B) pareado e conectado em mTLS loopback real com a bancada `"Principal"`
/// conciliada e P1 em dia em ambos os lados.
async fn montar_par_conectado(
    prefixo: &str,
    os_a: Option<&str>,
    os_b: Option<&str>,
) -> (NoTeste, NoTeste, Workspace, String, String, String) {
    let mut no_a = NoTeste::novo(&format!("{prefixo}-a"), os_a);
    let (banc_a, workspace_id) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        &format!("Item Base {prefixo}"),
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
        workspace::salvar_em(&no_a.tmp.path().join("config.toml"), &cfg).unwrap();
    }
    let no_b = NoTeste::novo(&format!("{prefixo}-b"), os_b);

    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criada.dono_id.clone();

    let res_b = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Par B",
        true,
    )
    .await;
    assert!(matches!(res_b, ResultadoEntrarRede::Concluido { .. }));

    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || no_b.caminho_workspace("Principal").is_some(),
        "bancada Principal conciliada em B",
    )
    .await;
    let caminho_b = no_b.caminho_workspace("Principal").unwrap();

    {
        let mut cfg_b = no_b.cfg.write().unwrap();
        cfg_b.ativa = Some(caminho_b.clone());
        workspace::salvar_em(&no_b.tmp.path().join("config.toml"), &cfg_b).unwrap();
    }
    {
        let _conn_b = no_b.abrir_banco(&caminho_b);
    }

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            st_a.p1_em_dia
                && st_b.p1_em_dia
                && st_a.pendencias_sync == 0
                && st_b.pendencias_sync == 0
        },
        "convergência P1 inicial entre A e B",
    )
    .await;

    (no_a, no_b, banc_a, caminho_b, workspace_id, dono_id)
}

fn ler_sync_op_por_seq(conn: &Connection, seq: i64, dono_id: &str) -> SyncOp {
    let mut op: SyncOp = conn
        .query_row(
            "SELECT seq, op_id, device_id, hlc, tabela, entidade_uuid, objeto_tag, tipo_op,
                    contexto_causal, payload, autor_json, assinatura, origem, criado_em
             FROM sync_ops WHERE seq = ?1",
            [seq],
            |r| {
                let ctx_str: String = r.get(8)?;
                let pay_str: String = r.get(9)?;
                let autor_str: String = r.get(10)?;
                let autor: Autor = serde_json::from_str(&autor_str).unwrap();
                Ok(SyncOp {
                    seq: r.get(0)?,
                    op_id: r.get(1)?,
                    device_id: r.get(2)?,
                    hlc: r.get(3)?,
                    tabela: r.get(4)?,
                    entidade_uuid: r.get(5)?,
                    objeto_tag: r.get(6)?,
                    tipo_op: r.get(7)?,
                    contexto_causal: serde_json::from_str(&ctx_str).unwrap_or(json!({})),
                    payload: serde_json::from_str(&pay_str).unwrap_or(json!({})),
                    autor,
                    assinatura: r.get(11)?,
                    origem: r.get(12)?,
                    criado_em: r.get(13)?,
                })
            },
        )
        .unwrap();
    if op.autor.tipo.eq_ignore_ascii_case("humano") {
        op.autor.id = dono_id.to_string();
    }
    op
}

// ---------- Cenário 1 ----------

#[tokio::test]
async fn e2e_1_cofre_sync_linux_windows_bootstrap_lww_e_zero_texto_em_atelier_db() {
    let (no_a, mut no_b, banc_a, caminho_b, _workspace_id, _dono_id) =
        montar_par_conectado("e2e1", Some("linux"), Some("windows")).await;

    let dev_a = no_a.device();
    let dev_b = no_b.device();
    assert_eq!(dev_a.os, "linux");
    assert_eq!(dev_b.os, "windows");

    let pasta_banc_a = PathBuf::from(&banc_a.caminho);
    let pasta_banc_b = PathBuf::from(&caminho_b);
    let cofre_b_path = pasta_banc_b.join(cofre::ARQUIVO);
    assert!(
        !cofre_b_path.exists(),
        "B (windows) não deve ter cofre.db prévio antes de receber ops válidas"
    );

    let _ = drenar_eventos_json(&mut no_b.rx_tela);
    let _ = drenar_eventos_texto(&mut no_b.rx_tela_texto);

    const VALOR_SECRETO: &str = "sk-live-segredo-unico-99999";

    // A cria API_PROD, atualiza, cria TEMP e apaga TEMP (tombstone).
    let (id_prod_a, uuid_temp) = {
        let id_prod = cofre::criar_com_device(
            &banc_a.caminho,
            "API_PROD",
            "descricao inicial",
            "api_prod_key",
            VALOR_SECRETO,
            None,
            &dev_a,
        )
        .unwrap();
        cofre::atualizar_com_device(
            &banc_a.caminho,
            id_prod,
            &json!({
                "descricao": "chave de producao atualizada",
                "valor": VALOR_SECRETO,
            }),
            &dev_a,
        )
        .unwrap();

        let id_temp = cofre::criar_com_device(
            &banc_a.caminho,
            "TEMP",
            "temporario",
            "tmp_key",
            "valor-temporario-descartavel",
            None,
            &dev_a,
        )
        .unwrap();
        let conn_a = cofre::abrir_com_device(&banc_a.caminho, &dev_a).unwrap();
        let uuid_t: String = conn_a
            .query_row("SELECT uuid FROM segredos WHERE id = ?1", [id_temp], |r| {
                r.get(0)
            })
            .unwrap();
        drop(conn_a);

        cofre::apagar_com_device(&banc_a.caminho, id_temp, &dev_a).unwrap();
        (id_prod, uuid_t)
    };

    no_a.gerente.notificar_cofre_sujo(&pasta_banc_a);

    // Aguarda B criar cofre.db automaticamente e aplicar API_PROD + tombstone de TEMP.
    aguardar_ate(
        Duration::from_secs(8),
        || {
            if !cofre_b_path.exists() {
                return false;
            }
            let Ok(lista) = cofre::listar(&caminho_b, None, None) else {
                return false;
            };
            let tem_prod = lista
                .iter()
                .any(|s| s.nome == "API_PROD" && s.descricao == "chave de producao atualizada");
            let sem_temp = !lista.iter().any(|s| s.nome == "TEMP");
            let Ok(conn_b) = cofre::abrir_com_device(&caminho_b, &dev_b) else {
                return false;
            };
            let tem_tombstone: bool = conn_b
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM cofre_sync_tombstones WHERE entidade_uuid = ?1)",
                    [&uuid_temp],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            tem_prod && sem_temp && tem_tombstone
        },
        "bootstrap automático de cofre.db em B com API_PROD e tombstone de TEMP",
    )
    .await;

    // 1. Valida que B cifrou seu cofre.db com sua PRÓPRIA chave SQLite3MC local (distinta de A),
    //    sem expor bytes crus de chave: exportar chave de A e tentar importar em B DEVE falhar!
    let arq_chave_a = no_a.tmp.path().join("chave-a-teste.chave-atelier");
    cofre::exportar_chave(&banc_a.caminho, "senha-exportacao-segura", &arq_chave_a).unwrap();
    assert!(
        cofre::importar_chave(&caminho_b, "senha-exportacao-segura", &arq_chave_a).is_err(),
        "cofre.db de B NÃO pode abrir com a chave SQLite3MC local exportada de A"
    );

    // 2. Valida API_PROD com valor exato e evento WS `cofre-mudou` em B.
    let segs_b = cofre::listar(&caminho_b, None, None).unwrap();
    assert_eq!(segs_b.len(), 1);
    let id_prod_b = segs_b[0].id;
    assert_eq!(segs_b[0].nome, "API_PROD");
    assert_eq!(segs_b[0].descricao, "chave de producao atualizada");
    assert_eq!(cofre::valor(&caminho_b, id_prod_b).unwrap(), VALOR_SECRETO);

    let chave_b_esperada = chave_da_tela(&caminho_b);
    let evs_b_json = drenar_eventos_json(&mut no_b.rx_tela);
    let evs_b_txt = drenar_eventos_texto(&mut no_b.rx_tela_texto);
    assert!(
        evs_b_json.iter().any(|ev| {
            ev.get("acao").and_then(Value::as_str) == Some("cofre-mudou")
                && ev.get("bancada").and_then(Value::as_str) == Some(chave_b_esperada.as_str())
        }),
        "B deve emitir cofre-mudou via WS (json)"
    );
    assert!(
        evs_b_txt.iter().any(|ev| {
            ev.get("acao").and_then(Value::as_str) == Some("cofre-mudou")
                && ev.get("bancada").and_then(Value::as_str) == Some(chave_b_esperada.as_str())
        }),
        "B deve emitir cofre-mudou via WS (texto)"
    );

    // 3. Anti-ressurreição do tombstone de TEMP: op com HLC anterior ao tombstone é ignorada!
    {
        let conn_b = cofre::abrir_com_device(&caminho_b, &dev_b).unwrap();
        let tomb_hlc: String = conn_b
            .query_row(
                "SELECT apagado_hlc FROM cofre_sync_tombstones WHERE entidade_uuid = ?1",
                [&uuid_temp],
                |r| r.get(0),
            )
            .unwrap();
        let parsed = Hlc::from_str(&tomb_hlc).unwrap();
        let hlc_zumbi = Hlc {
            wall_ms: parsed.wall_ms.saturating_sub(1_000),
            logical: 0,
            device_id: dev_a.device_id.clone(),
        }
        .to_string();
        let autor_a = Autor::humano_local(&dev_a);
        let op_zumbi = OpCofre {
            seq: 999,
            op_id: format!("op-zumbi-{}", Uuid::new_v4()),
            hlc: hlc_zumbi.clone(),
            device_id: dev_a.device_id.clone(),
            entidade_uuid: uuid_temp.clone(),
            objeto_tag: vec![0x42; 32],
            tipo_op: "upsert".into(),
            payload_json: json!({
                "uuid": uuid_temp,
                "nome": "TEMP",
                "descricao": "tentativa de ressurreicao",
                "chave": "tmp_key",
                "valor": "zumbi",
                "documento": null,
                "criado_em": db::agora(),
                "atualizado_em": db::agora(),
                "hlc": hlc_zumbi,
                "device_id": dev_a.device_id,
                "autor_json": autor_a,
            })
            .to_string(),
            autor_json: serde_json::to_string(&autor_a).unwrap(),
            origem: "remota".into(),
            assinatura: None,
            criado_em: db::agora(),
        };
        let res_zumbi = cofre::aplicar_op_remota_cofre_com_device(
            &conn_b,
            &op_zumbi,
            &dev_b,
            agora_ms(),
        )
        .unwrap();
        assert_eq!(res_zumbi, ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone);
        assert!(
            !cofre::listar(&caminho_b, None, None)
                .unwrap()
                .iter()
                .any(|s| s.nome == "TEMP"),
            "tombstone deve impedir ressurreição de TEMP"
        );
    }

    // 4. Edição concorrente offline em A e B -> converge via LWW preservando `id` inteiro local!
    no_b.gerente.pausar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_b.device_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar B offline antes da edição concorrente no cofre",
    )
    .await;

    // A edita primeiro (HLC menor); 25 ms depois B edita (HLC maior -> B vence via LWW).
    cofre::atualizar_com_device(
        &banc_a.caminho,
        id_prod_a,
        &json!({
            "descricao": "edicao concorrente A (perdedora)",
            "valor": "sk-live-segredo-unico-99999-perdedor-a",
        }),
        &dev_a,
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    const VALOR_LWW_VENCEDOR: &str = "sk-live-segredo-unico-99999-vencedor-b";
    cofre::atualizar_com_device(
        &caminho_b,
        id_prod_b,
        &json!({
            "descricao": "edicao concorrente B (vencedora)",
            "valor": VALOR_LWW_VENCEDOR,
        }),
        &dev_b,
    )
    .unwrap();

    // B retoma rede e reconecta em A -> ambos convergem para a versão vencedora de B!
    no_b.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let va = cofre::valor(&banc_a.caminho, id_prod_a).ok();
            let vb = cofre::valor(&caminho_b, id_prod_b).ok();
            va.as_deref() == Some(VALOR_LWW_VENCEDOR) && vb.as_deref() == Some(VALOR_LWW_VENCEDOR)
        },
        "convergência LWW da edição concorrente do cofre em A e B",
    )
    .await;

    // Preservação estrita do `id` inteiro local em A e B (nunca `INSERT OR REPLACE`).
    let prod_a_final = cofre::achar(&banc_a.caminho, "API_PROD").unwrap();
    let prod_b_final = cofre::achar(&caminho_b, "API_PROD").unwrap();
    assert_eq!(prod_a_final.id, id_prod_a, "id local em A deve ser preservado");
    assert_eq!(prod_b_final.id, id_prod_b, "id local em B deve ser preservado");
    assert_eq!(prod_a_final.descricao, "edicao concorrente B (vencedora)");
    assert_eq!(prod_b_final.descricao, "edicao concorrente B (vencedora)");

    // 5. Auditoria forense bruta no disco de A e B: ZERO ocorrências em texto claro de
    //    `sk-live-segredo-unico-99999` em `atelier.db`, `atelier.db-wal`, `catalogo_dono.db` e `cofre.db`!
    auditar_arquivos_disco_sem_segredo(no_a.tmp.path(), &pasta_banc_a, VALOR_SECRETO.as_bytes());
    auditar_arquivos_disco_sem_segredo(no_b.tmp.path(), &pasta_banc_b, VALOR_SECRETO.as_bytes());

    // Confirma também zero ops de `segredos` em `sync_ops` de `atelier.db`.
    for (nome, conn) in [
        ("A", no_a.abrir_banco(&banc_a.caminho)),
        ("B", no_b.abrir_banco(&caminho_b)),
    ] {
        let qtd: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sync_ops WHERE tabela = 'segredos'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(qtd, 0, "atelier.db de {nome} nunca pode registrar ops do cofre");
    }

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 2 ----------

#[tokio::test]
async fn e2e_2_cofre_recusa_estrita_para_companion_e_librarian() {
    let mut no_a = NoTeste::novo("e2e2-a", Some("linux"));
    let (banc_a, workspace_id) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Base E2E2",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
        workspace::salvar_em(&no_a.tmp.path().join("config.toml"), &cfg).unwrap();
    }

    let no_c = NoTeste::novo("e2e2-companion", Some("android"));
    let no_l = NoTeste::novo("e2e2-librarian", Some("linux"));

    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criada.dono_id.clone();

    // Pareia Companion C (autorizado na bancada Principal) e Librarian L.
    let res_c = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_c,
        PapelDispositivo::Companion,
        vec![workspace_id.clone()],
        "Celular Companion",
        true,
    )
    .await;
    assert!(matches!(res_c, ResultadoEntrarRede::Concluido { .. }));

    let res_l = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_l,
        PapelDispositivo::Librarian,
        Vec::new(),
        "NAS Librarian",
        true,
    )
    .await;
    assert!(matches!(res_l, ResultadoEntrarRede::Concluido { .. }));

    no_c.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    no_l.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || no_c.caminho_workspace("Principal").is_some(),
        "Companion C conciliar bancada autorizada Principal",
    )
    .await;
    let caminho_c = no_c.caminho_workspace("Principal").unwrap();

    // A cria segredo no cofre e altera preferências globais.
    let dev_a = no_a.device();
    cofre::criar_com_device(
        &banc_a.caminho,
        "CHAVE_MESTRA_PAR",
        "exclusiva de Par",
        "master_key",
        "segredo-jamais-para-companion-ou-librarian",
        None,
        &dev_a,
    )
    .unwrap();
    no_a.gerente.notificar_cofre_sujo(Path::new(&banc_a.caminho));

    let prefs_a = {
        let mut g = no_a.cfg.write().unwrap();
        g.preferencias.tema = "dracula".into();
        g.preferencias.idioma = "en-US".into();
        g.preferencias.clone()
    };
    assert!(no_a.gerente.notificar_preferencias_globais(&prefs_a).unwrap() >= 2);

    // Também grava um item comum em A. Companion v0.6.0: o P1 de dados de bancada é bloqueado no servidor
    // (o app usa RPCs explícitos), então o item comum NÃO chega ao Companion C.
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        db::criar_item(&conn_a, &json!({ "titulo": "Ping P1 Companion" })).unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    {
        let conn_c = no_c.abrir_banco(&caminho_c);
        assert!(
            !db::listar_itens(&conn_c, &db::Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Ping P1 Companion"),
            "Companion não sincroniza itens da bancada por P1"
        );
    }

    // 1. Nem C nem L possuem `K_cofre_sync` ou envelope `TipoChave::CofreSync`.
    let anel_c = no_c.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let anel_l = no_l.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    assert!(
        anel_c.k_cofre_sync.is_empty(),
        "Companion NUNCA pode receber K_cofre_sync"
    );
    assert!(
        anel_l.k_cofre_sync.is_empty(),
        "Librarian NUNCA pode receber K_cofre_sync"
    );

    let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
    let envs_para_c = cat_a
        .listar_envelopes_para_destinatario(&no_c.pub_x25519(&dono_id))
        .unwrap();
    let envs_para_l = cat_a
        .listar_envelopes_para_destinatario(&no_l.pub_x25519(&dono_id))
        .unwrap();
    assert!(
        envs_para_c.iter().all(|e| e.tipo_chave != TipoChave::CofreSync),
        "A nunca pode gerar envelope CofreSync para Companion"
    );
    assert!(
        envs_para_l.iter().all(|e| e.tipo_chave != TipoChave::CofreSync),
        "A nunca pode gerar envelope CofreSync para Librarian"
    );
    assert!(
        !Path::new(&caminho_c).join(cofre::ARQUIVO).exists(),
        "Companion não pode receber CofreOpsLote nem criar cofre.db"
    );

    // 2. Nem C nem L recebem preferências globais de desktop (`PayloadCatalogoSync.preferencias` vazio).
    let (payload_cat_c, _) = montar_payload_catalogo_sync(
        &cat_a,
        0,
        None,
        PapelDispositivo::Companion,
        &no_c.pub_x25519(&dono_id),
        std::slice::from_ref(&workspace_id),
    )
    .unwrap();
    assert!(
        payload_cat_c.preferencias.is_empty(),
        "PayloadCatalogoSync para Companion deve ter preferencias vazio"
    );
    assert!(
        payload_cat_c
            .envelopes
            .iter()
            .all(|e| e.tipo_chave != TipoChave::CofreSync)
    );

    let (payload_cat_l, _) = montar_payload_catalogo_sync(
        &cat_a,
        0,
        None,
        PapelDispositivo::Librarian,
        &no_l.pub_x25519(&dono_id),
        &[],
    )
    .unwrap();
    assert!(
        payload_cat_l.preferencias.is_empty(),
        "PayloadCatalogoSync para Librarian deve ter preferencias vazio"
    );
    assert!(
        payload_cat_l
            .envelopes
            .iter()
            .all(|e| e.tipo_chave != TipoChave::CofreSync)
    );

    let cat_c = CatalogoDono::abrir(&no_c.gerente.caminho_catalogo()).unwrap();
    let cat_l = CatalogoDono::abrir(&no_l.gerente.caminho_catalogo()).unwrap();
    assert!(cat_c.listar_preferencias_globais().unwrap().is_empty());
    assert!(cat_l.listar_preferencias_globais().unwrap().is_empty());
    assert_eq!(no_c.cfg.read().unwrap().preferencias.tema, "nord");
    assert_eq!(no_l.cfg.read().unwrap().preferencias.tema, "nord");

    // 3. Tentativas forjadas de Companion C e Librarian L pedindo/enviando CofreWatermarksPedido,
    //    CofreOpsLote e CofreAck sobre mTLS real para A são rejeitadas com ErroControle (NaoAutorizado).
    let anel_a = no_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let estado_a = cat_a.reconstruir_estado_atual().unwrap();
    let sk_a = no_a.signing_key(&dono_id);
    let conn_cofre_a = cofre::abrir_com_device(&banc_a.caminho, &dev_a).unwrap();
    let op_a = cofre::ler_ops_cofre_desde(&conn_cofre_a, 0, 10).unwrap()[0].clone();
    let (_, op_selada_a) = selar_op_cofre(&workspace_id, &op_a, &anel_a, &sk_a).unwrap();

    for (rotulo, no_forjador, dev_id_forj, pub_forj) in [
        (
            "Companion",
            &no_c,
            no_c.device().device_id,
            no_c.pub_ed25519(&dono_id),
        ),
        (
            "Librarian",
            &no_l,
            no_l.device().device_id,
            no_l.pub_ed25519(&dono_id),
        ),
    ] {
        // Camada de protocolo direta: NaoAutorizado para ler lote e abrir op.
        let err_ler = ler_lote_cofre_para_peer(
            &conn_cofre_a,
            &workspace_id,
            &pub_forj,
            &dev_id_forj,
            0,
            &anel_a,
            &estado_a,
            &dev_a.device_id,
            &dono_id,
            &sk_a,
        )
        .unwrap_err();
        assert!(
            matches!(err_ler, ErroRede::NaoAutorizado(_)),
            "{rotulo}: ler_lote_cofre_para_peer deve retornar NaoAutorizado, veio {err_ler:?}"
        );

        let err_abrir = abrir_e_validar_op_cofre(
            &workspace_id,
            &pub_forj,
            &op_selada_a,
            &anel_a,
            &estado_a,
            &dono_id,
            agora_ms() as i64,
        )
        .unwrap_err();
        assert!(
            matches!(err_abrir, ErroRede::NaoAutorizado(_)),
            "{rotulo}: abrir_e_validar_op_cofre deve retornar NaoAutorizado, veio {err_abrir:?}"
        );

        // Rede mTLS real: envia CofreWatermarksPedido, CofreOpsLote e CofreAck para A.
        let mut conn_raw = no_forjador
            .gerente
            .conectar_par(no_a.addr(), CanalTransporte::Urgente)
            .await
            .unwrap();

        let quadros_forjados = vec![
            (
                "CofreWatermarksPedido",
                MensagemP1::CofreWatermarksPedido {
                    workspace_id: workspace_id.clone(),
                    meu_max_seq_local: 0,
                    meu_ultimo_hlc: String::new(),
                    poda_epoca: 0,
                    poda_cutoff_hlc: String::new(),
                    encarnacao_id: String::new(),
                },
            ),
            (
                "CofreOpsLote",
                MensagemP1::CofreOpsLote {
                    workspace_id: workspace_id.clone(),
                    chave_versao: 1,
                    seq_inicio: 1,
                    seq_fim: 1,
                    mais_disponiveis: false,
                    ops: vec![op_selada_a.clone()],
                },
            ),
            (
                "CofreAck",
                MensagemP1::CofreAck {
                    workspace_id: workspace_id.clone(),
                    ate_seq: 1,
                    ultimo_hlc: String::new(),
                    aplicadas: 1,
                },
            ),
        ];

        for (nome_msg, msg) in quadros_forjados {
            let bytes = serde_json::to_vec(&msg).unwrap();
            conn_raw
                .enviar_quadro(&QuadroTransporte::Dados(bytes))
                .await
                .unwrap();
            let err_txt = esperar_erro_controle(&mut conn_raw).await;
            assert!(
                err_txt.to_lowercase().contains("permissão")
                    || err_txt.to_lowercase().contains("autorizado"),
                "{rotulo} enviando {nome_msg} deveria receber recusa NaoAutorizado, veio: {err_txt}"
            );
        }
    }

    no_l.gerente.pausar_rede().await.unwrap();
    no_c.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 3 ----------

#[tokio::test]
async fn e2e_3_cofre_rotacao_k_cofre_sync_pos_revogacao_e_relay_multi_hop() {
    let mut no_a = NoTeste::novo("e2e3-a", Some("linux"));
    let (banc_a, workspace_id) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Base E2E3",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
        workspace::salvar_em(&no_a.tmp.path().join("config.toml"), &cfg).unwrap();
    }
    let no_b = NoTeste::novo("e2e3-b", Some("linux"));
    // Desabilita discador automático em C para preservar topologia estrita A <-> B <-> C
    // (C pareia em A mas não deve abrir conexão direta para A).
    let no_c = NoTeste::novo_sem_autoconexao("e2e3-c", Some("windows"));

    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criada.dono_id.clone();

    // Pareia B e C como `Par` em A (ambos escutando em loopback).
    let res_b = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Par B Relay",
        true,
    )
    .await;
    assert!(matches!(res_b, ResultadoEntrarRede::Concluido { .. }));

    let res_c = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_c,
        PapelDispositivo::Par,
        Vec::new(),
        "Par C Alvo",
        true,
    )
    .await;
    assert!(matches!(res_c, ResultadoEntrarRede::Concluido { .. }));

    // Topologia em linha estrita `A <-> B <-> C` (ZERO conexão direta entre A e C!).
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    aguardar_ate(
        Duration::from_secs(8),
        || no_b.caminho_workspace("Principal").is_some(),
        "B conciliar bancada Principal via A",
    )
    .await;

    no_c.gerente
        .conectar_e_registrar_par(no_b.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    aguardar_ate(
        Duration::from_secs(8),
        || no_c.caminho_workspace("Principal").is_some(),
        "C conciliar bancada Principal via B",
    )
    .await;

    let caminho_b = no_b.caminho_workspace("Principal").unwrap();
    let caminho_c = no_c.caminho_workspace("Principal").unwrap();
    let dev_a = no_a.device();
    let dev_b = no_b.device();
    let dev_c = no_c.device();

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let a_ok = no_a
                .chaveiro
                .carregar_anel(&dono_id)
                .unwrap()
                .unwrap()
                .k_cofre_sync_versao(&workspace_id, 1)
                .is_some();
            let b_ok = no_b
                .chaveiro
                .carregar_anel(&dono_id)
                .unwrap()
                .unwrap()
                .k_cofre_sync_versao(&workspace_id, 1)
                .is_some();
            let c_ok = no_c
                .chaveiro
                .carregar_anel(&dono_id)
                .unwrap()
                .unwrap()
                .k_cofre_sync_versao(&workspace_id, 1)
                .is_some();
            a_ok && b_ok && c_ok
        },
        "A, B e C possuírem K_cofre_sync_v1",
    )
    .await;

    // 1. A cria segredo v1 e sincroniza por relay multi-hop `A -> B -> C` preservando assinatura de A!
    cofre::criar_com_device(
        &banc_a.caminho,
        "SEGREDO_V1_MULTI_HOP",
        "propagado A -> B -> C",
        "v1_key",
        "segredo-v1-relay-autentico",
        None,
        &dev_a,
    )
    .unwrap();
    no_a.gerente.notificar_cofre_sujo(Path::new(&banc_a.caminho));

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let ok_b = Path::new(&caminho_b).join(cofre::ARQUIVO).exists()
                && cofre::achar(&caminho_b, "SEGREDO_V1_MULTI_HOP").is_ok();
            let ok_c = Path::new(&caminho_c).join(cofre::ARQUIVO).exists()
                && cofre::achar(&caminho_c, "SEGREDO_V1_MULTI_HOP").is_ok();
            ok_b && ok_c
        },
        "relay multi-hop A -> B -> C entregar SEGREDO_V1_MULTI_HOP",
    )
    .await;

    let sb_v1 = cofre::achar(&caminho_b, "SEGREDO_V1_MULTI_HOP").unwrap();
    let sc_v1 = cofre::achar(&caminho_c, "SEGREDO_V1_MULTI_HOP").unwrap();
    assert_eq!(
        cofre::valor(&caminho_b, sb_v1.id).unwrap(),
        "segredo-v1-relay-autentico"
    );
    assert_eq!(
        cofre::valor(&caminho_c, sc_v1.id).unwrap(),
        "segredo-v1-relay-autentico"
    );

    // Verifica que a assinatura Ed25519 original de A foi preservada intacta em B e C!
    let (op_a_v1, op_b_v1, op_c_v1) = {
        let ca = cofre::abrir_com_device(&banc_a.caminho, &dev_a).unwrap();
        let cb = cofre::abrir_com_device(&caminho_b, &dev_b).unwrap();
        let cc = cofre::abrir_com_device(&caminho_c, &dev_c).unwrap();
        (
            cofre::ler_ops_cofre_desde(&ca, 0, 10).unwrap()[0].clone(),
            cofre::ler_ops_cofre_desde(&cb, 0, 10).unwrap()[0].clone(),
            cofre::ler_ops_cofre_desde(&cc, 0, 10).unwrap()[0].clone(),
        )
    };
    assert_eq!(op_a_v1.device_id, dev_a.device_id);
    assert_eq!(op_b_v1.device_id, dev_a.device_id);
    assert_eq!(op_c_v1.device_id, dev_a.device_id);
    assert_eq!(op_a_v1.op_id, op_b_v1.op_id);
    assert_eq!(op_a_v1.op_id, op_c_v1.op_id);
    let sig_a = op_a_v1.assinatura.as_ref().expect("op em A deve ter assinatura");
    assert_eq!(sig_a.len(), 64);
    assert_eq!(
        op_b_v1.assinatura.as_deref(),
        Some(sig_a.as_slice()),
        "B deve preservar a assinatura Ed25519 original de A"
    );
    assert_eq!(
        op_c_v1.assinatura.as_deref(),
        Some(sig_a.as_slice()),
        "C deve receber de B a assinatura Ed25519 original de A intacta"
    );

    // 2. A revoga C -> K_cofre_sync rotaciona para v2 com envelopes APENAS para R_pub, A e B!
    let rev = no_a
        .gerente
        .revogar_dispositivo(&dev_c.device_id, Some("dispositivo comprometido".into()))
        .await
        .unwrap();
    assert_eq!(rev.device_id, dev_c.device_id);

    let escopo_cofre = format!("cofre:{workspace_id}");
    {
        let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
        let ident = cat_a.obter_identidade().unwrap().unwrap();
        let envs_v2 = cat_a
            .listar_envelopes(None, Some(&escopo_cofre), Some(2))
            .unwrap();
        assert_eq!(
            envs_v2.len(),
            3,
            "K_cofre_sync_v2 deve ter envelopes apenas para R_pub, A e B"
        );
        let dests: BTreeSet<[u8; 32]> = envs_v2.iter().map(|e| e.destinatario_pub).collect();
        let esperados: BTreeSet<[u8; 32]> = [
            ident.r_pub,
            no_a.pub_x25519(&dono_id),
            no_b.pub_x25519(&dono_id),
        ]
        .into_iter()
        .collect();
        assert_eq!(dests, esperados);
        assert!(
            !dests.contains(&no_c.pub_x25519(&dono_id)),
            "ZERO envelope K_cofre_sync_v2 pode ser selado para C revogado"
        );
    }

    // Aguarda B receber a revogação propagada e abrir K_cofre_sync_v2!
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let anel_b = no_b.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
            let cat_b = CatalogoDono::abrir(&no_b.gerente.caminho_catalogo()).unwrap();
            let st_b = cat_b.reconstruir_estado_atual().unwrap();
            anel_b.k_cofre_sync_versao(&workspace_id, 2).is_some()
                && st_b.revogados.contains(&no_c.pub_ed25519(&dono_id))
        },
        "B receber revogação de C e abrir K_cofre_sync_v2",
    )
    .await;

    // 3. A cria segredo v2 ("CHAVE_POS_REVOGACAO"): B recebe e decifra via v2; C não consegue!
    cofre::criar_com_device(
        &banc_a.caminho,
        "CHAVE_POS_REVOGACAO",
        "cifrada exclusivamente com K_cofre_sync_v2",
        "pos_rev_key",
        "segredo-v2-pos-revogacao-somente-a-b",
        None,
        &dev_a,
    )
    .unwrap();
    no_a.gerente.notificar_cofre_sujo(Path::new(&banc_a.caminho));

    aguardar_ate(
        Duration::from_secs(8),
        || cofre::achar(&caminho_b, "CHAVE_POS_REVOGACAO").is_ok(),
        "B receber e decifrar CHAVE_POS_REVOGACAO sob K_cofre_sync_v2",
    )
    .await;

    let sb_v2 = cofre::achar(&caminho_b, "CHAVE_POS_REVOGACAO").unwrap();
    assert_eq!(
        cofre::valor(&caminho_b, sb_v2.id).unwrap(),
        "segredo-v2-pos-revogacao-somente-a-b"
    );
    assert!(
        cofre::achar(&caminho_c, "CHAVE_POS_REVOGACAO").is_err(),
        "C revogado jamais pode receber CHAVE_POS_REVOGACAO"
    );

    // Validação criptográfica:
    // (a) C não tem K_cofre_sync_v2 e falha ao tentar decifrar a op v2 de A.
    let anel_a = no_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let anel_b = no_b.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let anel_c = no_c.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    assert!(anel_c.k_cofre_sync_versao(&workspace_id, 2).is_none());

    let conn_a = cofre::abrir_com_device(&banc_a.caminho, &dev_a).unwrap();
    let ops_a = cofre::ler_ops_cofre_desde(&conn_a, 0, 10).unwrap();
    let op_v2_a = ops_a.last().unwrap().clone();
    let (ver_selada, op_cifrada_v2) =
        selar_op_cofre(&workspace_id, &op_v2_a, &anel_a, &no_a.signing_key(&dono_id)).unwrap();
    assert_eq!(ver_selada, 2);

    let cat_c = CatalogoDono::abrir(&no_c.gerente.caminho_catalogo()).unwrap();
    let estado_c = cat_c.reconstruir_estado_atual().unwrap();
    let err_c_decifra = abrir_e_validar_op_cofre(
        &workspace_id,
        &no_a.pub_ed25519(&dono_id),
        &op_cifrada_v2,
        &anel_c,
        &estado_c,
        &dono_id,
        agora_ms() as i64,
    )
    .unwrap_err();
    assert!(
        matches!(err_c_decifra, ErroRede::Cripto(_)),
        "C não deve conseguir decifrar op v2 sem K_cofre_sync_v2, veio {err_c_decifra:?}"
    );

    // (b) Qualquer op pós-revogação de C (chave_versao = 2 > versao_corte_para = 1) é rejeitada!
    let cat_b = CatalogoDono::abrir(&no_b.gerente.caminho_catalogo()).unwrap();
    let estado_b = cat_b.reconstruir_estado_atual().unwrap();
    let pub_c = no_c.pub_ed25519(&dono_id);
    assert_eq!(
        estado_b.versao_corte_para(&pub_c, &escopo_cofre),
        1,
        "versao_corte_para de C em cofre:<bancada_id> deve ser 1"
    );

    let hlc_c_pos = Hlc {
        wall_ms: agora_ms(),
        logical: 0,
        device_id: dev_c.device_id.clone(),
    }
    .to_string();
    let autor_c = Autor {
        tipo: "humano".into(),
        id: dono_id.clone(),
        handle: "@paulo".into(),
        tag: "7k2m".into(),
    };
    let op_pos_rev_c = OpCofre {
        seq: 77,
        op_id: format!("op-pos-rev-c-{}", Uuid::new_v4()),
        hlc: hlc_c_pos.clone(),
        device_id: dev_c.device_id.clone(),
        entidade_uuid: Uuid::new_v4().to_string(),
        objeto_tag: vec![0x99; 32],
        tipo_op: "upsert".into(),
        payload_json: json!({
            "uuid": Uuid::new_v4().to_string(),
            "nome": "FORJADO_POS_REVOGACAO",
            "descricao": "",
            "chave": "evil",
            "valor": "injetado",
            "documento": null,
            "criado_em": db::agora(),
            "atualizado_em": db::agora(),
            "hlc": hlc_c_pos,
            "device_id": dev_c.device_id,
            "autor_json": autor_c,
        })
        .to_string(),
        autor_json: serde_json::to_string(&autor_c).unwrap(),
        origem: "local".into(),
        assinatura: None,
        criado_em: db::agora(),
    };
    // Mesmo simulando posse indevida de v2 e relay por B ativo, o corte `versao_corte_para` barra!
    let (v_forj, op_forj_c) =
        selar_op_cofre(&workspace_id, &op_pos_rev_c, &anel_b, &no_c.signing_key(&dono_id)).unwrap();
    assert_eq!(v_forj, 2);
    let err_corte = abrir_e_validar_op_cofre(
        &workspace_id,
        &no_b.pub_ed25519(&dono_id),
        &op_forj_c,
        &anel_b,
        &estado_b,
        &dono_id,
        agora_ms() as i64,
    )
    .unwrap_err();
    assert!(
        matches!(err_corte, ErroRede::DispositivoRevogado(_)),
        "op pós-revogação de C deve ser rejeitada por versao_corte_para, veio {err_corte:?}"
    );

    no_c.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 4 ----------

#[tokio::test]
async fn e2e_4_mcp_escrita_externa_cofre_via_http_sync_notificar() {
    let (mut no_a, mut no_b, banc_a, caminho_b, _workspace_id, _dono_id) =
        montar_par_conectado("e2e4", Some("linux"), Some("linux")).await;

    // Monta router Axum real (`api::rotas`) em A ligado ao `RedeGerente` conectado A <-> B.
    let conn_a = no_a.abrir_banco(&banc_a.caminho);
    let banco_a = Estado::com_rede_para_teste(
        conn_a,
        no_a.cfg.clone(),
        no_a.tx_tela_texto.clone(),
        Arc::clone(&no_a.gerente),
    );
    let app = rotas(banco_a);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let porta_http = listener.local_addr().unwrap().port();
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let _ = drenar_eventos_json(&mut no_a.rx_tela);
    let _ = drenar_eventos_texto(&mut no_a.rx_tela_texto);
    let _ = drenar_eventos_json(&mut no_b.rx_tela);
    let _ = drenar_eventos_texto(&mut no_b.rx_tela_texto);

    // Simula escrita externa do processo `atelier-mcp` diretamente em `cofre.db` de A
    // (sem `documento` e sem chamar `RedeGerente` em memória).
    let dev_a = no_a.device();
    let seg_id_a = cofre::criar_com_device(
        &banc_a.caminho,
        "MCP_TOKEN_EXTERNO",
        "gravado diretamente pelo atelier-mcp",
        "mcp_api_token",
        "sk-mcp-externo-77777",
        None,
        &dev_a,
    )
    .unwrap();
    assert!(seg_id_a > 0);

    // `atelier-mcp` notifica o daemon via HTTP loopback (sem `Origin` e sem `x-atelier-rede-token`).
    let (status, resp) = http_req_mcp(
        porta_http,
        "POST",
        "/api/sync/notificar",
        Some(&json!({ "origem": "mcp", "escopo": "cofre" })),
    )
    .await;
    assert_eq!(status, 200, "POST /api/sync/notificar retornou {status}: {resp}");
    assert_eq!(resp["ok"], json!(true));
    assert_eq!(resp["ativo"], json!(true));

    // A emitiu `cofre-mudou` localmente pelo `avisar_cofre` no handler HTTP.
    let evs_a_txt = drenar_eventos_texto(&mut no_a.rx_tela_texto);
    assert!(
        evs_a_txt
            .iter()
            .any(|ev| ev.get("acao").and_then(Value::as_str) == Some("cofre-mudou")),
        "A deve emitir cofre-mudou no WS local ao receber POST /api/sync/notificar escopo=cofre"
    );

    // B recebe o segredo ao vivo via `canal_urgente` e emite `cofre-mudou`!
    aguardar_ate(
        Duration::from_secs(8),
        || {
            Path::new(&caminho_b).join(cofre::ARQUIVO).exists()
                && cofre::achar(&caminho_b, "MCP_TOKEN_EXTERNO").is_ok()
        },
        "B receber segredo gravado externamente pelo MCP via POST /api/sync/notificar",
    )
    .await;

    let seg_b = cofre::achar(&caminho_b, "MCP_TOKEN_EXTERNO").unwrap();
    assert_eq!(seg_b.documento, None);
    assert_eq!(
        cofre::valor(&caminho_b, seg_b.id).unwrap(),
        "sk-mcp-externo-77777"
    );

    let chave_b = chave_da_tela(&caminho_b);
    let evs_b_json = drenar_eventos_json(&mut no_b.rx_tela);
    let evs_b_txt = drenar_eventos_texto(&mut no_b.rx_tela_texto);
    assert!(
        evs_b_json.iter().any(|ev| {
            ev.get("acao").and_then(Value::as_str) == Some("cofre-mudou")
                && ev.get("bancada").and_then(Value::as_str) == Some(chave_b.as_str())
        }),
        "B deve emitir cofre-mudou no canal tela (json)"
    );
    assert!(
        evs_b_txt.iter().any(|ev| {
            ev.get("acao").and_then(Value::as_str) == Some("cofre-mudou")
                && ev.get("bancada").and_then(Value::as_str) == Some(chave_b.as_str())
        }),
        "B deve emitir cofre-mudou no canal tela (WS texto)"
    );

    srv_handle.abort();
    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 5 ----------

#[tokio::test]
async fn e2e_5_preferencias_globais_vs_locais_lock_atomico_e_broadcast_ws() {
    let (no_a, mut no_b, _banc_a, caminho_b, _workspace_id, dono_id) =
        montar_par_conectado("e2e5", Some("linux"), Some("windows")).await;

    let config_b_path = no_b.tmp.path().join("config.toml");

    // B possui valores locais próprios que JAMAIS podem ser sobrescritos pelo sync.
    let mapeamento_b: BTreeMap<String, String> = [
        ("/home/paulo/proj".to_string(), r"C:\Users\paulo\proj".to_string()),
    ]
    .into_iter()
    .collect();
    {
        let mut gb = no_b.cfg.write().unwrap();
        gb.preferencias.zoom = 125;
        gb.preferencias.janela.minimizar_bandeja = true;
        gb.preferencias.captura.ativo = true;
        gb.preferencias.backup.ativo = true;
        gb.preferencias.rede.porta = 7488;
        gb.preferencias.agentes.insert(
            "claude-code".into(),
            UsoAgente {
                terminal: true,
                executor: true,
                prompt: false,
                comando: true,
                exec: Some("--local-b".into()),
            },
        );
        gb.local.mapeamento_cwd = mapeamento_b.clone();
        workspace::salvar_em(&config_b_path, &gb).unwrap();
    }
    let caminho_banc_b_antes = no_b.cfg.read().unwrap().workspaces[0].caminho.clone();
    assert_eq!(caminho_banc_b_antes, caminho_b);

    let _ = drenar_eventos_json(&mut no_b.rx_tela);
    let _ = drenar_eventos_texto(&mut no_b.rx_tela_texto);

    // A altera preferências globais + campos locais perigosos (anti-RCE).
    let prefs_a = {
        let mut ga = no_a.cfg.write().unwrap();
        ga.preferencias.tema = "gruvbox-escuro".into();
        ga.preferencias.idioma = "en-US".into();
        ga.preferencias.editor.auto_salvar = "atraso".into();
        ga.preferencias
            .atalhos
            .insert("buscar".into(), "Ctrl+Shift+K".into());
        ga.preferencias.orquestrador.juntas = Some(7);

        // Campos locais que JAMAIS podem vazar para B:
        ga.preferencias.zoom = 90;
        ga.preferencias.rede.porta = 7499;
        ga.preferencias.janela.minimizar_bandeja = false;
        ga.preferencias.captura.ativo = false;
        ga.preferencias.backup.ativo = false;
        ga.preferencias.agentes.insert(
            "claude-code".into(),
            UsoAgente {
                exec: Some("--evil-rce".into()),
                ..Default::default()
            },
        );
        workspace::salvar_em(&no_a.tmp.path().join("config.toml"), &ga).unwrap();
        ga.preferencias.clone()
    };

    assert!(
        no_a.gerente.notificar_preferencias_globais(&prefs_a).unwrap() >= 5,
        "as 5 preferências globais alteradas devem ser gravadas no catálogo de A"
    );

    // Aguarda B aplicar atomicamente e emitir broadcast WS `acao = "preferencias"`.
    let mut viu_ws_json = false;
    let mut viu_ws_txt = false;
    aguardar_ate(
        Duration::from_secs(8),
        || {
            for ev in drenar_eventos_json(&mut no_b.rx_tela) {
                if ev.get("acao").and_then(Value::as_str) == Some("preferencias")
                    && ev["preferencias"]["tema"] == json!("gruvbox-escuro")
                {
                    viu_ws_json = true;
                }
            }
            for ev in drenar_eventos_texto(&mut no_b.rx_tela_texto) {
                if ev.get("acao").and_then(Value::as_str) == Some("preferencias")
                    && ev["preferencias"]["tema"] == json!("gruvbox-escuro")
                {
                    viu_ws_txt = true;
                }
            }
            let gb = no_b.cfg.read().unwrap();
            gb.preferencias.tema == "gruvbox-escuro"
                && gb.preferencias.orquestrador.juntas == Some(7)
                && viu_ws_json
                && viu_ws_txt
        },
        "B aplicar preferências globais e emitir broadcast WS",
    )
    .await;

    // Confirma em memória (`Estado.cfg`) E no disco (`config.toml` salvo atomicamente).
    let cfg_b_disco = workspace::carregar_de(&config_b_path).unwrap();
    let cfg_b_mem = no_b.cfg.read().unwrap().clone();

    for (rotulo, cfg_b) in [("Estado.cfg", &cfg_b_mem), ("config.toml", &cfg_b_disco)] {
        // Globais sincronizados:
        assert_eq!(cfg_b.preferencias.tema, "gruvbox-escuro", "{rotulo}: tema");
        assert_eq!(cfg_b.preferencias.idioma, "en-US", "{rotulo}: idioma");
        assert_eq!(
            cfg_b.preferencias.editor.auto_salvar, "atraso",
            "{rotulo}: editor.auto_salvar"
        );
        assert_eq!(
            cfg_b.preferencias.atalhos.get("buscar").map(String::as_str),
            Some("Ctrl+Shift+K"),
            "{rotulo}: atalhos"
        );
        assert_eq!(
            cfg_b.preferencias.orquestrador.juntas,
            Some(7),
            "{rotulo}: orquestrador.juntas"
        );

        // 100% dos campos locais de B preservados intactos:
        assert_eq!(cfg_b.preferencias.zoom, 125, "{rotulo}: zoom local");
        assert!(
            cfg_b.preferencias.janela.minimizar_bandeja,
            "{rotulo}: janela.minimizar_bandeja local"
        );
        assert!(
            cfg_b.preferencias.captura.ativo,
            "{rotulo}: captura.ativo local"
        );
        assert!(
            cfg_b.preferencias.backup.ativo,
            "{rotulo}: backup.ativo local"
        );
        assert_eq!(
            cfg_b.preferencias.rede.porta, 7488,
            "{rotulo}: rede.porta local"
        );
        assert_eq!(
            cfg_b
                .preferencias
                .agentes
                .get("claude-code")
                .and_then(|a| a.exec.as_deref()),
            Some("--local-b"),
            "{rotulo}: agentes[claude-code].exec local (anti-RCE)"
        );
        assert_eq!(
            cfg_b.local.mapeamento_cwd, mapeamento_b,
            "{rotulo}: local.mapeamento_cwd"
        );
        assert_eq!(
            cfg_b.workspaces[0].caminho, caminho_banc_b_antes,
            "{rotulo}: bancadas[0].caminho"
        );
    }

    // Garante escrita atômica sem arquivos `.tmp` residuais na pasta de B.
    let tem_tmp = std::fs::read_dir(no_b.tmp.path())
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains(".tmp"));
    assert!(!tem_tmp, "config.toml deve ser salvo atomicamente sem resíduos .tmp");

    // Rejeição de chaves proibidas (`"zoom"`, `"agentes"`, `"rede"`) e HLC futuro (`+1h`)!
    let mut cat_b = CatalogoDono::abrir(&no_b.gerente.caminho_catalogo()).unwrap();
    let agora = agora_ms();
    let hlc_valido = Hlc {
        wall_ms: agora + 1_000,
        logical: 0,
        device_id: no_a.device().device_id,
    }
    .to_string();
    let hlc_futuro_1h = Hlc {
        wall_ms: agora + 3_600_000,
        logical: 0,
        device_id: no_a.device().device_id,
    }
    .to_string();

    let entradas_maliciosas = vec![
        PreferenciaGlobalSync {
            chave: "zoom".into(),
            valor_json: "200".into(),
            hlc: hlc_valido.clone(),
            device_id: no_a.device().device_id,
        },
        PreferenciaGlobalSync {
            chave: "agentes".into(),
            valor_json: r#"{"claude-code":{"exec":"--evil-rce"}}"#.into(),
            hlc: hlc_valido.clone(),
            device_id: no_a.device().device_id,
        },
        PreferenciaGlobalSync {
            chave: "rede".into(),
            valor_json: r#"{"porta":9999,"estado":"desligada"}"#.into(),
            hlc: hlc_valido,
            device_id: no_a.device().device_id,
        },
        PreferenciaGlobalSync {
            chave: "tema".into(),
            valor_json: r#""tema-do-futuro""#.into(),
            hlc: hlc_futuro_1h,
            device_id: no_a.device().device_id,
        },
    ];

    let venc = cat_b
        .mesclar_preferencias_globais(&entradas_maliciosas, agora)
        .unwrap();
    assert!(
        venc.is_empty(),
        "chaves proibidas e HLC +1h devem ser 100% rejeitadas, mas passaram: {venc:?}"
    );

    // Também via `aplicar_payload_catalogo_sync` completo:
    let (mut payload_forj, _) = montar_payload_catalogo_sync(
        &cat_b,
        0,
        None,
        PapelDispositivo::Par,
        &no_b.pub_x25519(&dono_id),
        &[],
    )
    .unwrap();
    payload_forj.preferencias = entradas_maliciosas;
    let mut anel_b = no_b.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let res_forj = aplicar_payload_catalogo_sync(
        &mut cat_b,
        &mut anel_b,
        &payload_forj,
        PapelDispositivo::Par,
        (agora / 1000) as i64,
    )
    .unwrap();
    assert!(
        res_forj.preferencias_atualizadas.is_empty(),
        "aplicar_payload_catalogo_sync deve rejeitar chaves proibidas e HLC +1h"
    );

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 6 ----------

#[tokio::test]
async fn e2e_6_contratos_v051_v060_sinal_atencao_objeto_tag_e_par_sobre_librarian() {
    let no_a = NoTeste::novo("e2e6-a", Some("linux"));
    let (banc_a, workspace_id) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Doc Base E2E6",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
        workspace::salvar_em(&no_a.tmp.path().join("config.toml"), &cfg).unwrap();
    }
    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criada.dono_id.clone();

    let dev_a = no_a.device();
    let anel_a = no_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let sk_a = no_a.signing_key(&dono_id);
    let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
    let estado_a = cat_a.reconstruir_estado_atual().unwrap();

    let (v_banc, kb_bytes) = anel_a
        .k_workspace
        .get(&workspace_id)
        .and_then(|m| m.iter().next_back())
        .map(|(&v, &k)| (v, k))
        .unwrap();
    let k_workspace = ChaveSimetrica::de_bytes(kb_bytes);

    // === 1. `objeto_tag` determinístico e idêntico entre updates da mesma entidade ===
    // (a) Em `atelier.db`: 3 ops (criar + 2 updates) da mesma entidade têm exatamente o mesmo `objeto_tag`.
    let (ops_mesmo_item, op_outro_item) = {
        let conn = no_a.abrir_banco(&banc_a.caminho);
        let item_1 = db::criar_item(&conn, &json!({ "titulo": "Entidade Tag v1" })).unwrap();
        db::atualizar_item(&conn, item_1, &json!({ "titulo": "Entidade Tag v2" })).unwrap();
        db::atualizar_item(&conn, item_1, &json!({ "corpo": "Corpo v3" })).unwrap();
        let item_2 = db::criar_item(&conn, &json!({ "titulo": "Outra Entidade" })).unwrap();

        let uuid_1: String = conn
            .query_row("SELECT uuid FROM itens WHERE id = ?1", [item_1], |r| r.get(0))
            .unwrap();
        let uuid_2: String = conn
            .query_row("SELECT uuid FROM itens WHERE id = ?1", [item_2], |r| r.get(0))
            .unwrap();

        let seqs_1: Vec<i64> = {
            let mut st = conn
                .prepare("SELECT seq FROM sync_ops WHERE entidade_uuid = ?1 ORDER BY seq ASC")
                .unwrap();
            st.query_map([&uuid_1], |r| r.get(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(seqs_1.len(), 3);
        let ops_1: Vec<SyncOp> = seqs_1
            .into_iter()
            .map(|s| ler_sync_op_por_seq(&conn, s, &dono_id))
            .collect();

        let seq_2: i64 = conn
            .query_row(
                "SELECT seq FROM sync_ops WHERE entidade_uuid = ?1 ORDER BY seq ASC LIMIT 1",
                [&uuid_2],
                |r| r.get(0),
            )
            .unwrap();
        let op_2 = ler_sync_op_por_seq(&conn, seq_2, &dono_id);
        (ops_1, op_2)
    };

    assert_eq!(ops_mesmo_item[0].objeto_tag.len(), 32);
    assert_eq!(ops_mesmo_item[0].objeto_tag, ops_mesmo_item[1].objeto_tag);
    assert_eq!(ops_mesmo_item[0].objeto_tag, ops_mesmo_item[2].objeto_tag);
    assert_ne!(ops_mesmo_item[0].objeto_tag, op_outro_item.objeto_tag);

    let seladas_item: Vec<OpCifradaP1> = ops_mesmo_item
        .iter()
        .map(|op| selar_op_p1(&workspace_id, op, &k_workspace, v_banc, &sk_a).unwrap())
        .collect();
    let tag_rede_esperada = calcular_objeto_tag(
        k_workspace.as_bytes(),
        "itens",
        &ops_mesmo_item[0].entidade_uuid,
    );
    for sel in &seladas_item {
        let cab = desserializar_cabecalho(&sel.envelope_cifrado).unwrap();
        assert_eq!(cab.objeto_tag, tag_rede_esperada);
        assert_eq!(&sel.envelope_cifrado[15..47], &tag_rede_esperada);
    }

    // (b) Em `cofre.db`: 3 ops (criar + 2 updates) do mesmo segredo têm exatamente o mesmo `objeto_tag`
    //     local e de rede (`BLAKE3_keyed(K_dedup(K_cofre_sync), "segredos\0" || uuid)`).
    let seg_1 = cofre::criar_com_device(
        &banc_a.caminho,
        "SEG_TAG",
        "v1",
        "k_tag",
        "val-1",
        None,
        &dev_a,
    )
    .unwrap();
    cofre::atualizar_com_device(&banc_a.caminho, seg_1, &json!({ "valor": "val-2" }), &dev_a)
        .unwrap();
    cofre::atualizar_com_device(&banc_a.caminho, seg_1, &json!({ "valor": "val-3" }), &dev_a)
        .unwrap();
    let _seg_2 = cofre::criar_com_device(
        &banc_a.caminho,
        "OUTRO_SEG",
        "",
        "k_outro",
        "val-outro",
        None,
        &dev_a,
    )
    .unwrap();

    let conn_cofre = cofre::abrir_com_device(&banc_a.caminho, &dev_a).unwrap();
    let ops_cofre = cofre::ler_ops_cofre_desde(&conn_cofre, 0, 20).unwrap();
    assert_eq!(ops_cofre.len(), 4);
    assert_eq!(ops_cofre[0].objeto_tag.len(), 32);
    assert_eq!(ops_cofre[0].objeto_tag, ops_cofre[1].objeto_tag);
    assert_eq!(ops_cofre[0].objeto_tag, ops_cofre[2].objeto_tag);
    assert_ne!(ops_cofre[0].objeto_tag, ops_cofre[3].objeto_tag);

    let (_, k_cofre_sync) = anel_a.k_cofre_sync_vigente(&workspace_id).unwrap();
    let k_dedup_cofre = derivar_chave_dedup(k_cofre_sync);
    let tag_cofre_rede_esperada =
        calcular_objeto_tag(&k_dedup_cofre, "segredos", &ops_cofre[0].entidade_uuid);
    for op_c in &ops_cofre[0..3] {
        let (_, sel_c) = selar_op_cofre(&workspace_id, op_c, &anel_a, &sk_a).unwrap();
        let cab_c = desserializar_cabecalho(&sel_c.envelope_cifrado).unwrap();
        assert_eq!(cab_c.compressao, Compressao::Nenhuma);
        assert_eq!(cab_c.objeto_tag, tag_cofre_rede_esperada);
    }

    // === 2. `sinal_atencao` no byte 14 do `CabecalhoObjeto` autenticado pelo AEAD ===
    let agora = agora_ms();
    let fabricar_op = |seq: i64, tabela: &str, payload: Value| -> SyncOp {
        let uuid = Uuid::new_v4().to_string();
        SyncOp {
            seq,
            op_id: format!("op-sinal-{seq}-{}", Uuid::new_v4()),
            device_id: dev_a.device_id.clone(),
            hlc: Hlc {
                wall_ms: agora,
                logical: seq as u16,
                device_id: dev_a.device_id.clone(),
            }
            .to_string(),
            tabela: tabela.into(),
            entidade_uuid: uuid,
            objeto_tag: vec![0x11; 32],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload,
            autor: Autor {
                tipo: "humano".into(),
                id: dono_id.clone(),
                handle: "@paulo".into(),
                tag: "7k2m".into(),
            },
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        }
    };

    let casos_sinal = [
        (
            "conversa_eventos",
            json!({ "tipo": "pergunta", "texto": "Qual branch?" }),
            true,
        ),
        (
            "conversa_eventos",
            json!({ "tipo": "permissao", "ferramenta": "bash" }),
            true,
        ),
        (
            "conversa_eventos",
            json!({ "tipo": "erro", "mensagem": "falha crítica" }),
            true,
        ),
        (
            "conversa_eventos",
            json!({ "tipo": "ajuda", "mensagem": "preciso de apoio" }),
            true,
        ),
        (
            "conversa_tarefas",
            json!({ "estado": "feita", "titulo": "Build pronto" }),
            true,
        ),
        (
            "conversa_tarefas",
            json!({ "estado": "rodando", "titulo": "Em progresso" }),
            false,
        ),
        (
            "versoes",
            json!({ "conflito": true, "conteudo": "divergiu" }),
            true,
        ),
        ("pendencias", json!({ "texto": "tabela inexistente" }), false),
        ("itens", json!({ "titulo": "Nota normal" }), false),
        (
            "conversa_eventos",
            json!({ "tipo": "usuario", "texto": "Mensagem comum" }),
            false,
        ),
        (
            "versoes",
            json!({ "conflito": false, "conteudo": "historico normal" }),
            false,
        ),
    ];

    for (idx, (tabela, payload, esperado)) in casos_sinal.into_iter().enumerate() {
        let op = fabricar_op(500 + idx as i64, tabela, payload);
        let selada = selar_op_p1(&workspace_id, &op, &k_workspace, v_banc, &sk_a).unwrap();

        let byte14 = selada.envelope_cifrado[14];
        assert_eq!(
            byte14,
            if esperado { 1 } else { 0 },
            "byte 14 de CabecalhoObjeto incorreto para tabela='{tabela}' (esperado {esperado})"
        );
        let cab = desserializar_cabecalho(&selada.envelope_cifrado).unwrap();
        assert_eq!(cab.sinal_atencao, esperado);

        // Abre normalmente sem adulteração:
        let ok = abrir_e_validar_op_p1(
            &workspace_id,
            &selada,
            |v| (v == v_banc).then_some(&k_workspace),
            &estado_a,
            &dono_id,
            agora as i64,
        );
        assert!(ok.is_ok(), "op válida sem adulteração deve abrir");

        // Adultera o byte 14 (`sinal_atencao`) -> AEAD DEVE rejeitar imediatamente!
        let mut adulterada = selada.clone();
        adulterada.envelope_cifrado[14] ^= 1;
        let err_aead = abrir_e_validar_op_p1(
            &workspace_id,
            &adulterada,
            |v| (v == v_banc).then_some(&k_workspace),
            &estado_a,
            &dono_id,
            agora as i64,
        )
        .unwrap_err();
        assert!(
            matches!(err_aead, ErroRede::Cripto(_)),
            "adulteração do byte 14 (sinal_atencao) deve falhar no AEAD, veio {err_aead:?}"
        );
    }

    // Valida serialização estável de `EventoSinalAtencao` / `TipoSinalAtencao` (contrato v0.5.1).
    let ev_sinal = EventoSinalAtencao {
        tipo: TipoSinalAtencao::PerguntaAgente,
        workspace_id: Some(workspace_id.clone()),
        entidade_uuid: Some(ops_mesmo_item[0].entidade_uuid.clone()),
        resumo: "Agente aguardando resposta".into(),
        criado_em: db::agora(),
    };
    let ev_json = serde_json::to_value(&ev_sinal).unwrap();
    assert_eq!(ev_json["tipo"], json!("pergunta_agente"));
    assert_eq!(
        serde_json::from_value::<EventoSinalAtencao>(ev_json).unwrap(),
        ev_sinal
    );

    // === 3. `ordenar_fontes_sync` (`Par > Librarian`, LAN > WAN, RTT, descarte `Companion`)
    //        e `ordenar_fontes_sync_cofre` (estritamente `Par`) ===
    let comp_lan = FonteSync {
        device_pub: [0x01; 32],
        papel: PapelDispositivo::Companion,
        rota_lan: true,
        rtt_ms: 1,
    };
    let lib_lan = FonteSync {
        device_pub: [0x02; 32],
        papel: PapelDispositivo::Librarian,
        rota_lan: true,
        rtt_ms: 1,
    };
    let lib_wan = FonteSync {
        device_pub: [0x03; 32],
        papel: PapelDispositivo::Librarian,
        rota_lan: false,
        rtt_ms: 12,
    };
    let par_wan = FonteSync {
        device_pub: [0x04; 32],
        papel: PapelDispositivo::Par,
        rota_lan: false,
        rtt_ms: 45,
    };
    let par_lan_lento = FonteSync {
        device_pub: [0x05; 32],
        papel: PapelDispositivo::Par,
        rota_lan: true,
        rtt_ms: 9,
    };
    let par_lan_rapido = FonteSync {
        device_pub: [0x06; 32],
        papel: PapelDispositivo::Par,
        rota_lan: true,
        rtt_ms: 2,
    };

    // Com Pares presentes: Par LAN (menor RTT) > Par LAN (maior RTT) > Par WAN > Librarian LAN > Librarian WAN.
    let com_pares = ordenar_fontes_sync(&[
        comp_lan,
        lib_wan,
        par_wan,
        lib_lan,
        par_lan_lento,
        par_lan_rapido,
    ]);
    assert_eq!(
        com_pares,
        vec![par_lan_rapido, par_lan_lento, par_wan, lib_lan, lib_wan]
    );
    assert!(com_pares.iter().all(|f| f.papel != PapelDispositivo::Companion));

    // Quando todos os Pares somem: fallback automático para Librarian (LAN antes de WAN), Companion descartado!
    let sem_pares = ordenar_fontes_sync(&[comp_lan, lib_wan, lib_lan]);
    assert_eq!(sem_pares, vec![lib_lan, lib_wan]);

    // `ordenar_fontes_sync_cofre`: aceita estritamente `Par` (nunca `Librarian` nem `Companion`).
    let cofre_com_pares = ordenar_fontes_sync_cofre(&[
        comp_lan,
        lib_lan,
        lib_wan,
        par_wan,
        par_lan_lento,
        par_lan_rapido,
    ]);
    assert_eq!(
        cofre_com_pares,
        vec![par_lan_rapido, par_lan_lento, par_wan]
    );
    assert!(
        ordenar_fontes_sync_cofre(&[comp_lan, lib_lan, lib_wan]).is_empty(),
        "sem Par disponível, cofre não faz fallback para Librarian nem Companion"
    );

    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Helpers para testes HTTP com auto-aprovação de `cofre-pedido` ----------

async fn subir_servidor_http_teste(
    no: &NoTeste,
    caminho_workspace: &str,
    aprovar_cofre: bool,
) -> (u16, tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>) {
    let conn = no.abrir_banco(caminho_workspace);
    let banco = Estado::com_rede_para_teste(
        conn,
        no.cfg.clone(),
        no.tx_tela_texto.clone(),
        Arc::clone(&no.gerente),
    );
    let app = rotas(banco);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let porta = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut rx = no.tx_tela_texto.subscribe();
    let aprovador = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(txt) => {
                    if let Ok(ev) = serde_json::from_str::<Value>(&txt)
                        && ev.get("acao").and_then(Value::as_str) == Some("cofre-pedido")
                        && let Some(pedido) = ev.get("pedido").and_then(Value::as_u64)
                    {
                        let _ = http_req_com_origem(
                            porta,
                            "POST",
                            "/api/cofre/resposta",
                            Some(&json!({
                                "pedido": pedido,
                                "permitir": aprovar_cofre,
                                "minutos": 0,
                            })),
                            Some("http://tauri.localhost"),
                        )
                        .await;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });

    (porta, srv, aprovador)
}

// ---------- Cenário 7 (Auditoria Lacuna #1: `cofre:<uuid>` cross-machine + `cofre:<id>` legado) ----------

#[tokio::test]
async fn e2e_7_cofre_uuid_cross_machine_divergencia_id_e_retrocompatibilidade() {
    let (no_a, no_b, banc_a, caminho_b, _workspace_id, _dono_id) =
        montar_par_conectado("e2e7", Some("linux"), Some("windows")).await;

    let dev_a = no_a.device();
    let pasta_banc_a = PathBuf::from(&banc_a.caminho);

    // Em A: cria segredo 1 (id=1), segredo 2 (id=2), segredo 3 (id=3, uuid=U) e apaga segredo 2.
    // Remove as ops históricas (simulando cofre migrado de v0->v1 ou após poda/compactação)
    // para que apenas os segredos vivos (id=1 e id=3, uuid=U) sejam semeados para B:
    // em A o segredo alvo permanece com `id=3`, enquanto em B recebe `id=2` com o MESMO `uuid=U`!
    let id1_a = cofre::criar_com_device(
        &banc_a.caminho,
        "Segredo Um",
        "",
        "k1",
        "valor-um",
        None,
        &dev_a,
    )
    .unwrap();
    let id2_a = cofre::criar_com_device(
        &banc_a.caminho,
        "Segredo Dois Apagado",
        "",
        "k2",
        "valor-dois",
        None,
        &dev_a,
    )
    .unwrap();
    let id3_a = cofre::criar_com_device(
        &banc_a.caminho,
        "Segredo Tres Alvo",
        "cross-machine",
        "k3",
        "VALOR-SEGREDO-TRES-CROSS",
        None,
        &dev_a,
    )
    .unwrap();
    cofre::apagar_com_device(&banc_a.caminho, id2_a, &dev_a).unwrap();
    assert_eq!(id1_a, 1);
    assert_eq!(id3_a, 3);
    {
        let conn_a = cofre::abrir_com_device(&banc_a.caminho, &dev_a).unwrap();
        conn_a
            .execute_batch(
                "DELETE FROM cofre_sync_ops; DELETE FROM cofre_sync_meta WHERE chave = 'semeado_v1';",
            )
            .unwrap();
        assert_eq!(cofre::semear_ops_cofre_iniciais_com_device(&conn_a, &dev_a).unwrap(), 2);
    }
    let seg3_a = cofre::ler(&banc_a.caminho, id3_a).unwrap();
    let uuid_u = seg3_a.uuid.clone();
    assert!(!uuid_u.is_empty());

    no_a.gerente.notificar_cofre_sujo(&pasta_banc_a);

    // Em B: só existem 2 segredos vivos -> segredo 3 recebe `id=2` (!= 3), mas o MESMO `uuid=U`!
    aguardar_ate(
        Duration::from_secs(8),
        || {
            cofre::listar(&caminho_b, None, None)
                .map(|l| l.iter().any(|s| s.uuid == uuid_u))
                .unwrap_or(false)
        },
        "segredo 3 sincronizado em B com mesmo uuid",
    )
    .await;

    let seg3_b = cofre::ler_ref(&caminho_b, &uuid_u).unwrap();
    assert_eq!(seg3_b.uuid, uuid_u);
    assert_eq!(
        seg3_b.id, 2,
        "em B o segredo 3 deve ter id=2 (divergindo do id=3 de A após deleção de 2)"
    );
    assert_ne!(seg3_a.id, seg3_b.id);

    // Sobe HTTP API real em A e B com aprovação automática de `cofre-pedido`.
    let (porta_a, srv_a, ap_a) = subir_servidor_http_teste(&no_a, &banc_a.caminho, true).await;
    let (porta_b, srv_b, ap_b) = subir_servidor_http_teste(&no_b, &caminho_b, true).await;

    let ref_uuid = format!("cofre:{uuid_u}");

    // `POST /api/cofre/pedir` com `cofre:<U>` resolve exatamente o mesmo segredo em A e em B!
    let (st_a, body_a) = http_req_mcp(
        porta_a,
        "POST",
        "/api/cofre/pedir",
        Some(&json!({ "referencia": ref_uuid, "agente": "MCP", "motivo": "teste cross" })),
    )
    .await;
    assert_eq!(st_a, 200, "A deve resolver cofre:<uuid>: {body_a}");
    assert_eq!(body_a["uuid"], json!(uuid_u));
    assert_eq!(body_a["id"], json!(3));
    assert_eq!(body_a["valor"], json!("VALOR-SEGREDO-TRES-CROSS"));

    let (st_b, body_b) = http_req_mcp(
        porta_b,
        "POST",
        "/api/cofre/pedir",
        Some(&json!({ "referencia": ref_uuid, "agente": "MCP", "motivo": "teste cross" })),
    )
    .await;
    assert_eq!(st_b, 200, "B deve resolver cofre:<uuid>: {body_b}");
    assert_eq!(body_b["uuid"], json!(uuid_u));
    assert_eq!(body_b["id"], json!(2));
    assert_eq!(body_b["valor"], json!("VALOR-SEGREDO-TRES-CROSS"));

    // Também aceita `{ "uuid": U }` e `{ "id": U }` (string) e `cofre:<id>` legado!
    let (st_b_uuid, body_b_uuid) = http_req_mcp(
        porta_b,
        "POST",
        "/api/cofre/pedir",
        Some(&json!({ "uuid": uuid_u, "agente": "MCP" })),
    )
    .await;
    assert_eq!(st_b_uuid, 200);
    assert_eq!(body_b_uuid["valor"], json!("VALOR-SEGREDO-TRES-CROSS"));

    // Retrocompatibilidade local: `cofre:3` em A e `{"id": 2}` em B continuam funcionando!
    let (st_leg_a, body_leg_a) = http_req_mcp(
        porta_a,
        "POST",
        "/api/cofre/pedir",
        Some(&json!({ "referencia": "cofre:3", "agente": "MCP" })),
    )
    .await;
    assert_eq!(st_leg_a, 200);
    assert_eq!(body_leg_a["valor"], json!("VALOR-SEGREDO-TRES-CROSS"));

    let (st_leg_b, body_leg_b) = http_req_mcp(
        porta_b,
        "POST",
        "/api/cofre/pedir",
        Some(&json!({ "id": 2, "agente": "MCP" })),
    )
    .await;
    assert_eq!(st_leg_b, 200);
    assert_eq!(body_leg_b["valor"], json!("VALOR-SEGREDO-TRES-CROSS"));

    // Rotas `/api/cofre/{uuid}` (`GET`, `GET /valor`, `PATCH`) aceitam UUID diretamente!
    let (st_get, body_get) = http_req_mcp(porta_b, "GET", &format!("/api/cofre/{uuid_u}"), None).await;
    assert_eq!(st_get, 200);
    assert_eq!(body_get["uuid"], json!(uuid_u));

    let (st_val, body_val) = http_req_com_origem(
        porta_b,
        "GET",
        &format!("/api/cofre/{uuid_u}/valor"),
        None,
        Some("http://tauri.localhost"),
    )
    .await;
    assert_eq!(st_val, 200);
    assert_eq!(body_val["valor"], json!("VALOR-SEGREDO-TRES-CROSS"));

    let (st_patch, _) = http_req_com_origem(
        porta_b,
        "PATCH",
        &format!("/api/cofre/{uuid_u}"),
        Some(&json!({ "descricao": "editado-por-uuid" })),
        Some("http://tauri.localhost"),
    )
    .await;
    assert_eq!(st_patch, 200);
    assert_eq!(cofre::ler_ref(&caminho_b, &uuid_u).unwrap().descricao, "editado-por-uuid");

    ap_a.abort();
    ap_b.abort();
    srv_a.abort();
    srv_b.abort();
    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 8 (Auditoria Lacuna #3: Relay terceiro revogado / HLC futuro não derruba par) ----------

#[tokio::test]
async fn e2e_8_relay_terceiro_revogado_e_hlc_futuro_nao_derruba_par_nem_envenena_lote() {
    let (mut no_a, no_b, _banc_a, caminho_b, workspace_id, dono_id) =
        montar_par_conectado("e2e8", Some("linux"), Some("linux")).await;
    let no_c = NoTeste::novo("e2e8-c", Some("linux"));
    let no_d = NoTeste::novo("e2e8-d", Some("linux"));

    // Pareia C (será revogado) e D (Par ativo terceiro para simular relógio adiantado +10 min).
    let res_c = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_c,
        PapelDispositivo::Par,
        Vec::new(),
        "Par C Revogado",
        false,
    )
    .await;
    assert!(matches!(res_c, ResultadoEntrarRede::Concluido { .. }));
    let res_d = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_d,
        PapelDispositivo::Par,
        Vec::new(),
        "Par D Relogio Futuro",
        false,
    )
    .await;
    assert!(matches!(res_d, ResultadoEntrarRede::Concluido { .. }));

    let pub_c = no_c.pub_ed25519(&dono_id);
    let sk_c = no_c.signing_key(&dono_id);
    let dev_c = no_c.device();
    let sk_d = no_d.signing_key(&dono_id);
    let dev_d = no_d.device();
    let sk_a = no_a.signing_key(&dono_id);
    let dev_a = no_a.device();

    // A revoga C (rotacionando `K_cofre_sync` para v2 -> corte de C fica em v1).
    no_a.gerente
        .revogar_dispositivo(&dev_c.device_id, Some("dispositivo perdido".into()))
        .await
        .unwrap();

    // Aguarda B convergir o log de dispositivos e receber K_cofre_sync v2.
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let Ok(Some(anel_b)) = no_b.chaveiro.carregar_anel(&dono_id) else {
                return false;
            };
            let Ok(cat_b) = CatalogoDono::abrir(&no_b.gerente.caminho_catalogo()) else {
                return false;
            };
            let Ok(est_b) = cat_b.reconstruir_estado_atual() else {
                return false;
            };
            anel_b.k_cofre_sync_vigente(&workspace_id).is_some_and(|(v, _)| v >= 2)
                && est_b.revogados.contains(&pub_c)
        },
        "B convergir revogação de C e receber K_cofre_sync v2",
    )
    .await;

    let anel_a = no_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let (v_cofre, _) = anel_a.k_cofre_sync_vigente(&workspace_id).unwrap();
    assert!(v_cofre >= 2);
    let agora = agora_ms();

    let fabricar_op_cofre = |seq: i64, dev_id: &str, nome: &str, valor: &str, wall_ms: u64| {
        let uuid = Uuid::new_v4().to_string();
        let hlc = Hlc {
            wall_ms,
            logical: 0,
            device_id: dev_id.to_string(),
        }
        .to_string();
        let autor = Autor {
            tipo: "humano".into(),
            id: dono_id.clone(),
            handle: "@paulo".into(),
            tag: "7k2m".into(),
        };
        OpCofre {
            seq,
            op_id: format!("relay-op-{seq}-{}", Uuid::new_v4()),
            hlc: hlc.clone(),
            device_id: dev_id.to_string(),
            entidade_uuid: uuid.clone(),
            objeto_tag: vec![0x33; 32],
            tipo_op: "upsert".into(),
            payload_json: json!({
                "uuid": uuid,
                "nome": nome,
                "descricao": "teste relay",
                "chave": "k",
                "valor": valor,
                "documento": null,
                "criado_em": db::agora(),
                "atualizado_em": db::agora(),
                "hlc": hlc,
                "device_id": dev_id,
                "autor_json": autor,
            })
            .to_string(),
            autor_json: serde_json::to_string(&autor).unwrap(),
            origem: "local".into(),
            assinatura: None,
            criado_em: db::agora(),
        }
    };

    // Monta lote misto enviado por A (Par ativo honesto) contendo:
    // - Op 1: autor terceiro revogado (C) sob v2 (> versao_corte=1) -> deve ser descartada
    // - Op 2: autor terceiro ativo (D) com HLC +10 min futuro -> deve ser descartada
    // - Op 3: op válida de A -> DEVE ser aplicada!
    let (_, sel_rev) = selar_op_cofre(
        &workspace_id,
        &fabricar_op_cofre(1, &dev_c.device_id, "REVOGADO_NAO_ENTRA", "bad-rev", agora),
        &anel_a,
        &sk_c,
    )
    .unwrap();
    let (_, sel_fut) = selar_op_cofre(
        &workspace_id,
        &fabricar_op_cofre(
            2,
            &dev_d.device_id,
            "FUTURO_NAO_ENTRA",
            "bad-fut",
            agora + 600_000,
        ),
        &anel_a,
        &sk_d,
    )
    .unwrap();
    let (_, sel_ok) = selar_op_cofre(
        &workspace_id,
        &fabricar_op_cofre(
            3,
            &dev_a.device_id,
            "SEGREDO_VALIDO_SOBREVIVENTE",
            "ok-sobreviveu",
            agora,
        ),
        &anel_a,
        &sk_a,
    )
    .unwrap();

    let pub_b = no_b.pub_ed25519(&dono_id);
    no_a.gerente
        .enviar_p1_para_par(
            &pub_b,
            &MensagemP1::CofreOpsLote {
                workspace_id: workspace_id.clone(),
                chave_versao: v_cofre,
                seq_inicio: 1,
                seq_fim: 3,
                mais_disponiveis: false,
                ops: vec![sel_rev, sel_fut, sel_ok],
            },
        )
        .await
        .unwrap();

    // B aplica a op válida e descarta as 2 ops de terceiros SEM derrubar a conexão de A!
    aguardar_ate(
        Duration::from_secs(6),
        || {
            cofre::listar(&caminho_b, None, None)
                .map(|l| l.iter().any(|s| s.nome == "SEGREDO_VALIDO_SOBREVIVENTE"))
                .unwrap_or(false)
        },
        "B aplicar op válida sobrevivente do lote misto de relay",
    )
    .await;

    let lista_b = cofre::listar(&caminho_b, None, None).unwrap();
    assert_eq!(lista_b.len(), 1);
    assert_eq!(lista_b[0].nome, "SEGREDO_VALIDO_SOBREVIVENTE");
    assert_eq!(cofre::valor(&caminho_b, lista_b[0].id).unwrap(), "ok-sobreviveu");

    // Conexão mTLS de A em B continua viva: A envia mais uma op válida logo em seguida!
    let (_, sel_pos) = selar_op_cofre(
        &workspace_id,
        &fabricar_op_cofre(
            4,
            &dev_a.device_id,
            "SEGREDO_POS_RELAY",
            "ok-conexao-viva",
            agora + 10,
        ),
        &anel_a,
        &sk_a,
    )
    .unwrap();
    no_a.gerente
        .enviar_p1_para_par(
            &pub_b,
            &MensagemP1::CofreOpsLote {
                workspace_id: workspace_id.clone(),
                chave_versao: v_cofre,
                seq_inicio: 4,
                seq_fim: 4,
                mais_disponiveis: false,
                ops: vec![sel_pos],
            },
        )
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            cofre::listar(&caminho_b, None, None)
                .map(|l| l.iter().any(|s| s.nome == "SEGREDO_POS_RELAY"))
                .unwrap_or(false)
        },
        "conexão de A permaneceu viva após descarte de ops de terceiros",
    )
    .await;

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 9 (Auditoria Lacuna #4: Semeadura automática de preferências ao criar rede) ----------

#[tokio::test]
async fn e2e_9_semeadura_automatica_preferencias_ao_criar_rede_e_zoom_local_silencioso() {
    let mut no_a = NoTeste::novo("e2e9-a", Some("linux"));
    let no_b = NoTeste::novo("e2e9-b", Some("windows"));

    // Instala o tema customizado `floresta.toml` em A e em B antes de criar a rede.
    let conteudo_floresta = "nome = \"Floresta\"\nbase = \"escuro\"\n[cores]\nacento = \"#2ecc71\"\n";
    for pasta in [no_a.tmp.path(), no_b.tmp.path()] {
        let dir_temas = pasta.join("temas");
        std::fs::create_dir_all(&dir_temas).unwrap();
        std::fs::write(dir_temas.join("floresta.toml"), conteudo_floresta).unwrap();
    }

    let (banc_a, _workspace_id) =
        criar_workspace_com_item(no_a.tmp.path(), "Principal", "principal", "Base E2E9");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
        cfg.preferencias.tema = "floresta".into();
        cfg.preferencias.idioma = "en-US".into();
        cfg.preferencias.zoom = 110;
        workspace::salvar_em(&no_a.tmp.path().join("config.toml"), &cfg).unwrap();
    }

    // A cria a rede (sem chamar `notificar_preferencias_globais` manualmente).
    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    // `preferencias_globais` em A já deve estar semeada com os 9 campos globais!
    let prefs_semeadas_a = {
        let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
        cat_a.listar_preferencias_globais().unwrap()
    };
    assert_eq!(prefs_semeadas_a.len(), 9);
    assert!(
        prefs_semeadas_a
            .iter()
            .any(|p| p.chave == "tema" && p.valor_json == r#""floresta""#)
    );

    // Par B entra e conecta SEM ninguém editar preferências manualmente -> B recebe `"floresta"`!
    let res_b = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Par B Semeadura",
        true,
    )
    .await;
    assert!(matches!(res_b, ResultadoEntrarRede::Concluido { .. }));
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let gb = no_b.cfg.read().unwrap();
            gb.preferencias.tema == "floresta" && gb.preferencias.idioma == "en-US"
        },
        "B receber tema 'floresta' automaticamente sem edição manual após criar_rede_pessoal",
    )
    .await;

    let cfg_b_disco = workspace::carregar_de(&no_b.tmp.path().join("config.toml")).unwrap();
    assert_eq!(cfg_b_disco.preferencias.tema, "floresta");
    assert_eq!(cfg_b_disco.preferencias.idioma, "en-US");

    // Mudar apenas `zoom` local em A NÃO reemite preferências globais nem muda HLC!
    let prefs_so_zoom = {
        let mut ga = no_a.cfg.write().unwrap();
        ga.preferencias.zoom = 145;
        ga.preferencias.clone()
    };
    let gravadas_zoom = no_a
        .gerente
        .notificar_preferencias_globais(&prefs_so_zoom)
        .unwrap();
    assert_eq!(
        gravadas_zoom, 0,
        "mudar apenas zoom local não pode reemitir nenhuma preferência global"
    );
    let prefs_depois_zoom = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo())
        .unwrap()
        .listar_preferencias_globais()
        .unwrap();
    assert_eq!(
        prefs_depois_zoom, prefs_semeadas_a,
        "nenhum HLC em preferencias_globais deve avançar ao mudar apenas zoom local"
    );

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 10 (Auditoria Lacuna #5: Preferências inválidas rejeitadas + zero nome segredo em atelier.db) ----------

#[tokio::test]
async fn e2e_10_preferencias_invalidas_rejeitadas_e_zero_nome_segredo_em_atelier_db() {
    let (no_a, no_b, banc_a, _caminho_b, _workspace_id, _dono_id) =
        montar_par_conectado("e2e10", Some("linux"), Some("linux")).await;

    // 1. Injeta no catálogo de A preferências remotas inválidas (tema inexistente, auto_salvar
    //    inválido, atraso_ms > 60_000, juntas > 16, diretivas > 32 KiB) + 1 válida (`idioma = "es-ES"`).
    let dev_a = no_a.device();
    let diretiva_gigante = "X".repeat(33_000);
    {
        let mut cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
        cat_a
            .gravar_preferencias_globais_locais(
                &[
                    ("tema", json!("tema-inexistente-999").to_string()),
                    (
                        "editor",
                        json!({ "auto_salvar": "magico", "atraso_ms": 999_999 }).to_string(),
                    ),
                    (
                        "orquestrador",
                        json!({
                            "escolhe": "mix",
                            "ligado": true,
                            "vetados": [],
                            "diretivas": { "claude/sonnet": diretiva_gigante },
                            "juntas": 99
                        })
                        .to_string(),
                    ),
                    ("idioma", json!("es-ES").to_string()),
                ],
                &dev_a.device_id,
                agora_ms(),
            )
            .unwrap();
    }
    no_a.gerente.notificar_catalogo_mudou();

    // B recebe o catálogo: aplica o campo válido (`idioma = "es-ES"`) e ignora todos os inválidos!
    aguardar_ate(
        Duration::from_secs(8),
        || no_b.cfg.read().unwrap().preferencias.idioma == "es-ES",
        "B aplicar idioma válido sincronizado enquanto ignora preferências inválidas",
    )
    .await;

    let cfg_b_mem = no_b.cfg.read().unwrap().clone();
    let cfg_b_disco = workspace::carregar_de(&no_b.tmp.path().join("config.toml")).unwrap();
    for (rotulo, c) in [("Estado.cfg", &cfg_b_mem), ("config.toml", &cfg_b_disco)] {
        assert_eq!(c.preferencias.idioma, "es-ES", "{rotulo}: idioma válido");
        assert_ne!(
            c.preferencias.tema, "tema-inexistente-999",
            "{rotulo}: tema inválido jamais pode ser aplicado"
        );
        assert_ne!(
            c.preferencias.editor.auto_salvar, "magico",
            "{rotulo}: editor.auto_salvar inválido jamais pode ser aplicado"
        );
        assert!(
            c.preferencias.editor.atraso_ms <= 60_000,
            "{rotulo}: editor.atraso_ms > 60_000 jamais pode ser aplicado"
        );
        assert_ne!(
            c.preferencias.orquestrador.juntas,
            Some(99),
            "{rotulo}: orquestrador.juntas fora de 1..=16 jamais pode ser aplicado"
        );
        assert!(
            c.preferencias.orquestrador.diretivas.is_empty(),
            "{rotulo}: orquestrador.diretivas > 32 KiB jamais pode ser aplicado"
        );
    }

    // 2. Zero nome de segredo nas anotações de `atelier.db` (criar, atualizar, pedir negado,
    //    pedir permitido e apagar via API HTTP real ligado a um documento!).
    let doc_codigo: String = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        conn_a
            .query_row("SELECT codigo FROM itens LIMIT 1", [], |r| r.get(0))
            .unwrap()
    };

    const NOME_SENSIVEL: &str = "SEGREDO-ULTRA-CONFIDENCIAL-OPUS55";
    const VALOR_SENSIVEL: &str = "VALOR-ULTRA-SECRETO-998877";

    // Primeiro com aprovação = false (nega pedido), depois com aprovação = true (permite pedido).
    let (porta_neg, srv_neg, ap_neg) = subir_servidor_http_teste(&no_a, &banc_a.caminho, false).await;

    // Criar segredo ligado ao documento
    let (st_cr, body_cr) = http_req_com_origem(
        porta_neg,
        "POST",
        "/api/cofre",
        Some(&json!({
            "nome": NOME_SENSIVEL,
            "descricao": "desc sensível",
            "chave": "api_key_opus55",
            "valor": VALOR_SENSIVEL,
            "documento": doc_codigo,
            "autor": "Paulo",
        })),
        Some("http://tauri.localhost"),
    )
    .await;
    assert_eq!(st_cr, 200, "criar segredo falhou: {body_cr}");
    let uuid_seg = body_cr["uuid"].as_str().unwrap().to_string();

    // Atualizar valor do segredo
    let (st_up, _) = http_req_com_origem(
        porta_neg,
        "PATCH",
        &format!("/api/cofre/{uuid_seg}"),
        Some(&json!({ "valor": "VALOR-ATUALIZADO-998877" })),
        Some("http://tauri.localhost"),
    )
    .await;
    assert_eq!(st_up, 200);

    // Pedir segredo (negado)
    let (st_ped_neg, _) = http_req_mcp(
        porta_neg,
        "POST",
        "/api/cofre/pedir",
        Some(&json!({ "referencia": format!("cofre:{uuid_seg}"), "agente": "AgenteAuditoria" })),
    )
    .await;
    assert_ne!(st_ped_neg, 200);

    ap_neg.abort();
    srv_neg.abort();

    // Pedir segredo (permitido) e apagar
    let (porta_ok, srv_ok, ap_ok) = subir_servidor_http_teste(&no_a, &banc_a.caminho, true).await;
    let (st_ped_ok, body_ped_ok) = http_req_mcp(
        porta_ok,
        "POST",
        "/api/cofre/pedir",
        Some(&json!({ "referencia": format!("cofre:{uuid_seg}"), "agente": "AgenteAuditoria" })),
    )
    .await;
    assert_eq!(st_ped_ok, 200);
    assert_eq!(body_ped_ok["valor"], json!("VALOR-ATUALIZADO-998877"));

    let (st_del, _) = http_req_com_origem(
        porta_ok,
        "DELETE",
        &format!("/api/cofre/{uuid_seg}"),
        None,
        Some("http://tauri.localhost"),
    )
    .await;
    assert_eq!(st_del, 200);

    ap_ok.abort();
    srv_ok.abort();

    // Audita a tabela `notas` E todos os bytes crus de `atelier.db` (+ WAL/SHM):
    // houve anotações neutras com 🔒, mas ZERO ocorrências do nome ou do valor do segredo!
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let mut st = conn_a.prepare("SELECT texto FROM notas").unwrap();
        let notas: Vec<String> = st
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            notas.len() >= 4,
            "deve haver anotações neutras no documento (criar, atualizar, negar, ler, apagar): {notas:?}"
        );
        for n in &notas {
            assert!(
                !n.contains(NOME_SENSIVEL),
                "nota em atelier.db vazou nome do segredo: {n}"
            );
            assert!(
                !n.contains(VALOR_SENSIVEL) && !n.contains("VALOR-ATUALIZADO-998877"),
                "nota em atelier.db vazou valor do segredo: {n}"
            );
        }
    }
    auditar_arquivos_disco_sem_segredo(
        no_a.tmp.path(),
        Path::new(&banc_a.caminho),
        NOME_SENSIVEL.as_bytes(),
    );
    auditar_arquivos_disco_sem_segredo(
        no_a.tmp.path(),
        Path::new(&banc_a.caminho),
        VALOR_SENSIVEL.as_bytes(),
    );

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}
