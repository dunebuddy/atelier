//! E2E do Companion Android v0.6.0: RPCs de Desktop (hello, listar, explorar, abrir arquivo + chunks P0, plano, Swarm,
//! sinal de atenção), travas de servidor (P1 de dados e `chunk_pedido` genérico bloqueados para o papel `Companion`,
//! kill-switch derrubando streams e transferências) e o verificador ECDSA P-256 `assinatura_permissao_v2`.
//!
//! Rede real mTLS em loopback (`127.0.0.1:0`), pastas temporárias isoladas e `ChaveiroMemoria`. O `chat.db` global do
//! processo mora em um `ATELIER_HOME` temporário (nunca `~/atelier`). O Companion fala por uma conexão mTLS crua
//! (`conectar_par`) mandando e lendo os mesmos quadros JSON que o app Kotlin (`QuadrosRpc.kt`) manda e lê.
#![cfg(feature = "rede")]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use atelier_core::bancada::{self, Bancada, Config};
use atelier_core::cofre;
use atelier_core::conversa::chat::banco as chat_banco;
use atelier_core::conversa::banco as conv_banco;
use atelier_core::db;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::companion_rpc::{
    AssinaturaPermissaoV2Payload, CAPACIDADES_SERVIDOR, bytes_para_assinar_permissao_v2, extrair_ponto_p256,
    verificar_assinatura_permissao_v2,
};
use atelier_core::rede::gerente::{
    AtualizarConfigRede, RedeGerente, ReqEntrarRede, ResultadoEntrarRede,
};
use atelier_core::rede::protocolo_p1::MensagemP1;
use atelier_core::rede::rpc::{AcaoConversaRemota, MensagemRpc, sha256_comando_hex};
use atelier_core::rede::tipos::{CanalTransporte, PapelDispositivo};
use atelier_core::rede::transporte::{ConexaoAutenticada, QuadroTransporte};
use atelier_core::sync::identidade::DeviceLocal;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use uuid::Uuid;

// ---------- infraestrutura isolada ----------

/// `ATELIER_HOME` do processo (o `chat.db` global mora aqui). Criado uma vez, antes de qualquer teste tocar o chat.
fn home_global() -> &'static Path {
    static HOME: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let p = std::env::temp_dir().join(format!("atelier-companion-rpc-e2e-home-{}", Uuid::new_v4()));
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
        let p = std::env::temp_dir().join(format!("atelier-comp-rpc-{nome}-{}", Uuid::new_v4()));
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

struct NoTeste {
    tmp: PastaTemp,
    chaveiro: Arc<ChaveiroMemoria>,
    cfg: Arc<RwLock<Config>>,
    gerente: Arc<RedeGerente>,
    rx_tela: broadcast::Receiver<Value>,
}

impl NoTeste {
    fn novo(nome: &str) -> Self {
        let tmp = PastaTemp::nova(nome);
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let cfg = Arc::new(RwLock::new(Config::default()));
        let (tx_tela, rx_tela) = broadcast::channel(1024);
        let gerente = Arc::new(
            RedeGerente::novo(tmp.path().to_path_buf(), chaveiro.clone(), cfg.clone(), tx_tela)
                .com_loopback_teste(true)
                // a conexão é sempre a que o teste abre: sem rediscagem automática (trocaria a conexão crua do Companion)
                .com_reconexao_automatica_teste(false)
                .com_watcher_habilitado_teste(false),
        );
        Self { tmp, chaveiro, cfg, gerente, rx_tela }
    }

    fn device(&self) -> DeviceLocal {
        DeviceLocal::carregar_ou_criar_em(self.tmp.path()).unwrap()
    }

    fn pub_ed25519(&self, dono_id: &str) -> [u8; 32] {
        self.chaveiro.carregar_anel(dono_id).unwrap().unwrap().device_ed25519_pub()
    }

    fn addr(&self) -> SocketAddr {
        self.gerente.enderecos_ouvintes()[0]
    }

    fn abrir_banco(&self, caminho_bancada: &str) -> Connection {
        db::abrir_com_device(&bancada::banco_da(caminho_bancada), &self.device()).unwrap()
    }
}

fn agora_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

fn criar_bancada_com_item(pasta_atelier: &Path, nome: &str, slug: &str) -> (Bancada, String) {
    let dir = pasta_atelier.join("bancadas").join(slug);
    std::fs::create_dir_all(dir.join("itens")).unwrap();
    let caminho = dir.to_string_lossy().to_string();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    let conn = db::abrir_com_device(&bancada::banco_da(&caminho), &dev).unwrap();
    let tipo_id = db::criar_tipo(&conn, &json!({ "nome": "Nota", "icone": "📝" })).unwrap();
    db::criar_item(&conn, &json!({ "titulo": format!("Base {nome}"), "tipo_id": tipo_id })).unwrap();
    let bancada_id: String = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
        .unwrap();
    (Bancada { nome: nome.to_string(), caminho }, bancada_id)
}

