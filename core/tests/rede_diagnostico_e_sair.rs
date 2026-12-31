//! rc.8, Pilares 2 e 3: diagnóstico real por par (fim do `Online · 0 pares` silencioso) e o fluxo
//! seguro de "Sair do Warp / Re-parear".
//!
//! Só `ChaveiroMemoria`, pastas temporárias e portas efêmeras em `127.0.0.1`: nada toca `~/atelier`
//! nem o chaveiro do SO.
#![cfg(feature = "rede")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::gerente::{EstadoRedeUi, RedeGerente, ReqEntrarRede, ResultadoEntrarRede};
use atelier_core::rede::log_dispositivos::{EventoLogDispositivos, PayloadDelegar};
use atelier_core::rede::tipos::{EstadoDispositivo, EstadoWorker, PapelDispositivo};
use atelier_core::sync::identidade::DeviceLocal;
use atelier_core::workspace::{self, Config, Workspace};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use uuid::Uuid;

struct PastaTemp(PathBuf);

impl PastaTemp {
    fn nova(nome: &str) -> Self {
        let p = std::env::temp_dir().join(format!("atelier-diag-{nome}-{}", Uuid::new_v4()));
        atelier_core::cofre::registrar_pasta_isolada(&p);
        std::fs::create_dir_all(&p).unwrap();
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

struct No {
    g: Arc<RedeGerente>,
    cfg: Arc<RwLock<Config>>,
    chaveiro: Arc<ChaveiroMemoria>,
    rx: broadcast::Receiver<Value>,
}

fn novo_no(pasta: &Path) -> No {
    let cfg = Arc::new(RwLock::new(Config::default()));
    let chaveiro = Arc::new(ChaveiroMemoria::novo());
    let (tx, rx) = broadcast::channel(256);
    let g = Arc::new(
        RedeGerente::novo(pasta.to_path_buf(), chaveiro.clone(), cfg.clone(), tx)
            .com_loopback_teste(true),
    );
    g.configurar_estado_cfg(cfg.clone(), pasta.join("config.toml"));
    No { g, cfg, chaveiro, rx }
}

/// Workspace local com um documento (a Rede Pessoal semeia o catálogo a partir dele).
fn workspace_local(pasta_atelier: &Path, slug: &str) -> Workspace {
    let dir = pasta_atelier.join("workspaces").join(slug);
    std::fs::create_dir_all(dir.join("itens")).unwrap();
    let caminho = dir.to_string_lossy().to_string();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    let conn = atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap();
    let tipo = atelier_core::db::criar_tipo(&conn, &json!({ "nome": "Nota", "icone": "N" })).unwrap();
    atelier_core::db::criar_item(&conn, &json!({ "titulo": "documento", "tipo_id": tipo })).unwrap();
    Workspace {
        nome: slug.to_string(),
        caminho,
    }
}

async fn criar(no: &No) -> String {
    no.g.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap()
        .dono_id
}

/// Delega direto no log, assinado pelo admin local, um `Par` fantasma (só existe no catálogo).
fn delegar_par_fantasma(no: &No, dono_id: &str, device_id: &str, byte: u8) -> [u8; 32] {
    let anel = no.chaveiro.carregar_anel(dono_id).unwrap().unwrap();
    let chave = SigningKey::from_bytes(&anel.device_ed25519_priv);
    let mut cat = CatalogoDono::abrir(&no.g.caminho_catalogo()).unwrap();
    let cab = cat.listar_log_dispositivos().unwrap().last().unwrap().clone();
    let alvo = [byte; 32];
    let ev = EventoLogDispositivos::criar_delegar(
        cab.seq + 1,
        cab.hash,
        alvo,
        &PayloadDelegar {
            device_id: device_id.into(),
            x25519_pub: [byte.wrapping_add(1); 32],
            nome: format!("Fantasma {device_id}"),
            papel: PapelDispositivo::Par,
            capacidades: vec![],
            os: "linux".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: Default::default(),
        },
        "2026-12-18T15:00:00Z",
        &chave,
    )
    .unwrap();
    cat.anexar_evento_log(&ev, 1_800_000_000).unwrap();
    alvo
}

fn apontar_endereco(no: &No, device_id: &str, addr: std::net::SocketAddr) {
    no.cfg
        .write()
        .unwrap()
        .preferencias
        .rede
        .enderecos_pares
        .insert(device_id.to_string(), vec![addr.to_string()]);
}

async fn aguardar<F: FnMut() -> bool>(prazo: Duration, mut cond: F, o_que: &str) {
    let inicio = std::time::Instant::now();
    loop {
        if cond() {
            return;
        }
        assert!(inicio.elapsed() < prazo, "timeout aguardando: {o_que}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn dispositivo<'a>(st: &'a EstadoRedeUi, device_id: &str) -> Option<&'a atelier_core::rede::gerente::DispositivoUi> {
    st.dispositivos.iter().find(|d| d.registro.device_id == device_id)
}

/// Par que não responde (TCP aceita e nada mais) vira `offline` com `sem_resposta` (info);
/// porta fechada vira `porta_recusada` (info). Nada de "0 pares" mudo, mas também sem falso alarme.
#[tokio::test]
async fn par_parado_aparece_offline_com_sem_resposta_e_porta_fechada_com_porta_recusada() {
    let tmp = PastaTemp::nova("parado");
    let no = novo_no(tmp.path());
    let dono = criar(&no).await;

    // escuta mas nunca atende: o kernel aceita o TCP e o handshake TLS fica pendurado
    let parado = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_parado = parado.local_addr().unwrap();
    // porta que existiu e foi fechada
    let addr_fechado = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap()
    };
    delegar_par_fantasma(&no, &dono, "par-parado", 0x41);
    delegar_par_fantasma(&no, &dono, "par-fechado", 0x51);
    apontar_endereco(&no, "par-parado", addr_parado);
    apontar_endereco(&no, "par-fechado", addr_fechado);

    aguardar(
        Duration::from_secs(20),
        || {
            let st = no.g.estado_atual().unwrap();
            dispositivo(&st, "par-parado").is_some_and(|d| d.ultimo_erro.is_some())
                && dispositivo(&st, "par-fechado").is_some_and(|d| d.ultimo_erro.is_some())
        },
        "diagnóstico dos dois pares fantasmas",
    )
    .await;

    let st = no.g.estado_atual().unwrap();
    let parado_ui = dispositivo(&st, "par-parado").unwrap();
    assert!(!parado_ui.online);
    let e = parado_ui.ultimo_erro.as_ref().unwrap();
    assert_eq!(e.codigo, "sem_resposta", "{e:?}");
    assert_eq!(e.gravidade, "info");
    assert_eq!(e.direcao, "saida");
    assert!(e.tentativas >= 1 && e.em > 0);
    assert!(e.texto.contains(&addr_parado.port().to_string()), "{}", e.texto);

    let fechado_ui = dispositivo(&st, "par-fechado").unwrap();
    let e = fechado_ui.ultimo_erro.as_ref().unwrap();
    assert_eq!(e.codigo, "porta_recusada", "{e:?}");
    assert_eq!(e.gravidade, "info");

    // o próprio aparelho nunca tem diagnóstico de si mesmo; o JSON expõe o campo novo
    let json = serde_json::to_value(&st).unwrap();
    assert!(json["falhas_entrada_recentes"].is_array());
    let d = json["dispositivos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device_id"] == "par-parado")
        .unwrap();
    assert_eq!(d["ultimo_erro"]["codigo"], "sem_resposta");
    drop(parado);
}

/// Dois Warps diferentes: quem tenta entrar com a chave errada é registrado **só por IP** em quem
/// recebe (anti-enumeração: 0 bytes no fio) e quem tenta vê a autenticação recusada com
/// `atencao` desde a primeira tentativa.
#[tokio::test]
async fn chave_divergente_vira_atencao_sem_responder_nada_a_quem_bate() {
    let tmp_a = PastaTemp::nova("div-a");
    let tmp_x = PastaTemp::nova("div-x");
    let a = novo_no(tmp_a.path());
    let x = novo_no(tmp_x.path());
    let dono_a = criar(&a).await;
    criar(&x).await;
    let addr_x = x.g.enderecos_ouvintes()[0];

    delegar_par_fantasma(&a, &dono_a, "par-de-outro-warp", 0x61);
    apontar_endereco(&a, "par-de-outro-warp", addr_x);

    // lado que recebe: só o IP, com código de chave divergente (atenção desde a 1ª vez)
    aguardar(
        Duration::from_secs(15),
        || {
            x.g.estado_atual()
                .unwrap()
                .falhas_entrada_recentes
                .iter()
                .any(|f| f.codigo == "chave_rede_divergente")
        },
        "recusa de entrada registrada em X",
    )
    .await;
    let st_x = x.g.estado_atual().unwrap();
    let f = st_x
        .falhas_entrada_recentes
        .iter()
        .find(|f| f.codigo == "chave_rede_divergente")
        .unwrap();
    assert_eq!(f.origem, "127.0.0.1");
    assert!(f.tentativas >= 1 && f.em > 0);
    assert!(st_x.falhas_entrada_recentes.len() <= 16);
    assert!(st_x.dispositivos.iter().all(|d| d.ultimo_erro.is_none()));
    assert!(!format!("{f:?}").contains(&dono_a));

    // lado que bate: todas as chaves foram recusadas depois do TLS
    aguardar(
        Duration::from_secs(15),
        || {
            let st = a.g.estado_atual().unwrap();
            dispositivo(&st, "par-de-outro-warp")
                .and_then(|d| d.ultimo_erro.as_ref())
                .is_some_and(|e| e.codigo == "autenticacao_recusada" && e.gravidade == "atencao")
        },
        "autenticação recusada com atenção imediata",
    )
    .await;
    let st_a = a.g.estado_atual().unwrap();
    let e = dispositivo(&st_a, "par-de-outro-warp")
        .unwrap()
        .ultimo_erro
        .as_ref()
        .unwrap();
    assert_eq!(e.tentativas, 1, "{e:?}");
    assert_eq!(e.direcao, "saida");
}

// ---------- HTTP ----------

async fn pedir(
    addr: std::net::SocketAddr,
    metodo: &str,
    rota: &str,
    token: Option<&str>,
    corpo: Value,
) -> (u16, Value) {
    let corpo = corpo.to_string();
    let hdr = token
        .map(|t| format!("x-atelier-rede-token: {t}\r\n"))
        .unwrap_or_default();
    let pedido = format!(
        "{metodo} {rota} HTTP/1.1\r\nHost: 127.0.0.1\r\n{hdr}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}",
        corpo.len()
    );
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    tcp.write_all(pedido.as_bytes()).await.unwrap();
    let mut resposta = String::new();
    tcp.read_to_string(&mut resposta).await.unwrap();
    let (cab, corpo) = resposta.split_once("\r\n\r\n").unwrap();
    (
        cab[9..12].parse().unwrap(),
        serde_json::from_str(corpo).unwrap_or_default(),
    )
}

/// `POST /api/rede/sair`: exige o token da janela, exige `confirmar: true` e devolve `desligada`.
#[tokio::test]
async fn post_sair_exige_token_e_confirmacao_e_devolve_desligada() {
    let tmp = PastaTemp::nova("http");
    let no = novo_no(tmp.path());
    criar(&no).await;
    let token = no.g.token_sessao_janela().to_string();

    let tela = broadcast::channel(16).0;
    let banco = atelier_core::api::Estado::com_rede_para_teste(
        rusqlite::Connection::open_in_memory().unwrap(),
        no.cfg.clone(),
        tela,
        no.g.clone(),
    );
    let router = atelier_core::api::rotas(banco);
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let servidor = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });

