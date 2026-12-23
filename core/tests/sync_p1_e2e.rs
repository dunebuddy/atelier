//! Suíte E2E dedicada de convergência P1 em rede real mTLS loopback (2–3 nós) —
//! Passo 6 da Fatia 3 da v0.5.0.
//!
//! Usa exclusivamente `ChaveiroMemoria`, pastas temporárias isoladas em `std::env::temp_dir()`,
//! `DeviceLocal::carregar_ou_criar_em` / `DeviceLocal::para_teste` e portas efêmeras em
//! `127.0.0.1:0` (`com_loopback_teste(true)`), sem jamais tocar `~/atelier` ou `ATELIER_HOME`.
#![cfg(feature = "rede")]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use atelier_core::api::{Estado, rotas};
use atelier_core::workspace::{self, Workspace, Config};
use atelier_core::db::{self, Filtro};
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::cripto::ChaveSimetrica;
use atelier_core::rede::gerente::{
    MensagemControleRede, RedeGerente, ReqEntrarRede, ResultadoEntradaConcluida,
    ResultadoEntrarRede,
};
use atelier_core::rede::protocolo_p1::{
    MensagemP1, RastreadorFronteiraP1, SyncOpsLote, selar_op_p1,
};
use atelier_core::rede::sync_p1::{aplicar_lote_remoto, ler_estado_watermark};
use atelier_core::rede::tipos::{CanalTransporte, PapelDispositivo};
use atelier_core::rede::transporte::QuadroTransporte;
use atelier_core::sync::identidade::{Autor, DeviceLocal, Hlc, agora_ms};
use atelier_core::sync::log::{SyncOp, calcular_objeto_tag, chave_tag_local};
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
        let p = std::env::temp_dir().join(format!("atelier-f3e6-{nome}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        atelier_core::cofre::registrar_pasta_isolada(&p);
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PastaTemp {
    fn drop(&mut self) {
        atelier_core::cofre::desregistrar_pasta_isolada(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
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
    fn novo(nome: &str, workspaces: Vec<Workspace>) -> Self {
        Self::novo_com_autoconexao(nome, workspaces, true)
    }

    fn novo_sem_autoconexao(nome: &str, workspaces: Vec<Workspace>) -> Self {
        Self::novo_com_autoconexao(nome, workspaces, false)
    }

    fn novo_com_autoconexao(nome: &str, workspaces: Vec<Workspace>, reconexao_auto: bool) -> Self {
        let tmp = PastaTemp::nova(nome);
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let mut cfg = Config::default();
        if let Some(primeira) = workspaces.first() {
            cfg.ativa = Some(primeira.caminho.clone());
        }
        cfg.workspaces = workspaces;
        let cfg = Arc::new(RwLock::new(cfg));
        let (tx_tela, rx_tela) = broadcast::channel(256);
        let (tx_tela_texto, rx_tela_texto) = broadcast::channel(256);
        let gerente = Arc::new(
            RedeGerente::novo(
                tmp.path().to_path_buf(),
                chaveiro.clone(),
                cfg.clone(),
                tx_tela,
            )
            .com_tela_texto(tx_tela_texto.clone())
            .com_loopback_teste(true)
            .com_reconexao_automatica_teste(reconexao_auto),
        );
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
        &json!({ "titulo": titulo_inicial, "tipo_id": tipo_id, "corpo": format!("Corpo inicial de {nome}") }),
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

fn ler_workspace_id(conn: &Connection) -> String {
    conn.query_row(
        "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn chave_da_tela(caminho: &str) -> String {
    caminho.to_lowercase().replace('/', "\\")
}

fn hex_minusculo(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Fator aplicado a todos os prazos de `aguardar_ate`.
///
/// O prazo só custa tempo quando a condição não chega: teste que converge sai na hora. Os nós ficam
/// no mesmo runtime `current_thread` do teste e o runner de CI (4 vCPUs, 4 testes por vez) dá a cada
/// teste cerca de ¼ de CPU. Medido com `--cpus=1 --test-threads=4`: a etapa de rebase do
/// `e2e_r1_a1` consome ~1 s de CPU em build `debug`, o que vira vários segundos de relógio nesse
/// regime, e o protocolo não espera nenhum relógio para convergir (é só CPU).
const FATOR_PRAZO: u32 = 2;

/// Intervalo entre avaliações da condição. A condição roda de forma síncrona na thread que também
/// executa os dois nós (abre bancos SQLite, lê itens e o estado da rede); avaliar a cada 35 ms
/// tomava parte da CPU de que o próprio protocolo precisa para convergir.
const INTERVALO_POLL: Duration = Duration::from_millis(150);

async fn aguardar_ate<F>(prazo: Duration, mut cond: F, descricao: &str)
where
    F: FnMut() -> bool,
{
    let inicio = Instant::now();
    let limite = prazo * FATOR_PRAZO;
    loop {
        if cond() {
            return;
        }
        assert!(
            inicio.elapsed() < limite,
            "timeout ({limite:?}) aguardando condição: {descricao}"
        );
        tokio::time::sleep(INTERVALO_POLL).await;
    }
}

#[derive(Debug)]
struct EventoAprovacaoServidor {
    sessao_id: String,
    metodo: String,
    sas: Option<String>,
    candidato_nome: String,
    papel: String,
}

async fn esperar_aprovacao_servidor(rx: &mut broadcast::Receiver<Value>) -> EventoAprovacaoServidor {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if ev.get("acao").and_then(Value::as_str) == Some("rede")
                        && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                        && ev.get("lado").and_then(Value::as_str) == Some("servidor")
                    {
                        return EventoAprovacaoServidor {
                            sessao_id: ev["sessao_id"].as_str().unwrap().to_string(),
                            metodo: ev["metodo"].as_str().unwrap().to_string(),
                            sas: ev["sas"].as_str().map(ToString::to_string),
                            candidato_nome: ev["candidato_nome"].as_str().unwrap().to_string(),
                            papel: ev["papel"].as_str().unwrap().to_string(),
                        };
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

async fn parear_por_pake_com_aprovacao(
    servidor: &mut NoTeste,
    cliente: &NoTeste,
    papel: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
    nome_dispositivo: &str,
) -> ResultadoEntradaConcluida {
    let dados = servidor
        .gerente
        .iniciar_pareamento(papel, workspaces_autorizados)
        .await
        .unwrap();
    let addr_srv = servidor.addr();

    let res = cliente
        .gerente
        .entrar_na_rede(ReqEntrarRede {
            endereco: Some(addr_srv.to_string()),
            codigo_curto: Some(dados.codigo_curto),
            papel: Some(papel),
            nome_dispositivo: Some(nome_dispositivo.into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let (sessao_cli, sas_cli) = match res {
        ResultadoEntrarRede::AguardandoSas {
            sessao_id,
            sas,
            papel: p,
        } => {
            assert_eq!(p, papel);
            (sessao_id, sas)
        }
        outro => panic!("esperava AguardandoSas no PAKE, veio {outro:?}"),
    };

    let pedido = esperar_aprovacao_servidor(&mut servidor.rx_tela).await;
    assert_eq!(pedido.metodo, "pake");
    assert_eq!(pedido.candidato_nome, nome_dispositivo);
    assert_eq!(pedido.papel, papel.as_str());
    assert_eq!(pedido.sas.as_deref(), Some(sas_cli.as_str()));

    cliente.gerente.confirmar_sas(&sessao_cli, true).unwrap();
    servidor
        .gerente
        .confirmar_sas(&pedido.sessao_id, true)
        .unwrap();

    cliente
        .gerente
        .aguardar_entrada_concluida(&sessao_cli)
        .await
        .unwrap()
}

async fn parear_por_qr_com_aprovacao(
    servidor: &mut NoTeste,
    cliente: &NoTeste,
    papel: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
    nome_dispositivo: &str,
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
                ..Default::default()
            })
            .await
    });

    let pedido = esperar_aprovacao_servidor(&mut servidor.rx_tela).await;
    assert_eq!(pedido.metodo, "qr");
    assert_eq!(pedido.candidato_nome, nome_dispositivo);
    assert_eq!(pedido.papel, papel.as_str());
    servidor
        .gerente
        .confirmar_sas(&pedido.sessao_id, true)
        .unwrap();

    h.await.unwrap().unwrap()
}

fn ler_op_local_por_seq(conn: &Connection, seq: i64, dono_id: &str) -> SyncOp {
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

fn encontrar_prop_id_por_nome(conn: &Connection, nome: &str) -> Option<i64> {
    conn.query_row(
        "SELECT id FROM propriedades WHERE nome = ?1 AND apagado_em IS NULL",
        [nome],
        |r| r.get(0),
    )
    .ok()
}

fn conflitos_uuids_no_banco(conn: &Connection) -> Vec<(i64, String, String)> {
    let mut st = conn
        .prepare(
            "SELECT id, uuid, conteudo FROM versoes WHERE conflito = 1 ORDER BY uuid ASC, id ASC",
        )
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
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

/// Faz uma requisição HTTP/1.1 real contra `127.0.0.1:<porta>` enviando `Host: 127.0.0.1`
/// (sem porta, sem `Origin` e sem `x-atelier-rede-token`, exatamente como `mcp/src/main.rs`).
async fn http_req_mcp(porta: u16, metodo: &str, caminho: &str, corpo: Option<&Value>) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", porta)).await.unwrap();
    let req = match corpo {
        Some(v) => {
            let b = v.to_string();
            format!(
                "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                b.len()
            )
        }
        None => format!(
            "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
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
        .unwrap_or_else(|e| panic!("corpo JSON inválido ({e}): {body}"));
    (status, parsed)
}

// ---------- Cenário 1 ----------

#[tokio::test]
async fn e2e_1_sync_p1_ao_vivo_2_nos_fronteira_e_broadcast() {
    let mut no_a = NoTeste::novo("e2e1-a", Vec::new());
    let (banc_a, _) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Base E2E1",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    let mut no_b = NoTeste::novo("e2e1-b", Vec::new());

    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    // Pareia A e B via PAKE + SAS + aprovação humana
    let _entrada_b = parear_por_pake_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B PAKE",
    )
    .await;

    // Conecta B -> A em mTLS loopback canal Urgente
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || no_b.caminho_workspace("Principal").is_some(),
        "bancada Principal conciliada em B",
    )
    .await;
    let caminho_b = no_b.caminho_workspace("Principal").unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            st_a.p1_em_dia && st_b.p1_em_dia && st_a.pendencias_sync == 0
        },
        "convergência inicial P1 entre A e B",
    )
    .await;

    // Limpa eventos antigos antes da mutação ao vivo
    let _ = drenar_eventos_json(&mut no_b.rx_tela);
    let _ = drenar_eventos_texto(&mut no_b.rx_tela_texto);

    // A cria tipo, propriedade, associa ao tipo, cria item com props e anota uma nota
    let max_seq_a_apos_mut = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let tipo_id = db::criar_tipo(
            &conn_a,
            &json!({ "nome": "Entrega E2E", "icone": "🚀" }),
        )
        .unwrap();
        let prop_id = db::criar_propriedade(
            &conn_a,
            &json!({ "nome": "Prioridade E2E", "especie": "texto" }),
        )
        .unwrap();
        db::tipo_por_propriedade(&conn_a, tipo_id, prop_id, &json!({ "ordem": 1 })).unwrap();
        let mut props = serde_json::Map::new();
        props.insert(prop_id.to_string(), json!("Critica-P0"));
        let item_id = db::criar_item(
            &conn_a,
            &json!({
                "titulo": "Documento Ao Vivo E2E",
                "tipo_id": tipo_id,
                "corpo": "Conteudo sincronizado ao vivo via P1",
                "props": Value::Object(props),
            }),
        )
        .unwrap();
        db::anotar(&conn_a, item_id, "Nota ao vivo de A para B", "Paulo").unwrap();
        conn_a
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM sync_ops", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };

    // Dispara push P1 ao vivo
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    let dev_b = no_b.device();
    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let itens = db::listar_itens(&conn_b, &Filtro::default()).unwrap();
            let tem_doc = itens.iter().any(|i| i.titulo == "Documento Ao Vivo E2E");
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            let conn_a = no_a.abrir_banco(&banc_a.caminho);
            let wm_a = ler_estado_watermark(&conn_a, &dev_b.device_id).unwrap();
            tem_doc
                && st_a.p1_em_dia
                && st_b.p1_em_dia
                && st_a.pendencias_sync == 0
                && st_b.pendencias_sync == 0
                && wm_a.ultimo_seq_enviado >= max_seq_a_apos_mut
        },
        "convergência ao vivo de tipo, propriedade, item com props, nota e sync_watermarks",
    )
    .await;

    // Valida tipo, propriedade, props traduzidas e nota em B
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let tipo_b_id: i64 = conn_b
            .query_row(
                "SELECT id FROM tipos WHERE nome = 'Entrega E2E' AND apagado_em IS NULL",
                [],
                |r| r.get(0),
            )
            .expect("tipo 'Entrega E2E' deve existir em B");
        let prop_b_id = encontrar_prop_id_por_nome(&conn_b, "Prioridade E2E")
            .expect("propriedade 'Prioridade E2E' deve existir em B");

        let itens_b = db::listar_itens(&conn_b, &Filtro::default()).unwrap();
        let doc_b = itens_b
            .iter()
            .find(|i| i.titulo == "Documento Ao Vivo E2E")
            .expect("documento ao vivo deve existir em B");
        let doc_completo = db::ler_item(&conn_b, doc_b.id).unwrap();
        assert_eq!(doc_completo.tipo_id, Some(tipo_b_id));
        assert_eq!(
            doc_completo.corpo.as_deref(),
            Some("Conteudo sincronizado ao vivo via P1")
        );
        assert_eq!(
            doc_completo.props.get(&prop_b_id.to_string()),
            Some(&json!("Critica-P0")),
            "props devem ser traduzidas para o prop_id local de B"
        );
        assert!(
            doc_completo
                .notas
                .iter()
                .flatten()
                .any(|n| n.texto == "Nota ao vivo de A para B"),
            "nota deve chegar ao vivo em B"
        );
    }

    // Valida broadcast `"mudou"` na tela de B com a chave de bancada correta
    let chave_esperada_b = chave_da_tela(&caminho_b);
    let evs_json = drenar_eventos_json(&mut no_b.rx_tela);
    let evs_txt = drenar_eventos_texto(&mut no_b.rx_tela_texto);
    let recebeu_mudou_json = evs_json.iter().any(|ev| {
        ev.get("acao").and_then(Value::as_str) == Some("mudou")
            && ev.get("bancada").and_then(Value::as_str) == Some(chave_esperada_b.as_str())
    });
    let recebeu_mudou_txt = evs_txt.iter().any(|ev| {
        ev.get("acao").and_then(Value::as_str) == Some("mudou")
            && ev.get("bancada").and_then(Value::as_str) == Some(chave_esperada_b.as_str())
    });
    assert!(
        recebeu_mudou_json && recebeu_mudou_txt,
        "b.tela deve receber evento 'mudou' com bancada '{chave_esperada_b}'"
    );

    // Valida sync_watermarks em A e estado final
    let conn_a = no_a.abrir_banco(&banc_a.caminho);
    let wm_a = ler_estado_watermark(&conn_a, &dev_b.device_id).unwrap();
    assert!(wm_a.ultimo_seq_enviado >= max_seq_a_apos_mut);
    let st_a = no_a.gerente.estado_atual().unwrap();
    let st_b = no_b.gerente.estado_atual().unwrap();
    assert!(st_a.p1_em_dia);
    assert!(st_b.p1_em_dia);
    assert_eq!(st_a.pendencias_sync, 0);
    assert_eq!(st_b.pendencias_sync, 0);

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 2 ----------

#[tokio::test]
async fn e2e_2_offline_3_nos_conflito_causal_e_dispensa_propagada() {
    let mut no_a = NoTeste::novo("e2e2-a", Vec::new());
    let (banc_a, _) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Doc Inicial 3 Nos",
    );
    let (id_doc_a, p1_a, _p2_a) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let p1 = db::criar_propriedade(&conn_a, &json!({ "nome": "Campo A", "especie": "texto" }))
            .unwrap();
        let p2 = db::criar_propriedade(&conn_a, &json!({ "nome": "Campo B", "especie": "texto" }))
            .unwrap();
        let mut props = serde_json::Map::new();
        props.insert(p1.to_string(), json!("base-1"));
        props.insert(p2.to_string(), json!("base-2"));
        let id = db::criar_item(
            &conn_a,
            &json!({
                "titulo": "Documento Conflito 3 Nos",
                "corpo": "Texto base compartilhado pelos 3 nos",
                "props": Value::Object(props),
            }),
        )
        .unwrap();
        (id, p1, p2)
    };
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }

    let mut no_b = NoTeste::novo("e2e2-b", Vec::new());
    let mut no_c = NoTeste::novo("e2e2-c", Vec::new());

    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    // Pareia B e C em A
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "No B",
    )
    .await;
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_c,
        PapelDispositivo::Par,
        Vec::new(),
        "No C",
    )
    .await;

    // Topologia B <-> A <-> C (A faz relay multi-hop entre B e C)
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    no_c.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || no_b.caminho_workspace("Principal").is_some() && no_c.caminho_workspace("Principal").is_some(),
        "bancada Principal conciliada em B e C",
    )
    .await;
    let caminho_b = no_b.caminho_workspace("Principal").unwrap();
    let caminho_c = no_c.caminho_workspace("Principal").unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let conn_c = no_c.abrir_banco(&caminho_c);
            let tem_b = db::listar_itens(&conn_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Documento Conflito 3 Nos");
            let tem_c = db::listar_itens(&conn_c, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Documento Conflito 3 Nos");
            tem_b
                && tem_c
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
                && no_c.gerente.estado_atual().unwrap().p1_em_dia
        },
        "sincronização inicial do documento base nos 3 nós",
    )
    .await;

    // B pausa a rede (modo offline)
    no_b.gerente.pausar_rede().await.unwrap();
    let dev_b_id = no_b.device().device_id;
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_b_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar que B pausou e ficou offline",
    )
    .await;

    // Limpa filas de eventos antes do conflito
    let _ = drenar_eventos_json(&mut no_a.rx_tela);
    let _ = drenar_eventos_json(&mut no_b.rx_tela);
    let _ = drenar_eventos_json(&mut no_c.rx_tela);

    // Enquanto B está offline: A edita Campo A + corpo; C recebe ao vivo!
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let mut props = serde_json::Map::new();
        props.insert(p1_a.to_string(), json!("editado-por-A"));
        db::atualizar_item(
            &conn_a,
            id_doc_a,
            &json!({
                "corpo": "Versao concorrente editada em A",
                "props": Value::Object(props),
            }),
        )
        .unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_c = no_c.abrir_banco(&caminho_c);
            let id_c = db::listar_itens(&conn_c, &Filtro::default())
                .unwrap()
                .into_iter()
                .find(|i| i.titulo == "Documento Conflito 3 Nos")
                .unwrap()
                .id;
            db::ler_item(&conn_c, id_c).unwrap().corpo.as_deref()
                == Some("Versao concorrente editada em A")
        },
        "C receber edição de A enquanto B está offline",
    )
    .await;

    // B offline edita Campo B (propriedade diferente!) + corpo concorrentemente
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let p2_b = encontrar_prop_id_por_nome(&conn_b, "Campo B").unwrap();
        let id_b = db::listar_itens(&conn_b, &Filtro::default())
            .unwrap()
            .into_iter()
            .find(|i| i.titulo == "Documento Conflito 3 Nos")
            .unwrap()
            .id;
        let mut props = serde_json::Map::new();
        props.insert(p2_b.to_string(), json!("editado-por-B"));
        db::atualizar_item(
            &conn_b,
            id_b,
            &json!({
                "corpo": "Versao concorrente editada em B",
                "props": Value::Object(props),
            }),
        )
        .unwrap();
    }

    // B retoma a rede e reconecta em A
    no_b.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    // Aguarda convergência total nos 3 nós com conflito_texto == 1
    let inicio_conv = Instant::now();
    loop {
        let st_a = no_a.gerente.estado_atual().unwrap();
        let st_b = no_b.gerente.estado_atual().unwrap();
        let st_c = no_c.gerente.estado_atual().unwrap();
        if st_a.conflitos_texto == 1
            && st_b.conflitos_texto == 1
            && st_c.conflitos_texto == 1
            && st_a.p1_em_dia
            && st_c.p1_em_dia
        {
            break;
        }
        assert!(
            inicio_conv.elapsed() < Duration::from_secs(8),
            "timeout convergência 3 nós: A=(p1={}, pend={}, conf={}), B=(p1={}, pend={}, conf={}), C=(p1={}, pend={}, conf={})",
            st_a.p1_em_dia, st_a.pendencias_sync, st_a.conflitos_texto,
            st_b.p1_em_dia, st_b.pendencias_sync, st_b.conflitos_texto,
            st_c.p1_em_dia, st_c.pendencias_sync, st_c.conflitos_texto,
        );
        tokio::time::sleep(Duration::from_millis(35)).await;
    }

    // Valida: mesmo corpo vencedor, mesma fusão de props (props_hlc), e EXATAMENTE o mesmo UUID em versoes!
    let inspecionar = |no: &NoTeste, caminho: &str| {
        let conn = no.abrir_banco(caminho);
        let id = db::listar_itens(&conn, &Filtro::default())
            .unwrap()
            .into_iter()
            .find(|i| i.titulo == "Documento Conflito 3 Nos")
            .unwrap()
            .id;
        let item = db::ler_item(&conn, id).unwrap();
        let p1_id = encontrar_prop_id_por_nome(&conn, "Campo A").unwrap();
        let p2_id = encontrar_prop_id_por_nome(&conn, "Campo B").unwrap();
        let v1 = item.props.get(&p1_id.to_string()).cloned();
        let v2 = item.props.get(&p2_id.to_string()).cloned();
        let confs = conflitos_uuids_no_banco(&conn);
        (item.corpo.unwrap_or_default(), v1, v2, confs)
    };

    let (corpo_a, p1_va, p2_va, confs_a) = inspecionar(&no_a, &banc_a.caminho);
    let (corpo_b, p1_vb, p2_vb, confs_b) = inspecionar(&no_b, &caminho_b);
    let (corpo_c, p1_vc, p2_vc, confs_c) = inspecionar(&no_c, &caminho_c);

    assert_eq!(corpo_a, corpo_b, "A e B devem convergir para o mesmo corpo vencedor");
    assert_eq!(corpo_a, corpo_c, "A e C devem convergir para o mesmo corpo vencedor");
    assert!(
        corpo_a == "Versao concorrente editada em A" || corpo_a == "Versao concorrente editada em B",
        "corpo vencedor inesperado: {corpo_a}"
    );
    assert_eq!(p1_va, Some(json!("editado-por-A")));
    assert_eq!(p2_va, Some(json!("editado-por-B")));
    assert_eq!((&p1_va, &p2_va), (&p1_vb, &p2_vb));
    assert_eq!((&p1_va, &p2_va), (&p1_vc, &p2_vc));

    assert_eq!(confs_a.len(), 1);
    assert_eq!(confs_b.len(), 1);
    assert_eq!(confs_c.len(), 1);
    assert_eq!(
        confs_a[0].1, confs_b[0].1,
        "UUID da versão de conflito deve ser idêntico em A e B"
    );
    assert_eq!(
        confs_a[0].1, confs_c[0].1,
        "UUID da versão de conflito deve ser idêntico em A e C"
    );
    assert_eq!(confs_a[0].2, confs_b[0].2);
    assert_eq!(confs_a[0].2, confs_c[0].2);

    // Confirma que `evento: "conflito_salvo"` foi emitido nos 3 nós
    let tem_conflito_salvo = |evs: &[Value]| {
        evs.iter().any(|ev| {
            ev.get("acao").and_then(Value::as_str) == Some("rede")
                && ev.get("evento").and_then(Value::as_str) == Some("conflito_salvo")
        })
    };
    assert!(tem_conflito_salvo(&drenar_eventos_json(&mut no_a.rx_tela)));
    assert!(tem_conflito_salvo(&drenar_eventos_json(&mut no_b.rx_tela)));
    assert!(tem_conflito_salvo(&drenar_eventos_json(&mut no_c.rx_tela)));

    let versao_id_a = confs_a[0].0;
    let versao_uuid = confs_a[0].1.clone();
    let versao_conteudo = confs_a[0].2.clone();

    // A dispensa o conflito (`db::dispensar_conflito_versao`) e dispara push P1
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        db::dispensar_conflito_versao(&conn_a, versao_id_a).unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            let st_c = no_c.gerente.estado_atual().unwrap();
            st_a.conflitos_texto == 0
                && st_b.conflitos_texto == 0
                && st_c.conflitos_texto == 0
                && st_a.p1_em_dia
                && st_c.p1_em_dia
        },
        "dispensa de conflito propagada para A, B e C",
    )
    .await;

    // Confirma que nos 3 nós a versão continua preservada no histórico com `conflito = 0`
    for (no, caminho) in [(&no_a, &banc_a.caminho), (&no_b, &caminho_b), (&no_c, &caminho_c)] {
        let conn = no.abrir_banco(caminho);
        let (conflito, conteudo): (i64, String) = conn
            .query_row(
                "SELECT conflito, conteudo FROM versoes WHERE uuid = ?1",
                [&versao_uuid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(conflito, 0);
        assert_eq!(conteudo, versao_conteudo);
    }

    // Parte 2: conflito resolvido por `db::restaurar_versao` propaga `conflito = 0` + novo corpo!
    no_b.gerente.pausar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_b_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar desconexão de B na rodada 2",
    )
    .await;

    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        db::atualizar_item(
            &conn_a,
            id_doc_a,
            &json!({ "corpo": "Rodada 2 editada por A" }),
        )
        .unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_c = no_c.abrir_banco(&caminho_c);
            let id_c = db::listar_itens(&conn_c, &Filtro::default())
                .unwrap()
                .into_iter()
                .find(|i| i.titulo == "Documento Conflito 3 Nos")
                .unwrap()
                .id;
            db::ler_item(&conn_c, id_c).unwrap().corpo.as_deref()
                == Some("Rodada 2 editada por A")
        },
        "C receber edição da rodada 2 de A",
    )
    .await;

    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let id_b = db::listar_itens(&conn_b, &Filtro::default())
            .unwrap()
            .into_iter()
            .find(|i| i.titulo == "Documento Conflito 3 Nos")
            .unwrap()
            .id;
        db::atualizar_item(
            &conn_b,
            id_b,
            &json!({ "corpo": "Rodada 2 editada por B" }),
        )
        .unwrap();
    }

    no_b.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            let st_c = no_c.gerente.estado_atual().unwrap();
            st_a.conflitos_texto == 1
                && st_b.conflitos_texto == 1
                && st_c.conflitos_texto == 1
                && st_a.p1_em_dia
                && st_c.p1_em_dia
        },
        "conflito da rodada 2 nos 3 nós",
    )
    .await;

    let (v2_id_a, v2_uuid, texto_restaurado) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let confs = conflitos_uuids_no_banco(&conn_a);
        assert_eq!(confs.len(), 1);
        let (vid, vuuid, vtexto) = confs[0].clone();
        db::restaurar_versao(&conn_a, vid, "Paulo").unwrap();
        (vid, vuuid, vtexto)
    };
    assert!(v2_id_a > 0);
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            let st_c = no_c.gerente.estado_atual().unwrap();
            let corpo_ok = |no: &NoTeste, cam: &str| {
                let conn = no.abrir_banco(cam);
                let id = db::listar_itens(&conn, &Filtro::default())
                    .unwrap()
                    .into_iter()
                    .find(|i| i.titulo == "Documento Conflito 3 Nos")
                    .unwrap()
                    .id;
                db::ler_item(&conn, id).unwrap().corpo.as_deref() == Some(texto_restaurado.as_str())
            };
            st_a.conflitos_texto == 0
                && st_b.conflitos_texto == 0
                && st_c.conflitos_texto == 0
                && corpo_ok(&no_a, &banc_a.caminho)
                && corpo_ok(&no_b, &caminho_b)
                && corpo_ok(&no_c, &caminho_c)
        },
        "restauração de versão de conflito propagar conflito=0 e novo corpo para A, B e C",
    )
    .await;

    for (no, caminho) in [(&no_a, &banc_a.caminho), (&no_b, &caminho_b), (&no_c, &caminho_c)] {
        let conn = no.abrir_banco(caminho);
        let conflito: i64 = conn
            .query_row(
                "SELECT conflito FROM versoes WHERE uuid = ?1",
                [&v2_uuid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(conflito, 0, "versão restaurada deve ter conflito = 0 em todos os nós");
    }

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
    no_c.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 3 ----------

#[tokio::test]
async fn e2e_3_ordenacao_causal_inbox_na_fronteira_p1() {
    let mut no_a = NoTeste::novo("e2e3-a", Vec::new());
    let (banc_a, bid_a) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Inicial Inbox",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    let no_b = NoTeste::novo("e2e3-b", Vec::new());

    let criado_a = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "No B Inbox",
    )
    .await;

    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || no_b.caminho_workspace("Principal").is_some(),
        "bancada Principal conciliada em B",
    )
    .await;
    let caminho_b = no_b.caminho_workspace("Principal").unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência inicial antes da entrega fora de ordem",
    )
    .await;

    // A cria item pai (emite seq_pai = itens + seq_criado = nota "Criado.") + nota extra SEM disparar push automático
    let (seq_pai, seq_criado, seq_nota) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let item_id = db::criar_item(
            &conn_a,
            &json!({ "titulo": "Pai Chega Depois", "corpo": "Corpo do item pai" }),
        )
        .unwrap();
        let seq_pai: i64 = conn_a
            .query_row("SELECT MAX(seq) FROM sync_ops WHERE tabela = 'itens'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let seq_criado: i64 = conn_a
            .query_row("SELECT MAX(seq) FROM sync_ops WHERE tabela = 'notas'", [], |r| {
                r.get(0)
            })
            .unwrap();
        db::anotar(&conn_a, item_id, "Nota Chegou Antes Do Pai", "Paulo").unwrap();
        let seq_nota: i64 = conn_a
            .query_row("SELECT MAX(seq) FROM sync_ops WHERE tabela = 'notas'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(seq_criado, seq_pai + 1);
        assert_eq!(seq_nota, seq_pai + 2);
        (seq_pai, seq_criado, seq_nota)
    };

    let anel_a = no_a
        .chaveiro
        .carregar_anel(&criado_a.dono_id)
        .unwrap()
        .unwrap();
    let sk_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
    let (v_banc, kb_bytes) = anel_a.k_workspace_vigente(&bid_a).unwrap();
    let k_banc = ChaveSimetrica::de_bytes(*kb_bytes);

    let (op_pai, op_criado, op_nota) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        (
            ler_op_local_por_seq(&conn_a, seq_pai, &criado_a.dono_id),
            ler_op_local_por_seq(&conn_a, seq_criado, &criado_a.dono_id),
            ler_op_local_por_seq(&conn_a, seq_nota, &criado_a.dono_id),
        )
    };

    let cif_pai = selar_op_p1(&bid_a, &op_pai, &k_banc, v_banc, &sk_a).unwrap();
    let cif_criado = selar_op_p1(&bid_a, &op_criado, &k_banc, v_banc, &sk_a).unwrap();
    let cif_nota = selar_op_p1(&bid_a, &op_nota, &k_banc, v_banc, &sk_a).unwrap();

    let lote_nota = SyncOpsLote {
        workspace_id: bid_a.clone(),
        chave_versao: v_banc,
        seq_inicio: seq_nota,
        seq_fim: seq_nota,
        mais_disponiveis: false,
        ops: vec![cif_nota.clone()],
    };
    let lote_pai = SyncOpsLote {
        workspace_id: bid_a.clone(),
        chave_versao: v_banc,
        seq_inicio: seq_pai,
        seq_fim: seq_criado,
        mais_disponiveis: false,
        ops: vec![cif_pai.clone(), cif_criado.clone()],
    };

    // (1) Validação direta de `aplicar_lote_remoto` + `RastreadorFronteiraP1` numa réplica limpa
    {
        let dev_iso = DeviceLocal::para_teste("dev-iso-inbox", "linux");
        let conn_iso = db::abrir_em_memoria_com_device(&dev_iso).unwrap();
        conn_iso
            .execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [&bid_a],
            )
            .unwrap();
        let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
        let estado_conf = cat_a.reconstruir_estado_atual().unwrap();
        let pub_a = anel_a.device_ed25519_pub();
        let mut rastreador = RastreadorFronteiraP1::novo();
        rastreador.congelar_alvo(&bid_a, pub_a, seq_nota, seq_pai - 1);

        let res_nota = aplicar_lote_remoto(
            &conn_iso,
            None,
            &bid_a,
            &no_a.device().device_id,
            &dev_iso,
            &lote_nota,
            |v| (v == v_banc).then_some(&k_banc),
            &estado_conf,
            &criado_a.dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        assert_eq!(res_nota.enfileiradas_inbox, 1);
        assert_eq!(res_nota.inbox_pendentes, 1);
        rastreador.registrar_intervalo_aplicado(
            &bid_a,
            pub_a,
            lote_nota.seq_inicio,
            res_nota.ate_seq,
            &res_nota.seqs_aplicados,
        );
        let f_antes = rastreador.atualizar_inbox(&bid_a, pub_a, res_nota.inbox_pendentes);
        assert!(!f_antes.em_dia, "enquanto sync_inbox > 0 e há lacuna, FronteiraP1.em_dia deve ser false");
        assert_eq!(f_antes.inbox_pendentes, 1);
        assert!(!f_antes.sem_lacunas);

        let res_pai = aplicar_lote_remoto(
            &conn_iso,
            None,
            &bid_a,
            &no_a.device().device_id,
            &dev_iso,
            &lote_pai,
            |v| (v == v_banc).then_some(&k_banc),
            &estado_conf,
            &criado_a.dono_id,
            agora_ms() as i64,
        )
        .unwrap();
        assert_eq!(res_pai.inbox_pendentes, 0, "drenar_inbox deve zerar sync_inbox após o pai chegar");
        rastreador.registrar_intervalo_aplicado(
            &bid_a,
            pub_a,
            lote_pai.seq_inicio,
            res_pai.ate_seq,
            &res_pai.seqs_aplicados,
        );
        let f_depois = rastreador.atualizar_inbox(&bid_a, pub_a, res_pai.inbox_pendentes);
        assert!(f_depois.em_dia, "após drenar_inbox e fechar lacuna, FronteiraP1.em_dia deve virar true");
        assert_eq!(f_depois.inbox_pendentes, 0);
        assert!(f_depois.sem_lacunas);
        assert_eq!(f_depois.aplicado_ate_seq, seq_nota);
    }

    // (2) Fluxo P1 real em rede mTLS loopback: A envia nota ANTES do item pai para B!
    let pub_b = no_b.pub_ed25519(&criado_a.dono_id);
    no_a.gerente
        .enviar_p1_para_par(&pub_b, &MensagemP1::SyncOpsLote(lote_nota))
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(5),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let inbox: i64 = conn_b
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            inbox == 1
        },
        "nota fora de ordem enfileirada em sync_inbox de B via P1 real",
    )
    .await;

    let st_b_pendente = no_b.gerente.estado_atual().unwrap();
    assert!(
        !st_b_pendente.p1_em_dia,
        "com sync_inbox > 0 no nó B real, estado_atual().p1_em_dia deve ser false"
    );

    // Agora A envia o item pai pelo canal_urgente real -> B drena a inbox e aplica a nota!
    no_a.gerente
        .enviar_p1_para_par(&pub_b, &MensagemP1::SyncOpsLote(lote_pai))
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let inbox: i64 = conn_b
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            let tem_nota: bool = conn_b
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM notas WHERE texto = 'Nota Chegou Antes Do Pai')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            inbox == 0 && tem_nota && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "drenar_inbox em B aplicar a nota e restaurar p1_em_dia == true",
    )
    .await;

    let conn_b = no_b.abrir_banco(&caminho_b);
    let doc_pai = db::listar_itens(&conn_b, &Filtro::default())
        .unwrap()
        .into_iter()
        .find(|i| i.titulo == "Pai Chega Depois")
        .expect("item pai deve estar aplicado em B");
    let doc_completo = db::ler_item(&conn_b, doc_pai.id).unwrap();
    assert!(
        doc_completo
            .notas
            .iter()
            .flatten()
            .any(|n| n.texto == "Nota Chegou Antes Do Pai")
    );

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 4 ----------