async fn esperar_evento_tela<F: FnMut(&Value) -> bool>(
    rx: &mut broadcast::Receiver<Value>,
    prazo: Duration,
    mut pred: F,
    descricao: &str,
) -> Value {
    tokio::time::timeout(prazo, async {
        loop {
            match rx.recv().await {
                Ok(ev) if pred(&ev) => return ev,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("canal tela fechou aguardando '{descricao}': {e}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timeout ({prazo:?}) aguardando evento de tela: {descricao}"))
}

async fn parear_companion(servidor: &mut NoTeste, cliente: &NoTeste, bancadas: Vec<String>, nome: &str) {
    let dados_qr = servidor
        .gerente
        .iniciar_pareamento(PapelDispositivo::Companion, bancadas)
        .await
        .unwrap();
    let cli_g = Arc::clone(&cliente.gerente);
    let nome = nome.to_string();
    let qr_payload = dados_qr.qr_payload.clone();
    let h = tokio::spawn(async move {
        cli_g
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(qr_payload),
                papel: Some(PapelDispositivo::Companion),
                nome_dispositivo: Some(nome),
                ..Default::default()
            })
            .await
    });
    let ev = esperar_evento_tela(
        &mut servidor.rx_tela,
        Duration::from_secs(10),
        |ev| {
            ev["acao"] == "rede" && ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor"
        },
        "pedido de aprovação de pareamento",
    )
    .await;
    servidor.gerente.confirmar_sas(ev["sessao_id"].as_str().unwrap(), true).unwrap();
    let res = h.await.unwrap().unwrap();
    assert!(matches!(res, ResultadoEntrarRede::Concluido { .. }));
}

// ---------- cliente cru do Companion (mesmos quadros JSON do app) ----------

type Conn = ConexaoAutenticada<tokio_rustls::client::TlsStream<TcpStream>>;

struct Cli {
    conn: Conn,
}

impl Cli {
    async fn abrir(no: &NoTeste, addr: SocketAddr, canal: CanalTransporte) -> Self {
        Self { conn: no.gerente.conectar_par(addr, canal).await.unwrap() }
    }

    async fn enviar(&mut self, v: &Value) {
        eprintln!("[Cli] -> {} {}", v["tipo"], v["caminho_relativo"]);
        self.conn
            .enviar_quadro(&QuadroTransporte::Dados(serde_json::to_vec(v).unwrap()))
            .await
            .unwrap();
    }

    /// Próximo quadro JSON recebido, ou `None` se nada chegar até `prazo`.
    async fn proximo(&mut self, prazo: Duration) -> Option<Value> {
        tokio::time::timeout(prazo, async {
            loop {
                match self.conn.receber_quadro().await {
                    Ok(QuadroTransporte::Dados(b)) => {
                        if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                            return Some(v);
                        }
                    }
                    Ok(_) => continue,
                    Err(e) => {
                        eprintln!("[Cli] conexão encerrada: {e}");
                        return None;
                    }
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    async fn esperar<F: FnMut(&Value) -> bool>(&mut self, prazo: Duration, mut pred: F, desc: &str) -> Value {
        let fim = Instant::now() + prazo;
        loop {
            let resto = fim.saturating_duration_since(Instant::now());
            match self.proximo(resto.max(Duration::from_millis(1))).await {
                Some(v) if pred(&v) => return v,
                Some(_) => continue,
                None => panic!("timeout ({prazo:?}) aguardando quadro: {desc}"),
            }
        }
    }

    /// Envia `req` e devolve a resposta `tipo_resp` com o mesmo `request_uuid`.
    async fn chamar(&mut self, req: Value, tipo_resp: &str) -> Value {
        let ru = req["request_uuid"].clone();
        self.enviar(&req).await;
        let t = tipo_resp.to_string();
        self.esperar(
            Duration::from_secs(10),
            |v| v["tipo"] == t.as_str() && (v.get("request_uuid").is_none() || v["request_uuid"] == ru),
            tipo_resp,
        )
        .await
    }

    /// Junta tudo o que casar com `pred` durante `dur`.
    async fn coletar<F: FnMut(&Value) -> bool>(&mut self, dur: Duration, mut pred: F) -> Vec<Value> {
        let fim = Instant::now() + dur;
        let mut saida = Vec::new();
        loop {
            let resto = fim.saturating_duration_since(Instant::now());
            if resto.is_zero() {
                return saida;
            }
            match self.proximo(resto).await {
                Some(v) if pred(&v) => saida.push(v),
                Some(_) => {}
                None => return saida,
            }
        }
    }
}

async fn aguardar_ate_assinantes(bancada: &str, conversa: i64, esperado: usize) {
    let inicio = Instant::now();
    while atelier_core::conversa::assinantes_remotos(bancada, conversa) != esperado {
        assert!(inicio.elapsed() < Duration::from_secs(5), "assinantes remotos não chegaram a {esperado}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn req_id() -> String {
    Uuid::new_v4().to_string()
}

// ---------- cenário ----------

struct Cenario {
    no_a: NoTeste,
    no_c: NoTeste,
    banc: Bancada,
    bid: String,
    banc_oculta: Bancada,
    bid_oculta: String,
    banc_privada: Bancada,
    bid_privada: String,
    pub_a: [u8; 32],
    dev_a: DeviceLocal,
    cli: Option<Cli>,
}

/// A (Desktop) com 3 bancadas e um Companion pareado com as três; depois a `Oculta` entra em `bancadas_ocultas` e a
/// `Privada` vira "somente local". `raw`: abre a conexão mTLS crua do Companion (senão, só o gerente registrado).
async fn montar(prefixo: &str, raw: bool) -> Cenario {
    let mut no_a = NoTeste::novo(&format!("{prefixo}-a"));
    let (banc, bid) = criar_bancada_com_item(no_a.tmp.path(), "Principal", "principal");
    let (banc_oculta, bid_oculta) = criar_bancada_com_item(no_a.tmp.path(), "Oculta", "oculta");
    let (banc_privada, bid_privada) = criar_bancada_com_item(no_a.tmp.path(), "Privada", "privada");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.bancadas.push(banc.clone());
        cfg.bancadas.push(banc_oculta.clone());
        cfg.bancadas.push(banc_privada.clone());
        cfg.ativa = Some(banc.caminho.clone());
    }
    let no_c = NoTeste::novo(&format!("{prefixo}-c"));
    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    parear_companion(
        &mut no_a,
        &no_c,
        vec![bid.clone(), bid_oculta.clone(), bid_privada.clone()],
        "Android Companion",
    )
    .await;

    // depois do pareamento: uma bancada some da rede e outra vira privada
    no_a.cfg.write().unwrap().preferencias.rede.bancadas_ocultas = vec![bid_oculta.clone()];
    no_a.abrir_banco(&banc_privada.caminho)
        .execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('rede_somente_local', '1')
             ON CONFLICT(chave) DO UPDATE SET valor = '1'",
            [],
        )
        .unwrap();

    let pub_a = no_a.pub_ed25519(&criada.dono_id);
    let dev_a = no_a.device();
    let cli = if raw {
        Some(Cli::abrir(&no_c, no_a.addr(), CanalTransporte::Urgente).await)
    } else {
        no_c.gerente
            .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
            .await
            .unwrap();
        None
    };
    Cenario { no_a, no_c, banc, bid, banc_oculta, bid_oculta, banc_privada, bid_privada, pub_a, dev_a, cli }
}

impl Cenario {
    fn cli(&mut self) -> &mut Cli {
        self.cli.as_mut().expect("cenário sem conexão crua")
    }

    /// Conversa sob mandato de A (Bastão local, geração 1) com `eventos`. Devolve `(id, uuid)`.
    fn conversa(&self, banc: &Bancada, titulo: &str, eventos: &[Value]) -> (i64, String) {
        self.conversa_de(banc, titulo, &self.dev_a.device_id, eventos)
    }

    fn conversa_de(&self, banc: &Bancada, titulo: &str, mandatario: &str, eventos: &[Value]) -> (i64, String) {
        let conn = self.no_a.abrir_banco(&banc.caminho);
        let cid = conv_banco::criar(&conn, None, "claude", Some(&banc.caminho), titulo, &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn, cid, mandatario, 1, &self.dev_a.os, false).unwrap();
        for (i, ev) in eventos.iter().enumerate() {
            conv_banco::gravar_evento(&conn, cid, i, ev).unwrap();
        }
        let uuid = conv_banco::uuid_da_conversa(&conn, cid).unwrap();
        (cid, uuid)
    }

    async fn encerrar(self) {
        self.no_a.gerente.pausar_rede().await.unwrap();
        self.no_c.gerente.pausar_rede().await.unwrap();
    }
}

fn pergunta(titulo: &str) -> Value {
    json!({ "tipo": "pergunta", "titulo": titulo, "resposta": null, "hora": db::agora() })
}

fn sha256_hex(dados: &[u8]) -> String {
    Sha256::digest(dados).iter().map(|b| format!("{b:02x}")).collect()
}

// ---------- P-256 real (ring) ----------

const PREFIXO_SPKI_P256: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
    0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

fn nova_chave_p256() -> (EcdsaKeyPair, Vec<u8>) {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let mut spki = PREFIXO_SPKI_P256.to_vec();
    spki.extend_from_slice(kp.public_key().as_ref());
    (kp, spki)
}

/// Reimplementação independente do `AssinaturaPermissaoV2.bytesCanonicos` do app (Kotlin).
fn bytes_canonicos_kotlin(
    request_uuid: &str,
    conversa_uuid: &str,
    permissao_id: i64,
    opcao: &str,
    sha256_comando: &str,
    expira_em: i64,
) -> Vec<u8> {
    fn texto(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u32).to_be_bytes());
        buf.extend_from_slice(s.as_bytes());
    }
    let mut b = b"atelier-permissao-v2\0".to_vec();
    texto(&mut b, request_uuid);
    texto(&mut b, conversa_uuid);
    b.extend_from_slice(&permissao_id.to_be_bytes());
    texto(&mut b, opcao);
    texto(&mut b, &sha256_comando.to_lowercase());
    b.extend_from_slice(&expira_em.to_be_bytes());
    b
}

fn assinar_v2(
    kp: &EcdsaKeyPair,
    spki: Option<&[u8]>,
    request_uuid: &str,
    conversa_uuid: &str,
    permissao_id: i64,
    opcao: &str,
    sha: &str,
    expira_em: i64,
) -> AssinaturaPermissaoV2Payload {
    let msg = bytes_canonicos_kotlin(request_uuid, conversa_uuid, permissao_id, opcao, sha, expira_em);
    let sig = kp.sign(&SystemRandom::new(), &msg).unwrap();
    AssinaturaPermissaoV2Payload {
        algoritmo: "ecdsa_p256_sha256".into(),
        assinatura_der_b64: sig.as_ref().to_vec(),
        chave_pub_spki_b64: spki.map(<[u8]>::to_vec),
    }
}

// ============================================================================================================
// 1. hello negocia; P1 de bancada/cofre/chat e `chunk_pedido` genérico bloqueados para o Companion
// ============================================================================================================

#[tokio::test]
async fn e2e_1_hello_negocia_e_p1_de_dados_e_chunk_generico_bloqueados() {
    let mut c = montar("e1", true).await;
    let bid = c.bid.clone();
    let dev_id = c.dev_a.device_id.clone();

    let r = c
        .cli()
        .chamar(
            json!({ "tipo": "companion_hello", "request_uuid": req_id(), "protocolo_versao": 1,
                    "app_versao": "0.6.0", "device_id": "dev-android", "bancadas_solicitadas": [bid] }),
            "companion_hello_resp",
        )
        .await;
    // o hello do app não leva `request_uuid` no contrato Kotlin; a resposta também não precisa dele
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(r["versao"], json!(1));
    assert_eq!(r["mandatario_device_id"], json!(dev_id));
    let caps: Vec<&str> = r["capacidades"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(caps, CAPACIDADES_SERVIDOR.to_vec());
    assert_eq!(
        caps,
        ["conversa_listar", "conversa_explorar", "conversa_arquivo_p0", "conversa_plano", "swarm_leitura", "sinal_atencao", "permissao_p256_v2"]
    );
    let aut: Vec<&str> = r["bancadas_autorizadas"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(aut.contains(&c.bid.as_str()), "bancada visível deve constar: {aut:?}");
    assert!(!aut.contains(&c.bid_oculta.as_str()), "bancada oculta não pode constar");
    assert!(!aut.contains(&c.bid_privada.as_str()), "bancada privada não pode constar");
    assert!(r["servidor_unix"].as_i64().unwrap() > 1_600_000_000);

    // versão de protocolo desconhecida é recusada
    let r = c
        .cli()
        .chamar(
            json!({ "tipo": "companion_hello", "request_uuid": req_id(), "protocolo_versao": 99,
                    "app_versao": "9", "device_id": "x", "bancadas_solicitadas": [] }),
            "companion_hello_resp",
        )
        .await;
    assert_eq!(r["ok"], json!(false));
    assert!(r["erro"].as_str().unwrap().contains("protocolo_versao"), "{r}");

    // P1 de dados, nos dois sentidos de quadro: cada um recebe `ErroControle` e nada é aplicado/servido
    let quadros_p1 = vec![
        serde_json::to_value(MensagemP1::WatermarksPedido {
            bancada_id: bid.clone(),
            meu_max_seq_local: 0,
            meu_ultimo_hlc: String::new(),
            poda_epoca: 1,
            poda_cutoff_hlc: String::new(),
            encarnacao_id: String::new(),
        })
        .unwrap(),
        json!({ "tipo": "watermarks_resposta", "bancada_id": bid, "seq_alvo_congelado": 0,
                "ultimo_seq_que_tenho_de_ti": 0, "poda_epoca": 1, "poda_cutoff_hlc": "", "precisa_rebase": false }),
        json!({ "tipo": "sync_ops_lote", "bancada_id": bid, "chave_versao": 1, "seq_inicio": 1, "seq_fim": 1,
                "mais_disponiveis": false, "ops": [] }),
        json!({ "tipo": "cofre_watermarks_pedido", "bancada_id": bid, "meu_max_seq_local": 0,
                "meu_ultimo_hlc": "", "poda_epoca": 1, "poda_cutoff_hlc": "" }),
        json!({ "tipo": "cofre_ops_lote", "bancada_id": bid, "chave_versao": 1, "seq_inicio": 1, "seq_fim": 1,
                "mais_disponiveis": false, "ops": [] }),
        json!({ "tipo": "chat_watermarks_pedido", "canal_uuid": Uuid::new_v4().to_string(),
                "meu_max_seq_local": 0, "meu_ultimo_hlc": "", "poda_epoca": 1, "poda_cutoff_hlc": "" }),
        json!({ "tipo": "chat_ops_lote", "canal_uuid": Uuid::new_v4().to_string(), "chave_versao": 1,
                "seq_inicio": 1, "seq_fim": 1, "mais_disponiveis": false, "ops": [] }),
    ];
    for q in quadros_p1 {
        let tipo = q["tipo"].as_str().unwrap().to_string();
        c.cli().enviar(&q).await;
        let erro = c
            .cli()
            .esperar(
                Duration::from_secs(5),
                |v| v["tipo"] == "erro_controle",
                &format!("ErroControle para {tipo}"),
            )
            .await;
        assert!(
            erro["mensagem"].as_str().unwrap().to_lowercase().contains("não está autorizado"),
            "{tipo}: {erro}"
        );
    }

    // `chunk_pedido` genérico no canal_carga: negado (`nao_autorizado`), sem um byte de dado
    let mut carga = Cli::abrir(&c.no_c, c.no_a.addr(), CanalTransporte::Carga).await;
    carga
        .enviar(&json!({ "tipo": "chunk_pedido", "pedido_id": 7, "bancada_id": c.bid, "arquivo_uuid": Uuid::new_v4().to_string(),
                         "caminho_relativo": "itens/x.md", "sha256_total": "00".repeat(32), "indice_chunk": 0, "chave_versao": 1 }))
        .await;
    let resp = carga.esperar(Duration::from_secs(5), |v| v["tipo"] == "chunk_resposta", "ChunkResposta negada").await;
    assert_eq!(resp["erro"], json!("nao_autorizado"), "{resp}");
    assert_eq!(resp["total_chunks"], json!(0));
    assert!(resp["dados_cifrados"].as_str().is_none_or(str::is_empty));

    // o que o Companion NÃO ganhou: nenhum item da bancada chegou a ele
    assert!(c.no_c.cfg.read().unwrap().bancadas.is_empty() || c.no_c.cfg.read().unwrap().bancadas.iter().all(|b| {
        let conn = c.no_c.abrir_banco(&b.caminho);
        db::listar_itens(&conn, &db::Filtro::default()).unwrap().is_empty()
    }));
    c.encerrar().await;
}

// ============================================================================================================
// 2. listar: prioriza pendências, nunca vaza bancada oculta/privada nem conversa de outro mandatário
// ============================================================================================================

#[tokio::test]
async fn e2e_2_listar_prioriza_pendencias_e_nao_vaza_oculta_privada() {
    let mut c = montar("e2", true).await;
    let (id_x, uuid_x) = c.conversa(&c.banc.clone(), "Com pendência", &[pergunta("Qual cor?")]);
    let (_, uuid_y) = c.conversa(&c.banc.clone(), "Sem pendência", &[]);
    let (_, uuid_z) = c.conversa_de(&c.banc.clone(), "De outro PC", "outro-pc", &[pergunta("não é meu")]);
    let (_, uuid_oculta) = c.conversa(&c.banc_oculta.clone(), "Conversa da oculta", &[pergunta("segredo?")]);
    let (_, uuid_priv) = c.conversa(&c.banc_privada.clone(), "Conversa da privada", &[]);

    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let lista = r["conversas"].as_array().unwrap();
    let uuids: Vec<&str> = lista.iter().map(|x| x["conversa_uuid"].as_str().unwrap()).collect();
    assert_eq!(uuids.first().copied(), Some(uuid_x.as_str()), "a com pendência vem primeiro: {uuids:?}");
    assert!(uuids.contains(&uuid_y.as_str()));
    for proibida in [&uuid_z, &uuid_oculta, &uuid_priv] {
        assert!(!uuids.contains(&proibida.as_str()), "vazou {proibida}");
    }
    assert_eq!(lista[0]["pendencias"], json!(1));
    assert_eq!(lista[0]["mandatario_device_id"], json!(c.dev_a.device_id));
    assert_eq!(lista[0]["mandatario_geracao"], json!(1));
    assert_eq!(lista[0]["capacidades"]["enviar"], json!(false), "sem opt-in local o Companion não envia");
    assert_eq!(lista[0]["capacidades"]["permissao"], json!(false));
    assert_eq!(lista[0]["tem_workspace"], json!(false));

    // opt-in local por conversa liga `enviar`/`permissao`
    c.no_a.gerente.definir_companion_optin(&c.banc.caminho, id_x, true).unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    assert_eq!(r["conversas"][0]["capacidades"]["enviar"], json!(true));

    // paginação (limite 1 → próximo deslocamento; a segunda página fecha)
    let bid = c.bid.clone();
    let p1 = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid, "limite": 1 }), "conversa_listar_resp")
        .await;
    assert_eq!(p1["conversas"].as_array().unwrap().len(), 1);
    assert_eq!(p1["proximo_deslocamento"], json!(1));
    let bid = c.bid.clone();
    let p2 = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid, "limite": 1, "deslocamento": 1 }), "conversa_listar_resp")
        .await;
    assert_eq!(p2["conversas"][0]["conversa_uuid"], json!(uuid_y));
    assert!(p2["proximo_deslocamento"].is_null());
    // limite acima do teto é aparado (100) e não quebra
    let bid = c.bid.clone();
    let p3 = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid, "limite": 100000 }), "conversa_listar_resp")
        .await;
    assert_eq!(p3["ok"], json!(true));

    // bancada oculta, privada e desconhecida: recusadas, sem listar nada
    for alvo in [c.bid_oculta.clone(), c.bid_privada.clone(), "bancada-que-nao-existe".to_string()] {
        let r = c
            .cli()
            .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": alvo }), "conversa_listar_resp")
            .await;
        assert_eq!(r["ok"], json!(false), "{alvo}: {r}");
        assert!(r["conversas"].as_array().is_none_or(Vec::is_empty));
        assert!(r["erro"].as_str().is_some_and(|e| !e.is_empty()));
    }
    c.encerrar().await;
}