    // sem token → 403 e nada muda
    let (http, _) = pedir(addr, "POST", "/api/rede/sair", None, json!({"confirmar": true})).await;
    assert_eq!(http, 403);
    let (http, _) = pedir(addr, "POST", "/api/rede/sair", Some("token-errado"), json!({"confirmar": true})).await;
    assert_eq!(http, 403);
    assert_eq!(no.g.estado_atual().unwrap().estado, "ativa");

    // sem confirmar → 400
    let (http, corpo) = pedir(addr, "POST", "/api/rede/sair", Some(&token), json!({})).await;
    assert_eq!(http, 400, "{corpo}");
    let (http, _) = pedir(addr, "POST", "/api/rede/sair", Some(&token), json!({"confirmar": false})).await;
    assert_eq!(http, 400);
    // o catálogo nunca deixa de ser arquivado
    let (http, _) = pedir(
        addr,
        "POST",
        "/api/rede/sair",
        Some(&token),
        json!({"confirmar": true, "arquivar_catalogo": false}),
    )
    .await;
    assert_eq!(http, 400);
    assert_eq!(no.g.estado_atual().unwrap().estado, "ativa");
    assert!(no.g.caminho_catalogo().exists());

    // confirmado → 200 desligada com backup
    let (http, corpo) = pedir(
        addr,
        "POST",
        "/api/rede/sair",
        Some(&token),
        json!({"confirmar": true, "arquivar_catalogo": true}),
    )
    .await;
    assert_eq!(http, 200, "{corpo}");
    assert_eq!(corpo["ok"], true);
    assert_eq!(corpo["estado"], "desligada");
    assert!(corpo["avisos"].is_array());
    let backup = corpo["backup"].as_str().expect("backup");
    assert!(Path::new(backup).exists());
    assert!(!no.g.caminho_catalogo().exists());