#[tokio::test]
async fn e2e_4_catalogo_dono_workspace_nova_conflito_nome_e_carencia_pos_revogacao() {
    let mut no_a = NoTeste::novo("e2e4-a", Vec::new());
    let (banc_a_princ, bid_princ) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Principal A",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_princ.clone());
        cfg.ativa = Some(banc_a_princ.caminho.clone());
    }

    // B já nasce com uma bancada local "Pessoal" (com outro bancada_id e conteúdo próprio!)
    let mut no_b = NoTeste::novo("e2e4-b", Vec::new());
    let (banc_b_pessoal_local, bid_pessoal_b_local) = criar_workspace_com_item(
        no_b.tmp.path(),
        "Pessoal",
        "pessoal",
        "Item Local Intacto de B",
    );
    {
        let mut cfg = no_b.cfg.write().unwrap();
        cfg.workspaces.push(banc_b_pessoal_local.clone());
        cfg.ativa = Some(banc_b_pessoal_local.caminho.clone());
    }

    let no_c = NoTeste::novo("e2e4-c", Vec::new());

    let criado_a = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    // Pareia B e C em A
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;
    let res_c = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_c,
        PapelDispositivo::Par,
        Vec::new(),
        "Desktop C",
    )
    .await;
    let dev_id_c = match res_c {
        ResultadoEntrarRede::Concluido { device_id, .. } => device_id,
        outro => panic!("esperava Concluido para C, veio {outro:?}"),
    };
    let pub_c_hex = hex_minusculo(&no_c.pub_ed25519(&criado_a.dono_id));

    // Conecta B -> A e C -> A e aguarda convergência inicial estável (`p1_em_dia == true`)
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    no_c.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_b.caminho_workspace("Principal").is_some()
                && no_c.caminho_workspace("Principal").is_some()
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
                && no_c.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência inicial de Principal em A, B e C",
    )
    .await;
    let caminho_b_princ = no_b.caminho_workspace("Principal").unwrap();

    // === Parte 1: Bancada nova sem colisão ("Projetos") após conexão já ociosa ===
    let (banc_a_proj, bid_proj) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Projetos",
        "projetos",
        "Doc Projetos da Rede",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_proj.clone());
    }
    no_a.gerente.notificar_catalogo_mudou();

    aguardar_ate(
        Duration::from_secs(6),
        || no_b.caminho_workspace("Projetos").is_some(),
        "nova bancada 'Projetos' criada automaticamente em B via CatalogoSyncResposta",
    )
    .await;
    let caminho_b_proj = no_b.caminho_workspace("Projetos").unwrap();
    assert_eq!(
        ler_workspace_id(&no_b.abrir_banco(&caminho_b_proj)),
        bid_proj,
        "bancada 'Projetos' criada em B deve ter exatamente o mesmo bancada_id de A"
    );

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b_proj);
            let tem = db::listar_itens(&conn_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Projetos da Rede");
            tem
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "conteúdo P1 da nova bancada 'Projetos' sincronizado em B",
    )
    .await;

    // === Parte 2: Conflito de nome ("Pessoal") SEM merge cego + resolução "pasta_separada" ===
    let _ = drenar_eventos_json(&mut no_b.rx_tela);

    let (banc_a_pessoal, bid_pessoal_a) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Pessoal",
        "pessoal",
        "Doc Pessoal da Rede A",
    );
    assert_ne!(bid_pessoal_a, bid_pessoal_b_local);
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_pessoal.clone());
    }
    no_a.gerente.notificar_catalogo_mudou();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_b.gerente
                .estado_atual()
                .unwrap()
                .conflitos_workspace
                .iter()
                .any(|c| c.workspace_id == bid_pessoal_a && c.nome_rede == "Pessoal")
        },
        "B registrar conflito de nome 'Pessoal' em conflitos_bancadas sem merge cego",
    )
    .await;

    // Confirma evento `conflito_bancada` emitido em B e que a local de B NÃO foi tocada
    let evs_b = drenar_eventos_json(&mut no_b.rx_tela);
    assert!(
        evs_b.iter().any(|ev| {
            ev.get("acao").and_then(Value::as_str) == Some("rede")
                && ev.get("evento").and_then(Value::as_str) == Some("conflito_bancada")
        }),
        "B deve emitir evento 'conflito_bancada'"
    );
    {
        let conn_local_b = no_b.abrir_banco(&banc_b_pessoal_local.caminho);
        assert_eq!(ler_workspace_id(&conn_local_b), bid_pessoal_b_local);
        let itens_local = db::listar_itens(&conn_local_b, &Filtro::default()).unwrap();
        assert!(itens_local.iter().any(|i| i.titulo == "Item Local Intacto de B"));
        assert!(!itens_local.iter().any(|i| i.titulo == "Doc Pessoal da Rede A"));
    }

    // Resolve conflito como "pasta_separada" -> B cria pasta separada e baixa conteúdo da rede via P1!
    let res_sep = no_b
        .gerente
        .resolver_conflito_workspace(&bid_pessoal_a, "Pessoal", "pasta_separada")
        .unwrap();
    assert_eq!(res_sep.escolha, "pasta_separada");
    assert_ne!(res_sep.caminho_rede, banc_b_pessoal_local.caminho);
    assert_eq!(
        ler_workspace_id(&no_b.abrir_banco(&res_sep.caminho_rede)),
        bid_pessoal_a
    );

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_sep = no_b.abrir_banco(&res_sep.caminho_rede);
            let tem = db::listar_itens(&conn_sep, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Pessoal da Rede A");
            tem
                && no_b.gerente.estado_atual().unwrap().conflitos_workspace.is_empty()
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "pasta separada de 'Pessoal' baixar conteúdo da rede preservando a local intacta",
    )
    .await;

    // Local original de B segue 100% intacta e separada!
    {
        let conn_local_b = no_b.abrir_banco(&banc_b_pessoal_local.caminho);
        let itens_local = db::listar_itens(&conn_local_b, &Filtro::default()).unwrap();
        assert!(itens_local.iter().any(|i| i.titulo == "Item Local Intacto de B"));
        assert!(!itens_local.iter().any(|i| i.titulo == "Doc Pessoal da Rede A"));
    }

    // === Parte 3: Carência K_rede + K_catalogo após revogação de C ===
    // B pausa a rede ficando offline em v1
    no_b.gerente.pausar_rede().await.unwrap();
    let dev_b_id = no_b.device().device_id;
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_b_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar desconexão de B antes de revogar C",
    )
    .await;

    // A revoga C -> rotaciona K_rede, K_catalogo e K_bancada de v1 -> v2!
    let rev = no_a
        .gerente
        .revogar_dispositivo(&dev_id_c, Some("dispositivo C revogado no E2E4".into()))
        .await
        .unwrap();
    assert_eq!(rev.novas_versoes.get("rede"), Some(&2));
    assert_eq!(rev.novas_versoes.get("catalogo_dono"), Some(&2));
    assert_eq!(
        rev.novas_versoes.get(&format!("bancada:{bid_princ}")),
        Some(&2)
    );

    // A escreve novo documento após a revogação (será enviado cifrado sob K_bancada v2!)
    {
        let conn_a = no_a.abrir_banco(&banc_a_princ.caminho);
        db::criar_item(
            &conn_a,
            &json!({ "titulo": "Doc Cifrado Sob v2", "corpo": "Escrito apos revogar C" }),
        )
        .unwrap();
    }

    // Confirma que B ainda está na v1 antes de reconectar
    {
        let anel_b_antes = no_b
            .chaveiro
            .carregar_anel(&criado_a.dono_id)
            .unwrap()
            .unwrap();
        assert_eq!(anel_b_antes.k_rede_vigente().unwrap().0, 1);
        assert_eq!(anel_b_antes.k_catalogo_vigente().unwrap().0, 1);
        assert_eq!(anel_b_antes.k_workspace_vigente(&bid_princ).unwrap().0, 1);
    }

    // B retoma com v1 e reconecta a A na carência de K_rede + K_catalogo!
    no_b.gerente.retomar_rede().await.unwrap();
    let info_carencia = no_b
        .gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .expect("B em v1 deve reconectar a A durante a carência de K_rede");
    assert_eq!(
        info_carencia.k_rede_versao_negociada, 1,
        "reconexão na carência deve negociar K_rede v1"
    );

    // B recebe CatalogoSyncResposta (cifrado em K_catalogo v1 de carência!), atualiza anel para v2
    // e decifra o documento enviado sob K_bancada v2!
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let Some(anel_b) = no_b.chaveiro.carregar_anel(&criado_a.dono_id).unwrap() else {
                return false;
            };
            let versoes_v2 = anel_b.k_rede_vigente().is_some_and(|(v, _)| v == 2)
                && anel_b.k_catalogo_vigente().is_some_and(|(v, _)| v == 2)
                && anel_b
                    .k_workspace_vigente(&bid_princ)
                    .is_some_and(|(v, _)| v == 2);
            if !versoes_v2 {
                return false;
            }
            let conn_b = no_b.abrir_banco(&caminho_b_princ);
            db::listar_itens(&conn_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Cifrado Sob v2")
        },
        "B atualizar chaveiro para v2 via carência de K_catalogo e receber ops sob v2",
    )
    .await;

    // B agora escreve sob v2 e A recebe ao vivo!
    {
        let conn_b = no_b.abrir_banco(&caminho_b_princ);
        db::criar_item(
            &conn_b,
            &json!({ "titulo": "Doc de B Sob v2", "corpo": "Enviado por B com K_bancada v2" }),
        )
        .unwrap();
    }
    no_b.gerente.notificar_workspace_sujo(&caminho_b_princ);

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_a = no_a.abrir_banco(&banc_a_princ.caminho);
            db::listar_itens(&conn_a, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc de B Sob v2")
        },
        "A receber documento enviado por B sob K_bancada v2",
    )
    .await;

    // Nova conexão de B -> A já negocia diretamente K_rede v2!
    let conn_b_v2 = no_b
        .gerente
        .conectar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    assert_eq!(conn_b_v2.k_rede_versao_negociada, 2);
    drop(conn_b_v2);

    // C (revogado) tenta conectar a A -> é rejeitado e acende `sinal_atencao` em A!
    let _ = drenar_eventos_json(&mut no_a.rx_tela);
    let err_c = no_c
        .gerente
        .conectar_par(no_a.addr(), CanalTransporte::Urgente)
        .await;
    assert!(err_c.is_err(), "dispositivo revogado C deve ser rejeitado por A");

    let mut viu_sinal_atencao = false;
    aguardar_ate(
        Duration::from_secs(4),
        || {
            for ev in drenar_eventos_json(&mut no_a.rx_tela) {
                if ev.get("acao").and_then(Value::as_str) == Some("rede")
                    && ev.get("evento").and_then(Value::as_str) == Some("sinal_atencao")
                    && ev.get("device_pub_hex").and_then(Value::as_str) == Some(pub_c_hex.as_str())
                {
                    viu_sinal_atencao = true;
                }
            }
            viu_sinal_atencao
        },
        "A emitir sinal_atencao quando C revogado tenta conectar",
    )
    .await;

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
    no_c.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 5 ----------