// ============================================================================================================
// 3. explorar: `entrada_id` opaco, recusa de cofre.db, .atelier-versoes, symlink e traversal
// ============================================================================================================

/// Monta o workspace `conversas/<uuid>/` da conversa com arquivos legítimos e todas as armadilhas.
fn montar_workspace(banc: &Bancada, uuid: &str) -> PathBuf {
    let ws = Path::new(&banc.caminho).join("conversas").join(uuid);
    std::fs::create_dir_all(ws.join("sub")).unwrap();
    std::fs::write(ws.join("nota.txt"), b"conteudo autorizado do anexo").unwrap();
    std::fs::write(ws.join("sub").join("dentro.md"), b"# dentro\n").unwrap();
    // armadilhas que nunca podem aparecer nem abrir
    std::fs::write(ws.join("cofre.db"), b"SQLite format 3\0SEGREDO-DO-COFRE").unwrap();
    std::fs::write(ws.join("cofre.db-wal"), b"wal").unwrap();
    for pasta in [".atelier-versoes", ".atelier-quarentena", ".git", "node_modules", "target"] {
        std::fs::create_dir_all(ws.join(pasta)).unwrap();
        std::fs::write(ws.join(pasta).join("x"), b"proibido").unwrap();
    }
    ws
}

#[tokio::test]
async fn e2e_3_explorar_com_entrada_id_e_recusas_de_seguranca() {
    let mut c = montar("e3", true).await;
    let (_, uuid) = c.conversa(&c.banc.clone(), "Com workspace", &[]);
    let (_, uuid_sem) = c.conversa(&c.banc.clone(), "Sem workspace", &[]);
    let ws = montar_workspace(&c.banc, &uuid);

    let fora = c.no_a.tmp.path().join("fora-da-bancada");
    std::fs::create_dir_all(&fora).unwrap();
    std::fs::write(fora.join("segredo.txt"), b"fora").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&fora, ws.join("link")).unwrap();
        std::os::unix::fs::symlink(fora.join("segredo.txt"), ws.join("link_arq")).unwrap();
    }

    let bid = c.bid.clone();
    let explorar = async |c: &mut Cenario, conv: &str, caminho: &str, entrada: Option<&str>| -> Value {
        let mut req = json!({ "tipo": "conversa_explorar_req", "request_uuid": req_id(), "bancada_id": bid,
                              "conversa_uuid": conv, "caminho_relativo": caminho });
        if let Some(e) = entrada {
            req["entrada_id"] = json!(e);
        }
        c.cli().chamar(req, "conversa_explorar_resp").await
    };

    // raiz: só o legítimo, com `entrada_id` opaco; nada de cofre/.atelier-*/.git/node_modules/target/links
    let r = explorar(&mut c, &uuid, "", None).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let nomes: Vec<&str> = r["entradas"].as_array().unwrap().iter().map(|e| e["caminho"].as_str().unwrap()).collect();
    assert_eq!(nomes, vec!["sub", "nota.txt"], "pastas primeiro, só o permitido: {nomes:?}");
    let sub = &r["entradas"][0];
    assert_eq!(sub["pasta"], json!(true));
    let eid_sub = sub["entrada_id"].as_str().unwrap().to_string();
    assert!(eid_sub.len() >= 16 && !eid_sub.contains("sub"), "o id é opaco: {eid_sub}");
    assert_eq!(r["entradas"][1]["tamanho"], json!("28 B"));

    // descer por `entrada_id` (sem repetir caminho)
    let r = explorar(&mut c, &uuid, "", Some(&eid_sub)).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(r["entradas"][0]["caminho"], json!("sub/dentro.md"));
    // `entrada_id` preso à conversa: outra conversa recusa
    let r = explorar(&mut c, &uuid_sem, "", Some(&eid_sub)).await;
    assert_eq!(r["ok"], json!(false), "{r}");
    // `entrada_id` inventado
    let r = explorar(&mut c, &uuid, "", Some("00000000000000000000000000000000")).await;
    assert_eq!(r["ok"], json!(false));

    // conversa sem pasta de trabalho: erro tipado
    let r = explorar(&mut c, &uuid_sem, "", None).await;
    assert_eq!(r["ok"], json!(false));
    assert_eq!(r["codigo"], json!("workspace_indisponivel"), "{r}");

    // caminhos proibidos: todos recusados
    let proibidos = [
        ".", "..", "../cofre.db", "sub/../../cofre.db", "cofre.db", "cofre.db-wal", ".atelier-versoes",
        ".atelier-versoes/x", ".atelier-quarentena", ".git", ".git/x", "node_modules", "target", "link",
        "link/segredo.txt", "link_arq", "/etc/passwd", "C:\\Windows", "C:/Windows", "\\\\srv\\share\\x",
        "nota.txt:ads", "sub/..\\..\\cofre.db",
    ];
    for p in proibidos {
        let r = explorar(&mut c, &uuid, p, None).await;
        assert_eq!(r["ok"], json!(false), "explorar '{p}' deveria falhar: {r}");
        assert!(r["entradas"].as_array().is_none_or(Vec::is_empty), "'{p}' vazou entradas");
    }
    c.encerrar().await;
}

