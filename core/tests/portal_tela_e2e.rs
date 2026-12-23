//! E2E do Portal Remoto de Tela/Janela (#150, Fatia 1A) com mTLS real no `CANAL_TELA` (`0x03`) e o backend `Simulado`.
//!
//! Rede pessoal de verdade em loopback (`127.0.0.1:0`), `ChaveiroMemoria` (o selo da `ConfigTelaRemota` mora nele) e
//! pastas temporárias isoladas. O hospedeiro A captura uma [`TelaSimulada`] e injeta numa [`EntradaSimulada`]; os
//! clientes (Par B, Companion C, Librarian L) falam [`QuadroTela`] cru pelo canal autenticado, como o app falaria.
#![cfg(feature = "rede")]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use atelier_core::cofre;
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::gerente::{AtualizarConfigRede, RedeGerente, ReqAbrirTela, ReqEntrarRede, ResultadoEntrarRede};
use atelier_core::rede::tela::{
    AssinaturaTelaP256, BOTAO_ESQUERDO, EventoEntradaTela, MOD_CTRL, MOD_SHIFT, ModoTela, QuadroTela, TileWebp,
    bytes_para_assinar_elevacao_tela, escrever_quadro_tela, ler_quadro_tela,
};
use atelier_core::rede::tela_captura::{FabricaSimulada, TelaSimulada, eh_webp_vp8l};
use atelier_core::rede::tela_seguranca::{AreaProtegida, ConfigTelaRemota, RetanguloProtegido, TemposTela};
use atelier_core::rede::tela_servidor::{ComandoWsTela, SaidaClienteTela};
use atelier_core::rede::tipos::{CanalTransporte, PapelDispositivo};
use atelier_core::workspace::Config;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

const CINZA: [u8; 4] = [40, 40, 40, 255];
const VERMELHO: [u8; 4] = [255, 0, 0, 255];
const PRAZO: Duration = Duration::from_secs(10);

// ---------- infraestrutura isolada ----------

fn home_global() -> &'static Path {
    static HOME: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let p = std::env::temp_dir().join(format!("atelier-portal-tela-e2e-home-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        cofre::registrar_pasta_isolada(&p);
        // SAFETY: roda uma vez, antes de qualquer teste ler `ATELIER_HOME`.
        unsafe { std::env::set_var("ATELIER_HOME", &p) };
        p
    });
    HOME.as_path()
}

struct PastaTemp(PathBuf);