#[tokio::test]
async fn e2e_5_seguranca_fraude_assinatura_hlc_futuro_e_isolamento_companion() {
    let mut no_a = NoTeste::novo("e2e5-a", Vec::new());
    let (banc_x, bid_x) =
        criar_workspace_com_item(no_a.tmp.path(), "Bancada X", "bancada-x", "Doc X Autorizado");
    let (banc_y, bid_y) =
        criar_workspace_com_item(no_a.tmp.path(), "Bancada Y", "bancada-y", "Doc Y Proibido");

    // Cria segredos no cofre de ambas as bancadas para comprovar isolamento de K_cofre_sync
    atelier_core::cofre::criar(&banc_x.caminho, "Token X", "", "api_token", "VAL-X", None).unwrap();
    atelier_core::cofre::criar(&banc_y.caminho, "Token Y", "", "api_token", "VAL-Y", None).unwrap();

    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_x.clone());
        cfg.workspaces.push(banc_y.clone());
        cfg.ativa = Some(banc_x.caminho.clone());
    }

    let no_b = NoTeste::novo("e2e5-b", Vec::new());
    let no_comp = NoTeste::novo("e2e5-comp", Vec::new());

    let criado_a = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    // Pareia B (Par) e sincroniza Bancada X e Bancada Y
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Par B Seguranca",
    )
    .await;
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_b.caminho_workspace("Bancada X").is_some()
                && no_b.caminho_workspace("Bancada Y").is_some()
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "B sincronizar Bancada X e Bancada Y com A",
    )
    .await;
    let caminho_bx = no_b.caminho_workspace("Bancada X").unwrap();

    let (itens_antes_b, ops_antes_b): (i64, i64) = {
        let conn_b = no_b.abrir_banco(&caminho_bx);
        (
            conn_b
                .query_row("SELECT COUNT(*) FROM itens", [], |r| r.get(0))
                .unwrap(),
            conn_b
                .query_row("SELECT COUNT(*) FROM sync_ops", [], |r| r.get(0))
                .unwrap(),
        )
    };

    // Carrega chave de assinatura de A e K_bancada de X para fabricar lotes fraudulentos reais
    let anel_a = no_a
        .chaveiro
        .carregar_anel(&criado_a.dono_id)
        .unwrap()
        .unwrap();
    let sk_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
    let (v_x, kx_bytes) = anel_a.k_workspace_vigente(&bid_x).unwrap();
    let k_x = ChaveSimetrica::de_bytes(*kx_bytes);
    let dev_a = no_a.device();

    let fabricar_op_item = |seq: i64, titulo: &str, hlc_str: String| -> SyncOp {
        let conn_a = no_a.abrir_banco(&banc_x.caminho);
        let chave_tag = chave_tag_local(&conn_a).unwrap();
        let ent_uuid = Uuid::new_v4().to_string();
        SyncOp {
            seq,
            op_id: Uuid::new_v4().to_string(),
            device_id: dev_a.device_id.clone(),
            hlc: hlc_str,
            tabela: "itens".into(),
            entidade_uuid: ent_uuid.clone(),
            objeto_tag: calcular_objeto_tag(&chave_tag, "itens", &ent_uuid).to_vec(),
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "uuid": ent_uuid,
                "codigo": format!("f{:06x}", seq),
                "titulo": titulo,
                "corpo": "fraude",
                "props": {},
                "props_hlc": {},
            }),
            autor: Autor {
                tipo: "humano".into(),
                id: criado_a.dono_id.clone(),
                handle: "@paulo".into(),
                tag: criado_a.tag.clone(),
            },
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        }
    };

    // Encerra a sessão ativa A <-> B antes de abrir a conexão crua `A -> B` para injetar fraudes
    // (evita descarte legítimo pelo anti-ping-pong de conexões simultâneas em direções opostas).
    no_a.gerente.pausar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_b.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .all(|d| !d.online)
        },
        "B detectar queda de A antes de abrir conn_ataque",
    )
    .await;

    // Abre conexão mTLS autenticada direta A -> B para enviar lotes fraudulentos e ler ErroControle
    let mut conn_ataque = no_a
        .gerente
        .conectar_par(no_b.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    // Helper para ler até receber um MensagemControleRede::ErroControle (ignorando quadros iniciais de sync)
    async fn esperar_erro_controle(
        conn: &mut atelier_core::rede::transporte::ConexaoAutenticada<
            tokio_rustls::client::TlsStream<TcpStream>,
        >,
    ) -> String {
        tokio::time::timeout(Duration::from_secs(5), async {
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

    // === Fraude 1: assinatura Ed25519 adulterada no canal_urgente ===
    let op_sig_ruim = fabricar_op_item(
        9001,
        "Item Assinatura Adulterada",
        Hlc {
            wall_ms: agora_ms(),
            logical: 0,
            device_id: dev_a.device_id.clone(),
        }
        .to_string(),
    );
    let mut cif_sig_ruim = selar_op_p1(&bid_x, &op_sig_ruim, &k_x, v_x, &sk_a).unwrap();
    cif_sig_ruim.assinatura_ed25519[0] ^= 0xFF;

    let lote_sig_ruim = SyncOpsLote {
        workspace_id: bid_x.clone(),
        chave_versao: v_x,
        seq_inicio: 9001,
        seq_fim: 9001,
        mais_disponiveis: false,
        ops: vec![cif_sig_ruim],
    };
    let bytes_lote_1 = serde_json::to_vec(&MensagemP1::SyncOpsLote(lote_sig_ruim)).unwrap();
    conn_ataque
        .enviar_quadro(&QuadroTransporte::Dados(bytes_lote_1))
        .await
        .unwrap();

    let msg_err_sig = esperar_erro_controle(&mut conn_ataque).await;
    assert!(
        msg_err_sig.to_lowercase().contains("assinatura"),
        "esperava erro de assinatura inválida, veio: {msg_err_sig}"
    );

    // === Fraude 2: HLC +10 min no futuro (com assinatura Ed25519 válida!) ===
    let hlc_futuro = Hlc {
        wall_ms: agora_ms() + 10 * 60 * 1000,
        logical: 0,
        device_id: dev_a.device_id.clone(),
    }
    .to_string();
    let op_hlc_futuro = fabricar_op_item(9002, "Item HLC Futuro", hlc_futuro);
    let cif_hlc_futuro = selar_op_p1(&bid_x, &op_hlc_futuro, &k_x, v_x, &sk_a).unwrap();

    let lote_hlc_futuro = SyncOpsLote {
        workspace_id: bid_x.clone(),
        chave_versao: v_x,
        seq_inicio: 9002,
        seq_fim: 9002,
        mais_disponiveis: false,
        ops: vec![cif_hlc_futuro],
    };
    let bytes_lote_2 = serde_json::to_vec(&MensagemP1::SyncOpsLote(lote_hlc_futuro)).unwrap();
    conn_ataque
        .enviar_quadro(&QuadroTransporte::Dados(bytes_lote_2))
        .await
        .unwrap();

    let msg_err_hlc = esperar_erro_controle(&mut conn_ataque).await;
    assert!(
        msg_err_hlc.to_lowercase().contains("hlc") || msg_err_hlc.to_lowercase().contains("futuro"),
        "esperava erro de HLC futuro rejeitado, veio: {msg_err_hlc}"
    );
    drop(conn_ataque);
    no_a.gerente.retomar_rede().await.unwrap();

    // Comprova ZERO mutação no banco de B após ambas as tentativas de fraude!
    {
        let conn_b = no_b.abrir_banco(&caminho_bx);
        let itens_depois: i64 = conn_b
            .query_row("SELECT COUNT(*) FROM itens", [], |r| r.get(0))
            .unwrap();
        let ops_depois: i64 = conn_b
            .query_row("SELECT COUNT(*) FROM sync_ops", [], |r| r.get(0))
            .unwrap();
        assert_eq!(itens_depois, itens_antes_b, "fraudes não podem inserir itens em B");
        assert_eq!(ops_depois, ops_antes_b, "fraudes não podem inserir sync_ops em B");
        let itens = db::listar_itens(&conn_b, &Filtro::default()).unwrap();
        assert!(!itens.iter().any(|i| i.titulo == "Item Assinatura Adulterada"));
        assert!(!itens.iter().any(|i| i.titulo == "Item HLC Futuro"));
    }

    // === Isolamento Companion autorizado APENAS para Bancada X ===
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_comp,
        PapelDispositivo::Companion,
        vec![bid_x.clone()],
        "Android Companion X",
    )
    .await;

    // 1. Confere chaveiro e catálogo do Companion: sem K_cofre_sync e sem chave/metadado da Bancada Y!
    let anel_comp = no_comp
        .chaveiro
        .carregar_anel(&criado_a.dono_id)
        .unwrap()
        .unwrap();
    assert!(
        anel_comp.k_cofre_sync.is_empty(),
        "Companion NUNCA pode receber K_cofre_sync"
    );
    assert!(
        anel_comp.k_workspace.contains_key(&bid_x),
        "Companion deve receber K_bancada da bancada X autorizada"
    );
    assert!(
        !anel_comp.k_workspace.contains_key(&bid_y),
        "Companion NUNCA pode receber K_bancada da bancada Y não autorizada"
    );
    {
        let cat_comp = CatalogoDono::abrir(&no_comp.gerente.caminho_catalogo()).unwrap();
        let bancs_comp = cat_comp.listar_workspaces().unwrap();
        assert!(bancs_comp.iter().any(|b| b.workspace_id == bid_x));
        assert!(
            !bancs_comp.iter().any(|b| b.workspace_id == bid_y),
            "Companion não deve receber metadados da bancada Y não autorizada"
        );
    }

    // 2. Configura pasta local da Bancada X no Companion (mesmo bancada_id) e conecta a A
    let dir_comp_x = no_comp.tmp.path().join("bancadas").join("bancada-x");
    let caminho_comp_x = dir_comp_x.to_string_lossy().to_string();
    workspace::preparar(&caminho_comp_x).unwrap();
    {
        let conn_cx = no_comp.abrir_banco(&caminho_comp_x);
        conn_cx
            .execute_batch(
                "DELETE FROM tipo_propriedades; DELETE FROM modelos; DELETE FROM visoes; DELETE FROM propriedades; DELETE FROM tipos;",
            )
            .unwrap();
        conn_cx
            .execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [&bid_x],
            )
            .unwrap();
        conn_cx
            .execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('sync_bootstrap_feito', '1')
                 ON CONFLICT(chave) DO UPDATE SET valor = '1'",
                [],
            )
            .unwrap();
    }
    {
        let mut cfg = no_comp.cfg.write().unwrap();
        cfg.workspaces.push(Workspace {
            nome: "Bancada X".into(),
            caminho: caminho_comp_x.clone(),
        });
    }

    no_comp
        .gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    // Companion v0.6.0: mesmo na bancada X autorizada, o servidor NÃO empurra nem aceita P1 de dados
    // (o app lê por RPCs explícitos). "Doc X Autorizado" NÃO chega ao Companion.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    {
        let conn_cx = no_comp.abrir_banco(&caminho_comp_x);
        assert!(
            !db::listar_itens(&conn_cx, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc X Autorizado"),
            "Companion não pode receber itens da bancada por P1"
        );
    }

    // 3. Companion tenta pedir watermarks da Bancada Y não autorizada -> A rejeita explicitamente!
    let mut conn_comp_y = no_comp
        .gerente
        .conectar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    let pedido_y_proibido = serde_json::to_vec(&MensagemP1::WatermarksPedido {
        workspace_id: bid_y.clone(),
        meu_max_seq_local: 0,
        meu_ultimo_hlc: String::new(),
        poda_epoca: 1,
        poda_cutoff_hlc: String::new(),
        encarnacao_id: String::new(),
    })
    .unwrap();
    conn_comp_y
        .enviar_quadro(&QuadroTransporte::Dados(pedido_y_proibido))
        .await
        .unwrap();

    let msg_err_comp = esperar_erro_controle(&mut conn_comp_y).await;
    assert!(
        msg_err_comp.to_lowercase().contains("não está autorizado"),
        "A deve negar acesso do Companion à bancada Y, veio: {msg_err_comp}"
    );
    drop(conn_comp_y);

    // 4. Mesmo após rotação de chaves (revogação de B), A NÃO sela K_bancada de Y nem K_cofre_sync para o Companion!
    let dev_b_id = no_b.device().device_id;
    let _ = no_a
        .gerente
        .revogar_dispositivo(&dev_b_id, Some("teste isolamento companion pos-rotacao".into()))
        .await
        .unwrap();
    {
        let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
        let envs_comp_v2 = cat_a
            .listar_envelopes(Some(&anel_comp.device_x25519_pub()), None, Some(2))
            .unwrap();
        assert!(
            envs_comp_v2
                .iter()
                .any(|e| e.escopo_id == format!("bancada:{bid_x}")),
            "Companion deve receber K_bancada v2 da bancada X autorizada"
        );
        assert!(
            !envs_comp_v2
                .iter()
                .any(|e| e.escopo_id == format!("bancada:{bid_y}")),
            "Companion NUNCA deve receber K_bancada v2 da bancada Y após rotação"
        );
        assert!(
            !envs_comp_v2
                .iter()
                .any(|e| e.escopo_id.starts_with("cofre:")),
            "Companion NUNCA deve receber K_cofre_sync após rotação"
        );
    }

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
    no_comp.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 6 ----------

#[tokio::test]
async fn e2e_6_escrita_externa_mcp_via_http_sync_notificar_ao_vivo() {
    let mut no_a = NoTeste::novo("e2e6-a", Vec::new());
    let (banc_a, _) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Base HTTP E2E6",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    let no_b = NoTeste::novo("e2e6-b", Vec::new());

    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "No B HTTP",
    )
    .await;

    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_b.caminho_workspace("Principal").is_some()
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência inicial entre A e B antes do servidor HTTP",
    )
    .await;
    let caminho_b = no_b.caminho_workspace("Principal").unwrap();

    // Sobe o Router real de `core/src/api.rs` em cima do `Estado` do nó A
    let conn_app_a = no_a.abrir_banco(&banc_a.caminho);
    let banco_a = Estado::com_rede_para_teste(
        conn_app_a,
        no_a.cfg.clone(),
        no_a.tx_tela_texto.clone(),
        no_a.gerente.clone(),
    );
    let listener_http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let porta_http = listener_http.local_addr().unwrap().port();
    let app = rotas(banco_a);
    let srv_http = tokio::spawn(async move {
        let _ = axum::serve(listener_http, app).await;
    });

    // Abre uma SEGUNDA conexão SQLite WAL independente apontando para o mesmo `atelier.db` de A
    // (simulando o processo externo `atelier-mcp`!)
    let id_doc_mcp = {
        let dev_a = no_a.device();
        let conn_mcp =
            db::abrir_com_device(&workspace::banco_da(&banc_a.caminho), &dev_a).unwrap();
        let id = db::criar_item(
            &conn_mcp,
            &json!({
                "titulo": "Documento Gravado Pelo MCP",
                "corpo": "Texto inicial gravado pela conexao WAL externa",
            }),
        )
        .unwrap();
        db::anotar(&conn_mcp, id, "Nota gravada externamente pelo MCP", "Agente").unwrap();
        id
    };

    // Dispara POST /api/sync/notificar SEM `x-atelier-rede-token`, exatamente como `mcp/src/main.rs`!
    let (status_notif, body_notif) = http_req_mcp(
        porta_http,
        "POST",
        "/api/sync/notificar",
        Some(&json!({ "origem": "mcp" })),
    )
    .await;
    assert_eq!(status_notif, 200, "POST /api/sync/notificar falhou: {body_notif}");
    assert_eq!(body_notif, json!({ "ok": true, "ativo": true }));

    // Valida que o documento + nota gravados pela conexão externa chegam AO VIVO em B via P1!
    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let Some(item_b) = db::listar_itens(&conn_b, &Filtro::default())
                .unwrap()
                .into_iter()
                .find(|i| i.titulo == "Documento Gravado Pelo MCP")
            else {
                return false;
            };
            let completo = db::ler_item(&conn_b, item_b.id).unwrap();
            completo
                .notas
                .iter()
                .flatten()
                .any(|n| n.texto == "Nota gravada externamente pelo MCP")
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "documento e nota gravados pela conexão WAL externa aparecerem ao vivo em B",
    )
    .await;

    // Agora provoca um conflito real de texto entre A e B sobre "Documento Gravado Pelo MCP"
    // para validar `GET /api/conflitos` e `POST /api/versoes/{id}/dispensar` pela API HTTP real!
    no_b.gerente.pausar_rede().await.unwrap();
    let dev_b_id = no_b.device().device_id;
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_b_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar desconexão de B para gerar conflito HTTP",
    )
    .await;

    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        db::atualizar_item(
            &conn_a,
            id_doc_mcp,
            &json!({ "corpo": "Edicao concorrente HTTP de A" }),
        )
        .unwrap();
    }
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let id_b = db::listar_itens(&conn_b, &Filtro::default())
            .unwrap()
            .into_iter()
            .find(|i| i.titulo == "Documento Gravado Pelo MCP")
            .unwrap()
            .id;
        db::atualizar_item(
            &conn_b,
            id_b,
            &json!({ "corpo": "Edicao concorrente HTTP de B" }),
        )
        .unwrap();
    }

    no_b.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_a.gerente.estado_atual().unwrap().conflitos_texto == 1
                && no_b.gerente.estado_atual().unwrap().conflitos_texto == 1
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência com 1 conflito em A e B antes de consultar GET /api/conflitos",
    )
    .await;

    // Consulta GET /api/conflitos pela API HTTP real de A
    let (status_conf, body_conf) = http_req_mcp(porta_http, "GET", "/api/conflitos", None).await;
    assert_eq!(status_conf, 200, "GET /api/conflitos falhou: {body_conf}");
    let lista_conf = body_conf
        .as_array()
        .expect("GET /api/conflitos deve retornar array JSON");
    assert_eq!(lista_conf.len(), 1, "deve haver exatamente 1 conflito listado");
    assert_eq!(lista_conf[0]["alvo"], json!("item"));
    assert_eq!(lista_conf[0]["item_titulo"], json!("Documento Gravado Pelo MCP"));
    let versao_conflito_id = lista_conf[0]["id"].as_i64().unwrap();
    let conteudo_perdedor = lista_conf[0]["conteudo"].as_str().unwrap().to_string();

    // Dispensa o conflito via POST /api/versoes/{id}/dispensar pela API HTTP real de A
    let rota_disp = format!("/api/versoes/{versao_conflito_id}/dispensar");
    let (status_disp, body_disp) = http_req_mcp(porta_http, "POST", &rota_disp, None).await;
    assert_eq!(status_disp, 200, "POST {rota_disp} falhou: {body_disp}");
    assert_eq!(body_disp, json!({ "ok": true }));

    // Confirma que GET /api/conflitos em A agora está vazio
    let (status_conf2, body_conf2) = http_req_mcp(porta_http, "GET", "/api/conflitos", None).await;
    assert_eq!(status_conf2, 200);
    assert_eq!(body_conf2.as_array().unwrap().len(), 0);

    // E confirma que a dispensa propagou via P1 ao vivo para B (preservando a versão no histórico)!
    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_b.gerente.estado_atual().unwrap().conflitos_texto == 0
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "dispensa feita via HTTP em A propagar para B via P1",
    )
    .await;

    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let existe_historico: bool = conn_b
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM versoes WHERE conflito = 0 AND conteudo = ?1)",
                [&conteudo_perdedor],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            existe_historico,
            "conteúdo da versão dispensada deve permanecer preservado no histórico de B"
        );
    }

    srv_http.abort();
    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