// ============================================================================================================
// 4. abrir arquivo + chunks P0: sha256, dono da sessão, kill-switch e revalidação a cada chunk
// ============================================================================================================

fn pedir_chunk(tid: &str, i: u64) -> Value {
    json!({ "tipo": "conversa_arquivo_chunk_pedido", "request_uuid": req_id(), "transferencia_id": tid, "indice": i })
}

#[tokio::test]
async fn e2e_4_abrir_arquivo_chunks_sha256_dono_e_kill_switch() {
    let mut c = montar("e4", true).await;
    let (_, uuid) = c.conversa(&c.banc.clone(), "Arquivos", &[]);
    let ws = montar_workspace(&c.banc, &uuid);
    // 1,3 MB pseudoaleatórios (3 chunks de 512 KiB) e um binário pequeno
    let mut grande = Vec::with_capacity(1_300_000);
    let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
    while grande.len() < 1_300_000 {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        grande.push((s >> 24) as u8);
    }
    std::fs::write(ws.join("grande.bin"), &grande).unwrap();
    std::fs::write(ws.join("pequeno.bin"), [0u8, 159, 146, 150, 255]).unwrap();

    let bid = c.bid.clone();
    let abrir = |caminho: &str| {
        json!({ "tipo": "conversa_arquivo_abrir_req", "request_uuid": req_id(), "bancada_id": bid,
                "conversa_uuid": uuid, "caminho_relativo": caminho, "incluir_diff": true })
    };

    // texto pequeno: conteúdo inline (contrato do app) + transferência P0
    let r = c.cli().chamar(abrir("nota.txt"), "conversa_arquivo_abrir_resp").await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(r["conteudo"], json!("conteudo autorizado do anexo"));
    assert_eq!(r["caminho_relativo"], json!("nota.txt"));
    assert_eq!(r["tamanho"], json!("28 B"));
    assert!(r["transferencia_id"].as_str().is_some());
    // binário pequeno: `dados_b64`
    let r = c.cli().chamar(abrir("pequeno.bin"), "conversa_arquivo_abrir_resp").await;
    assert_eq!(B64.decode(r["dados_b64"].as_str().unwrap()).unwrap(), vec![0u8, 159, 146, 150, 255]);
    assert!(r["conteudo"].is_null());

    // grande: sem inline; baixa por chunks e confere o SHA-256 total e o de cada chunk
    let r = c.cli().chamar(abrir("grande.bin"), "conversa_arquivo_abrir_resp").await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert!(r["conteudo"].is_null() && r["dados_b64"].is_null(), "grande demais para inline");
    let tid = r["transferencia_id"].as_str().unwrap().to_string();
    assert_eq!(r["tamanho_bytes"], json!(1_300_000));
    assert_eq!(r["tamanho_chunk"], json!(512 * 1024));
    assert_eq!(r["total_chunks"], json!(3));
    assert!(r["expira_em"].as_i64().unwrap() > agora_unix());
    let sha_anunciado = r["sha256"].as_str().unwrap().to_string();
    assert_eq!(sha_anunciado, sha256_hex(&grande));
    let mut montado = Vec::new();
    for i in 0..3u64 {
        let ch = c.cli().chamar(pedir_chunk(&tid, i), "conversa_arquivo_chunk_resp").await;
        assert_eq!(ch["ok"], json!(true), "{ch}");
        assert_eq!(ch["indice"], json!(i));
        assert_eq!(ch["total_chunks"], json!(3));
        let dados = B64.decode(ch["dados_b64"].as_str().unwrap()).unwrap();
        assert_eq!(ch["sha256_chunk"], json!(sha256_hex(&dados)));
        montado.extend_from_slice(&dados);
    }
    assert_eq!(montado.len(), 1_300_000);
    assert_eq!(sha256_hex(&montado), sha_anunciado, "SHA-256 do arquivo remontado");
    assert_eq!(montado, grande);
    // índice fora do arquivo
    let ch = c.cli().chamar(pedir_chunk(&tid, 3), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ch["ok"], json!(false));
    // `transferencia_id` desconhecido
    let ch = c.cli().chamar(pedir_chunk("inexistente", 0), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ch["ok"], json!(false));
    assert!(ch["dados_b64"].is_null());

    // caminhos proibidos nunca abrem (nem devolvem conteúdo)
    for p in ["cofre.db", "../cofre.db", ".atelier-versoes/x", ".git/x", "target/x", "/etc/passwd", "sub", ""] {
        let r = c.cli().chamar(abrir(p), "conversa_arquivo_abrir_resp").await;
        assert_eq!(r["ok"], json!(false), "abrir '{p}' deveria falhar: {r}");
        assert!(r["conteudo"].is_null() && r["dados_b64"].is_null() && r["transferencia_id"].is_null(), "'{p}' vazou");
    }
    // `.git` e cofre não vazam nem pelo conteúdo da resposta de erro
    assert!(!serde_json::to_string(&c.cli().chamar(abrir("cofre.db"), "conversa_arquivo_abrir_resp").await)
        .unwrap()
        .contains("SEGREDO-DO-COFRE"));

    // arquivo que muda durante a transferência: revalidado a cada chunk
    std::fs::write(ws.join("muda.bin"), vec![7u8; 700_000]).unwrap();
    let r = c.cli().chamar(abrir("muda.bin"), "conversa_arquivo_abrir_resp").await;
    let tid_muda = r["transferencia_id"].as_str().unwrap().to_string();
    let ok0 = c.cli().chamar(pedir_chunk(&tid_muda, 0), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ok0["ok"], json!(true));
    std::fs::write(ws.join("muda.bin"), vec![9u8; 700_001]).unwrap();
    let ruim = c.cli().chamar(pedir_chunk(&tid_muda, 1), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ruim["ok"], json!(false), "{ruim}");

    // OUTRO dispositivo não usa o `transferencia_id` do primeiro
    let r = c.cli().chamar(abrir("grande.bin"), "conversa_arquivo_abrir_resp").await;
    let tid2 = r["transferencia_id"].as_str().unwrap().to_string();
    let mut c2 = NoTeste::novo("e4-c2");
    parear_companion(&mut c.no_a, &c2, vec![c.bid.clone()], "Segundo Android").await;
    let mut cli2 = Cli::abrir(&c2, c.no_a.addr(), CanalTransporte::Urgente).await;
    let ch = cli2.chamar(pedir_chunk(&tid2, 0), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ch["ok"], json!(false), "outro dispositivo não pode ler a transferência: {ch}");
    assert!(ch["dados_b64"].is_null());
    drop(cli2);
    // parear/conectar outro dispositivo muda o catálogo e a conexão do primeiro é trocada: reabre a dele
    c.cli = Some(Cli::abrir(&c.no_c, c.no_a.addr(), CanalTransporte::Urgente).await);
    let _ = &mut c2;

    // KILL-SWITCH: derruba a transferência em andamento e nega novos RPCs/aberturas
    let ok = c.cli().chamar(pedir_chunk(&tid2, 0), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ok["ok"], json!(true), "antes do kill-switch o dono lê: {ok}");
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    let ch = c.cli().chamar(pedir_chunk(&tid2, 1), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ch["ok"], json!(false), "kill-switch derruba a transferência: {ch}");
    assert!(ch["dados_b64"].is_null());
    let r = c.cli().chamar(abrir("nota.txt"), "conversa_arquivo_abrir_resp").await;
    assert_eq!(r["ok"], json!(false), "kill-switch nega novas aberturas: {r}");
    assert!(r["conteudo"].is_null());
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    assert_eq!(r["ok"], json!(false));
    let r = c
        .cli()
        .chamar(json!({ "tipo": "companion_hello", "request_uuid": req_id(), "protocolo_versao": 1, "app_versao": "0.6.0",
                        "device_id": "d", "bancadas_solicitadas": [] }), "companion_hello_resp")
        .await;
    assert_eq!(r["ok"], json!(false));

    // desligado o kill-switch, volta ao normal (e a transferência derrubada continua derrubada)
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(false), ..Default::default() })
        .await
        .unwrap();
    let ch = c.cli().chamar(pedir_chunk(&tid2, 1), "conversa_arquivo_chunk_resp").await;
    assert_eq!(ch["ok"], json!(false), "a transferência derrubada não ressuscita: {ch}");
    let r = c.cli().chamar(abrir("nota.txt"), "conversa_arquivo_abrir_resp").await;
    assert_eq!(r["ok"], json!(true), "{r}");
    c.encerrar().await;
}