    let (http, estado) = pedir(addr, "GET", "/api/rede/estado", None, Value::Null).await;
    assert_eq!(http, 200);
    assert_eq!(estado["estado"], "desligada");
    assert!(estado["dispositivos"].as_array().unwrap().is_empty());

    // já desligada → 400
    let (http, _) = pedir(addr, "POST", "/api/rede/sair", Some(&token), json!({"confirmar": true})).await;
    assert_eq!(http, 400);
    servidor.abort();
}

// ---------- sair + re-parear ----------

async fn esperar_pedido_qr(rx: &mut broadcast::Receiver<Value>) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(ev)
                    if ev.get("acao").and_then(Value::as_str) == Some("rede")
                        && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                        && ev.get("lado").and_then(Value::as_str) == Some("servidor") =>
                {
                    return ev["sessao_id"].as_str().unwrap().to_string();
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("canal de tela fechou: {e}"),
            }
        }
    })
    .await
    .expect("timeout aguardando o pedido de aprovação")
}

async fn parear_qr(servidor: &mut No, cliente: &No, nome: &str) -> ResultadoEntrarRede {
    let dados = servidor
        .g
        .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
        .await
        .unwrap();
    let c = Arc::clone(&cliente.g);
    let nome_c = nome.to_string();
    let qr = dados.qr_payload.clone();
    let h = tokio::spawn(async move {
        c.entrar_na_rede(ReqEntrarRede {
            qr_payload: Some(qr),
            papel: Some(PapelDispositivo::Par),
            nome_dispositivo: Some(nome_c),
            ..Default::default()
        })
        .await
    });
    let sessao = esperar_pedido_qr(&mut servidor.rx).await;
    servidor.g.confirmar_sas(&sessao, true).unwrap();
    h.await
        .unwrap()
        .unwrap_or_else(|e| panic!("pareamento de {nome} falhou: {e:?}"))
}