// ---------- Rodada 1 da Auditoria Opus 5.5 (A1, A2, M1, M8) ----------

/// Rodada 1 — A1 + M8:
/// Desktop A e Notebook B offline criam bancadas diferentes ("LabA" e "LabB") no mesmo `seq`
/// (divergência de `Rotacionar` disjuntos) -> reconectam -> zero fork, zero suspensão, ambos
/// convergem com "LabA" e "LabB" ativas e sincronizando P1; além disso, a bancada local
/// pré-existente "PrivadaB" de B (M8) permanece estritamente local e nunca vaza para A!
#[tokio::test]
async fn e2e_r1_a1_rebase_disjunto_workspaces_concorrentes_offline_e_m8_workspace_local_intacta() {
    let mut no_a = NoTeste::novo("r1-a1-a", Vec::new());
    let (banc_a_princ, _) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Base Principal",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_princ.clone());
        cfg.ativa = Some(banc_a_princ.caminho.clone());
    }

    // M8: B já nasce com uma bancada local pré-existente "PrivadaB" antes de entrar na rede!
    // Desabilita o discador automático em B para simular partição real após `retomar_rede()`.
    let no_b = NoTeste::novo_sem_autoconexao("r1-a1-b", Vec::new());
    let (banc_b_privada, _) = criar_workspace_com_item(
        no_b.tmp.path(),
        "PrivadaB",
        "privada-b",
        "Segredo Local de B",
    );
    {
        let mut cfg = no_b.cfg.write().unwrap();
        cfg.workspaces.push(banc_b_privada.clone());
        cfg.ativa = Some(banc_b_privada.caminho.clone());
    }

    let _criado_a = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;

    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_b.caminho_workspace("Principal").is_some()
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência inicial de Principal entre A e B",
    )
    .await;

    // Desconecta B para simular ambos os admins offline em partição.
    no_b.gerente.pausar_rede().await.unwrap();
    let dev_b_id = no_b.device().device_id;
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_b_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar desconexão de B antes da criação concorrente de bancadas",
    )
    .await;

    // Retoma o runtime local de B SEM conectar em A, para que ambos gravem `Rotacionar` no mesmo `seq`.
    no_b.gerente.retomar_rede().await.unwrap();

    let (banc_lab_a, bid_lab_a) =
        criar_workspace_com_item(no_a.tmp.path(), "LabA", "lab-a", "Documento Exclusivo LabA");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_lab_a.clone());
    }
    no_a.gerente.notificar_workspace_criado_na_rede(&banc_lab_a.caminho);

    let (banc_lab_b, bid_lab_b) =
        criar_workspace_com_item(no_b.tmp.path(), "LabB", "lab-b", "Documento Exclusivo LabB");
    {
        let mut cfg = no_b.cfg.write().unwrap();
        cfg.workspaces.push(banc_lab_b.clone());
    }
    no_b.gerente.notificar_workspace_criado_na_rede(&banc_lab_b.caminho);

    // Garante que ambos já anexaram seus `Rotacionar` concorrentes no mesmo `seq` antes de reconectar!
    aguardar_ate(
        Duration::from_secs(5),
        || {
            let cat_a = CatalogoDono::abrir(&no_a.tmp.path().join("catalogo_dono.db")).unwrap();
            let cat_b = CatalogoDono::abrir(&no_b.tmp.path().join("catalogo_dono.db")).unwrap();
            let bs_a = cat_a.listar_workspaces().unwrap();
            let bs_b = cat_b.listar_workspaces().unwrap();
            bs_a.iter().any(|b| b.workspace_id == bid_lab_a)
                && bs_b.iter().any(|b| b.workspace_id == bid_lab_b)
        },
        "A gravar LabA e B gravar LabB no log local enquanto desconectados",
    )
    .await;

    {
        let cat_a = CatalogoDono::abrir(&no_a.tmp.path().join("catalogo_dono.db")).unwrap();
        let cat_b = CatalogoDono::abrir(&no_b.tmp.path().join("catalogo_dono.db")).unwrap();
        let log_a = cat_a.listar_log_dispositivos().unwrap();
        let log_b = cat_b.listar_log_dispositivos().unwrap();
        assert_eq!(
            log_a.last().unwrap().seq,
            log_b.last().unwrap().seq,
            "A e B devem ter divergido exatamente no mesmo seq antes de reconectar"
        );
        assert_ne!(
            log_a.last().unwrap().hash,
            log_b.last().unwrap().hash,
            "hashes das cabeças devem divergir antes da reconexão"
        );
        // M8: PrivadaB de B NÃO pode ter sido publicada no catálogo de B!
        assert!(
            !cat_b.listar_workspaces().unwrap().iter().any(|b| b.nome == "PrivadaB"),
            "M8: bancada local pré-existente PrivadaB não pode ser publicada silenciosamente no catálogo"
        );
    }

    // Reconectam -> rebase automático disjunto sem fork nem suspensão!
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let ea = no_a.gerente.estado_atual().unwrap();
            let eb = no_b.gerente.estado_atual().unwrap();
            let tem_ambas_a =
                no_a.caminho_workspace("LabA").is_some() && no_a.caminho_workspace("LabB").is_some();
            let tem_ambas_b =
                no_b.caminho_workspace("LabA").is_some() && no_b.caminho_workspace("LabB").is_some();
            if !tem_ambas_a || !tem_ambas_b {
                return false;
            }
            let c_a_lab_b = no_a.abrir_banco(&no_a.caminho_workspace("LabB").unwrap());
            let c_b_lab_a = no_b.abrir_banco(&no_b.caminho_workspace("LabA").unwrap());
            let doc_b_em_a = db::listar_itens(&c_a_lab_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Documento Exclusivo LabB");
            let doc_a_em_b = db::listar_itens(&c_b_lab_a, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Documento Exclusivo LabA");
            doc_b_em_a && doc_a_em_b && ea.p1_em_dia && eb.p1_em_dia
        },
        "A e B convergirem com LabA e LabB ativas e sincronizando P1 sem suspensão",
    )
    .await;

    let ea = no_a.gerente.estado_atual().unwrap();
    let eb = no_b.gerente.estado_atual().unwrap();
    assert!(!ea.sinal_atencao, "A não pode entrar em sinal_atencao após rebase disjunto");
    assert!(!eb.sinal_atencao, "B não pode entrar em sinal_atencao após rebase disjunto");
    assert_eq!(
        ler_workspace_id(&no_a.abrir_banco(&no_a.caminho_workspace("LabB").unwrap())),
        bid_lab_b
    );
    assert_eq!(
        ler_workspace_id(&no_b.abrir_banco(&no_b.caminho_workspace("LabA").unwrap())),
        bid_lab_a
    );
    // M8: PrivadaB continua estritamente local em B e jamais apareceu em A!
    assert!(
        no_a.caminho_workspace("PrivadaB").is_none(),
        "M8: bancada local pré-existente PrivadaB de B jamais pode vazar para A"
    );

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