// ============================================================================================================
// 5. plano e Swarm (listar/ler/responder) sem `privado_local`
// ============================================================================================================

#[tokio::test]
async fn e2e_5_plano_e_swarm_sem_canal_privado() {
    let mut c = montar("e5", true).await;
    let (cid, uuid) = c.conversa(&c.banc.clone(), "Com plano", &[]);
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        let mut linha = conv_banco::ler(&conn, cid).unwrap();
        linha.estado["plano"] = json!({ "itens": [
            { "texto": "Ler o código", "estado": "completed" },
            { "texto": "Escrever o teste", "estado": "in_progress" },
            { "texto": "Publicar", "estado": "pending" },
        ]});
        conv_banco::gravar(&conn, &linha).unwrap();
        conn.execute(
            "INSERT INTO conversa_tarefas (pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, estado, criada_em)
             VALUES (?1, ?1, 'Revisar diff', 'revise', 'codex', 'm', '/tmp', 'esperando', '2026-01-01')",
            [cid],
        )
        .unwrap();
    }
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_plano_req", "request_uuid": req_id(), "bancada_id": bid, "conversa_uuid": uuid }), "conversa_plano_resp")
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let plano = r["plano"].as_array().unwrap();
    assert_eq!(plano.len(), 3);
    assert_eq!((plano[0]["concluido"].clone(), plano[0]["atual"].clone()), (json!(true), json!(false)));
    assert_eq!((plano[1]["concluido"].clone(), plano[1]["atual"].clone()), (json!(false), json!(true)));
    assert_eq!(plano[2]["titulo"], json!("Publicar"));
    assert_eq!(r["tarefas"][0]["titulo"], json!("Revisar diff"));
    assert_eq!(r["tarefas"][0]["responsavel"], json!("codex"));
    assert_eq!(r["tarefas"][0]["espera_externa"], json!(true));
    // conversa de outro PC / inexistente
    let (_, uuid_z) = c.conversa_de(&c.banc.clone(), "Alheia", "outro-pc", &[]);
    for u in [uuid_z.as_str(), "nao-existe"] {
        let bid = c.bid.clone();
        let r = c
            .cli()
            .chamar(json!({ "tipo": "conversa_plano_req", "request_uuid": req_id(), "bancada_id": bid, "conversa_uuid": u }), "conversa_plano_resp")
            .await;
        assert_eq!(r["ok"], json!(false), "{u}: {r}");
        assert!(r["plano"].as_array().is_none_or(Vec::is_empty));
    }

    // ---- Swarm: chat.db global (ATELIER_HOME temporário) ----
    let (cid_p, _) = c.conversa(&c.banc.clone(), "Agente da Principal", &[]);
    let (cid_q, _) = c.conversa(&c.banc_privada.clone(), "Agente da Privada", &[]);
    let (ag_p, ag_q) = {
        let conn_p = c.no_a.abrir_banco(&c.banc.caminho);
        let conn_q = c.no_a.abrir_banco(&c.banc_privada.caminho);
        let lp = conv_banco::ler(&conn_p, cid_p).unwrap();
        let lq = conv_banco::ler(&conn_q, cid_q).unwrap();
        chat_banco::com(|ch| {
            let p = chat_banco::registrar(ch, &c.banc.caminho, &lp)?;
            let q = chat_banco::registrar(ch, &c.banc_privada.caminho, &lq)?;
            Ok((p, q))
        })
        .unwrap()
    };
    let (canal_pub, canal_priv, canal_misto, msg_ajuda) = chat_banco::com(|ch| {
        let mk = |nome: &str| -> atelier_core::db::Res<i64> {
            ch.execute("INSERT INTO canais (especie, nome, criado_em) VALUES ('canal', ?1, '2026-01-01')", [nome])?;
            Ok(ch.last_insert_rowid())
        };
        let pub_ = mk("Revisão")?;
        chat_banco::entrar(ch, pub_, ag_p.id)?;
        chat_banco::dizer(ch, pub_, "fala", Some(ag_p.id), "Começando a revisão")?;
        let ajuda = chat_banco::dizer(ch, pub_, "ajuda", Some(ag_p.id), "Posso apagar a pasta build?")?;
        let priv_ = mk("Segredo")?;
        chat_banco::entrar(ch, priv_, ag_q.id)?;
        chat_banco::dizer(ch, priv_, "ajuda", Some(ag_q.id), "ajuda privada")?;
        let misto = mk("Misto")?;
        chat_banco::entrar(ch, misto, ag_p.id)?;
        chat_banco::entrar(ch, misto, ag_q.id)?;
        chat_banco::dizer(ch, misto, "fala", Some(ag_q.id), "texto do agente privado no canal misto")?;
        Ok((pub_, priv_, misto, ajuda))
    })
    .unwrap();
    let uuid_canal = |id: i64| -> String {
        chat_banco::com(|ch| Ok(ch.query_row("SELECT uuid FROM canais WHERE id = ?1", [id], |r| r.get::<_, String>(0))?)).unwrap()
    };
    let (u_pub, u_priv, u_misto) = (uuid_canal(canal_pub), uuid_canal(canal_priv), uuid_canal(canal_misto));
    assert!(!u_pub.is_empty());

    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "swarm_canais_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "swarm_canais_listar_resp")
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let ids: Vec<&str> = r["canais"].as_array().unwrap().iter().map(|k| k["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&u_pub.as_str()), "canal público visível: {ids:?}");
    assert!(!ids.contains(&u_priv.as_str()), "canal só de bancada privada nunca aparece");
    assert!(!ids.contains(&u_misto.as_str()), "canal com membro de bancada privada nunca aparece");
    let nomes: Vec<&str> = r["canais"].as_array().unwrap().iter().map(|k| k["nome"].as_str().unwrap()).collect();
    assert!(nomes.contains(&"Revisão") && !nomes.contains(&"Segredo") && !nomes.contains(&"Misto"), "{nomes:?}");

    // ler: o canal público; o privado/misto/inexistente são recusados e não vazam texto
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "swarm_canal_ler_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_pub }), "swarm_canal_ler_resp")
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let msgs = r["mensagens"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1]["ajuda"], json!(true));
    assert_eq!(msgs[1]["texto"], json!("Posso apagar a pasta build?"));
    let seq0 = msgs[0]["seq"].as_i64().unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "swarm_canal_ler_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_pub, "apos_seq": seq0 }), "swarm_canal_ler_resp")
        .await;
    assert_eq!(r["mensagens"].as_array().unwrap().len(), 1, "apos_seq pagina");
    for proibido in [u_priv.clone(), u_misto.clone(), "canal-inexistente".to_string()] {
        let bid = c.bid.clone();
        let r = c
            .cli()
            .chamar(json!({ "tipo": "swarm_canal_ler_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": proibido }), "swarm_canal_ler_resp")
            .await;
        assert_eq!(r["ok"], json!(false), "{proibido}: {r}");
        assert!(r["mensagens"].as_array().is_none_or(Vec::is_empty));
        assert!(!r.to_string().contains("texto do agente privado") && !r.to_string().contains("ajuda privada"));
    }

    // responder: respeita o canal visível, não aceita o privado, é idempotente por `request_uuid`
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "swarm_canal_responder_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_priv, "texto": "sim" }), "swarm_canal_responder_resp")
        .await;
    assert_eq!(r["ok"], json!(false), "{r}");
    let ru = req_id();
    let bid = c.bid.clone();
    let req = json!({ "tipo": "swarm_canal_responder_req", "request_uuid": ru, "bancada_id": bid, "canal_id": u_pub, "texto": "Pode, mas só a build/" });
    let r1 = c.cli().chamar(req.clone(), "swarm_canal_responder_resp").await;
    assert_eq!(r1["ok"], json!(true), "{r1}");
    assert_eq!(r1["duplicata"], json!(false));
    let r2 = c.cli().chamar(req, "swarm_canal_responder_resp").await;
    assert_eq!(r2["ok"], json!(true));
    assert_eq!(r2["duplicata"], json!(true), "mesma request_uuid não responde de novo");
    let resposta_do_paulo: i64 = chat_banco::com(|ch| {
        Ok(ch.query_row(
            "SELECT COUNT(*) FROM mensagens WHERE canal = ?1 AND autor IS NULL AND texto = 'Pode, mas só a build/'",
            [canal_pub],
            |r| r.get(0),
        )?)
    })
    .unwrap();
    assert_eq!(resposta_do_paulo, 1, "uma única resposta gravada");
    let ajuda_resolvida: Option<i64> = chat_banco::com(|ch| {
        Ok(ch.query_row("SELECT resposta FROM mensagens WHERE id = ?1", [msg_ajuda], |r| r.get(0))?)
    })
    .unwrap();
    assert!(ajuda_resolvida.is_some(), "o pedido de ajuda foi respondido");
    // sem pedido aberto: recusa
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "swarm_canal_responder_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_pub, "texto": "outra" }), "swarm_canal_responder_resp")
        .await;
    assert_eq!(r["ok"], json!(false));

    // kill-switch também nega o Swarm
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "swarm_canais_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "swarm_canais_listar_resp")
        .await;
    assert_eq!(r["ok"], json!(false));
    c.encerrar().await;
}