/// B sai do Warp de A e pareia no Warp de C (outra rede): `sair` + `entrar_na_rede` funciona sem
/// tocar nos dados de B, e A continua conseguindo revogar a entrada antiga de B pela chave pública.
#[tokio::test]
async fn sair_e_parear_em_outro_warp_funciona_e_revogacao_por_device_pub_hex_continua_valida() {
    let tmp_a = PastaTemp::nova("rep-a");
    let tmp_b = PastaTemp::nova("rep-b");
    let tmp_c = PastaTemp::nova("rep-c");
    let mut a = novo_no(tmp_a.path());
    let mut c = novo_no(tmp_c.path());
    let b = novo_no(tmp_b.path());
    let ws_a = workspace_local(tmp_a.path(), "principal");
    a.cfg.write().unwrap().workspaces.push(ws_a);
    let ws_c = workspace_local(tmp_c.path(), "principal");
    c.cfg.write().unwrap().workspaces.push(ws_c);
    // B tem um workspace próprio com um documento: tem de sair intacto de toda a história
    let ws_b = workspace_local(tmp_b.path(), "dados-de-b");
    let banco_b = workspace::banco_da(&ws_b.caminho);
    b.cfg.write().unwrap().workspaces.push(ws_b);
    let dono_a = criar(&a).await;
    let dono_c = criar(&c).await;
    assert_ne!(dono_a, dono_c);

    let device_id_b = match parear_qr(&mut a, &b, "stier").await {
        ResultadoEntrarRede::Concluido { device_id, dono_id, .. } => {
            assert_eq!(dono_id, dono_a);
            device_id
        }
        outro => panic!("esperava Concluido, veio {outro:?}"),
    };
    let pub_b_em_a = dispositivo(&a.g.estado_atual().unwrap(), &device_id_b)
        .expect("B no catálogo de A")
        .device_pub_hex
        .clone();

    // B sai: catálogo arquivado, desligada, device.toml intacto, anel apagado
    let device_toml = std::fs::read(tmp_b.path().join("device.toml")).unwrap();
    let docs_antes = documentos(&banco_b);
    let res = b.g.sair_da_rede().await.unwrap();
    assert_eq!(res.estado, "desligada");
    assert!(res.backup.is_some());
    assert_eq!(b.g.estado_atual().unwrap().estado, "desligada");
    assert_eq!(std::fs::read(tmp_b.path().join("device.toml")).unwrap(), device_toml);
    assert_eq!(documentos(&banco_b), docs_antes);
    assert!(b.chaveiro.carregar_anel(&dono_a).unwrap().is_none());

    // B entra no Warp de C com o mesmo device_id
    match parear_qr(&mut c, &b, "stier").await {
        ResultadoEntrarRede::Concluido { device_id, dono_id, .. } => {
            assert_eq!(device_id, device_id_b);
            assert_eq!(dono_id, dono_c);
        }
        outro => panic!("esperava Concluido no novo Warp, veio {outro:?}"),
    }
    let st_b = b.g.estado_atual().unwrap();
    assert_eq!(st_b.estado, "ativa");
    assert_eq!(st_b.dono_id.as_deref(), Some(dono_c.as_str()));
    assert_eq!(documentos(&banco_b), docs_antes, "documentos de B intactos após re-parear");

    // A remove a entrada antiga de B pela chave pública (sem ambiguidade de device_id)
    a.g.revogar_dispositivo(&pub_b_em_a, Some("saiu do Warp".into()))
        .await
        .unwrap();
    let st_a = a.g.estado_atual().unwrap();
    let antigo = st_a
        .dispositivos
        .iter()
        .find(|d| d.device_pub_hex == pub_b_em_a)
        .unwrap();
    assert_eq!(antigo.registro.status, EstadoDispositivo::Revogado);
}