/// Rodada 1 — A2:
/// 3 nós (A, B, C) onde C está offline E B tem conflito de nome pendente em uma bancada ("Pessoal") ->
/// B responde `bancada_ausente = true` para "Pessoal", A e B sincronizam "Principal" em comum e
/// `p1_em_dia == true` em ambos mesmo com `pendencias_sync > 0` em A para C offline!
#[tokio::test]
async fn e2e_r1_a2_p1_em_dia_com_par_offline_e_workspace_ausente_por_conflito() {
    let mut no_a = NoTeste::novo("r1-a2-a", Vec::new());
    let (banc_a_princ, _) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Base A2",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_princ.clone());
        cfg.ativa = Some(banc_a_princ.caminho.clone());
    }

    // B nasce com bancada local "Pessoal" que provocará conflito pendente quando A criar "Pessoal".
    let no_b = NoTeste::novo("r1-a2-b", Vec::new());
    let (banc_b_pessoal, _) = criar_workspace_com_item(
        no_b.tmp.path(),
        "Pessoal",
        "pessoal",
        "Local B Intacto",
    );
    {
        let mut cfg = no_b.cfg.write().unwrap();
        cfg.workspaces.push(banc_b_pessoal.clone());
        cfg.ativa = Some(banc_b_pessoal.caminho.clone());
    }

    let no_c = NoTeste::novo("r1-a2-c", Vec::new());

    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_c,
        PapelDispositivo::Par,
        Vec::new(),
        "Desktop C",
    )
    .await;

    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    no_c.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            no_b.caminho_workspace("Principal").is_some()
                && no_c.caminho_workspace("Principal").is_some()
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
                && no_c.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência inicial de A, B e C em Principal",
    )
    .await;

    // C fica offline!
    no_c.gerente.pausar_rede().await.unwrap();
    let dev_c_id = no_c.device().device_id;
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_c_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar C offline",
    )
    .await;

    // Com C offline, A cria item novo em Principal E cria bancada "Pessoal" (conflito pendente em B)!
    {
        let conn_a = no_a.abrir_banco(&banc_a_princ.caminho);
        db::criar_item(&conn_a, &json!({ "titulo": "Item Enquanto C Offline" })).unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a_princ.caminho);

    let (banc_a_pessoal, bid_pessoal_a) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Pessoal",
        "pessoal",
        "Item Pessoal Rede A",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_pessoal.clone());
    }
    no_a.gerente.notificar_workspace_criado_na_rede(&banc_a_pessoal.caminho);

    let caminho_b_princ = no_b.caminho_workspace("Principal").unwrap();
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b_princ);
            let tem_item_b = db::listar_itens(&conn_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Item Enquanto C Offline");
            let ea = no_a.gerente.estado_atual().unwrap();
            let eb = no_b.gerente.estado_atual().unwrap();
            let tem_conflito_b = eb
                .conflitos_workspace
                .iter()
                .any(|c| c.workspace_id == bid_pessoal_a);
            tem_item_b && tem_conflito_b && ea.p1_em_dia && eb.p1_em_dia
        },
        "A e B ficarem p1_em_dia == true mesmo com C offline e conflito pendente em B",
    )
    .await;

    let ea = no_a.gerente.estado_atual().unwrap();
    assert!(
        ea.pendencias_sync > 0,
        "pendencias_sync de A deve continuar refletindo ops pendentes para C offline"
    );
    assert!(
        ea.p1_em_dia,
        "p1_em_dia de A deve ser true pois todos os pares ONLINE estão em dia"
    );

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

/// Rodada 1 — M1:
/// R cria item X -> B recebe -> A revoga R e adiciona nota nova em X -> B recebe ->
/// C (que estava offline) reconecta a B -> C recebe X (assinado por R antes de `revogado_em`)
/// e a nota nova de A sem travar `sync_inbox`!
#[tokio::test]
async fn e2e_r1_m1_repasse_pre_revogacao_para_par_offline_sem_travar_inbox() {
    let mut no_a = NoTeste::novo("r1-m1-a", Vec::new());
    let (banc_a, _) = criar_workspace_com_item(no_a.tmp.path(), "Principal", "principal", "Base M1");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }

    let no_b = NoTeste::novo("r1-m1-b", Vec::new());
    let no_c = NoTeste::novo("r1-m1-c", Vec::new());
    let no_r = NoTeste::novo("r1-m1-r", Vec::new());

    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    let _ = parear_por_qr_com_aprovacao(&mut no_a, &no_b, PapelDispositivo::Par, Vec::new(), "PC B")
        .await;
    let _ = parear_por_qr_com_aprovacao(&mut no_a, &no_c, PapelDispositivo::Par, Vec::new(), "PC C")
        .await;
    let res_r =
        parear_por_qr_com_aprovacao(&mut no_a, &no_r, PapelDispositivo::Par, Vec::new(), "PC R")
            .await;
    let dev_id_r = match res_r {
        ResultadoEntrarRede::Concluido { device_id, .. } => device_id,
        outro => panic!("esperava Concluido para R, veio {outro:?}"),
    };

    for no in [&no_b, &no_c, &no_r] {
        no.gerente
            .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
            .await
            .unwrap();
    }

    aguardar_ate(
        Duration::from_secs(8),
        || {
            no_b.caminho_workspace("Principal").is_some()
                && no_c.caminho_workspace("Principal").is_some()
                && no_r.caminho_workspace("Principal").is_some()
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
                && no_c.gerente.estado_atual().unwrap().p1_em_dia
                && no_r.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência inicial dos 4 nós (A, B, C, R)",
    )
    .await;

    // C fica offline antes de R criar o item X.
    no_c.gerente.pausar_rede().await.unwrap();

    // R cria Item X antes de ser revogado!
    let caminho_r = no_r.caminho_workspace("Principal").unwrap();
    {
        let conn_r = no_r.abrir_banco(&caminho_r);
        db::criar_item(&conn_r, &json!({ "titulo": "Item X Criado Por R" })).unwrap();
    }
    no_r.gerente.notificar_workspace_sujo(&caminho_r);

    let caminho_b = no_b.caminho_workspace("Principal").unwrap();
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let ca = no_a.abrir_banco(&banc_a.caminho);
            let cb = no_b.abrir_banco(&caminho_b);
            db::listar_itens(&ca, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Item X Criado Por R")
                && db::listar_itens(&cb, &Filtro::default())
                    .unwrap()
                    .iter()
                    .any(|i| i.titulo == "Item X Criado Por R")
        },
        "Item X de R replicar para A e B antes da revogação",
    )
    .await;

    // B (admin) revoga R (gerando envelopes v2 para A e C); A recebe v2 e adiciona uma nota nova no Item X!
    no_b.gerente
        .revogar_dispositivo(&dev_id_r, Some("teste M1 revogação".into()))
        .await
        .unwrap();

    // Aguarda A receber a revogação de R e atualizar sua chave de bancada para v2.
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let cat_a = CatalogoDono::abrir(&no_a.tmp.path().join("catalogo_dono.db")).unwrap();
            let r_rev = cat_a
                .reconstruir_estado_atual()
                .unwrap()
                .dispositivos
                .values()
                .any(|d| {
                    d.device_id == dev_id_r
                        && d.status == atelier_core::rede::tipos::EstadoDispositivo::Revogado
                });
            let dono_id = cat_a.obter_identidade().unwrap().unwrap().dono_id;
            let tem_v2 = no_a
                .chaveiro
                .carregar_anel(&dono_id)
                .unwrap()
                .is_some_and(|anel| anel.k_rede_vigente().is_some_and(|(v, _)| v == 2));
            r_rev && tem_v2
        },
        "A receber revogação de R e chaves v2 emitidas por B",
    )
    .await;

    {
        let ca = no_a.abrir_banco(&banc_a.caminho);
        let item_x = db::listar_itens(&ca, &Filtro::default())
            .unwrap()
            .into_iter()
            .find(|i| i.titulo == "Item X Criado Por R")
            .unwrap();
        db::anotar(&ca, item_x.id, "Nota de A apos revogacao de R", "paulo").unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    // B recebe a nota nova de A sobre Item X.
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let cb = no_b.abrir_banco(&caminho_b);
            cb.query_row(
                "SELECT EXISTS(SELECT 1 FROM notas WHERE texto LIKE '%Nota de A apos revogacao de R%')",
                [],
                |r| r.get(0),
            )
            .unwrap()
        },
        "B receber nota nova de A sobre Item X",
    )
    .await;

    // C retoma e reconecta diretamente a B (carência K_rede v1 -> recebe K_rede v2, X de R pré-revogação e nota de A!).
    no_c.gerente.retomar_rede().await.unwrap();
    no_c.gerente
        .conectar_e_registrar_par(no_b.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    let caminho_c = no_c.caminho_workspace("Principal").unwrap();
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let cc = no_c.abrir_banco(&caminho_c);
            let tem_x = db::listar_itens(&cc, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Item X Criado Por R");
            let tem_nota: bool = cc
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM notas WHERE texto LIKE '%Nota de A apos revogacao de R%')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let inbox: i64 = cc
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            tem_x && tem_nota && inbox == 0 && no_c.gerente.estado_atual().unwrap().p1_em_dia
        },
        "C receber Item X (pré-revogação de R) e nota de A via B sem travar sync_inbox",
    )
    .await;

    // Confirma que uma op forjada por R com HLC posterior a `revogado_em` é REJEITADA em C!
    {
        let cat_c = CatalogoDono::abrir(&no_c.tmp.path().join("catalogo_dono.db")).unwrap();
        let id_c = cat_c.obter_identidade().unwrap().unwrap();
        let estado_c = cat_c.reconstruir_estado_atual().unwrap();
        let anel_c = no_c.chaveiro.carregar_anel(&id_c.dono_id).unwrap().unwrap();
        let anel_r = no_r.chaveiro.carregar_anel(&id_c.dono_id).unwrap().unwrap();
        let bid = ler_workspace_id(&no_c.abrir_banco(&caminho_c));
        let (v_vig, k_bytes) = anel_c.k_workspace_vigente(&bid).unwrap();
        let k_vig = ChaveSimetrica::de_bytes(*k_bytes);
        let sk_r = SigningKey::from_bytes(&anel_r.device_ed25519_priv);
        let rev_ts = estado_c
            .dispositivos
            .values()
            .find(|d| d.device_id == dev_id_r)
            .and_then(|d| d.revogado_em)
            .expect("R deve ter revogado_em preenchido no estado de C");

        let hlc_retro = Hlc {
            wall_ms: ((rev_ts - 60) as u64) * 1000,
            logical: 0,
            device_id: dev_id_r.clone(),
        }
        .to_string();
        let op_forjada = SyncOp {
            seq: 999,
            op_id: format!("op-forjada-{}", Uuid::new_v4()),
            device_id: dev_id_r.clone(),
            hlc: hlc_retro,
            tabela: "itens".into(),
            entidade_uuid: Uuid::new_v4().to_string(),
            objeto_tag: Vec::new(),
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({ "titulo": "Forjada com HLC retroativo em v2" }),
            autor: Autor {
                tipo: "humano".into(),
                id: id_c.dono_id.clone(),
                handle: "@paulo".into(),
                tag: "abcd".into(),
            },
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let sel = selar_op_p1(&bid, &op_forjada, &k_vig, v_vig, &sk_r).unwrap();
        let lote_forjado = SyncOpsLote {
            workspace_id: bid.clone(),
            chave_versao: v_vig,
            seq_inicio: 999,
            seq_fim: 999,
            mais_disponiveis: false,
            ops: vec![sel],
        };
        let cc = no_c.abrir_banco(&caminho_c);
        let err = aplicar_lote_remoto(
            &cc,
            None,
            &bid,
            &dev_id_r,
            &no_c.device(),
            &lote_forjado,
            |v| (v == v_vig).then_some(&k_vig),
            &estado_c,
            &id_c.dono_id,
            ((rev_ts + 10) * 1000) as i64,
        )
        .unwrap_err();
        assert!(
            matches!(err, atelier_core::rede::tipos::ErroRede::DispositivoRevogado(_)),
            "op forjada por R com HLC retroativo sob v2 pós-revogação deve ser rejeitada com DispositivoRevogado, veio {err:?}"
        );
    }

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
    no_c.gerente.pausar_rede().await.unwrap();
    no_r.gerente.pausar_rede().await.unwrap();
}