// ============================================================================================================
// 6. sinal de atenção: assinar → snapshot → evento ao vivo → ack (cursor monotônico, sem duplicar)
// ============================================================================================================

#[tokio::test]
async fn e2e_6_atencao_snapshot_ao_vivo_ack_e_kill_switch() {
    let mut c = montar("e6", true).await;
    let (cid, uuid) = c.conversa(&c.banc.clone(), "Pergunta aberta", &[pergunta("Primeira?")]);
    let bid = c.bid.clone();

    c.cli().enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid, "apos_cursor": 0 })).await;
    let s1 = c
        .cli()
        .esperar(Duration::from_secs(8), |v| v["tipo"] == "sinal_atencao" && v["pendencia_tipo"] == "pergunta", "snapshot da pergunta")
        .await;
    assert_eq!(s1["bancada_id"], json!(c.bid));
    assert_eq!(s1["resolvido"], json!(false));
    assert_eq!(s1["titulo"], json!("Primeira?"));
    assert!(s1["destino"].as_str().unwrap() == uuid, "destino aponta a conversa: {s1}");
    let cursor1 = s1["cursor"].as_i64().unwrap();
    assert!(cursor1 >= 1);

    // ao vivo: uma segunda pergunta aparece no banco → novo sinal com cursor maior
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        conv_banco::gravar_evento(&conn, cid, 1, &pergunta("Segunda?")).unwrap();
    }
    let s2 = c
        .cli()
        .esperar(Duration::from_secs(8), |v| v["tipo"] == "sinal_atencao" && v["titulo"] == "Segunda?", "evento ao vivo")
        .await;
    let cursor2 = s2["cursor"].as_i64().unwrap();
    assert!(cursor2 > cursor1);
    assert_ne!(s2["evento_id"], s1["evento_id"]);

    // sem duplicar: nos próximos instantes nenhum cursor repetido/regredido chega
    let extras = c.cli().coletar(Duration::from_millis(2200), |v| v["tipo"] == "sinal_atencao").await;
    for e in &extras {
        assert!(e["cursor"].as_i64().unwrap() > cursor2, "cursor repetido ou regredido: {e}");
    }

    // resolver a primeira pergunta publica `resolvido: true`
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        let mut ev = pergunta("Primeira?");
        ev["resposta"] = json!({ "valor": "azul" });
        conv_banco::gravar_evento(&conn, cid, 0, &ev).unwrap();
    }
    let sr = c
        .cli()
        .esperar(Duration::from_secs(8), |v| v["tipo"] == "sinal_atencao" && v["resolvido"] == true, "resolvido")
        .await;
    assert_eq!(sr["evento_id"], s1["evento_id"]);
    let cursor3 = sr["cursor"].as_i64().unwrap();
    assert!(cursor3 > cursor2);

    // ack avança o cursor: uma nova assinatura (mesmo dispositivo) com `apos_cursor: 0` não repete o que já foi confirmado
    let bid = c.bid.clone();
    c.cli().enviar(&json!({ "tipo": "sinal_atencao_ack", "bancada_id": bid, "cursor": cursor3 })).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut cli2 = Cli::abrir(&c.no_c, c.no_a.addr(), CanalTransporte::Urgente).await;
    let bid = c.bid.clone();
    cli2.enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid, "apos_cursor": 0 })).await;
    let repetidos = cli2.coletar(Duration::from_millis(2000), |v| v["tipo"] == "sinal_atencao").await;
    assert!(
        repetidos.iter().all(|v| v["cursor"].as_i64().unwrap() > cursor3),
        "ack deveria evitar o replay: {repetidos:?}"
    );
    // sem ack, o replay mostra o que ficou pendente (a segunda pergunta ainda está aberta)
    let bid = c.bid.clone();
    cli2.enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid, "apos_cursor": cursor1 - 1 })).await;
    let replay = cli2.coletar(Duration::from_millis(1500), |v| v["tipo"] == "sinal_atencao").await;
    assert!(replay.iter().all(|v| v["cursor"].as_i64().unwrap() > cursor3), "o ack manda mais que o apos_cursor: {replay:?}");
    // a conexão nova substitui a antiga (mesmo dispositivo): daqui em diante é ela
    c.cli = Some(cli2);

    // assinatura de conversa (`conversa_assinar`) também está ativa antes do kill-switch
    let bid = c.bid.clone();
    c.cli().enviar(&json!({ "tipo": "conversa_assinar", "bancada_id": bid, "conversa_uuid": uuid })).await;
    c.cli()
        .esperar(Duration::from_secs(8), |v| v["tipo"] == "conversa_streaming", "foto inicial do streaming")
        .await;
    assert_eq!(atelier_core::conversa::assinantes_remotos(&c.banc.caminho, cid), 1);

    // KILL-SWITCH: derruba a assinatura ativa; novos eventos não chegam mais
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        conv_banco::gravar_evento(&conn, cid, 2, &pergunta("Terceira?")).unwrap();
    }
    let depois = c.cli().coletar(Duration::from_millis(2500), |v| v["tipo"] == "sinal_atencao").await;
    assert!(depois.is_empty(), "assinatura derrubada pelo kill-switch não entrega mais: {depois:?}");
    // a assinatura de conversa também caiu (o ator não tem mais assinante remoto)
    aguardar_ate_assinantes(&c.banc.caminho, cid, 0).await;
    // a conexão segue de pé (só os RPCs são negados): prova de que o silêncio acima não foi uma queda
    let r = c
        .cli()
        .chamar(json!({ "tipo": "companion_hello", "request_uuid": req_id(), "protocolo_versao": 1, "app_versao": "0.6.0",
                        "device_id": "d", "bancadas_solicitadas": [] }), "companion_hello_resp")
        .await;
    assert_eq!(r["ok"], json!(false));
    // e assinar de novo com o kill-switch ligado é negado
    let bid = c.bid.clone();
    c.cli().enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid, "apos_cursor": 0 })).await;
    let depois = c.cli().coletar(Duration::from_millis(1800), |v| v["tipo"] == "sinal_atencao").await;
    assert!(depois.is_empty());
    c.encerrar().await;
}

// ============================================================================================================
// 7. ECDSA P-256 `assinatura_permissao_v2` com chave real (ring), SPKI DER
// ============================================================================================================

#[test]
fn e2e_7_p256_real_aprova_e_rejeita_mudanca_de_um_byte() {
    let (kp, spki) = nova_chave_p256();
    assert_eq!(spki.len(), 91);
    assert_eq!(extrair_ponto_p256(&spki).unwrap()[..], kp.public_key().as_ref()[..]);
    let agora = agora_unix();
    let (req, conv, pid, opcao) = ("0b0c6e4a-1111-4222-8333-444455556666", "conv-uuid-123", 4i64, "opt_once");
    let sha = sha256_comando_hex("rm -rf /tmp/x");
    let exp = agora + 120;
    // os bytes coincidem com a implementação independente do app
    assert_eq!(
        bytes_para_assinar_permissao_v2(req, conv, pid, opcao, &sha, exp),
        bytes_canonicos_kotlin(req, conv, pid, opcao, &sha, exp)
    );
    let sig = assinar_v2(&kp, Some(&spki), req, conv, pid, opcao, &sha, exp);

    // aprova: com a chave do quadro (primeiro uso) e com a chave já fixada (SPKI e ponto cru)
    verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha, exp, agora, &sig).unwrap();
    let sem_chave = AssinaturaPermissaoV2Payload { chave_pub_spki_b64: None, ..sig.clone() };
    verificar_assinatura_permissao_v2(Some(&spki), req, conv, pid, opcao, &sha, exp, agora, &sem_chave).unwrap();
    verificar_assinatura_permissao_v2(Some(kp.public_key().as_ref()), req, conv, pid, opcao, &sha, exp, agora, &sem_chave).unwrap();
    // `sha256_comando` em maiúsculas é o mesmo comando (o app assina em minúsculas)
    verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha.to_uppercase(), exp, agora, &sig).unwrap();

    // 1 byte diferente em qualquer campo assinado: rejeitada
    let mut sha_ruim = sha.clone().into_bytes();
    sha_ruim[10] = if sha_ruim[10] == b'a' { b'b' } else { b'a' };
    let sha_ruim = String::from_utf8(sha_ruim).unwrap();
    let mut req_ruim = req.to_string();
    req_ruim.replace_range(0..1, "1");
    let casos: Vec<(&str, Result<(), &str>)> = vec![
        ("opcao", verificar_assinatura_permissao_v2(None, req, conv, pid, "opt_onca", &sha, exp, agora, &sig)),
        ("sha256_comando", verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha_ruim, exp, agora, &sig)),
        ("expira_em", verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha, exp + 1, agora, &sig)),
        ("request_uuid", verificar_assinatura_permissao_v2(None, &req_ruim, conv, pid, opcao, &sha, exp, agora, &sig)),
        ("conversa_uuid", verificar_assinatura_permissao_v2(None, req, "conv-uuid-124", pid, opcao, &sha, exp, agora, &sig)),
        ("permissao_id", verificar_assinatura_permissao_v2(None, req, conv, pid + 1, opcao, &sha, exp, agora, &sig)),
    ];
    for (campo, r) in casos {
        assert!(r.is_err(), "mudar 1 byte de `{campo}` deveria invalidar a assinatura");
    }
    // 1 byte da própria assinatura
    let mut sig_ruim = sig.clone();
    let n = sig_ruim.assinatura_der_b64.len();
    sig_ruim.assinatura_der_b64[n - 1] ^= 0x01;
    assert!(verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha, exp, agora, &sig_ruim).is_err());
    // chave diferente da fixada: recusada (a chave do quadro nunca substitui a fixada)
    let (_, spki_outro) = nova_chave_p256();
    assert!(verificar_assinatura_permissao_v2(Some(&spki_outro), req, conv, pid, opcao, &sha, exp, agora, &sig).is_err());
    // janela: expirada e acima de 300 s
    assert!(verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha, exp, exp + 1, &sig).is_err());
    let longa = assinar_v2(&kp, Some(&spki), req, conv, pid, opcao, &sha, agora + 301);
    assert!(verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha, agora + 301, agora, &longa).is_err());
    let no_limite = assinar_v2(&kp, Some(&spki), req, conv, pid, opcao, &sha, agora + 300);
    verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha, agora + 300, agora, &no_limite).unwrap();
    // sha256 mal formado e algoritmo desconhecido
    assert!(verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, "abc", exp, agora, &sig).is_err());
    let algo = AssinaturaPermissaoV2Payload { algoritmo: "ed25519".into(), ..sig.clone() };
    assert!(verificar_assinatura_permissao_v2(None, req, conv, pid, opcao, &sha, exp, agora, &algo).is_err());
    // SPKI estrito: OID trocado (secp384r1), tamanho errado e ponto comprimido
    let mut spki_oid = spki.clone();
    spki_oid[23] = 0x22;
    assert!(extrair_ponto_p256(&spki_oid).is_err());
    assert!(extrair_ponto_p256(&spki[..90]).is_err());
    let mut comprimido = kp.public_key().as_ref().to_vec();
    comprimido[0] = 0x02;
    assert!(extrair_ponto_p256(&comprimido).is_err());
}