#[tokio::test]
async fn reparear_no_mesmo_warp_preserva_device_id_e_revoga_so_a_chave_antiga() {
    let tmp_a = PastaTemp::nova("mesmo-a");
    let tmp_b = PastaTemp::nova("mesmo-b");
    let mut a = novo_no(tmp_a.path());
    let b = novo_no(tmp_b.path());
    let dono_a = criar(&a).await;
    let ResultadoEntrarRede::Concluido { device_id, .. } = parear_qr(&mut a, &b, "stier").await
    else {
        panic!("esperava pareamento concluído");
    };
    let pub_antiga = dispositivo(&a.g.estado_atual().unwrap(), &device_id)
        .unwrap()
        .device_pub_hex
        .clone();
    let caminho_device = tmp_b.path().join("device.toml");
    let device_toml = std::fs::read(&caminho_device).unwrap();

    b.g.sair_da_rede().await.unwrap();
    let ResultadoEntrarRede::Concluido {
        device_id: device_id_novo,
        dono_id,
        ..
    } = parear_qr(&mut a, &b, "stier").await
    else {
        panic!("esperava re-pareamento concluído");
    };
    assert_eq!(dono_id, dono_a);
    assert_eq!(device_id_novo, device_id);
    assert_eq!(std::fs::read(&caminho_device).unwrap(), device_toml);

    let estado = a.g.estado_atual().unwrap();
    let entradas: Vec<_> = estado
        .dispositivos
        .iter()
        .filter(|d| d.registro.device_id == device_id)
        .collect();
    assert_eq!(entradas.len(), 2);
    assert!(entradas.iter().any(|d| d.device_pub_hex == pub_antiga));
    let pub_nova = entradas
        .iter()
        .find(|d| d.device_pub_hex != pub_antiga)
        .unwrap()
        .device_pub_hex
        .clone();
    aguardar(
        Duration::from_secs(20),
        || {
            a.g.estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .any(|d| d.device_pub_hex == pub_nova && d.online)
        },
        "nova entrada de B conectada antes da revogação",
    )
    .await;

    a.g.revogar_dispositivo(&pub_antiga, Some("pareamento anterior".into()))
        .await
        .unwrap();
    aguardar(
        Duration::from_secs(20),
        || {
            a.g.estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .any(|d| d.device_pub_hex == pub_nova && d.online)
        },
        "nova entrada de B conectada após revogar a antiga",
    )
    .await;
    let estado = a.g.estado_atual().unwrap();
    let antigo = estado
        .dispositivos
        .iter()
        .find(|d| d.device_pub_hex == pub_antiga)
        .unwrap();
    let novo = estado
        .dispositivos
        .iter()
        .find(|d| d.device_pub_hex == pub_nova)
        .unwrap();
    assert_eq!(antigo.registro.status, EstadoDispositivo::Revogado);
    assert_eq!(novo.registro.status, EstadoDispositivo::Ativo);
}

fn documentos(banco: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open_with_flags(banco, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut st = conn.prepare("SELECT titulo FROM itens ORDER BY id").unwrap();
    st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect()
}