/// Fatia 4 Passo 2 — A1:
/// `RebaseDisjunto` onde o ramo vencedor (A) revogou o par C enquanto o ramo perdedor (B offline)
/// criou nova bancada Y selando v1 também para C -> ao reconectar e rebasear, B gera uma NOVA
/// chave CSPRNG (`versao + 1 = 2`) diferente da original, grava no chaveiro antes do catálogo e
/// emite ZERO envelopes para C!
#[tokio::test]
async fn e2e_f4_a1_rebase_disjunto_pos_revogacao_rotaciona_chave_nova_sem_envelope_para_revogado() {
    let mut no_a = NoTeste::novo("f4-a1-a", Vec::new());
    let (banc_a_princ, _) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Base A1 Pos-Rev",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_princ.clone());
        cfg.ativa = Some(banc_a_princ.caminho.clone());
    }

    // Desabilita o discador automático em B para simular partição real após `retomar_rede()`.
    let no_b = NoTeste::novo_sem_autoconexao("f4-a1-b", Vec::new());
    let no_c = NoTeste::novo("f4-a1-c", Vec::new());

    let criado_a = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criado_a.dono_id.clone();

    let _ = parear_por_qr_com_aprovacao(&mut no_a, &no_b, PapelDispositivo::Par, Vec::new(), "PC B")
        .await;
    let res_c =
        parear_por_qr_com_aprovacao(&mut no_a, &no_c, PapelDispositivo::Par, Vec::new(), "PC C")
            .await;
    let dev_id_c = match res_c {
        ResultadoEntrarRede::Concluido { device_id, .. } => device_id,
        outro => panic!("esperava Concluido para C, veio {outro:?}"),
    };

    for no in [&no_b, &no_c] {
        no.gerente
            .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
            .await
            .unwrap();
    }

    aguardar_ate(
        Duration::from_secs(8),
        || {
            no_b.caminho_workspace("Principal").is_some()
                && no_c.caminho_workspace("Principal").is_some()
                && no_a.gerente.estado_atual().unwrap().p1_em_dia
                && no_b.gerente.estado_atual().unwrap().p1_em_dia
                && no_c.gerente.estado_atual().unwrap().p1_em_dia
        },
        "convergência inicial de A, B e C em Principal",
    )
    .await;

    let x25519_pub_c = {
        let cat_a = CatalogoDono::abrir(&no_a.tmp.path().join("catalogo_dono.db")).unwrap();
        cat_a
            .reconstruir_estado_atual()
            .unwrap()
            .dispositivos
            .values()
            .find(|d| d.device_id == dev_id_c)
            .expect("C deve estar no catálogo de A")
            .x25519_pub
    };

    // Isola B e C da rede (partição) antes de divergir no mesmo `seq`.
    no_c.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
    let dev_b_id = no_b.device().device_id;
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == dev_b_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar desconexão de B",
    )
    .await;

    // Retoma B localmente SEM conectar em A para publicar bancada Y offline.
    no_b.gerente.retomar_rede().await.unwrap();

    // Ramo vencedor (A): A revoga C!
    no_a.gerente
        .revogar_dispositivo(&dev_id_c, Some("teste A1 rebase pos-revogacao".into()))
        .await
        .unwrap();

    // Ramo perdedor (B offline): B ainda vê C ativo e cria bancada Y selando v1 inclusive para C!
    let (banc_y_b, bid_y) = criar_workspace_com_item(
        no_b.tmp.path(),
        "BancadaY",
        "bancada-y",
        "Documento Secreto Y",
    );
    {
        let mut cfg = no_b.cfg.write().unwrap();
        cfg.workspaces.push(banc_y_b.clone());
    }
    no_b.gerente.notificar_workspace_criado_na_rede(&banc_y_b.caminho);

    aguardar_ate(
        Duration::from_secs(5),
        || {
            let cat_b = CatalogoDono::abrir(&no_b.tmp.path().join("catalogo_dono.db")).unwrap();
            cat_b
                .listar_workspaces()
                .unwrap()
                .iter()
                .any(|b| b.workspace_id == bid_y)
        },
        "B publicar BancadaY offline antes da reconexão",
    )
    .await;

    // Captura a chave v1 original de BancadaY em B e confirma que C recebeu envelope v1 no ramo perdedor!
    let escopo_y = format!("bancada:{bid_y}");
    let escopo_cofre_y = format!("cofre:{bid_y}");
    let chave_y_v1_original = {
        let anel_b = no_b.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
        *anel_b
            .k_workspace_versao(&bid_y, 1)
            .expect("B deve possuir k_bancada v1 de BancadaY antes do rebase")
    };
    {
        let cat_b = CatalogoDono::abrir(&no_b.tmp.path().join("catalogo_dono.db")).unwrap();
        let envs_v1 = cat_b.listar_envelopes(None, Some(&escopo_y), Some(1)).unwrap();
        assert!(
            envs_v1.iter().any(|e| e.destinatario_pub == x25519_pub_c),
            "no ramo perdedor (antes do rebase), B deve ter selado envelope v1 de BancadaY para C"
        );
    }

    // B reconecta em A -> `RebaseDisjunto` dispara rotação CSPRNG v1 -> v2 para BancadaY sem C!
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let Some(cam_a_y) = no_a.caminho_workspace("BancadaY") else {
                return false;
            };
            let ca_y = no_a.abrir_banco(&cam_a_y);
            let doc_em_a = db::listar_itens(&ca_y, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Documento Secreto Y");
            let ea = no_a.gerente.estado_atual().unwrap();
            let eb = no_b.gerente.estado_atual().unwrap();
            doc_em_a && ea.p1_em_dia && eb.p1_em_dia
        },
        "A e B convergirem após RebaseDisjunto pós-revogação com BancadaY sincronizada",
    )
    .await;

    // 1. Sem sinal de atenção nem fork em A ou B.
    assert!(!no_a.gerente.estado_atual().unwrap().sinal_atencao);
    assert!(!no_b.gerente.estado_atual().unwrap().sinal_atencao);

    // 2. B e A possuem nova chave CSPRNG em `versao = 2` diferente da v1 original (e v1 preservada em B).
    let anel_b_final = no_b.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let anel_a_final = no_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let chave_y_v2_b = *anel_b_final
        .k_workspace_versao(&bid_y, 2)
        .expect("B deve possuir nova chave v2 de BancadaY após rebase pós-revogação");
    let chave_y_v2_a = *anel_a_final
        .k_workspace_versao(&bid_y, 2)
        .expect("A deve ter aberto a nova chave v2 de BancadaY");
    assert_eq!(chave_y_v2_b, chave_y_v2_a, "A e B devem convergir para a mesma chave CSPRNG v2");
    assert_ne!(
        chave_y_v2_b, chave_y_v1_original,
        "A1: nova chave v2 no rebase pós-revogação DEVE ser diferente da chave v1 original exposta a C"
    );
    assert_eq!(
        anel_b_final.k_workspace_versao(&bid_y, 1),
        Some(&chave_y_v1_original),
        "versão v1 anterior deve permanecer no histórico do anel de B para leitura"
    );

    // 3. No log convergido, `chave_versao_vigente["bancada:<bid_y>"] == 2` e ZERO envelopes v2 para C!
    let cat_b = CatalogoDono::abrir(&no_b.tmp.path().join("catalogo_dono.db")).unwrap();
    let estado_b = cat_b.reconstruir_estado_atual().unwrap();
    assert_eq!(estado_b.chave_versao_vigente.get(&escopo_y), Some(&2));
    assert_eq!(estado_b.chave_versao_vigente.get(&escopo_cofre_y), Some(&2));

    let envs_y_v2 = cat_b.listar_envelopes(None, Some(&escopo_y), Some(2)).unwrap();
    assert!(!envs_y_v2.is_empty(), "devem existir envelopes v2 de BancadaY para sobreviventes + R_pub");
    assert!(
        envs_y_v2.iter().all(|e| e.destinatario_pub != x25519_pub_c),
        "A1: ZERO envelopes v2 de BancadaY podem ser destinados ao dispositivo revogado C!"
    );
    let envs_cofre_v2 = cat_b
        .listar_envelopes(None, Some(&escopo_cofre_y), Some(2))
        .unwrap();
    assert!(!envs_cofre_v2.is_empty());
    assert!(
        envs_cofre_v2.iter().all(|e| e.destinatario_pub != x25519_pub_c),
        "A1: ZERO envelopes v2 de cofre:BancadaY podem ser destinados ao dispositivo revogado C!"
    );

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

/// Fatia 4 Rodada 2 — A4:
/// A + R + Companion (autorizado apenas para Bancada X, existindo também Bancada Y restrita):
/// - R cria item histórico em Bancada X (v1);
/// - A revoga R (rotacionando K_rede, K_catalogo e K_bancada de v1 -> v2);
/// - A cria novo item em Bancada X (v2);
/// - Tanto Companion1 (pareado antes da revogação e offline durante ela) quanto Companion2
///   (pareado DEPOIS da revogação recebendo todas as versões históricas v1 e v2 de Bancada X)
///   sincronizam o item histórico de R (v1) E o novo item de A (v2) sem travar `sync_inbox`,
///   sem jamais receber `K_cofre_sync` nem Bancada Y!
#[tokio::test]
async fn e2e_f4r2_a4_companion_sync_pos_revogacao_v1_e_v2_sem_travar() {
    let mut no_a = NoTeste::novo("f4r2-a4-a", Vec::new());
    let (banc_a_x, bid_x) = criar_workspace_com_item(
        no_a.tmp.path(),
        "BancadaX",
        "bancada-x",
        "Item Base Bancada X",
    );
    let (banc_a_y, bid_y) = criar_workspace_com_item(
        no_a.tmp.path(),
        "BancadaY",
        "bancada-y",
        "Segredo Bancada Y",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a_x.clone());
        cfg.workspaces.push(banc_a_y.clone());
        cfg.ativa = Some(banc_a_x.caminho.clone());
    }

    let no_r = NoTeste::novo("f4r2-a4-r", Vec::new());
    let no_comp1 = NoTeste::novo("f4r2-a4-c1", Vec::new());
    let no_comp2 = NoTeste::novo("f4r2-a4-c2", Vec::new());

    let criado_a = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criado_a.dono_id.clone();

    let res_r =
        parear_por_qr_com_aprovacao(&mut no_a, &no_r, PapelDispositivo::Par, Vec::new(), "PC R")
            .await;
    let dev_id_r = match res_r {
        ResultadoEntrarRede::Concluido { device_id, .. } => device_id,
        outro => panic!("esperava Concluido para R, veio {outro:?}"),
    };

    // Pareia Companion1 ANTES da revogação, autorizado APENAS para Bancada X!
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_comp1,
        PapelDispositivo::Companion,
        vec![bid_x.clone()],
        "Companion 1 Pre-Rev",
    )
    .await;

    // R conecta em A e sincroniza BancadaX
    no_r.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    aguardar_ate(
        Duration::from_secs(8),
        || no_r.caminho_workspace("BancadaX").is_some() && no_r.gerente.estado_atual().unwrap().p1_em_dia,
        "R sincronizar BancadaX",
    )
    .await;

    // R cria item histórico em BancadaX (selado sob K_bancada v1) e replica para A!
    let caminho_r_x = no_r.caminho_workspace("BancadaX").unwrap();
    {
        let conn_r = no_r.abrir_banco(&caminho_r_x);
        db::criar_item(&conn_r, &json!({ "titulo": "Item Historico de R v1" })).unwrap();
    }
    no_r.gerente.notificar_workspace_sujo(&caminho_r_x);

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let ca = no_a.abrir_banco(&banc_a_x.caminho);
            db::listar_itens(&ca, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Item Historico de R v1")
        },
        "A receber item histórico de R antes da revogação",
    )
    .await;

    // A revoga R -> rotaciona K_rede, K_catalogo e K_bancada de v1 -> v2!
    let rev = no_a
        .gerente
        .revogar_dispositivo(&dev_id_r, Some("teste A4 revogacao com companion".into()))
        .await
        .unwrap();
    assert_eq!(rev.novas_versoes.get(&format!("bancada:{bid_x}")), Some(&2));

    // A cria novo item em BancadaX após revogar R (selado sob K_bancada v2)!
    {
        let ca = no_a.abrir_banco(&banc_a_x.caminho);
        db::criar_item(&ca, &json!({ "titulo": "Item Novo de A v2" })).unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a_x.caminho);

    // === 1. Companion1 (pareado em v1, offline durante revogação) conecta a A ===
    no_comp1
        .gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    // Companion v0.6.0: o P1 de dados é bloqueado no servidor; Companion1 mantém as chaves (v1+v2) mas NÃO
    // recebe os itens (nem o histórico de R, nem o novo de A). O que chega é só catálogo/vigência.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    if let Some(cam) = no_comp1.caminho_workspace("BancadaX") {
        let c = no_comp1.abrir_banco(&cam);
        let itens = db::listar_itens(&c, &Filtro::default()).unwrap();
        assert!(
            !itens.iter().any(|i| i.titulo == "Item Historico de R v1" || i.titulo == "Item Novo de A v2"),
            "Companion1 não pode receber itens da bancada por P1"
        );
    }

    let anel_c1 = no_comp1.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    assert!(anel_c1.k_cofre_sync.is_empty(), "Companion1 NUNCA pode receber K_cofre_sync");
    assert!(!anel_c1.k_workspace.contains_key(&bid_y), "Companion1 NUNCA pode receber BancadaY");
    assert!(anel_c1.k_workspace_versao(&bid_x, 1).is_some());
    assert!(anel_c1.k_workspace_versao(&bid_x, 2).is_some());

    // === 2. Companion2 (pareado DEPOIS da revogação!) recebe v1 + v2 no pareamento e sincroniza ambos! ===
    let _ = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_comp2,
        PapelDispositivo::Companion,
        vec![bid_x.clone()],
        "Companion 2 Pos-Rev",
    )
    .await;

    let anel_c2 = no_comp2.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    assert!(anel_c2.k_cofre_sync.is_empty(), "Companion2 NUNCA pode receber K_cofre_sync");
    assert!(!anel_c2.k_workspace.contains_key(&bid_y), "Companion2 NUNCA pode receber BancadaY");
    assert!(
        anel_c2.k_workspace_versao(&bid_x, 1).is_some(),
        "A4: Companion2 pareado pós-revogação deve receber K_bancada histórica v1"
    );
    assert!(
        anel_c2.k_workspace_versao(&bid_x, 2).is_some(),
        "A4: Companion2 pareado pós-revogação deve receber K_bancada vigente v2"
    );

    no_comp2
        .gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    // Companion v0.6.0: o P1 de dados é bloqueado no servidor; Companion2 mantém as chaves (v1+v2) mas NÃO
    // recebe os itens (nem o histórico de R, nem o novo de A). O que chega é só catálogo/vigência.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    if let Some(cam) = no_comp2.caminho_workspace("BancadaX") {
        let c = no_comp2.abrir_banco(&cam);
        let itens = db::listar_itens(&c, &Filtro::default()).unwrap();
        assert!(
            !itens.iter().any(|i| i.titulo == "Item Historico de R v1" || i.titulo == "Item Novo de A v2"),
            "Companion2 não pode receber itens da bancada por P1"
        );
    }

    no_a.gerente.pausar_rede().await.unwrap();
    no_r.gerente.pausar_rede().await.unwrap();
    no_comp1.gerente.pausar_rede().await.unwrap();
    no_comp2.gerente.pausar_rede().await.unwrap();
}

// ---------- Helpers Selective Sync (Passo 3) ----------

fn definir_nome_device(pasta_atelier: &Path, nome: &str) {
    let mut dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    dev.nome = nome.to_string();
    let conteudo = toml::to_string_pretty(&dev).unwrap();
    std::fs::write(pasta_atelier.join("device.toml"), conteudo).unwrap();
}

async fn parear_por_qr_com_opcoes(
    servidor: &mut NoTeste,
    cliente: &NoTeste,
    papel: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
    nome_dispositivo: &str,
    modo_seletivo: Option<bool>,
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
                interfaces: Some(vec!["127.0.0.1".into()]),
                porta: Some(0),
                modo_seletivo,
                ..Default::default()
            })
            .await
    });

    let pedido = esperar_aprovacao_servidor(&mut servidor.rx_tela).await;
    assert_eq!(pedido.metodo, "qr");
    assert_eq!(pedido.candidato_nome, nome_dispositivo);
    assert_eq!(pedido.papel, papel.as_str());
    servidor
        .gerente
        .confirmar_sas(&pedido.sessao_id, true)
        .unwrap();

    h.await.unwrap().unwrap()
}

// ---------- Selective Sync E2E — Cenário 1 ----------