/// O mesmo verificador pela rede: `ConversaCmd` com `assinatura_permissao_v2` real passa pelo portão da assinatura;
/// qualquer byte diferente é `assinatura_permissao_invalida`; a chave fica fixada no primeiro uso.
#[tokio::test]
async fn e2e_7b_p256_pela_rede_conversa_cmd() {
    let mut c = montar("e7b", false).await;
    let comando = "rm -rf /tmp/simulado-p256";
    let sha = sha256_comando_hex(comando);
    let (cid, uuid) = c.conversa(
        &c.banc.clone(),
        "Permissão",
        &[json!({ "tipo": "permissao", "titulo": "Executar", "comando": comando,
                  "opcoes": [{ "id": "opt_once", "nome": "Uma vez", "tipo": "allow_once" }],
                  "resposta": null, "hora": db::agora() })],
    );
    c.no_a.gerente.definir_companion_optin(&c.banc.caminho, cid, true).unwrap();
    let (kp, spki) = nova_chave_p256();
    let pub_a = c.pub_a;
    let bid = c.bid.clone();

    let enviar = async |c: &mut Cenario, req: &str, opcao: &str, sha: &str, exp: i64, sig: AssinaturaPermissaoV2Payload| -> Value {
        let _ = c.no_c.rx_tela.resubscribe();
        c.no_c
            .gerente
            .enviar_rpc_para_par(
                &pub_a,
                &MensagemRpc::ConversaCmd {
                    request_uuid: req.to_string(),
                    bancada_id: bid.clone(),
                    conversa_uuid: uuid.clone(),
                    geracao_esperada: 1,
                    acao: AcaoConversaRemota::Permissao {
                        evento: 0,
                        opcao: opcao.to_string(),
                        sha256_comando: sha.to_string(),
                        expira_em: exp,
                    },
                    assinatura_permissao: None,
                    assinatura_permissao_v2: Some(sig),
                },
            )
            .await
            .unwrap();
        let r = req.to_string();
        esperar_evento_tela(
            &mut c.no_c.rx_tela,
            Duration::from_secs(8),
            |ev| ev["evento"] == "conversa_cmd_resp" && ev["request_uuid"] == r.as_str(),
            "conversa_cmd_resp",
        )
        .await
    };

    let exp = agora_unix() + 120;
    // assinatura válida (com a chave SPKI no quadro: 1º uso): passa pelo portão (qualquer outro resultado, não a assinatura)
    let r_ok = req_id();
    let sig = assinar_v2(&kp, Some(&spki), &r_ok, &uuid, 0, "opt_once", &sha, exp);
    let ev = enviar(&mut c, &r_ok, "opt_once", &sha, exp, sig.clone()).await;
    assert_ne!(ev["codigo"], json!("assinatura_permissao_invalida"), "assinatura válida foi rejeitada: {ev}");

    // 1 byte diferente: `opcao`, `expira_em`, `request_uuid`
    let ev = enviar(&mut c, &r_ok, "opt_onca", &sha, exp, sig.clone()).await;
    assert_eq!(ev["ok"], json!(false));
    let r2 = req_id();
    let ev = enviar(&mut c, &r2, "opt_once", &sha, exp + 1, sig.clone()).await;
    assert_eq!(ev["codigo"], json!("assinatura_permissao_invalida"), "{ev}");
    let r3 = req_id();
    let ev = enviar(&mut c, &r3, "opt_once", &sha, exp, sig.clone()).await; // assinou outro request_uuid
    assert_eq!(ev["codigo"], json!("assinatura_permissao_invalida"), "{ev}");

    // outra chave P-256 (atacante) com o mesmo conteúdo: a chave fixada no 1º uso manda
    let (kp_atacante, spki_atacante) = nova_chave_p256();
    let r4 = req_id();
    let sig_atq = assinar_v2(&kp_atacante, Some(&spki_atacante), &r4, &uuid, 0, "opt_once", &sha, exp);
    let ev = enviar(&mut c, &r4, "opt_once", &sha, exp, sig_atq).await;
    assert_eq!(ev["codigo"], json!("assinatura_permissao_invalida"), "chave fixada não é trocada pelo quadro: {ev}");
    // sem chave no quadro, a fixada verifica
    let r5 = req_id();
    let sig_sem = assinar_v2(&kp, None, &r5, &uuid, 0, "opt_once", &sha, exp);
    let ev = enviar(&mut c, &r5, "opt_once", &sha, exp, sig_sem).await;
    assert_ne!(ev["codigo"], json!("assinatura_permissao_invalida"), "{ev}");
    // algoritmo desconhecido
    let r6 = req_id();
    let mut sig_alg = assinar_v2(&kp, None, &r6, &uuid, 0, "opt_once", &sha, exp);
    sig_alg.algoritmo = "rsa".into();
    let ev = enviar(&mut c, &r6, "opt_once", &sha, exp, sig_alg).await;
    assert_eq!(ev["codigo"], json!("assinatura_permissao_invalida"), "{ev}");
    c.encerrar().await;
}

// ============================================================================================================
// 8. cross-check com fixtures JSON literais do `QuadrosRpc.kt`
// ============================================================================================================

fn lido(json_literal: &str) -> MensagemRpc {
    serde_json::from_str::<MensagemRpc>(json_literal).unwrap_or_else(|e| panic!("{e}: {json_literal}"))
}