impl PastaTemp {
    fn nova(nome: &str) -> Self {
        let _ = home_global();
        let p = std::env::temp_dir().join(format!("atelier-portal-tela-{nome}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        cofre::registrar_pasta_isolada(&p);
        Self(p)
    }
}

impl Drop for PastaTemp {
    fn drop(&mut self) {
        cofre::desregistrar_pasta_isolada(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct NoTeste {
    tmp: PastaTemp,
    chaveiro: Arc<ChaveiroMemoria>,
    gerente: Arc<RedeGerente>,
    rx_tela: broadcast::Receiver<Value>,
}

const TEMPOS_TESTE: TemposTela = TemposTela {
    decaimento_controle: Duration::from_millis(1500),
    ociosidade: Duration::from_secs(60),
    reconferir_politica: Duration::from_millis(200),
};

impl NoTeste {
    fn novo(nome: &str, fabrica: Option<FabricaSimulada>) -> Self {
        Self::com_tempos(nome, fabrica, TEMPOS_TESTE)
    }

    fn com_tempos(nome: &str, fabrica: Option<FabricaSimulada>, tempos: TemposTela) -> Self {
        let tmp = PastaTemp::nova(nome);
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let cfg = Arc::new(RwLock::new(Config::default()));
        let (tx_tela, rx_tela) = broadcast::channel(4096);
        let mut g = RedeGerente::novo(tmp.0.clone(), chaveiro.clone(), cfg, tx_tela)
            .com_loopback_teste(true)
            .com_reconexao_automatica_teste(false)
            .com_watcher_habilitado_teste(false)
            .com_tempos_tela_teste(tempos);
        if let Some(f) = fabrica {
            g = g.com_backend_tela_teste(Arc::new(f));
        }
        Self { tmp, chaveiro, gerente: Arc::new(g), rx_tela }
    }

    fn addr(&self) -> SocketAddr {
        self.gerente.enderecos_ouvintes()[0]
    }

    fn pub_ed25519(&self, dono_id: &str) -> [u8; 32] {
        self.chaveiro.carregar_anel(dono_id).unwrap().unwrap().device_ed25519_pub()
    }

    /// `device_id` de `device_pub` no catálogo deste nó.
    fn device_id_de(&self, device_pub: &[u8; 32]) -> String {
        CatalogoDono::abrir(&self.gerente.caminho_catalogo())
            .unwrap()
            .obter_dispositivo(device_pub)
            .unwrap()
            .expect("dispositivo no catálogo")
            .device_id
    }

    fn salvar_tela(&self, habilitada: bool, permitir_controle: bool, companions: &[String]) {
        let e = self
            .gerente
            .tela_salvar_config(ConfigTelaRemota {
                habilitada,
                permitir_controle,
                companions_permitidos: companions.to_vec(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(e.config.aviso, None);
        assert_eq!(e.config.config.habilitada, habilitada);
    }
}

async fn esperar_evento(rx: &mut broadcast::Receiver<Value>, desc: &str, mut pred: impl FnMut(&Value) -> bool) -> Value {
    tokio::time::timeout(PRAZO, async {
        loop {
            match rx.recv().await {
                Ok(ev) if pred(&ev) => return ev,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("canal de eventos fechou aguardando '{desc}': {e}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timeout aguardando evento: {desc}"))
}

async fn parear(servidor: &mut NoTeste, cliente: &NoTeste, papel: PapelDispositivo, nome: &str) {
    let dados = servidor.gerente.iniciar_pareamento(papel, Vec::new()).await.unwrap();
    let g = Arc::clone(&cliente.gerente);
    let nome_c = nome.to_string();
    let h = tokio::spawn(async move {
        g.entrar_na_rede(ReqEntrarRede {
            qr_payload: Some(dados.qr_payload),
            papel: Some(papel),
            nome_dispositivo: Some(nome_c),
            interfaces: Some(vec!["127.0.0.1".into()]),
            porta: Some(0),
            ..Default::default()
        })
        .await
    });
    let ev = esperar_evento(&mut servidor.rx_tela, "pedido de aprovação", |ev| {
        ev["acao"] == "rede" && ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor"
    })
    .await;
    servidor.gerente.confirmar_sas(ev["sessao_id"].as_str().unwrap(), true).unwrap();
    assert!(matches!(h.await.unwrap().unwrap(), ResultadoEntrarRede::Concluido { .. }));
}

fn agora_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

// ---------- cliente cru do canal de tela ----------

struct ClienteTela {
    wr: tokio::io::WriteHalf<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>,
    rx: mpsc::Receiver<QuadroTela>,
    _leitor: tokio::task::JoinHandle<()>,
}

impl ClienteTela {
    /// Conecta no `CANAL_TELA` do hospedeiro e manda `Abrir`; devolve a primeira resposta (`Aberta` ou `Erro`).
    async fn abrir(no: &NoTeste, addr: SocketAddr, monitor: Option<&str>) -> (Self, QuadroTela) {
        let conn = no.gerente.conectar_par(addr, CanalTransporte::Tela).await.unwrap();
        assert_eq!(conn.canal, CanalTransporte::Tela);
        assert!(conn.nodelay().unwrap(), "canal de tela usa TCP_NODELAY");
        let (mut rd, wr) = tokio::io::split(conn.into_inner());
        let (tx, rx) = mpsc::channel(256);
        let leitor = tokio::spawn(async move {
            while let Ok(q) = ler_quadro_tela(&mut rd).await {
                if tx.send(q).await.is_err() {
                    break;
                }
            }
        });
        let mut c = Self { wr, rx, _leitor: leitor };
        // se o hospedeiro já recusou na entrada (ex.: cota), pode fechar após enviar `Erro`; lemos a resposta mesmo assim
        let _ = escrever_quadro_tela(
            &mut c.wr,
            &QuadroTela::Abrir { monitor_id: monitor.map(str::to_string), largura_max: 0, fps_max: 20 },
        )
        .await;
        let primeira = c.proximo(PRAZO).await.expect("resposta à abertura");
        (c, primeira)
    }

    async fn enviar(&mut self, q: QuadroTela) {
        escrever_quadro_tela(&mut self.wr, &q).await.unwrap();
    }

    async fn proximo(&mut self, prazo: Duration) -> Option<QuadroTela> {
        tokio::time::timeout(prazo, self.rx.recv()).await.ok().flatten()
    }

    async fn esperar(&mut self, desc: &str, mut pred: impl FnMut(&QuadroTela) -> bool) -> QuadroTela {
        let fim = Instant::now() + PRAZO;
        loop {
            let resto = fim.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            match self.proximo(resto).await {
                Some(q) if pred(&q) => return q,
                Some(_) => continue,
                None => panic!("timeout/fim aguardando quadro de tela: {desc}"),
            }
        }
    }

    /// Próximo `Quadro` (com `Ack` automático).
    async fn quadro(&mut self) -> (u64, bool, Vec<TileWebp>) {
        let q = self.esperar("quadro", |q| matches!(q, QuadroTela::Quadro { .. })).await;
        let QuadroTela::Quadro { geracao, completo, tiles, .. } = q else { unreachable!() };
        self.enviar(QuadroTela::Ack { geracao }).await;
        (geracao, completo, tiles)
    }

    /// Junta o que chegar durante `dur` (sem esperar mais que isso).
    async fn coletar(&mut self, dur: Duration) -> Vec<QuadroTela> {
        let fim = Instant::now() + dur;
        let mut v = Vec::new();
        loop {
            let resto = fim.saturating_duration_since(Instant::now());
            if resto.is_zero() {
                return v;
            }
            match self.proximo(resto).await {
                Some(QuadroTela::Quadro { geracao, completo, largura, altura, tiles }) => {
                    self.enviar(QuadroTela::Ack { geracao }).await;
                    v.push(QuadroTela::Quadro { geracao, completo, largura, altura, tiles });
                }
                Some(q) => v.push(q),
                None => return v,
            }
        }
    }

    async fn estado(&mut self) -> (ModoTela, Option<String>) {
        match self.esperar("estado", |q| matches!(q, QuadroTela::Estado { .. })).await {
            QuadroTela::Estado { modo, motivo, .. } => (modo, motivo),
            _ => unreachable!(),
        }
    }

    async fn encerramento(&mut self) -> String {
        match self.esperar("encerrar", |q| matches!(q, QuadroTela::Encerrar { .. })).await {
            QuadroTela::Encerrar { motivo } => motivo,
            _ => unreachable!(),
        }
    }
}

fn codigo_erro(q: &QuadroTela) -> &str {
    match q {
        QuadroTela::Erro { codigo, .. } => codigo,
        outro => panic!("esperava Erro, veio {outro:?}"),
    }
}

fn decodificar_tile(t: &TileWebp) -> image::RgbaImage {
    assert!(eh_webp_vp8l(&t.dados), "tile deve ser WebP sem perdas (VP8L)");
    let img = image::load_from_memory_with_format(&t.dados, image::ImageFormat::WebP).unwrap().to_rgba8();
    assert_eq!(img.dimensions(), (u32::from(t.w), u32::from(t.h)));
    img
}

async fn esperar_entradas(fab: &FabricaSimulada, n: usize) {
    let fim = Instant::now() + PRAZO;
    while fab.entrada.eventos().len() < n {
        assert!(Instant::now() < fim, "só {} de {n} entradas chegaram ao injetor", fab.entrada.eventos().len());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn linhas_auditoria(no: &NoTeste) -> Vec<Value> {
    assert!(no.gerente.portal_tela().auditoria().aguardar_gravacao(PRAZO), "auditoria gravada");
    std::fs::read_to_string(no.gerente.portal_tela().auditoria().caminho())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

// ---------- cenários ----------

/// Par: opt-in, selo, quadros (cheio VP8L / parado = 0 / só sujos), descarte em `SomenteVer`, elevação, pílula,
/// decaimento, desconectar, kill-switch e a ponte do cliente desktop.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn par_ve_controla_e_e_derrubado() {
    let tela = TelaSimulada::nova(&[("m1", 300, 200), ("m2", 160, 90)], CINZA);
    let fab = FabricaSimulada::nova(tela.clone());
    let mut no_a = NoTeste::novo("par-a", Some(fab.clone()));
    let no_b = NoTeste::novo("par-b", None);
    let criada = no_a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    parear(&mut no_a, &no_b, PapelDispositivo::Par, "Notebook B").await;
    let addr = no_a.addr();
    let pub_a = no_a.pub_ed25519(&criada.dono_id);

    // 1. opt-in desligado (padrão): Par recusado
    let (_c, r) = ClienteTela::abrir(&no_b, addr, None).await;
    assert_eq!(codigo_erro(&r), "tela_desabilitada");

    // 2. adulteração do arquivo sem selo válido: falha fechado
    no_a.salvar_tela(true, false, &[]);
    let arq = no_a.gerente.portal_tela().armazem_config().caminho().to_path_buf();
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&arq).unwrap()).unwrap();
    v["permitir_controle"] = Value::Bool(true);
    std::fs::write(&arq, v.to_string()).unwrap();
    let ui = no_a.gerente.tela_config();
    assert_eq!(ui.config.aviso.as_deref(), Some("selo_invalido"));
    assert!(!ui.config.config.habilitada && !ui.config.config.permitir_controle);
    let (_c, r) = ClienteTela::abrir(&no_b, addr, None).await;
    assert_eq!(codigo_erro(&r), "config_tela_invalida");
    no_a.salvar_tela(true, false, &[]);

    // 3. Par abre em SomenteVer e recebe o quadro cheio em WebP VP8L
    let (mut c, r) = ClienteTela::abrir(&no_b, addr, None).await;
    let QuadroTela::Aberta { sessao_id, monitores, monitor_ativo, largura, altura, modo } = r else {
        panic!("esperava Aberta, veio {r:?}");
    };
    assert_eq!((largura, altura, modo), (300, 200, ModoTela::SomenteVer));
    assert_eq!(monitor_ativo, "m1");
    assert_eq!(monitores.len(), 2);
    let ev = esperar_evento(&mut no_a.rx_tela, "tela_sessao_aberta", |e| e["evento"] == "tela_sessao_aberta").await;
    assert_eq!(ev["sessao_id"], sessao_id.as_str());
    assert_eq!(ev["papel"], "par");
    assert_eq!(ev["modo"], "somente_ver");
    assert_eq!(ev["peer_nome"], "Notebook B");
    let (g1, completo, tiles) = c.quadro().await;
    assert_eq!(g1, 1);
    assert!(completo);
    assert_eq!(tiles.len(), 6, "300x200 em tiles de 128 = 3x2");
    for t in &tiles {
        assert_eq!(decodificar_tile(t).get_pixel(0, 0).0, CINZA);
    }
    let sessoes = no_a.gerente.portal_tela().sessoes();
    assert_eq!(sessoes.len(), 1);
    assert_eq!(sessoes[0].modo, ModoTela::SomenteVer);

    // 4. tela parada: zero quadros (mas o hospedeiro segue capturando)
    let capturas_antes = tela.capturas();
    let parado = c.coletar(Duration::from_millis(700)).await;
    assert!(!parado.iter().any(|q| matches!(q, QuadroTela::Quadro { .. })), "tela parada não manda quadro: {parado:?}");
    assert!(tela.capturas() > capturas_antes + 3, "o hospedeiro continua capturando");

    // 5. mudança parcial: só o tile sujo
    tela.pintar("m1", 130, 5, 10, 10, VERMELHO);
    let (_, completo, tiles) = c.quadro().await;
    assert!(!completo);
    assert_eq!(tiles.len(), 1);
    assert_eq!((tiles[0].x, tiles[0].y, tiles[0].w, tiles[0].h), (128, 0, 128, 128));
    let img = decodificar_tile(&tiles[0]);
    assert_eq!(img.get_pixel(2, 5).0, VERMELHO);
    assert_eq!(img.get_pixel(0, 0).0, CINZA);

    // 6. entrada em SomenteVer: descartada no servidor
    c.enviar(QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: 0.5, y_norm: 0.5 })).await;
    c.enviar(QuadroTela::Entrada(EventoEntradaTela::Tecla { codigo: "KeyA".into(), pressionado: true, mods: 0 })).await;
    c.enviar(QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto: "rm -rf".into() })).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(fab.entrada.eventos().is_empty(), "entrada em SomenteVer nunca chega ao injetor");
    assert_eq!(no_a.gerente.portal_tela().sessoes()[0].entradas_descartadas, 3);

    // 7. elevar sem `permitir_controle`: recusado
    c.enviar(QuadroTela::ElevarControle { nonce_cliente: "n0".into(), expira_em: agora_unix() + 60, assinatura_p256_v2: None }).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("controle_nao_permitido".into())));

    // 8. com `permitir_controle`: Controlar
    no_a.salvar_tela(true, true, &[]);
    c.enviar(QuadroTela::ElevarControle { nonce_cliente: "n1".into(), expira_em: agora_unix() + 60, assinatura_p256_v2: None }).await;
    assert_eq!(c.estado().await, (ModoTela::Controlar, None));
    let ev = esperar_evento(&mut no_a.rx_tela, "tela_modo_mudou", |e| e["evento"] == "tela_modo_mudou").await;
    assert_eq!(ev["modo"], "controlar");

    // 9. mouse, tecla e colar texto chegam; a pílula (canto superior direito do m1) é intocável
    no_a.gerente
        .portal_tela()
        .definir_area_protegida(Some(AreaProtegida {
            retangulo: RetanguloProtegido { x0: 0.9, y0: 0.0, x1: 1.0, y1: 0.1 },
            monitor_id: Some("m1".into()),
        }))
        .unwrap();
    let entradas = [
        EventoEntradaTela::MouseMove { x_norm: 0.5, y_norm: 0.5 },
        EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: true, x_norm: 0.5, y_norm: 0.5 },
        EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: false, x_norm: 0.5, y_norm: 0.5 },
        EventoEntradaTela::Tecla { codigo: "KeyA".into(), pressionado: true, mods: 0 },
        EventoEntradaTela::Tecla { codigo: "KeyA".into(), pressionado: false, mods: 0 },
        EventoEntradaTela::ColarTexto { texto: "olá, mundo".into() },
        // dentro da pílula: bloqueados
        EventoEntradaTela::MouseMove { x_norm: 0.95, y_norm: 0.05 },
        EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: true, x_norm: 0.95, y_norm: 0.05 },
        EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: false, x_norm: 0.95, y_norm: 0.05 },
        // apertado fora e solto dentro: solta na última posição permitida (sem botão preso, sem tocar a pílula)
        EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: true, x_norm: 0.4, y_norm: 0.4 },
        EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: false, x_norm: 0.97, y_norm: 0.02 },
        // a roda age onde o cursor foi pedido por último (dentro da pílula): bloqueada
        EventoEntradaTela::Roda { dx: 0, dy: 120 },
        // fora da pílula a roda passa; de volta para dentro, não
        EventoEntradaTela::MouseMove { x_norm: 0.3, y_norm: 0.3 },
        EventoEntradaTela::Roda { dx: 0, dy: -120 },
        EventoEntradaTela::MouseMove { x_norm: 0.95, y_norm: 0.05 },
        EventoEntradaTela::Roda { dx: 0, dy: 120 },
    ];
    for e in &entradas {
        c.enviar(QuadroTela::Entrada(e.clone())).await;
    }
    esperar_entradas(&fab, 10).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let recebidas: Vec<EventoEntradaTela> = fab.entrada.eventos().into_iter().map(|r| r.evento).collect();
    assert_eq!(
        recebidas,
        vec![
            entradas[0].clone(),
            entradas[1].clone(),
            entradas[2].clone(),
            entradas[3].clone(),
            entradas[4].clone(),
            entradas[5].clone(),
            entradas[9].clone(),
            EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: false, x_norm: 0.4, y_norm: 0.4 },
            entradas[12].clone(),
            entradas[13].clone(),
        ]
    );
    assert!(fab.entrada.eventos().iter().all(|r| r.monitor_id == "m1"));
    assert_eq!(no_a.gerente.portal_tela().sessoes()[0].entradas_bloqueadas_pilula, 6);
    // com sessão em Controlar, a área da pílula não pode ser limpa (nem trocada por retângulo inválido)
    assert!(no_a.gerente.portal_tela().definir_area_protegida(None).is_err());
    assert!(
        no_a.gerente
            .portal_tela()
            .definir_area_protegida(Some(AreaProtegida {
                retangulo: RetanguloProtegido { x0: 0.9, y0: 0.0, x1: f32::NAN, y1: 0.1 },
                monitor_id: None,
            }))
            .is_err()
    );
    assert!(no_a.gerente.portal_tela().area_protegida().is_some());

    // 10. sem entrada por `decaimento_controle`: volta sozinho para SomenteVer
    let antes = Instant::now();
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("inatividade".into())));
    assert!(antes.elapsed() >= Duration::from_millis(1000));
    fab.entrada.limpar();
    c.enviar(QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: 0.1, y_norm: 0.1 })).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(fab.entrada.eventos().is_empty(), "depois do decaimento a entrada volta a ser descartada");

    // 11. troca de monitor: quadro completo do m2
    c.enviar(QuadroTela::TrocarMonitor { monitor_id: "m2".into() }).await;
    let q = c.esperar("quadro do m2", |q| matches!(q, QuadroTela::Quadro { largura: 160, .. })).await;
    let QuadroTela::Quadro { completo, altura, tiles, geracao, .. } = q else { unreachable!() };
    c.enviar(QuadroTela::Ack { geracao }).await;
    assert!(completo);
    assert_eq!(altura, 90);
    assert_eq!(tiles.len(), 2);

    // 12. auditoria local
    let eventos: Vec<String> = linhas_auditoria(&no_a).iter().map(|l| l["evento"].as_str().unwrap_or("").to_string()).collect();
    for esperado in ["recusa", "inicio", "recusa_elevacao", "elevar_controlar", "colar_texto", "rebaixar"] {
        assert!(eventos.iter().any(|e| e == esperado), "auditoria sem '{esperado}': {eventos:?}");
    }
    assert!(
        !std::fs::read_to_string(no_a.gerente.portal_tela().auditoria().caminho()).unwrap().contains("olá, mundo"),
        "o texto colado nunca vai para a auditoria"
    );

    // 13. desconectar (botão físico da pílula) derruba na hora
    assert!(no_a.gerente.portal_tela().derrubar(&sessao_id, "desconectada_no_hospedeiro"));
    assert_eq!(c.encerramento().await, "desconectada_no_hospedeiro");
    let ev = esperar_evento(&mut no_a.rx_tela, "tela_sessao_encerrada", |e| e["evento"] == "tela_sessao_encerrada").await;
    assert_eq!(ev["motivo"], "desconectada_no_hospedeiro");
    assert!(no_a.gerente.portal_tela().sessoes().is_empty());

    // 14. kill-switch derruba na hora e impede abrir de novo
    let (mut c, r) = ClienteTela::abrir(&no_b, addr, None).await;
    assert!(matches!(r, QuadroTela::Aberta { .. }));
    c.quadro().await;
    let t0 = Instant::now();
    no_a.gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(c.encerramento().await, "controle_remoto_bloqueado");
    assert!(t0.elapsed() < Duration::from_secs(2), "kill-switch tem de derrubar na hora");
    let (_c, r) = ClienteTela::abrir(&no_b, addr, None).await;
    assert_eq!(codigo_erro(&r), "controle_remoto_bloqueado");
    no_a.gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(false), ..Default::default() })
        .await
        .unwrap();

    // 15. desligar o opt-in com sessão aberta também derruba
    let (mut c, r) = ClienteTela::abrir(&no_b, addr, None).await;
    assert!(matches!(r, QuadroTela::Aberta { .. }));
    no_a.salvar_tela(false, false, &[]);
    assert_eq!(c.encerramento().await, "tela_desabilitada");
    no_a.salvar_tela(true, true, &[]);

    // 16. ponte do cliente desktop (o que o WebSocket local faz): B abre a tela de A pelo gerente
    let device_id_a = no_b.device_id_de(&pub_a);
    let resp = no_b
        .gerente
        .tela_abrir_cliente(ReqAbrirTela {
            device_id: device_id_a.clone(),
            endereco: Some(addr.to_string()),
            fps_max: Some(20),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!((resp.largura, resp.altura, resp.modo), (300, 200, ModoTela::SomenteVer));
    assert_eq!(resp.peer_device_id, device_id_a);
    assert_eq!(resp.ws_token.len(), 64);
    assert_ne!(resp.ponte_id, resp.sessao_id, "a ponte tem id local, nunca o do hospedeiro");
    assert!(!format!("{resp:?}").contains(&resp.ws_token), "Debug nunca mostra o ws_token");
    let portal_b = Arc::clone(no_b.gerente.portal_tela());
    assert!(portal_b.cliente_tomar_canal(&resp.sessao_id, &resp.ws_token).is_err(), "o id do hospedeiro não abre a ponte");
    assert!(portal_b.cliente_tomar_canal(&resp.ponte_id, "token-errado").is_err());
    let (tx, mut rx) = portal_b.cliente_tomar_canal(&resp.ponte_id, &resp.ws_token).unwrap();
    assert!(portal_b.cliente_tomar_canal(&resp.ponte_id, &resp.ws_token).is_err(), "ws_token é de uso único");
    let saida = tokio::time::timeout(PRAZO, rx.recv()).await.unwrap().unwrap();
    let g = saida.geracao().expect("primeira saída é um quadro binário");
    let SaidaClienteTela::Binario(bytes) = &saida else { unreachable!() };
    match QuadroTela::decodificar(bytes).unwrap() {
        QuadroTela::Quadro { completo: true, tiles, .. } => assert_eq!(tiles.len(), 6),
        outro => panic!("{outro:?}"),
    }
    tx.send(QuadroTela::Ack { geracao: g }).await.unwrap();
    tx.send(ComandoWsTela::Elevar.para_quadro()).await.unwrap();
    let estado = tokio::time::timeout(PRAZO, async {
        loop {
            match rx.recv().await {
                Some(SaidaClienteTela::Texto(v)) if v["tipo"] == "estado" => return v,
                Some(_) => continue,
                None => panic!("ponte fechou"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(estado["modo"], "controlar");
    tx.send(ComandoWsTela::Fechar.para_quadro()).await.unwrap();
    let fim = Instant::now() + PRAZO;
    while !no_a.gerente.portal_tela().sessoes().is_empty() {
        assert!(Instant::now() < fim, "fechar no cliente encerra a sessão do hospedeiro");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

/// Companion e Librarian: Librarian sempre bloqueado; Companion só com opt-in explícito, nasce em `SomenteVer` e
/// controla só com ECDSA P-256 da chave fixada, dentro da janela e sem replay do `nonce_cliente`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn companion_exige_optin_e_p256_e_librarian_nunca_abre() {
    let tela = TelaSimulada::nova(&[("m1", 200, 120)], CINZA);
    let fab = FabricaSimulada::nova(tela.clone());
    let mut no_a = NoTeste::novo("comp-a", Some(fab.clone()));
    let no_c = NoTeste::novo("comp-c", None);
    let no_l = NoTeste::novo("comp-l", None);
    let criada = no_a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    parear(&mut no_a, &no_c, PapelDispositivo::Companion, "Celular").await;
    parear(&mut no_a, &no_l, PapelDispositivo::Librarian, "NAS").await;
    let addr = no_a.addr();
    let dono = criada.dono_id.clone();
    let pub_a = no_a.pub_ed25519(&dono);
    let pub_c = no_c.pub_ed25519(&dono);
    let id_a = no_a.device_id_de(&pub_a);
    let id_c = no_a.device_id_de(&pub_c);

    // 1. opt-in desligado: Companion recusado; Librarian sempre
    let (_x, r) = ClienteTela::abrir(&no_c, addr, None).await;
    assert_eq!(codigo_erro(&r), "tela_desabilitada");
    let (_x, r) = ClienteTela::abrir(&no_l, addr, None).await;
    assert_eq!(codigo_erro(&r), "librarian_bloqueado");

    // 2. ligado, mas Companion fora da lista: recusado; Librarian continua bloqueado
    no_a.salvar_tela(true, true, &[]);
    let (_x, r) = ClienteTela::abrir(&no_c, addr, None).await;
    assert_eq!(codigo_erro(&r), "companion_nao_permitido");
    let (_x, r) = ClienteTela::abrir(&no_l, addr, None).await;
    assert_eq!(codigo_erro(&r), "librarian_bloqueado");

    // 3. liberado: entra em SomenteVer
    no_a.salvar_tela(true, true, std::slice::from_ref(&id_c));
    let (mut c, r) = ClienteTela::abrir(&no_c, addr, None).await;
    let QuadroTela::Aberta { sessao_id, modo, .. } = r else { panic!("esperava Aberta, veio {r:?}") };
    assert_eq!(modo, ModoTela::SomenteVer);
    let ev = esperar_evento(&mut no_a.rx_tela, "tela_sessao_aberta", |e| e["evento"] == "tela_sessao_aberta").await;
    assert_eq!(ev["papel"], "companion");
    assert_eq!(ev["peer_device_id"], id_c.as_str());
    c.quadro().await;

    // 4. elevação sem assinatura / sem chave fixada / com outra chave: recusada
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let chave = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let pkcs8_x = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let intrusa = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8_x.as_ref(), &rng).unwrap();
    let assinar = |k: &EcdsaKeyPair, nonce: &str, exp: i64| AssinaturaTelaP256 {
        assinatura_der: k.sign(&rng, &bytes_para_assinar_elevacao_tela(&sessao_id, &id_a, &id_c, nonce, exp)).unwrap().as_ref().to_vec(),
        chave_pub: None,
    };
    let elevar = |nonce: &str, exp: i64, a: Option<AssinaturaTelaP256>| QuadroTela::ElevarControle {
        nonce_cliente: nonce.into(),
        expira_em: exp,
        assinatura_p256_v2: a,
    };
    let exp = agora_unix() + 60;
    c.enviar(elevar("n1", exp, None)).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("assinatura_ausente".into())));
    c.enviar(elevar("n1", exp, Some(assinar(&chave, "n1", exp)))).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("chave_p256_nao_fixada".into())));
    // a chave biométrica do Companion já fixada no hospedeiro (o mesmo `companion_p256.json` das permissões v2)
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    std::fs::write(
        no_a.tmp.0.join("companion_p256.json"),
        serde_json::json!({ hex(&pub_c): hex(chave.public_key().as_ref()) }).to_string(),
    )
    .unwrap();
    c.enviar(elevar("n1", exp, Some(assinar(&intrusa, "n1", exp)))).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("assinatura_invalida".into())));
    let mut com_chave_errada = assinar(&chave, "n1", exp);
    com_chave_errada.chave_pub = Some(intrusa.public_key().as_ref().to_vec());
    c.enviar(elevar("n1", exp, Some(com_chave_errada))).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("chave_p256_divergente".into())));
    let longa = agora_unix() + 600;
    c.enviar(elevar("n9", longa, Some(assinar(&chave, "n9", longa)))).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("elevacao_expirada".into())));
    // assinatura sobre outra sessão não serve nesta
    let exp_outra = agora_unix() + 60;
    let alheia = AssinaturaTelaP256 {
        assinatura_der: chave
            .sign(&rng, &bytes_para_assinar_elevacao_tela("outra-sessao", &id_a, &id_c, "n2", exp_outra))
            .unwrap()
            .as_ref()
            .to_vec(),
        chave_pub: None,
    };
    c.enviar(elevar("n2", exp_outra, Some(alheia))).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("assinatura_invalida".into())));
    c.enviar(QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: 0.5, y_norm: 0.5 })).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fab.entrada.eventos().is_empty());

    // 5. assinatura válida: Controlar, e a entrada chega
    let valida = assinar(&chave, "n1", exp);
    c.enviar(elevar("n1", exp, Some(valida.clone()))).await;
    assert_eq!(c.estado().await, (ModoTela::Controlar, None));
    c.enviar(QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: 0.25, y_norm: 0.75 })).await;
    esperar_entradas(&fab, 1).await;

    // 6. replay do mesmo `nonce_cliente` (mesma assinatura válida) é bloqueado
    c.enviar(QuadroTela::RebaixarVer).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("pedido_cliente".into())));
    c.enviar(elevar("n1", exp, Some(valida))).await;
    assert_eq!(c.estado().await, (ModoTela::SomenteVer, Some("replay_nonce".into())));

    // 7. tirar o Companion da lista derruba a sessão
    no_a.salvar_tela(true, true, &[]);
    assert_eq!(c.encerramento().await, "companion_nao_permitido");
    let ev = esperar_evento(&mut no_a.rx_tela, "tela_sessao_encerrada", |e| {
        e["evento"] == "tela_sessao_encerrada" && e["sessao_id"] == sessao_id.as_str()
    })
    .await;
    assert_eq!(ev["motivo"], "companion_nao_permitido");

    no_a.gerente.pausar_rede().await.unwrap();
}