/// Regressão: "Limpar deste PC" de bancada NÃO ativa não pode emitir `{"acao":"bancada"}`
/// (o frontend recarregaria o workspace à toa e a janela ficava vazia); de bancada ativa, deve.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_selective_sync_limpar_local_so_emite_workspace_quando_ativa_troca() {
    let mut no = NoTeste::novo("selsync-limpar-ativa", Vec::new());
    let (banc_a, bid_a) = criar_workspace_com_item(no.tmp.path(), "ativa-a", "ativa-a", "Doc A");
    let (banc_m, bid_m) = criar_workspace_com_item(no.tmp.path(), "outra-m", "outra-m", "Doc M");
    let (banc_x, _bid_x) = criar_workspace_com_item(no.tmp.path(), "extra-x", "extra-x", "Doc X");
    {
        let mut cfg = no.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.workspaces.push(banc_m.clone());
        cfg.workspaces.push(banc_x.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    no.gerente
        .criar_rede_pessoal_com_workspaces("paulo".into(), vec!["127.0.0.1".into()], 0, Some(Vec::new()))
        .await
        .unwrap();

    let eh_workspace = |v: &Value| v.get("acao").and_then(|a| a.as_str()) == Some("workspace_ativo");
    let eh_rede = |v: &Value, ev: &str| {
        v.get("acao").and_then(|a| a.as_str()) == Some("rede")
            && v.get("evento").and_then(|a| a.as_str()) == Some(ev)
    };

    // 1. limpa bancada NÃO ativa: ativa permanece, sem `acao: bancada`
    let _ = drenar_eventos_json(&mut no.rx_tela);
    no.gerente
        .alterar_sincronizacao_workspace(&bid_m, false, true)
        .unwrap();
    let evs = drenar_eventos_json(&mut no.rx_tela);
    assert!(
        !evs.iter().any(eh_workspace),
        "limpar bancada não ativa não pode emitir acao=bancada: {evs:?}"
    );
    assert!(evs.iter().any(|v| eh_rede(v, "estado_mudou")), "{evs:?}");
    assert!(evs.iter().any(|v| eh_rede(v, "bancadas_mudaram")), "{evs:?}");
    {
        let cfg = no.cfg.read().unwrap();
        assert!(workspace::mesmo_caminho(cfg.ativa.as_deref().unwrap(), &banc_a.caminho));
        assert_eq!(cfg.workspaces.len(), 2);
    }

    // 2. limpa a bancada ATIVA (há outra cadastrada): ativa troca e `acao: bancada` é emitido
    no.gerente
        .alterar_sincronizacao_workspace(&bid_a, false, true)
        .unwrap();
    let evs = drenar_eventos_json(&mut no.rx_tela);
    assert!(
        evs.iter().any(eh_workspace),
        "limpar bancada ativa deve emitir acao=bancada: {evs:?}"
    );
    {
        let cfg = no.cfg.read().unwrap();
        assert_eq!(cfg.workspaces.len(), 1);
        assert!(workspace::mesmo_caminho(cfg.ativa.as_deref().unwrap(), &banc_x.caminho));
    }
}

#[tokio::test]
async fn e2e_selective_sync_opt_in_publicar_mdb_e_limpar_local_sem_apagar_rede() {
    let mut no_a = NoTeste::novo("selsync1-a", Vec::new());
    definir_nome_device(no_a.tmp.path(), "weltall");

    let (banc_atelier_a, bid_atelier) = criar_workspace_com_item(
        no_a.tmp.path(),
        "atelier",
        "atelier",
        "Doc Base Atelier A",
    );
    let (banc_mitra_a, bid_mitra) = criar_workspace_com_item(
        no_a.tmp.path(),
        "mitra",
        "mitra",
        "Doc Base Mitra A",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_atelier_a.clone());
        cfg.workspaces.push(banc_mitra_a.clone());
        cfg.ativa = Some(banc_atelier_a.caminho.clone());
    }

    // A ("weltall") cria rede em modo 100% opt-in (`bancadas_iniciais: Some(vec![])`)
    no_a.gerente
        .criar_rede_pessoal_com_workspaces(
            "paulo".into(),
            vec!["127.0.0.1".into()],
            0,
            Some(Vec::new()),
        )
        .await
        .unwrap();

    assert_eq!(
        no_a.cfg
            .read()
            .unwrap()
            .preferencias
            .rede
            .workspaces_sincronizados,
        Some(Vec::new()),
        "A deve iniciar com bancadas_sincronizadas = Some([]) em modo opt-in total"
    );
    {
        let st_a0 = no_a.gerente.estado_atual().unwrap();
        assert!(
            st_a0
                .workspaces_rede
                .iter()
                .all(|b| !b.na_rede && !b.sincronizando),
            "nenhuma bancada deve estar publicada inicialmente em A: {:?}",
            st_a0.workspaces_rede
        );
    }

    // A publica explicitamente `atelier` e `mitra` e cria documentos em ambas
    let pub_atelier = no_a
        .gerente
        .publicar_workspace_local(&banc_atelier_a.caminho)
        .unwrap();
    assert!(pub_atelier.na_rede && pub_atelier.presente_local && pub_atelier.sincronizando);

    let pub_mitra = no_a
        .gerente
        .publicar_workspace_local(&banc_mitra_a.caminho)
        .unwrap();
    assert!(pub_mitra.na_rede && pub_mitra.presente_local && pub_mitra.sincronizando);

    {
        let conn_at = no_a.abrir_banco(&banc_atelier_a.caminho);
        db::criar_item(
            &conn_at,
            &json!({ "titulo": "Doc Publicado Atelier A", "corpo": "Conteudo atelier" }),
        )
        .unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&bid_atelier);

    {
        let conn_mi = no_a.abrir_banco(&banc_mitra_a.caminho);
        db::criar_item(
            &conn_mi,
            &json!({ "titulo": "Doc Publicado Mitra A", "corpo": "Conteudo mitra" }),
        )
        .unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&bid_mitra);

    // B ("stier") já possui uma bancada local `MDB` com documento próprio e auto-conexão ativa
    let no_b = NoTeste::novo("selsync1-b", Vec::new());
    definir_nome_device(no_b.tmp.path(), "stier");

    let (banc_mdb_b, bid_mdb) = criar_workspace_com_item(
        no_b.tmp.path(),
        "MDB",
        "mdb",
        "Doc Exclusivo MDB B",
    );
    {
        let mut cfg = no_b.cfg.write().unwrap();
        cfg.workspaces.push(banc_mdb_b.clone());
        cfg.ativa = Some(banc_mdb_b.caminho.clone());
    }

    // B entra na rede com `modo_seletivo: Some(true)` (e auto-conexão ativa!)
    let entrou_b = parear_por_qr_com_opcoes(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "stier",
        Some(true),
    )
    .await;
    assert!(matches!(entrou_b, ResultadoEntrarRede::Concluido { .. }));
    assert_eq!(
        no_b.cfg
            .read()
            .unwrap()
            .preferencias
            .rede
            .workspaces_sincronizados,
        Some(Vec::new()),
        "B deve manter bancadas_sincronizadas = Some([]) ao entrar em modo seletivo"
    );

    // 1. Aguarda auto-conexão B <-> A e troca de presença (`minhas_bancadas_ativas`)
    aguardar_ate(
        Duration::from_secs(12),
        || {
            let st_b = no_b.gerente.estado_atual().unwrap();
            let a_online = st_b
                .dispositivos
                .iter()
                .any(|d| d.registro.nome == "weltall" && d.online);
            let at = st_b
                .workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_atelier);
            let mi = st_b
                .workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_mitra);
            a_online
                && at.is_some_and(|b| b.em_dispositivos.iter().any(|n| n == "weltall"))
                && mi.is_some_and(|b| b.em_dispositivos.iter().any(|n| n == "weltall"))
                && st_b.p1_em_dia
        },
        "B conectar automaticamente em A e receber catálogo + presença de atelier e mitra",
    )
    .await;

    // B NÃO criou pastas nem baixou `atelier` ou `mitra` automaticamente
    assert_eq!(
        no_b.cfg
            .read()
            .unwrap()
            .preferencias
            .rede
            .workspaces_sincronizados,
        Some(Vec::new())
    );
    assert!(
        no_b.caminho_workspace("atelier").is_none(),
        "B não deve criar pasta local para atelier em modo seletivo"
    );
    assert!(
        no_b.caminho_workspace("mitra").is_none(),
        "B não deve criar pasta local para mitra em modo seletivo"
    );
    assert!(
        !no_b.tmp.path().join("bancadas/atelier").exists(),
        "pasta atelier não pode existir em disco em B"
    );
    assert!(
        !no_b.tmp.path().join("bancadas/mitra").exists(),
        "pasta mitra não pode existir em disco em B"
    );

    // 2. Valida `estado_atual()` em B para `atelier`, `mitra` e `MDB`
    {
        let st_b = no_b.gerente.estado_atual().unwrap();
        let b_at = st_b
            .workspaces_rede
            .iter()
            .find(|b| b.workspace_id == bid_atelier)
            .expect("atelier deve aparecer em bancadas_rede de B");
        assert!(b_at.na_rede);
        assert!(!b_at.presente_local);
        assert!(!b_at.sincronizando);
        assert!(b_at.em_dispositivos.iter().any(|n| n == "weltall"));
        assert!(!b_at.em_dispositivos.iter().any(|n| n == "stier"));

        let b_mi = st_b
            .workspaces_rede
            .iter()
            .find(|b| b.workspace_id == bid_mitra)
            .expect("mitra deve aparecer em bancadas_rede de B");
        assert!(b_mi.na_rede);
        assert!(!b_mi.presente_local);
        assert!(!b_mi.sincronizando);
        assert!(b_mi.em_dispositivos.iter().any(|n| n == "weltall"));
        assert!(!b_mi.em_dispositivos.iter().any(|n| n == "stier"));

        let b_mdb = st_b
            .workspaces_rede
            .iter()
            .find(|b| b.workspace_id == bid_mdb)
            .expect("MDB deve aparecer em bancadas_rede de B");
        assert!(!b_mdb.na_rede);
        assert!(b_mdb.presente_local);
        assert!(!b_mdb.sincronizando);
    }

    // 3. B ativa `atelier` e `mitra` -> baixam e sincronizam documentos em B; `em_dispositivos` contém A e B
    no_b.gerente
        .alterar_sincronizacao_workspace(&bid_atelier, true, false)
        .unwrap();
    no_b.gerente
        .alterar_sincronizacao_workspace(&bid_mitra, true, false)
        .unwrap();

    let caminho_atelier_b = no_b
        .caminho_workspace("atelier")
        .expect("pasta atelier deveria ter sido criada em B");
    let caminho_mitra_b = no_b
        .caminho_workspace("mitra")
        .expect("pasta mitra deveria ter sido criada em B");

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_at_b = no_b.abrir_banco(&caminho_atelier_b);
            let conn_mi_b = no_b.abrir_banco(&caminho_mitra_b);
            let tem_at = db::listar_itens(&conn_at_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Publicado Atelier A");
            let tem_mi = db::listar_itens(&conn_mi_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Publicado Mitra A");

            let st_b = no_b.gerente.estado_atual().unwrap();
            let st_a = no_a.gerente.estado_atual().unwrap();
            let ambos_em = |st: &atelier_core::rede::gerente::EstadoRedeUi, bid: &str| {
                st.workspaces_rede.iter().find(|b| b.workspace_id == bid).is_some_and(|b| {
                    b.em_dispositivos.iter().any(|n| n == "weltall")
                        && b.em_dispositivos.iter().any(|n| n == "stier")
                })
            };

            tem_at
                && tem_mi
                && ambos_em(&st_b, &bid_atelier)
                && ambos_em(&st_b, &bid_mitra)
                && ambos_em(&st_a, &bid_atelier)
                && ambos_em(&st_a, &bid_mitra)
                && st_a.p1_em_dia
                && st_b.p1_em_dia
        },
        "atelier e mitra sincronizarem documentos em B e listarem weltall e stier em em_dispositivos",
    )
    .await;

    // 4. B publica `MDB` -> A enxerga `MDB` sem criar pasta até A pedir -> A ativa `MDB` -> doc sincroniza
    let pub_mdb = no_b
        .gerente
        .publicar_workspace_local(&banc_mdb_b.caminho)
        .unwrap();
    assert!(pub_mdb.na_rede && pub_mdb.presente_local && pub_mdb.sincronizando);

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            st_a.workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_mdb)
                .is_some_and(|b| {
                    b.na_rede
                        && !b.presente_local
                        && !b.sincronizando
                        && b.em_dispositivos.iter().any(|n| n == "stier")
                        && !b.em_dispositivos.iter().any(|n| n == "weltall")
                })
        },
        "A enxergar MDB publicada por B sem baixar automaticamente",
    )
    .await;
    assert!(
        no_a.caminho_workspace("MDB").is_none(),
        "A não deve criar pasta local de MDB antes de ativar"
    );
    assert!(
        !no_a.tmp.path().join("bancadas/mdb").exists(),
        "pasta mdb não pode existir em disco no A antes de ativar"
    );

    no_a.gerente
        .alterar_sincronizacao_workspace(&bid_mdb, true, false)
        .unwrap();
    let caminho_mdb_a = no_a
        .caminho_workspace("MDB")
        .expect("pasta MDB deveria ter sido criada em A ao ativar");

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_mdb_a = no_a.abrir_banco(&caminho_mdb_a);
            let tem_mdb = db::listar_itens(&conn_mdb_a, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Exclusivo MDB B");
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            tem_mdb && st_a.p1_em_dia && st_b.p1_em_dia
        },
        "documento de MDB sincronizar em A após ativação",
    )
    .await;

    // 5. B para e limpa `mitra` localmente (`remover_local = true`):
    //    pasta removida do disco e de config.toml de B; A 100% intacta (zero tombstone!);
    //    novo ciclo de CatalogoSync + edição em `mitra` no A NÃO recriam `mitra` em B.
    let pasta_mitra_b = PathBuf::from(&caminho_mitra_b);
    assert!(pasta_mitra_b.exists());

    no_b.gerente
        .alterar_sincronizacao_workspace(&bid_mitra, false, true)
        .unwrap();

    assert!(
        !pasta_mitra_b.exists(),
        "pasta local de mitra deve ser removida do disco em B"
    );
    assert!(
        no_b.caminho_workspace("mitra").is_none(),
        "mitra deve sair da config em memória de B"
    );
    let cfg_disco_b = workspace::carregar_de(&no_b.tmp.path().join("config.toml")).unwrap();
    assert!(
        !cfg_disco_b
            .workspaces
            .iter()
            .any(|b| b.nome == "mitra" || workspace::mesmo_caminho(&b.caminho, &caminho_mitra_b)),
        "mitra deve sair de config.toml em disco de B"
    );

    // Em A, `mitra` continua 100% intacta no catálogo e com seus documentos locais (zero tombstone)
    {
        let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
        assert!(
            cat_a
                .listar_workspaces()
                .unwrap()
                .iter()
                .any(|b| b.workspace_id == bid_mitra),
            "mitra deve permanecer no catálogo da rede em A (zero tombstone)"
        );
        let conn_mi_a = no_a.abrir_banco(&banc_mitra_a.caminho);
        let titulos_a: Vec<String> = db::listar_itens(&conn_mi_a, &Filtro::default())
            .unwrap()
            .into_iter()
            .map(|i| i.titulo)
            .collect();
        assert!(titulos_a.iter().any(|t| t == "Doc Base Mitra A"));
        assert!(titulos_a.iter().any(|t| t == "Doc Publicado Mitra A"));
    }

    // Novo ciclo de CatalogoSync + nova edição em `mitra` no A
    {
        let conn_mi_a = no_a.abrir_banco(&banc_mitra_a.caminho);
        db::criar_item(
            &conn_mi_a,
            &json!({ "titulo": "Doc Mitra Pos-Limpeza A", "corpo": "Apenas em A" }),
        )
        .unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&bid_mitra);
    no_a.gerente.sincronizar_agora().await.unwrap();
    no_b.gerente.sincronizar_agora().await.unwrap();

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            let mi_a_sem_b = st_a
                .workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_mitra)
                .is_some_and(|b| {
                    b.em_dispositivos.iter().any(|n| n == "weltall")
                        && !b.em_dispositivos.iter().any(|n| n == "stier")
                });
            let mi_b_ok = st_b
                .workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_mitra)
                .is_some_and(|b| {
                    b.na_rede
                        && !b.presente_local
                        && !b.sincronizando
                        && b.em_dispositivos.iter().any(|n| n == "weltall")
                        && !b.em_dispositivos.iter().any(|n| n == "stier")
                });
            mi_a_sem_b && mi_b_ok && st_a.p1_em_dia && st_b.p1_em_dia
        },
        "após limpar mitra em B + CatalogoSync + edição em A, presença convergir sem stier e p1_em_dia=true",
    )
    .await;

    // Aguarda um breve intervalo extra para garantir que nada assíncrono recrie `mitra` em B
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !pasta_mitra_b.exists() && no_b.caminho_workspace("mitra").is_none(),
        "B não pode recriar mitra após novo CatalogoSync e nova edição em A"
    );
    {
        let conn_mi_a = no_a.abrir_banco(&banc_mitra_a.caminho);
        let titulos_a: Vec<String> = db::listar_itens(&conn_mi_a, &Filtro::default())
            .unwrap()
            .into_iter()
            .map(|i| i.titulo)
            .collect();
        assert!(titulos_a.iter().any(|t| t == "Doc Base Mitra A"));
        assert!(titulos_a.iter().any(|t| t == "Doc Publicado Mitra A"));
        assert!(titulos_a.iter().any(|t| t == "Doc Mitra Pos-Limpeza A"));
    }

    // 6. Criar nova bancada local em A enquanto `bancadas_sincronizadas.is_some()` nasce local/fora da rede
    assert!(
        no_a.cfg
            .read()
            .unwrap()
            .preferencias
            .rede
            .workspaces_sincronizados
            .is_some()
    );
    let (banc_nova_a, bid_nova_a) = criar_workspace_com_item(
        no_a.tmp.path(),
        "NovaLocalA",
        "nova-local-a",
        "Doc Privado NovaLocalA",
    );
    {
        no_a.cfg.write().unwrap().workspaces.push(banc_nova_a.clone());
    }
    no_a.gerente
        .notificar_workspace_criado_na_rede(&banc_nova_a.caminho);
    no_a.gerente.sincronizar_agora().await.unwrap();
    no_b.gerente.sincronizar_agora().await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    {
        let st_a = no_a.gerente.estado_atual().unwrap();
        let nova_a = st_a
            .workspaces_rede
            .iter()
            .find(|b| b.workspace_id == bid_nova_a)
            .expect("NovaLocalA deve aparecer em bancadas_rede de A");
        assert!(!nova_a.na_rede, "nova bancada em modo seletivo nasce fora da rede");
        assert!(nova_a.presente_local);
        assert!(!nova_a.sincronizando);

        let st_b = no_b.gerente.estado_atual().unwrap();
        assert!(
            !st_b.workspaces_rede.iter().any(|b| b.workspace_id == bid_nova_a),
            "nova bancada local de A não pode subir para B até ser publicada explicitamente"
        );
    }

    // Publicando explicitamente `NovaLocalA` em A, ela sobe para a rede e passa a ser visível em B (ainda sem baixar)
    let pub_nova = no_a
        .gerente
        .publicar_workspace_local(&banc_nova_a.caminho)
        .unwrap();
    assert!(pub_nova.na_rede && pub_nova.sincronizando);

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let st_b = no_b.gerente.estado_atual().unwrap();
            st_b.workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_nova_a)
                .is_some_and(|b| {
                    b.na_rede
                        && !b.presente_local
                        && !b.sincronizando
                        && b.em_dispositivos.iter().any(|n| n == "weltall")
                })
        },
        "NovaLocalA aparecer em B após publicação explícita em A",
    )
    .await;

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Selective Sync E2E — Cenário 2 ----------