#[test]
fn e2e_8_fixtures_literais_do_quadros_rpc_kotlin() {
    // --- o que o app ESCREVE: o servidor tem de ler ---
    match lido(r#"{"tipo":"companion_hello","protocolo_versao":1,"app_versao":"0.6.0","device_id":"dev-android","bancadas_solicitadas":["b1","b2"],"ultimo_cursor_atencao":7}"#) {
        MensagemRpc::CompanionHello { protocolo_versao, app_versao, device_id, bancadas_solicitadas, ultimo_cursor_atencao } => {
            assert_eq!((protocolo_versao, app_versao.as_str(), device_id.as_str()), (1, "0.6.0", "dev-android"));
            assert_eq!(bancadas_solicitadas, vec!["b1", "b2"]);
            assert_eq!(ultimo_cursor_atencao, Some(7));
        }
        o => panic!("{o:?}"),
    }
    assert!(matches!(
        lido(r#"{"tipo":"conversa_listar_req","request_uuid":"r1","bancada_id":"b1"}"#),
        MensagemRpc::ConversaListarReq { limite: None, deslocamento: None, .. }
    ));
    match lido(r#"{"tipo":"conversa_explorar_req","request_uuid":"r2","bancada_id":"b1","conversa_uuid":"c1","caminho_relativo":"src/lib"}"#) {
        MensagemRpc::ConversaExplorarReq { caminho_relativo, entrada_id, .. } => {
            assert_eq!(caminho_relativo, "src/lib");
            assert!(entrada_id.is_none());
        }
        o => panic!("{o:?}"),
    }
    match lido(r#"{"tipo":"conversa_arquivo_abrir_req","request_uuid":"r3","bancada_id":"b1","conversa_uuid":"c1","caminho_relativo":"a.rs","incluir_diff":false}"#) {
        MensagemRpc::ConversaArquivoAbrirReq { incluir_diff, caminho_relativo, .. } => {
            assert!(!incluir_diff);
            assert_eq!(caminho_relativo, "a.rs");
        }
        o => panic!("{o:?}"),
    }
    // `incluir_diff` ausente = true (o app só omite o padrão)
    assert!(matches!(
        lido(r#"{"tipo":"conversa_arquivo_abrir_req","request_uuid":"r3","bancada_id":"b1","conversa_uuid":"c1","caminho_relativo":"a.rs"}"#),
        MensagemRpc::ConversaArquivoAbrirReq { incluir_diff: true, .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"conversa_plano_req","request_uuid":"r4","bancada_id":"b1","conversa_uuid":"c1"}"#),
        MensagemRpc::ConversaPlanoReq { .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"swarm_canais_listar_req","request_uuid":"r5","bancada_id":"b1"}"#),
        MensagemRpc::SwarmCanaisListarReq { .. }
    ));
    match lido(r#"{"tipo":"swarm_canal_ler_req","request_uuid":"r6","bancada_id":"b1","canal_id":"k1","apos_seq":41}"#) {
        MensagemRpc::SwarmCanalLerReq { apos_seq, canal_id, .. } => assert_eq!((apos_seq, canal_id.as_str()), (Some(41), "k1")),
        o => panic!("{o:?}"),
    }
    match lido(r#"{"tipo":"swarm_canal_responder_req","request_uuid":"r7","bancada_id":"b1","canal_id":"k1","texto":"pode"}"#) {
        MensagemRpc::SwarmCanalResponderReq { texto, .. } => assert_eq!(texto, "pode"),
        o => panic!("{o:?}"),
    }
    match lido(r#"{"tipo":"sinal_atencao_assinar","bancada_id":"b1","apos_cursor":12}"#) {
        MensagemRpc::SinalAtencaoAssinar { apos_cursor, .. } => assert_eq!(apos_cursor, 12),
        o => panic!("{o:?}"),
    }
    assert!(matches!(
        lido(r#"{"tipo":"sinal_atencao_ack","bancada_id":"b1","cursor":12}"#),
        MensagemRpc::SinalAtencaoAck { cursor: 12, .. }
    ));
    // `conversa_cmd` com a assinatura v2 (base64 padrão; algoritmo e chave opcionais)
    let spki = B64.encode(vec![0x30u8; 91]);
    let der = B64.encode([0x30u8, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01]);
    let cmd = format!(
        r#"{{"tipo":"conversa_cmd","request_uuid":"r8","bancada_id":"b1","conversa_uuid":"c1","geracao_esperada":3,"acao":{{"acao":"permissao","evento":2,"opcao":"opt_once","sha256_comando":"{}","expira_em":1900000000}},"assinatura_permissao_v2":{{"algoritmo":"ecdsa_p256_sha256","assinatura_der_b64":"{der}","chave_pub_spki_b64":"{spki}"}}}}"#,
        "ab".repeat(32)
    );
    match lido(&cmd) {
        MensagemRpc::ConversaCmd { assinatura_permissao, assinatura_permissao_v2: Some(v2), acao, .. } => {
            assert!(assinatura_permissao.is_none());
            assert_eq!(v2.algoritmo, "ecdsa_p256_sha256");
            assert_eq!(v2.assinatura_der_b64, vec![0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01]);
            assert_eq!(v2.chave_pub_spki_b64.as_deref(), Some(&vec![0x30u8; 91][..]));
            assert!(matches!(acao, AcaoConversaRemota::Permissao { evento: 2, .. }));
        }
        o => panic!("{o:?}"),
    }
    // sem `algoritmo`/chave: padrões do app
    let cmd_min = format!(
        r#"{{"tipo":"conversa_cmd","request_uuid":"r9","bancada_id":"b1","conversa_uuid":"c1","geracao_esperada":1,"acao":{{"acao":"parar"}},"assinatura_permissao_v2":{{"assinatura_der_b64":"{der}"}}}}"#
    );
    match lido(&cmd_min) {
        MensagemRpc::ConversaCmd { assinatura_permissao_v2: Some(v2), .. } => {
            assert_eq!(v2.algoritmo, "ecdsa_p256_sha256");
            assert!(v2.chave_pub_spki_b64.is_none());
        }
        o => panic!("{o:?}"),
    }
    // `conversa_cmd` antigo (v0.5.x, sem v2) continua lendo e reescreve sem o campo novo
    let antigo = lido(r#"{"tipo":"conversa_cmd","request_uuid":"r10","bancada_id":"b1","conversa_uuid":"c1","geracao_esperada":1,"acao":{"acao":"parar"}}"#);
    assert!(!serde_json::to_string(&antigo).unwrap().contains("assinatura_permissao_v2"));

    // --- o que o servidor ESCREVE: o app tem de ler (campos exigidos pelo `QuadrosRpc.kt`) ---
    let hello_resp = serde_json::to_value(MensagemRpc::CompanionHelloResp {
        ok: true,
        mandatario_device_id: "d1".into(),
        mandatario_nome: "PC".into(),
        rota: "lan".into(),
        vigencia_ate: 1_900_000_000,
        bancadas_autorizadas: vec!["b1".into()],
        servidor_unix: 1_800_000_000,
        erro: None,
        versao: 1,
        capacidades: CAPACIDADES_SERVIDOR.iter().map(|s| s.to_string()).collect(),
    })
    .unwrap();
    assert_eq!(hello_resp["tipo"], json!("companion_hello_resp"));
    for k in ["ok", "mandatario_device_id", "mandatario_nome", "rota", "vigencia_ate", "bancadas_autorizadas", "servidor_unix"] {
        assert!(!hello_resp[k].is_null(), "faltou {k}");
    }
    assert!(hello_resp.get("erro").is_none(), "`erro` ausente quando não há (o app usa optStringOrNull)");

    let resumo = lido(r#"{"tipo":"conversa_listar_resp","request_uuid":"r1","ok":true,"conversas":[{"conversa_uuid":"c1","titulo":"T","mandatario_device_id":"d1","mandatario_geracao":2,"capacidades":{"assinar":true,"responder":true,"parar":true,"enviar":false,"permissao":false},"em_andamento":true,"tem_workspace":true,"tem_plano":false}]}"#);
    let v = serde_json::to_value(&resumo).unwrap();
    let c0 = &v["conversas"][0];
    for k in ["conversa_uuid", "titulo", "mandatario_device_id", "mandatario_geracao", "em_andamento", "tem_workspace", "tem_plano"] {
        assert!(!c0[k].is_null(), "faltou {k}");
    }
    for k in ["assinar", "responder", "parar", "enviar", "permissao"] {
        assert!(c0["capacidades"][k].is_boolean(), "capacidades.{k} deve ser booleano");
    }

    let sinal = serde_json::to_value(MensagemRpc::SinalAtencao {
        cursor: 9,
        evento_id: "permissao:b1:c1:0".into(),
        bancada_id: "b1".into(),
        pendencia_tipo: "permissao".into(),
        destino: "c1".into(),
        titulo: "Executar comando".into(),
        resolvido: false,
        payload: Some(json!({ "evento": 0 })),
    })
    .unwrap();
    for k in ["cursor", "evento_id", "bancada_id", "pendencia_tipo", "destino", "titulo", "resolvido"] {
        assert!(!sinal[k].is_null(), "faltou {k}");
    }
    assert!(["permissao", "pergunta", "ajuda"].contains(&sinal["pendencia_tipo"].as_str().unwrap()));

    // respostas literais do app (leitura): as que o desktop devolve seguem o mesmo formato
    assert!(matches!(
        lido(r#"{"tipo":"conversa_explorar_resp","request_uuid":"r2","ok":true,"entradas":[{"caminho":"src","pasta":true,"tamanho":""},{"caminho":"a.rs","pasta":false,"tamanho":"1,2 KB","mime":"text/x-rust"}],"alterados":[{"caminho":"a.rs","adicoes":3,"remocoes":1,"horario":"10:30"}]}"#),
        MensagemRpc::ConversaExplorarResp { ok: true, .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"conversa_arquivo_abrir_resp","request_uuid":"r3","ok":true,"caminho_relativo":"a.rs","tamanho":"1 KB","mime":"text/plain","conteudo":"fn main(){}","diff":{"caminho":"a.rs","trechos":[{"inicio_antigo":1,"inicio_novo":1,"linhas":["-a","+b"]}]}}"#),
        MensagemRpc::ConversaArquivoAbrirResp { ok: true, .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"conversa_plano_resp","request_uuid":"r4","ok":true,"plano":[{"titulo":"x","concluido":true,"atual":false}],"tarefas":[{"titulo":"t","responsavel":"codex","espera_externa":false,"concluida":true}]}"#),
        MensagemRpc::ConversaPlanoResp { ok: true, .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"swarm_canais_listar_resp","request_uuid":"r5","ok":true,"canais":[{"id":"k1","nome":"geral","direta":false,"novas":2,"trabalhando":1}]}"#),
        MensagemRpc::SwarmCanaisListarResp { ok: true, .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"swarm_canal_ler_resp","request_uuid":"r6","ok":true,"canal_id":"k1","mensagens":[{"canal":"k1","autor":"@a","papel":"revisor","endereco":"casa/1","texto":"oi","ajuda":true,"seq":3}]}"#),
        MensagemRpc::SwarmCanalLerResp { ok: true, .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"swarm_canal_responder_resp","request_uuid":"r7","ok":true,"duplicata":false}"#),
        MensagemRpc::SwarmCanalResponderResp { ok: true, duplicata: false, .. }
    ));
    assert!(matches!(
        lido(r#"{"tipo":"sinal_atencao","cursor":4,"evento_id":"e1","bancada_id":"b1","pendencia_tipo":"ajuda","destino":"k1","titulo":"Ajuda","resolvido":true,"payload":{"x":1}}"#),
        MensagemRpc::SinalAtencao { cursor: 4, resolvido: true, .. }
    ));
}