/// Sem protocolo de captura (ex.: GNOME Wayland sem portal), erro claro e nenhuma sessão.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backend_indisponivel_responde_erro_claro() {
    let tela = TelaSimulada::nova(&[("m1", 64, 64)], CINZA);
    tela.definir_indisponivel(true);
    let mut no_a = NoTeste::novo("ind-a", Some(FabricaSimulada::nova(tela)));
    let no_b = NoTeste::novo("ind-b", None);
    no_a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    parear(&mut no_a, &no_b, PapelDispositivo::Par, "B").await;
    no_a.salvar_tela(true, false, &[]);
    let (_c, r) = ClienteTela::abrir(&no_b, no_a.addr(), None).await;
    assert_eq!(codigo_erro(&r), "backend_tela_indisponivel");
    assert!(no_a.gerente.portal_tela().sessoes().is_empty());
    no_a.gerente.pausar_rede().await.unwrap();
}

/// Cota de sessões, frame no sentido errado, teclas/botões soltos ao rebaixar e ao encerrar, `ColarTexto` sem
/// `\n`/`\r` e revogação que corta uma colagem no meio **na hora** (sem esperar a revalidação periódica).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cota_teclas_presas_colar_texto_e_revogacao_imediata() {
    let tela = TelaSimulada::nova(&[("m1", 256, 128)], CINZA);
    let fab = FabricaSimulada::nova(tela.clone());
    // revalidação periódica lenta (30 s): o que derruba aqui é o corte imediato, nunca o tick
    let tempos = TemposTela {
        decaimento_controle: Duration::from_secs(60),
        ociosidade: Duration::from_secs(60),
        reconferir_politica: Duration::from_secs(30),
    };
    let mut no_a = NoTeste::com_tempos("cota-a", Some(fab.clone()), tempos);
    let no_b = NoTeste::novo("cota-b", None);
    let no_c = NoTeste::novo("cota-c", None);
    let criada = no_a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    parear(&mut no_a, &no_b, PapelDispositivo::Par, "B").await;
    parear(&mut no_a, &no_c, PapelDispositivo::Par, "C").await;
    no_a.salvar_tela(true, true, &[]);
    let addr = no_a.addr();
    let id_b = no_a.device_id_de(&no_b.pub_ed25519(&criada.dono_id));
    let portal = Arc::clone(no_a.gerente.portal_tela());

    // 1. cota: uma sessão por dispositivo (a segunda é recusada antes de abrir a captura)
    let (mut cb, r) = ClienteTela::abrir(&no_b, addr, None).await;
    assert!(matches!(r, QuadroTela::Aberta { .. }), "{r:?}");
    cb.quadro().await;
    let capturas = tela.capturas();
    let (_x, r) = ClienteTela::abrir(&no_b, addr, None).await;
    assert_eq!(codigo_erro(&r), "limite_sessoes_tela");
    let (mut cc, r) = ClienteTela::abrir(&no_c, addr, None).await;
    assert!(matches!(r, QuadroTela::Aberta { .. }), "{r:?}");
    assert_eq!(portal.sessoes().len(), 2);
    assert!(tela.capturas() >= capturas);

    // 2. um `Quadro` vindo do cliente (sentido errado) derruba a sessão dele
    cc.enviar(QuadroTela::Quadro { geracao: 1, largura: 10, altura: 10, completo: false, tiles: vec![] }).await;
    let fim = Instant::now() + PRAZO;
    while portal.sessoes().len() != 1 {
        assert!(Instant::now() < fim, "frame no sentido errado derruba a sessão");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 3. teclas e botão presos são soltos ao rebaixar
    let elevar = |n: &str| QuadroTela::ElevarControle { nonce_cliente: n.into(), expira_em: agora_unix() + 60, assinatura_p256_v2: None };
    cb.enviar(elevar("n1")).await;
    assert_eq!(cb.estado().await, (ModoTela::Controlar, None));
    for e in [
        EventoEntradaTela::Tecla { codigo: "ControlLeft".into(), pressionado: true, mods: MOD_CTRL },
        EventoEntradaTela::Tecla { codigo: "KeyC".into(), pressionado: true, mods: MOD_CTRL },
        EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: true, x_norm: 0.2, y_norm: 0.3 },
    ] {
        cb.enviar(QuadroTela::Entrada(e)).await;
    }
    esperar_entradas(&fab, 3).await;
    cb.enviar(QuadroTela::RebaixarVer).await;
    assert_eq!(cb.estado().await, (ModoTela::SomenteVer, Some("pedido_cliente".into())));
    esperar_entradas(&fab, 6).await;
    let soltos: Vec<EventoEntradaTela> = fab.entrada.eventos()[3..].iter().map(|r| r.evento.clone()).collect();
    assert_eq!(
        soltos,
        vec![
            EventoEntradaTela::MouseBotao { botao: BOTAO_ESQUERDO, pressionado: false, x_norm: 0.2, y_norm: 0.3 },
            EventoEntradaTela::Tecla { codigo: "ControlLeft".into(), pressionado: false, mods: 0 },
            EventoEntradaTela::Tecla { codigo: "KeyC".into(), pressionado: false, mods: 0 },
        ]
    );

    // 4. `ColarTexto` com `\n`/`\r`: recusado inteiro, nada digitado
    cb.enviar(elevar("n2")).await;
    assert_eq!(cb.estado().await, (ModoTela::Controlar, None));
    fab.entrada.limpar();
    for texto in ["ls -la\n", "a\rb", "echo\u{0}"] {
        cb.enviar(QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto: texto.into() })).await;
        let q = cb.esperar("erro do colar", |q| matches!(q, QuadroTela::Erro { .. })).await;
        assert_eq!(codigo_erro(&q), "texto_com_controle");
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fab.entrada.eventos().is_empty());
    assert_eq!(fab.entrada.caracteres_digitados(), 0);

    // 5. revogação no meio de uma colagem longa: corta na hora, nada é digitado depois e a tecla presa é solta
    fab.entrada.definir_atraso_por_caractere(Duration::from_millis(2));
    cb.enviar(QuadroTela::Entrada(EventoEntradaTela::Tecla { codigo: "ShiftLeft".into(), pressionado: true, mods: MOD_SHIFT })).await;
    cb.enviar(QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto: "x".repeat(4000) })).await;
    let fim = Instant::now() + PRAZO;
    while fab.entrada.caracteres_digitados() < 20 {
        assert!(Instant::now() < fim, "a colagem começou");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let t0 = Instant::now();
    no_a.gerente.revogar_dispositivo(&id_b, Some("notebook perdido".into())).await.unwrap();
    let n = fab.entrada.caracteres_digitados();
    assert_eq!(cb.encerramento().await, "dispositivo_revogado");
    assert!(t0.elapsed() < Duration::from_secs(5), "revogação derruba na hora (a revalidação é de 30 s): {:?}", t0.elapsed());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let depois = fab.entrada.caracteres_digitados();
    assert!(depois <= n + 1, "nada digitado depois do corte ({n} -> {depois})");
    assert!(depois < 4000, "a colagem foi interrompida");
    let eventos: Vec<EventoEntradaTela> = fab.entrada.eventos().into_iter().map(|r| r.evento).collect();
    assert!(!eventos.iter().any(|e| matches!(e, EventoEntradaTela::ColarTexto { .. })), "colagem não terminou");
    assert!(
        eventos.contains(&EventoEntradaTela::Tecla { codigo: "ShiftLeft".into(), pressionado: false, mods: 0 }),
        "a tecla presa é solta no encerramento: {eventos:?}"
    );
    assert!(portal.sessoes().is_empty());

    no_a.gerente.pausar_rede().await.unwrap();
}