#[tokio::test]
async fn e2e_selective_sync_workspace_invisivel_em_3_nos_nao_afeta_outros_pares() {
    let mut no_a = NoTeste::novo("selsync2-a", Vec::new());
    definir_nome_device(no_a.tmp.path(), "NoA");
    let (banc_projx_a, bid_projx) = criar_workspace_com_item(
        no_a.tmp.path(),
        "ProjetoX",
        "projetox",
        "Doc Inicial ProjetoX",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_projx_a.clone());
        cfg.ativa = Some(banc_projx_a.caminho.clone());
    }

    let no_b = NoTeste::novo("selsync2-b", Vec::new());
    definir_nome_device(no_b.tmp.path(), "NoB");
    let no_c = NoTeste::novo("selsync2-c", Vec::new());
    definir_nome_device(no_c.tmp.path(), "NoC");

    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    // Pareia B e C em A como `Par`es (todos os 3 sincronizando `ProjetoX`)
    let _ = parear_por_qr_com_opcoes(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "NoB",
        None,
    )
    .await;
    let _ = parear_por_qr_com_opcoes(
        &mut no_a,
        &no_c,
        PapelDispositivo::Par,
        Vec::new(),
        "NoC",
        None,
    )
    .await;

    // Malha completa entre os 3 pares: B <-> A, C <-> A e B <-> C
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    no_c.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();
    aguardar_ate(
        Duration::from_secs(10),
        || {
            no_b.gerente
                .estado_atual()
                .map(|s| s.dispositivos.len() >= 3)
                .unwrap_or(false)
        },
        "B receber delegação de C no log assinado via A",
    )
    .await;
    no_b.gerente
        .conectar_e_registrar_par(no_c.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(10),
        || {
            no_b.caminho_workspace("ProjetoX").is_some() && no_c.caminho_workspace("ProjetoX").is_some()
        },
        "ProjetoX conciliada localmente em B e C",
    )
    .await;
    let caminho_projx_b = no_b.caminho_workspace("ProjetoX").unwrap();
    let caminho_projx_c = no_c.caminho_workspace("ProjetoX").unwrap();

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_b = no_b.abrir_banco(&caminho_projx_b);
            let conn_c = no_c.abrir_banco(&caminho_projx_c);
            let tem_b = db::listar_itens(&conn_b, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Inicial ProjetoX");
            let tem_c = db::listar_itens(&conn_c, &Filtro::default())
                .unwrap()
                .iter()
                .any(|i| i.titulo == "Doc Inicial ProjetoX");

            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            let st_c = no_c.gerente.estado_atual().unwrap();
            let tem_todos = |st: &atelier_core::rede::gerente::EstadoRedeUi| {
                st.workspaces_rede
                    .iter()
                    .find(|b| b.workspace_id == bid_projx)
                    .is_some_and(|b| {
                        b.em_dispositivos.iter().any(|n| n == "NoA")
                            && b.em_dispositivos.iter().any(|n| n == "NoB")
                            && b.em_dispositivos.iter().any(|n| n == "NoC")
                    })
            };

            tem_b
                && tem_c
                && tem_todos(&st_a)
                && tem_todos(&st_b)
                && tem_todos(&st_c)
                && st_a.p1_em_dia
                && st_b.p1_em_dia
                && st_c.p1_em_dia
        },
        "todos os 3 nós convergidos com ProjetoX e listando NoA, NoB e NoC em em_dispositivos",
    )
    .await;

    // A marca `ProjetoX` como Invisível (`definir_bancada_oculta(projeto_x_id, true)`)
    let st_a_apos_ocultar = no_a
        .gerente
        .definir_workspace_oculto(&bid_projx, true)
        .unwrap();
    {
        let px_a = st_a_apos_ocultar
            .workspaces_rede
            .iter()
            .find(|b| b.workspace_id == bid_projx)
            .expect("ProjetoX deve continuar listada em bancadas_rede de A");
        assert!(px_a.oculta_local, "ProjetoX deve ficar oculta_local=true em A");
        assert!(!px_a.sincronizando, "ProjetoX deve ficar sincronizando=false em A");
        assert!(px_a.presente_local, "arquivos locais de ProjetoX devem permanecer em A");
        assert!(
            Path::new(&banc_projx_a.caminho).exists(),
            "pasta local de ProjetoX em A deve permanecer intacta"
        );
    }

    // Em B e C, `em_dispositivos` de `ProjetoX` deixa de listar A
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let st_b = no_b.gerente.estado_atual().unwrap();
            let st_c = no_c.gerente.estado_atual().unwrap();
            let sem_a = |st: &atelier_core::rede::gerente::EstadoRedeUi| {
                st.workspaces_rede
                    .iter()
                    .find(|b| b.workspace_id == bid_projx)
                    .is_some_and(|b| {
                        !b.em_dispositivos.iter().any(|n| n == "NoA")
                            && b.em_dispositivos.iter().any(|n| n == "NoB")
                            && b.em_dispositivos.iter().any(|n| n == "NoC")
                    })
            };
            sem_a(&st_b) && sem_a(&st_c)
        },
        "B e C deixarem de listar NoA em em_dispositivos de ProjetoX",
    )
    .await;

    // Edição local feita em A NÃO propaga para B nem C
    {
        let conn_a = no_a.abrir_banco(&banc_projx_a.caminho);
        db::criar_item(
            &conn_a,
            &json!({ "titulo": "Doc Secreto Local A", "corpo": "Nunca sai de A" }),
        )
        .unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&bid_projx);
    no_a.gerente.sincronizar_agora().await.unwrap();

    // Edições feitas em B e C sincronizam normalmente entre B <-> C, mas NÃO chegam em A
    {
        let conn_b = no_b.abrir_banco(&caminho_projx_b);
        db::criar_item(
            &conn_b,
            &json!({ "titulo": "Doc Editado em B", "corpo": "B para C" }),
        )
        .unwrap();
    }
    no_b.gerente.notificar_workspace_sujo(&bid_projx);

    {
        let conn_c = no_c.abrir_banco(&caminho_projx_c);
        db::criar_item(
            &conn_c,
            &json!({ "titulo": "Doc Editado em C", "corpo": "C para B" }),
        )
        .unwrap();
    }
    no_c.gerente.notificar_workspace_sujo(&bid_projx);

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_b = no_b.abrir_banco(&caminho_projx_b);
            let conn_c = no_c.abrir_banco(&caminho_projx_c);
            let titulos_b: Vec<String> = db::listar_itens(&conn_b, &Filtro::default())
                .unwrap()
                .into_iter()
                .map(|i| i.titulo)
                .collect();
            let titulos_c: Vec<String> = db::listar_itens(&conn_c, &Filtro::default())
                .unwrap()
                .into_iter()
                .map(|i| i.titulo)
                .collect();
            let st_b = no_b.gerente.estado_atual().unwrap();
            let st_c = no_c.gerente.estado_atual().unwrap();

            titulos_b.iter().any(|t| t == "Doc Editado em B")
                && titulos_b.iter().any(|t| t == "Doc Editado em C")
                && titulos_c.iter().any(|t| t == "Doc Editado em B")
                && titulos_c.iter().any(|t| t == "Doc Editado em C")
                && st_b.p1_em_dia
                && st_c.p1_em_dia
        },
        "B <-> C continuarem sincronizando novas edições em ProjetoX com p1_em_dia=true",
    )
    .await;

    // Aguarda um pouco e força sincronização explícita para garantir isolamento total de A
    no_a.gerente.sincronizar_agora().await.unwrap();
    no_b.gerente.sincronizar_agora().await.unwrap();
    no_c.gerente.sincronizar_agora().await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    // Valida isolamento final em A, B e C
    {
        let conn_a = no_a.abrir_banco(&banc_projx_a.caminho);
        let titulos_a: Vec<String> = db::listar_itens(&conn_a, &Filtro::default())
            .unwrap()
            .into_iter()
            .map(|i| i.titulo)
            .collect();
        assert!(
            titulos_a.iter().any(|t| t == "Doc Inicial ProjetoX"),
            "A deve preservar documento original de ProjetoX"
        );
        assert!(
            titulos_a.iter().any(|t| t == "Doc Secreto Local A"),
            "A deve preservar sua edição local em ProjetoX"
        );
        assert!(
            !titulos_a.iter().any(|t| t == "Doc Editado em B"),
            "edição de B não pode chegar em A com ProjetoX oculta"
        );
        assert!(
            !titulos_a.iter().any(|t| t == "Doc Editado em C"),
            "edição de C não pode chegar em A com ProjetoX oculta"
        );

        let conn_b = no_b.abrir_banco(&caminho_projx_b);
        let titulos_b: Vec<String> = db::listar_itens(&conn_b, &Filtro::default())
            .unwrap()
            .into_iter()
            .map(|i| i.titulo)
            .collect();
        assert!(
            !titulos_b.iter().any(|t| t == "Doc Secreto Local A"),
            "edição local de A não pode propagar para B"
        );

        let conn_c = no_c.abrir_banco(&caminho_projx_c);
        let titulos_c: Vec<String> = db::listar_itens(&conn_c, &Filtro::default())
            .unwrap()
            .into_iter()
            .map(|i| i.titulo)
            .collect();
        assert!(
            !titulos_c.iter().any(|t| t == "Doc Secreto Local A"),
            "edição local de A não pode propagar para C"
        );

        let st_a = no_a.gerente.estado_atual().unwrap();
        let px_a = st_a
            .workspaces_rede
            .iter()
            .find(|b| b.workspace_id == bid_projx)
            .unwrap();
        assert!(px_a.oculta_local && !px_a.sincronizando && px_a.presente_local);

        let st_b = no_b.gerente.estado_atual().unwrap();
        let st_c = no_c.gerente.estado_atual().unwrap();
        assert!(st_b.p1_em_dia);
        assert!(st_c.p1_em_dia);
        for (rotulo, st) in [("B", &st_b), ("C", &st_c)] {
            let px = st
                .workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_projx)
                .unwrap();
            assert!(
                !px.em_dispositivos.iter().any(|n| n == "NoA"),
                "em {rotulo}, em_dispositivos não deve listar NoA: {:?}",
                px.em_dispositivos
            );
            assert!(px.em_dispositivos.iter().any(|n| n == "NoB"));
            assert!(px.em_dispositivos.iter().any(|n| n == "NoC"));
        }
    }

    no_c.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn e2e_workspaces_sync_p1_backfill_renomear_arquivar_e_esquecer() {
    use atelier_core::db::EntradaBancadaLocal;

    let mut no_a = NoTeste::novo("stier", Vec::new());
    let (banc_a, _) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        "Item Base Workspaces",
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    let no_b = NoTeste::novo("weltall", Vec::new());

    no_a.gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    let _entrada_b = parear_por_pake_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "weltall",
    )
    .await;

    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || no_b.caminho_workspace("Principal").is_some(),
        "bancada Principal conciliada em weltall",
    )
    .await;
    let caminho_b = no_b.caminho_workspace("Principal").unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            st_a.p1_em_dia && st_b.p1_em_dia && st_a.pendencias_sync == 0
        },
        "convergência inicial P1 entre stier e weltall",
    )
    .await;

    // 1. Nó A (stier) cria itens e workspaces: "geral" renomeado, um ativo renomeado, um arquivado e um para esquecer
    let (id_ativo_a, id_arq_a, id_esq_a) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let id_ativo = db::criar_item(
            &conn_a,
            &json!({ "titulo": "Frente Rede", "tipo_id": 1, "modelo_id": null }),
        )
        .unwrap();
        let id_arq = db::criar_item(
            &conn_a,
            &json!({ "titulo": "Projeto Antigo", "tipo_id": 1, "modelo_id": null }),
        )
        .unwrap();
        let id_esq = db::criar_item(
            &conn_a,
            &json!({ "titulo": "Rascunho Temporario", "tipo_id": 1, "modelo_id": null }),
        )
        .unwrap();

        assert!(db::upsert_bancada(
            &conn_a,
            &EntradaBancadaLocal {
                chave: "geral".into(),
                nome: Some("Quartel General".into()),
                usado_em: 5000,
                arquivado_em: None,
            }
        )
        .unwrap());
        assert!(db::upsert_bancada(
            &conn_a,
            &EntradaBancadaLocal {
                chave: format!("item:{id_ativo}"),
                nome: Some("Sync P1".into()),
                usado_em: 4000,
                arquivado_em: None,
            }
        )
        .unwrap());
        assert!(db::upsert_bancada(
            &conn_a,
            &EntradaBancadaLocal {
                chave: format!("item:{id_arq}"),
                nome: None,
                usado_em: 3000,
                arquivado_em: Some(3500),
            }
        )
        .unwrap());
        assert!(db::upsert_bancada(
            &conn_a,
            &EntradaBancadaLocal {
                chave: format!("item:{id_esq}"),
                nome: Some("Temporario".into()),
                usado_em: 2000,
                arquivado_em: None,
            }
        )
        .unwrap());

        (id_ativo, id_arq, id_esq)
    };

    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let ws = db::listar_bancadas(&conn_b).unwrap();
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            ws.len() == 4 && st_a.p1_em_dia && st_b.p1_em_dia
        },
        "4 workspaces sincronizados de stier para weltall",
    )
    .await;

    // 2. Nó B (weltall) simula 1ª abertura com localStorage limpo (só "geral") via sincronizar_workspaces_lote
    let id_esq_b = {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let (lista_b, ops_emitidas) = db::sincronizar_bancadas_lote(
            &conn_b,
            &[EntradaBancadaLocal {
                chave: "geral".into(),
                nome: None,
                usado_em: 0,
                arquivado_em: None,
            }],
        )
        .unwrap();
        assert_eq!(ops_emitidas, 0, "localStorage virgem não pode sobrescrever 'geral' nem emitir op");
        assert_eq!(lista_b.len(), 4);

        let w_geral = lista_b.iter().find(|w| w.chave == "geral").unwrap();
        assert_eq!(w_geral.nome.as_deref(), Some("Quartel General"));
        assert_eq!(w_geral.usado_em, 5000);

        let w_ativo = lista_b
            .iter()
            .find(|w| w.doc_titulo.as_deref() == Some("Frente Rede"))
            .unwrap();
        assert!(w_ativo.item_id.is_some());
        assert_eq!(w_ativo.chave, format!("item:{}", w_ativo.item_id.unwrap()));
        assert_eq!(w_ativo.nome.as_deref(), Some("Sync P1"));
        assert!(w_ativo.arquivado_em.is_none());

        let w_arq = lista_b
            .iter()
            .find(|w| w.doc_titulo.as_deref() == Some("Projeto Antigo"))
            .unwrap();
        assert!(w_arq.item_id.is_some());
        assert!(w_arq.nome.is_none());
        assert_eq!(w_arq.arquivado_em, Some(3500));

        let w_esq = lista_b
            .iter()
            .find(|w| w.doc_titulo.as_deref() == Some("Rascunho Temporario"))
            .unwrap();
        assert_eq!(w_esq.nome.as_deref(), Some("Temporario"));
        w_esq.item_id.unwrap()
    };

    // 3. Nó A (stier) esquece o workspace temporário -> propaga tombstone para B -> some de listar_workspaces
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        assert!(db::esquecer_bancada(&conn_a, &format!("item:{id_esq_a}")).unwrap());
        let _ = (id_ativo_a, id_arq_a);
    }
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let ws = db::listar_bancadas(&conn_b).unwrap();
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            ws.len() == 3
                && ws.iter().all(|w| w.item_id != Some(id_esq_b))
                && st_a.p1_em_dia
                && st_b.p1_em_dia
        },
        "tombstone de workspace esquecido propagado para weltall",
    )
    .await;

    // 4. Backfill posterior em B tentando reenviar o workspace esquecido NÃO o ressuscita
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let (lista_pos, ops_emitidas) = db::sincronizar_bancadas_lote(
            &conn_b,
            &[EntradaBancadaLocal {
                chave: format!("item:{id_esq_b}"),
                nome: Some("Temporario".into()),
                usado_em: 99999,
                arquivado_em: None,
            }],
        )
        .unwrap();
        assert_eq!(ops_emitidas, 0);
        assert_eq!(lista_pos.len(), 3);
        assert!(lista_pos.iter().all(|w| w.item_id != Some(id_esq_b)));
    }

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}