/// Tela do hospedeiro trancada: a sessão cai e nenhuma abre enquanto continuar trancada.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tela_trancada_derruba_e_recusa() {
    let tela = TelaSimulada::nova(&[("m1", 64, 64)], CINZA);
    let mut no_a = NoTeste::novo("tranca-a", Some(FabricaSimulada::nova(tela.clone())));
    let no_b = NoTeste::novo("tranca-b", None);
    no_a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    parear(&mut no_a, &no_b, PapelDispositivo::Par, "B").await;
    no_a.salvar_tela(true, false, &[]);
    let (mut c, r) = ClienteTela::abrir(&no_b, no_a.addr(), None).await;
    assert!(matches!(r, QuadroTela::Aberta { .. }), "{r:?}");
    tela.definir_bloqueada(true);
    assert_eq!(c.encerramento().await, "tela_bloqueada");
    let (_c, r) = ClienteTela::abrir(&no_b, no_a.addr(), None).await;
    assert_eq!(codigo_erro(&r), "tela_bloqueada");
    tela.definir_bloqueada(false);
    let (_c, r) = ClienteTela::abrir(&no_b, no_a.addr(), None).await;
    assert!(matches!(r, QuadroTela::Aberta { .. }), "{r:?}");
    no_a.gerente.pausar_rede().await.unwrap();
}
