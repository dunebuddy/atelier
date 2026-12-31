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

use atelier_core::workspace::{self, Workspace, Config};
use atelier_core::cofre;
use atelier_core::conversa::chat::banco as chat_banco;
use atelier_core::conversa::banco as conv_banco;
use atelier_core::conversa::{self, Cmd, EstadoVivaResumo};
use atelier_core::db;
use atelier_core::ditado::{Modelo, MotorDitado, modelo_cohere, modelo_nemotron};
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::companion_rpc::{
    AssinaturaPermissaoV2Payload, CAPACIDADES_SERVIDOR, bytes_para_assinar_permissao_v2, extrair_ponto_p256,
    verificar_assinatura_permissao_v2,
};
use atelier_core::rede::gerente::{
    AtualizarConfigRede, RedeGerente, ReqEntrarRede, ResultadoEntrarRede,
};
use atelier_core::rede::protocolo_p1::MensagemP1;
use atelier_core::rede::rpc::{
    AcaoConversaRemota, MensagemRpc, assinar_permissao_remota, sha256_comando_hex,
};
use atelier_core::rede::tipos::{CanalTransporte, PapelDispositivo, TipoChave};
use atelier_core::rede::transporte::{ConexaoAutenticada, QuadroTransporte};
use atelier_core::sync::identidade::DeviceLocal;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::SigningKey;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use uuid::Uuid;

mod apoio;

// ---------- infraestrutura isolada ----------

/// `ATELIER_HOME` do processo (o `chat.db` global mora aqui). Criado uma vez, antes de qualquer teste tocar o chat.
fn home_global() -> &'static Path {
    static HOME: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let p = std::env::temp_dir().join(format!("atelier-companion-rpc-e2e-home-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        cofre::registrar_pasta_isolada(&p);
        // SAFETY: roda uma vez, antes de qualquer teste ler `ATELIER_HOME`.
        let caminhos = std::env::join_paths(
            std::iter::once(p.join("bin"))
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )
        .unwrap();
        unsafe {
            std::env::set_var("ATELIER_HOME", &p);
            std::env::set_var("ATELIER_ACP", p.join("acp"));
            std::env::set_var("PATH", caminhos);
            // o agente falso anota aqui o texto de cada prompt (`e2e_44` confere o "[Anexo enviado]")
            std::env::set_var("FALSO_LOG", p.join("falso-log"));
        }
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

    fn signing_key(&self, dono_id: &str) -> SigningKey {
        let anel = self.chaveiro.carregar_anel(dono_id).unwrap().unwrap();
        SigningKey::from_bytes(&anel.device_ed25519_priv)
    }

    fn addr(&self) -> SocketAddr {
        self.gerente.enderecos_ouvintes()[0]
    }

    fn abrir_banco(&self, caminho_workspace: &str) -> Connection {
        db::abrir_com_device(&workspace::banco_da(caminho_workspace), &self.device()).unwrap()
    }
}

fn agora_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

fn criar_workspace_com_item(pasta_atelier: &Path, nome: &str, slug: &str) -> (Workspace, String) {
    let dir = pasta_atelier.join("bancadas").join(slug);
    std::fs::create_dir_all(dir.join("itens")).unwrap();
    let caminho = dir.to_string_lossy().to_string();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    let conn = db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap();
    let tipo_id = db::criar_tipo(&conn, &json!({ "nome": "Nota", "icone": "📝" })).unwrap();
    db::criar_item(&conn, &json!({ "titulo": format!("Base {nome}"), "tipo_id": tipo_id })).unwrap();
    let workspace_id: String = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
        .unwrap();
    (Workspace { nome: nome.to_string(), caminho }, workspace_id)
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

async fn parear_companion(servidor: &mut NoTeste, cliente: &NoTeste, workspaces: Vec<String>, nome: &str) {
    let dados_qr = servidor
        .gerente
        .iniciar_pareamento(PapelDispositivo::Companion, workspaces)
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

async fn aguardar_ate_assinantes(workspace: &str, conversa: i64, esperado: usize) {
    let inicio = Instant::now();
    while atelier_core::conversa::assinantes_remotos(workspace, conversa) != esperado {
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
    banc: Workspace,
    bid: String,
    banc_oculta: Workspace,
    bid_oculta: String,
    banc_privada: Workspace,
    bid_privada: String,
    dono_id: String,
    pub_a: [u8; 32],
    dev_a: DeviceLocal,
    cli: Option<Cli>,
}

/// A (Desktop) com 3 bancadas e um Companion pareado com as três; depois a `Oculta` entra em `bancadas_ocultas` e a
/// `Privada` vira "somente local". `raw`: abre a conexão mTLS crua do Companion (senão, só o gerente registrado).
async fn montar(prefixo: &str, raw: bool) -> Cenario {
    let mut no_a = NoTeste::novo(&format!("{prefixo}-a"));
    let (banc, bid) = criar_workspace_com_item(no_a.tmp.path(), "Principal", "principal");
    let (banc_oculta, bid_oculta) = criar_workspace_com_item(no_a.tmp.path(), "Oculta", "oculta");
    let (banc_privada, bid_privada) = criar_workspace_com_item(no_a.tmp.path(), "Privada", "privada");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc.clone());
        cfg.workspaces.push(banc_oculta.clone());
        cfg.workspaces.push(banc_privada.clone());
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
    no_a.cfg.write().unwrap().preferencias.rede.workspaces_ocultos = vec![bid_oculta.clone()];
    no_a.abrir_banco(&banc_privada.caminho)
        .execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('rede_somente_local', '1')
             ON CONFLICT(chave) DO UPDATE SET valor = '1'",
            [],
        )
        .unwrap();

    let dono_id = criada.dono_id.clone();
    let pub_a = no_a.pub_ed25519(&dono_id);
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
    Cenario { no_a, no_c, banc, bid, banc_oculta, bid_oculta, banc_privada, bid_privada, dono_id, pub_a, dev_a, cli }
}

impl Cenario {
    fn cli(&mut self) -> &mut Cli {
        self.cli.as_mut().expect("cenário sem conexão crua")
    }

    /// Conversa sob mandato de A (Bastão local, geração 1) com `eventos`. Devolve `(id, uuid)`.
    fn conversa(&self, banc: &Workspace, titulo: &str, eventos: &[Value]) -> (i64, String) {
        self.conversa_de(banc, titulo, &self.dev_a.device_id, eventos)
    }

    fn conversa_de(&self, banc: &Workspace, titulo: &str, mandatario: &str, eventos: &[Value]) -> (i64, String) {
        let (cid, uuid) = self.conversa_desligada_de(banc, titulo, mandatario, eventos);
        ligar_para_teste(&banc.caminho, cid, eventos);
        (cid, uuid)
    }

    /// Como `conversa`, mas **desligada**: só existe no banco, sem sessão em memória (o caso do celular que não a vê).
    fn conversa_desligada(&self, banc: &Workspace, titulo: &str, eventos: &[Value]) -> (i64, String) {
        self.conversa_desligada_de(banc, titulo, &self.dev_a.device_id, eventos)
    }

    fn conversa_desligada_de(&self, banc: &Workspace, titulo: &str, mandatario: &str, eventos: &[Value]) -> (i64, String) {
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

/// Os testes gravam a conversa direto no banco, sem ator: faz o servidor enxergá-la como ligada no PC, com as
/// perguntas abertas de `eventos` como pendências (o que a memória diria). Conversa que não passa por aqui é desligada.
fn ligar_para_teste(workspace: &str, id: i64, eventos: &[Value]) {
    let pendencias = eventos
        .iter()
        .filter(|e| e["tipo"] == "pergunta" && e["resposta"].is_null() && e["ignorada"] != true && e["dispensada"] != true)
        .count() as u32;
    atelier_core::conversa::forcar_estado_viva_para_teste(
        workspace,
        id,
        EstadoVivaResumo { sessao_ligada: true, trabalhando: false, pendencias },
    );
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
    c.no_a.cfg.write().unwrap().preferencias.tema = "gruvbox-escuro".into();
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
    assert_eq!(r["tema_ativo"], json!("gruvbox-escuro"));
    assert_eq!(r["mandatario_device_id"], json!(dev_id));
    let caps: Vec<&str> = r["capacidades"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(caps, CAPACIDADES_SERVIDOR.to_vec());
    assert_eq!(
        caps,
        [
            "conversa_listar", "conversa_explorar", "conversa_arquivo_p0", "conversa_plano", "swarm_leitura", "sinal_atencao",
            "permissao_p256_v2", "escopos_detalhe", "mesas_v2", "documento_listar", "conversa_historico",
            "conversa_upload_anexo", "companion_ditado_nativo", "conversa_arquivo_midia",
        ]
    );
    assert_eq!(caps.len(), 14);
    // `escopos_detalhe`: o nome humano de cada Workspace visível; `bancadas_autorizadas` segue só com os ids
    assert_eq!(r["escopos_detalhe"], json!([{ "id": c.bid, "nome": "Principal" }]), "{r}");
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
            workspace_id: bid.clone(),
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
    assert!(c.no_c.cfg.read().unwrap().workspaces.is_empty() || c.no_c.cfg.read().unwrap().workspaces.iter().all(|b| {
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
    assert_eq!(lista[0]["capacidades"]["enviar"], json!(true), "bancada autorizada: escrita liberada por padrão");
    assert_eq!(lista[0]["capacidades"]["permissao"], json!(true));
    assert_eq!(lista[0]["capacidades"]["responder_texto"], json!(true));
    assert_eq!(lista[0]["tem_workspace"], json!(false));

    // o toggle local do celular em somente leitura tira `enviar`/`permissao` (e devolve ao religar)
    let dev_c = c.no_c.device().device_id;
    c.no_a.gerente.definir_companion_somente_leitura(&dev_c, true).await.unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    assert_eq!(r["conversas"][0]["capacidades"]["enviar"], json!(false));
    assert_eq!(r["conversas"][0]["capacidades"]["permissao"], json!(false));
    assert_eq!(r["conversas"][0]["capacidades"]["responder_texto"], json!(false));
    c.no_a.gerente.definir_companion_somente_leitura(&dev_c, false).await.unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    assert_eq!(r["conversas"][0]["capacidades"]["enviar"], json!(true));
    let _ = id_x;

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
fn montar_pasta_trabalho(banc: &Workspace, uuid: &str) -> PathBuf {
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
    let ws = montar_pasta_trabalho(&c.banc, &uuid);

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
    let ws = montar_pasta_trabalho(&c.banc, &uuid);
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
    // A conversa do agente precisa estar fora do modo YOLO para aceitar resposta remota do Companion (G1).
    {
        let conn_p = c.no_a.abrir_banco(&c.banc.caminho);
        let mut lp = conv_banco::ler(&conn_p, cid_p).unwrap();
        lp.yolo = false;
        conv_banco::gravar(&conn_p, &lp).unwrap();
    }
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

    // responder: exige opt-in explícito na conversa do agente que pediu ajuda (G1), respeita canal visível e é idempotente por `request_uuid`
    let bid = c.bid.clone();
    let r_sem_optin = c
        .cli()
        .chamar(json!({ "tipo": "swarm_canal_responder_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_pub, "texto": "sem opt-in" }), "swarm_canal_responder_resp")
        .await;
    assert_eq!(r_sem_optin["ok"], json!(false), "sem opt-in deve recusar: {r_sem_optin}");
    c.no_a.gerente.definir_companion_optin(&c.banc.caminho, cid_p, true).unwrap();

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
    // contexto rico (aditivo)
    assert_eq!(s1["mesa_chave"], json!("geral"), "{s1}");
    assert_eq!(s1["aba_id"], json!(format!("conversa:{uuid}")), "{s1}");
    assert_eq!(s1["agente"], json!("claude"), "{s1}");
    assert_eq!(s1["escopo_nome"], json!("Principal"), "{s1}");
    assert!(s1["destino"].as_str().unwrap() == uuid, "destino aponta a conversa: {s1}");
    // o card de pergunta do app precisa de opções, texto livre e detalhe no próprio sinal
    assert_eq!(s1["payload"]["opcoes"], json!([]), "{s1}");
    assert_eq!(s1["payload"]["texto_livre"], json!(true), "{s1}");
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
    // sem opt-in por conversa: a bancada autorizada ao celular já libera permissões (só a assinatura P-256 vale)
    let _ = cid;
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
                    workspace_id: bid.clone(),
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
        MensagemRpc::CompanionHello { protocolo_versao, app_versao, device_id, workspaces_solicitados, ultimo_cursor_atencao } => {
            assert_eq!((protocolo_versao, app_versao.as_str(), device_id.as_str()), (1, "0.6.0", "dev-android"));
            assert_eq!(workspaces_solicitados, vec!["b1", "b2"]);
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
        workspaces_autorizados: vec!["b1".into()],
        servidor_unix: 1_800_000_000,
        erro: None,
        versao: 1,
        capacidades: CAPACIDADES_SERVIDOR.iter().map(|s| s.to_string()).collect(),
        tema_ativo: None,
        pares_rede: Vec::new(),
        escopos_detalhe: Vec::new(),
    })
    .unwrap();
    assert_eq!(hello_resp["tipo"], json!("companion_hello_resp"));
    assert!(hello_resp.get("tema_ativo").is_none());
    assert!(matches!(
        serde_json::from_value::<MensagemRpc>(hello_resp.clone()).unwrap(),
        MensagemRpc::CompanionHelloResp { tema_ativo: None, .. }
    ));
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
        workspace_id: "b1".into(),
        pendencia_tipo: "permissao".into(),
        destino: "c1".into(),
        titulo: "Executar comando".into(),
        resolvido: false,
        payload: Some(json!({ "evento": 0 })),
        mesa_chave: None,
        aba_id: None,
        agente: None,
        escopo_nome: None,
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

// ============================================================================================================
// 9. G1 — swarm_canal_responder exige opt-in, recusa YOLO e grava chamado remoto com licenca_teto="pede"
// ============================================================================================================

#[tokio::test]
async fn e2e_9_g1_swarm_responder_exige_optin_recusa_yolo_e_grava_chamado_remoto_pede() {
    let mut c = montar("e9", true).await;
    let (cid_normal, _) = c.conversa(&c.banc.clone(), "Agente Normal", &[]);
    let (cid_yolo, _) = c.conversa(&c.banc.clone(), "Agente YOLO", &[]);
    // `cid_normal` com `yolo = false` e `cid_yolo` com `yolo = true`
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        let mut ln = conv_banco::ler(&conn, cid_normal).unwrap();
        ln.yolo = false;
        conv_banco::gravar(&conn, &ln).unwrap();
        let mut ly = conv_banco::ler(&conn, cid_yolo).unwrap();
        ly.yolo = true;
        conv_banco::gravar(&conn, &ly).unwrap();
    }
    let (ag_normal, ag_yolo) = {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        let ln = conv_banco::ler(&conn, cid_normal).unwrap();
        let ly = conv_banco::ler(&conn, cid_yolo).unwrap();
        chat_banco::com(|ch| {
            let n = chat_banco::registrar(ch, &c.banc.caminho, &ln)?;
            let y = chat_banco::registrar(ch, &c.banc.caminho, &ly)?;
            Ok((n, y))
        })
        .unwrap()
    };
    let (canal_normal, canal_yolo) = chat_banco::com(|ch| {
        ch.execute("INSERT INTO canais (especie, nome, criado_em) VALUES ('canal', 'G1 Normal', '2026-01-01')", [])?;
        let kn = ch.last_insert_rowid();
        chat_banco::entrar(ch, kn, ag_normal.id)?;
        chat_banco::dizer(ch, kn, "ajuda", Some(ag_normal.id), "Preciso de decisão normal")?;

        ch.execute("INSERT INTO canais (especie, nome, criado_em) VALUES ('canal', 'G1 YOLO', '2026-01-01')", [])?;
        let ky = ch.last_insert_rowid();
        chat_banco::entrar(ch, ky, ag_yolo.id)?;
        chat_banco::dizer(ch, ky, "ajuda", Some(ag_yolo.id), "Preciso de decisão em YOLO")?;

        Ok((kn, ky))
    })
    .unwrap();
    let (u_normal, u_yolo): (String, String) = chat_banco::com(|ch| {
        let un: String = ch.query_row("SELECT uuid FROM canais WHERE id = ?1", [canal_normal], |r| r.get(0))?;
        let uy: String = ch.query_row("SELECT uuid FROM canais WHERE id = ?1", [canal_yolo], |r| r.get(0))?;
        Ok((un, uy))
    })
    .unwrap();
    assert!(!u_normal.is_empty() && !u_yolo.is_empty());

    // 1. Sem opt-in: recusado (nenhuma mensagem ou chamado gravado)
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(
            json!({ "tipo": "swarm_canal_responder_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_normal, "texto": "segue" }),
            "swarm_canal_responder_resp",
        )
        .await;
    assert_eq!(r["ok"], json!(false), "sem opt-in deve recusar: {r}");
    assert!(r["erro"].as_str().unwrap_or("").contains("companion_sem_opt_in"), "{r}");

    // 2. Mesmo COM opt-in, agente com `yolo = true` é explicitamente recusado!
    c.no_a.gerente.definir_companion_optin(&c.banc.caminho, cid_yolo, true).unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(
            json!({ "tipo": "swarm_canal_responder_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_yolo, "texto": "segue yolo" }),
            "swarm_canal_responder_resp",
        )
        .await;
    assert_eq!(r["ok"], json!(false), "agente em YOLO deve ser recusado: {r}");
    assert!(r["erro"].as_str().unwrap_or("").contains("yolo_proibido"), "{r}");
    let chamados_yolo: i64 = chat_banco::com(|ch| {
        Ok(ch.query_row(
            "SELECT COUNT(*) FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE m.canal = ?1",
            [canal_yolo],
            |r| r.get(0),
        )?)
    })
    .unwrap();
    assert_eq!(chamados_yolo, 0, "nenhum chamado pode ter sido gravado para agente YOLO");

    // 3. Com opt-in e sem YOLO: aceita, grava autoria remota estruturada e chamado com origem_remota=1, autorizado_rpc=1, licenca="pede", licenca_teto="pede"
    c.no_a.gerente.definir_companion_optin(&c.banc.caminho, cid_normal, true).unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(
            json!({ "tipo": "swarm_canal_responder_req", "request_uuid": req_id(), "bancada_id": bid, "canal_id": u_normal, "texto": "aprovado com cautela" }),
            "swarm_canal_responder_resp",
        )
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let (autor_json, origem_remota, autorizado_rpc, licenca, licenca_teto): (String, i64, i64, Option<String>, String) = chat_banco::com(|ch| {
        Ok(ch.query_row(
            "SELECT m.autor_json, h.origem_remota, h.autorizado_rpc, h.licenca, h.licenca_teto
             FROM chamados h JOIN mensagens m ON m.id = h.mensagem
             WHERE m.canal = ?1 AND m.texto = 'aprovado com cautela'",
            [canal_normal],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?)
    })
    .unwrap();
    let autor_val: Value = serde_json::from_str(&autor_json).unwrap();
    assert_eq!(autor_val["tipo"], json!("humano"));
    assert!(
        autor_val["id"].as_str().unwrap_or("").starts_with("companion:"),
        "autor_json não pode fingir ser ação local irrestrita: {autor_json}"
    );
    assert!(
        autor_val["handle"].as_str().unwrap_or("").starts_with("@companion-"),
        "handle deve identificar origem companion: {autor_json}"
    );
    assert_eq!(origem_remota, 1, "origem_remota deve ser 1");
    assert_eq!(autorizado_rpc, 1, "autorizado_rpc deve ser 1");
    assert_eq!(licenca.as_deref(), Some("pede"), "licenca jamais pode ser None ou yolo");
    assert_eq!(licenca_teto, "pede", "licenca_teto deve ser 'pede'");

    c.encerrar().await;
}

// ============================================================================================================
// 10. G2 — TOFU P-256 só fixa em Permissao válida + reservada; bloqueia downgrade para v1 após fixada
// ============================================================================================================

#[tokio::test]
async fn e2e_10_g2_tofu_p256_so_em_permissao_e_bloqueia_downgrade_v1() {
    let mut c = montar("e10", false).await;
    let comando = "echo g2-seguro";
    let sha = sha256_comando_hex(comando);
    let (cid, uuid) = c.conversa(
        &c.banc.clone(),
        "Permissão G2",
        &[json!({ "tipo": "permissao", "titulo": "Executar G2", "comando": comando,
                  "opcoes": [{ "id": "opt_once", "nome": "Uma vez", "tipo": "allow_once" }],
                  "resposta": null, "hora": db::agora() })],
    );
    let _ = cid;
    let (kp_lixo, spki_lixo) = nova_chave_p256();
    let (kp_real, spki_real) = nova_chave_p256();
    let comp_sk = c.no_c.signing_key(&c.dono_id);
    let pub_a = c.pub_a;
    let bid = c.bid.clone();

    let enviar_cmd = async |c: &mut Cenario,
                            req: &str,
                            geracao: i64,
                            acao: AcaoConversaRemota,
                            sig_v1: Option<atelier_core::rede::rpc::AssinaturaPermissaoRemota>,
                            sig_v2: Option<AssinaturaPermissaoV2Payload>| -> Value {
        let _ = c.no_c.rx_tela.resubscribe();
        c.no_c
            .gerente
            .enviar_rpc_para_par(
                &pub_a,
                &MensagemRpc::ConversaCmd {
                    request_uuid: req.to_string(),
                    workspace_id: bid.clone(),
                    conversa_uuid: uuid.clone(),
                    geracao_esperada: geracao,
                    acao,
                    assinatura_permissao: sig_v1,
                    assinatura_permissao_v2: sig_v2,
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

    // 1. `Parar` carregando `assinatura_permissao_v2` lixo com `spki_lixo` NÃO pode fixar chave P-256!
    let sig_lixo = AssinaturaPermissaoV2Payload {
        algoritmo: "ecdsa_p256_sha256".into(),
        assinatura_der_b64: vec![0xde, 0xad, 0xbe, 0xef],
        chave_pub_spki_b64: Some(spki_lixo.clone()),
    };
    let _ = enviar_cmd(&mut c, &req_id(), 1, AcaoConversaRemota::Parar, None, Some(sig_lixo)).await;
    assert!(
        !c.no_a.tmp.path().join("companion_p256.json").exists(),
        "Parar com assinatura_permissao_v2 lixo JAMAIS pode fixar chave P-256"
    );

    // 2. `Permissao` com assinatura v2 válida mas geração errada (99 != 1) também NÃO pode fixar (antes de reservar_rpc_request)!
    let exp = agora_unix() + 120;
    let r_gen_ruim = req_id();
    let sig_gen_ruim = assinar_v2(&kp_lixo, Some(&spki_lixo), &r_gen_ruim, &uuid, 0, "opt_once", &sha, exp);
    let ev = enviar_cmd(
        &mut c,
        &r_gen_ruim,
        99,
        AcaoConversaRemota::Permissao {
            evento: 0,
            opcao: "opt_once".into(),
            sha256_comando: sha.clone(),
            expira_em: exp,
        },
        None,
        Some(sig_gen_ruim),
    )
    .await;
    assert_eq!(ev["codigo"], json!("geracao_divergente"), "{ev}");
    assert!(
        !c.no_a.tmp.path().join("companion_p256.json").exists(),
        "Permissao recusada por geracao_divergente NÃO pode fixar chave P-256"
    );

    // 3. `Permissao` válida com `kp_real` + geração 1: fixa `kp_real`!
    let r_ok = req_id();
    let sig_real = assinar_v2(&kp_real, Some(&spki_real), &r_ok, &uuid, 0, "opt_once", &sha, exp);
    let ev = enviar_cmd(
        &mut c,
        &r_ok,
        1,
        AcaoConversaRemota::Permissao {
            evento: 0,
            opcao: "opt_once".into(),
            sha256_comando: sha.clone(),
            expira_em: exp,
        },
        None,
        Some(sig_real),
    )
    .await;
    assert_ne!(ev["codigo"], json!("assinatura_permissao_invalida"), "{ev}");
    assert!(
        c.no_a.tmp.path().join("companion_p256.json").exists(),
        "Permissao válida e reservada deve fixar a chave P-256"
    );

    // 4. ANTI-DOWNGRADE: após chave P-256 fixada, tentativa de `Permissao` só com v1 Ed25519 válida é RECUSADA!
    let r_downgrade = req_id();
    let sig_v1 = assinar_permissao_remota(&comp_sk, &r_downgrade, &uuid, 0, "opt_once", &sha, exp);
    let ev_down = enviar_cmd(
        &mut c,
        &r_downgrade,
        1,
        AcaoConversaRemota::Permissao {
            evento: 0,
            opcao: "opt_once".into(),
            sha256_comando: sha.clone(),
            expira_em: exp,
        },
        Some(sig_v1),
        None,
    )
    .await;
    assert_eq!(ev_down["ok"], json!(false), "downgrade para v1 deve ser recusado: {ev_down}");
    assert_eq!(
        ev_down["codigo"],
        json!("assinatura_permissao_invalida"),
        "downgrade para v1 deve falhar com assinatura_permissao_invalida: {ev_down}"
    );
    assert!(
        ev_down["erro"].as_str().unwrap_or("").contains("downgrade")
            || ev_down["erro"].as_str().unwrap_or("").contains("assinatura_permissao_v2"),
        "{ev_down}"
    );

    c.encerrar().await;
}

// ============================================================================================================
// 11. M1/M3/M4 — Raiz de workspace proibida (.atelier-versoes, conversas, itens), hardlink e 8.3 recusados
// ============================================================================================================

#[tokio::test]
async fn e2e_11_m1_m3_m4_workspace_raiz_proibida_hardlink_e_83_recusados() {
    let mut c = montar("e11", true).await;
    let banc_dir = PathBuf::from(&c.banc.caminho);
    std::fs::create_dir_all(banc_dir.join(".atelier-versoes")).unwrap();
    std::fs::write(banc_dir.join(".atelier-versoes").join("snap.txt"), b"versao secreta").unwrap();
    std::fs::create_dir_all(banc_dir.join("conversas")).unwrap();
    std::fs::create_dir_all(banc_dir.join("itens").join("doc-valido")).unwrap();
    std::fs::write(banc_dir.join("itens").join("doc-valido").join("ok.txt"), b"ok doc").unwrap();

    // Helper: cria item com `pasta` apontando para um caminho específico e vincula a uma conversa sob mandato de A
    let criar_conv_com_pasta_item = |c: &Cenario, pasta: &Path, titulo: &str| -> String {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        let tipo_id: i64 = conn.query_row("SELECT id FROM tipos LIMIT 1", [], |r| r.get(0)).unwrap();
        let item_id = db::criar_item(&conn, &json!({ "titulo": titulo, "tipo_id": tipo_id })).unwrap();
        conn.execute(
            "UPDATE itens SET pasta = ?1 WHERE id = ?2",
            rusqlite::params![pasta.to_string_lossy().as_ref(), item_id],
        )
        .unwrap();
        let cid = conv_banco::criar(&conn, Some(item_id), "claude", Some(&c.banc.caminho), titulo, &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn, cid, &c.dev_a.device_id, 1, &c.dev_a.os, false).unwrap();
        conv_banco::uuid_da_conversa(&conn, cid).unwrap()
    };

    // M1: raízes proibidas (.atelier-versoes, conversas raiz, itens raiz, .git) são recusadas!
    std::fs::create_dir_all(banc_dir.join(".git")).unwrap();
    for (nome, pasta_ruim) in [
        ("versoes", banc_dir.join(".atelier-versoes")),
        ("conversas_raiz", banc_dir.join("conversas")),
        ("itens_raiz", banc_dir.join("itens")),
        ("git", banc_dir.join(".git")),
    ] {
        let cu = criar_conv_com_pasta_item(&c, &pasta_ruim, nome);
        let bid = c.bid.clone();
        let r = c
            .cli()
            .chamar(
                json!({ "tipo": "conversa_explorar_req", "request_uuid": req_id(), "bancada_id": bid,
                        "conversa_uuid": cu, "caminho_relativo": "" }),
                "conversa_explorar_resp",
            )
            .await;
        assert_eq!(r["ok"], json!(false), "M1 raiz '{nome}' deveria ser recusada: {r}");
        assert_eq!(r["codigo"], json!("workspace_indisponivel"), "M1 '{nome}': {r}");
    }

    // M1: pasta legítima sob `<bancada>/itens/doc-valido` É aceita!
    let cu_ok = criar_conv_com_pasta_item(&c, &banc_dir.join("itens").join("doc-valido"), "doc-ok");
    let bid = c.bid.clone();
    let r_ok = c
        .cli()
        .chamar(
            json!({ "tipo": "conversa_explorar_req", "request_uuid": req_id(), "bancada_id": bid,
                    "conversa_uuid": cu_ok, "caminho_relativo": "" }),
            "conversa_explorar_resp",
        )
        .await;
    assert_eq!(r_ok["ok"], json!(true), "pasta sob itens/ deve funcionar: {r_ok}");

    // M3: hardlink dentro do workspace é recusado em abrir_arquivo e omitido em explorar!
    let (_, uuid_ws) = c.conversa(&c.banc.clone(), "Workspace Hardlink", &[]);
    let ws = montar_pasta_trabalho(&c.banc, &uuid_ws);
    let alvo_fora = c.no_a.tmp.path().join("segredo_hardlink.txt");
    std::fs::write(&alvo_fora, b"SEGREDO-VIA-HARDLINK").unwrap();
    let hardlink_no_ws = ws.join("hardlink.txt");
    std::fs::hard_link(&alvo_fora, &hardlink_no_ws).unwrap();

    #[cfg(unix)]
    {
        let bid = c.bid.clone();
        let r_exp = c
            .cli()
            .chamar(
                json!({ "tipo": "conversa_explorar_req", "request_uuid": req_id(), "bancada_id": bid,
                        "conversa_uuid": uuid_ws, "caminho_relativo": "" }),
                "conversa_explorar_resp",
            )
            .await;
        assert_eq!(r_exp["ok"], json!(true), "{r_exp}");
        let nomes: Vec<&str> = r_exp["entradas"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["caminho"].as_str().unwrap())
            .collect();
        assert!(!nomes.contains(&"hardlink.txt"), "hardlink não deve aparecer em explorar: {nomes:?}");

        let bid = c.bid.clone();
        let r_hl = c
            .cli()
            .chamar(
                json!({ "tipo": "conversa_arquivo_abrir_req", "request_uuid": req_id(), "bancada_id": bid,
                        "conversa_uuid": uuid_ws, "caminho_relativo": "hardlink.txt", "incluir_diff": false }),
                "conversa_arquivo_abrir_resp",
            )
            .await;
        assert_eq!(r_hl["ok"], json!(false), "M3 hardlink deve ser recusado: {r_hl}");
        assert_eq!(r_hl["codigo"], json!("caminho_proibido"), "{r_hl}");
        assert!(!r_hl.to_string().contains("SEGREDO-VIA-HARDLINK"));
    }

    // M4: nomes curtos 8.3 (`COFRE~1.DB`, `ATELIE~1`) são recusados
    for curto in ["COFRE~1.DB", "ATELIE~1/x", "GIT~1"] {
        let bid = c.bid.clone();
        let r_83 = c
            .cli()
            .chamar(
                json!({ "tipo": "conversa_arquivo_abrir_req", "request_uuid": req_id(), "bancada_id": bid,
                        "conversa_uuid": uuid_ws, "caminho_relativo": curto, "incluir_diff": false }),
                "conversa_arquivo_abrir_resp",
            )
            .await;
        assert_eq!(r_83["ok"], json!(false), "M4 nome 8.3 '{curto}' deve ser recusado: {r_83}");
    }

    c.encerrar().await;
}

// ============================================================================================================
// 12. M5/M6/N3 — Isolamento por assinante em ajuda mista, kill-switch sem corrida e companion_p256.json corrompido
// ============================================================================================================

#[tokio::test]
async fn e2e_12_m5_m6_n3_isolamento_ajuda_kill_switch_e_pins_corrompido() {
    let mut no_a = NoTeste::novo("e12-a");
    let (banc1, bid1) = criar_workspace_com_item(no_a.tmp.path(), "B1", "b1");
    let (banc2, bid2) = criar_workspace_com_item(no_a.tmp.path(), "B2", "b2");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc1.clone());
        cfg.workspaces.push(banc2.clone());
        cfg.ativa = Some(banc1.caminho.clone());
    }
    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criada.dono_id.clone();
    let pub_a = no_a.pub_ed25519(&dono_id);
    let dev_a = no_a.device();

    // Companion C1 autorizado APENAS para B1; Companion C2 autorizado para B1 e B2!
    let no_c1 = NoTeste::novo("e12-c1");
    let no_c2 = NoTeste::novo("e12-c2");
    parear_companion(&mut no_a, &no_c1, vec![bid1.clone()], "Companion B1").await;
    parear_companion(&mut no_a, &no_c2, vec![bid1.clone(), bid2.clone()], "Companion B1+B2").await;

    // Cria conversa em B1 e em B2, e um canal Swarm que MISTURA B1 + B2 com ajuda pedida pelo agente de B1!
    let criar_conv = |banc: &Workspace, titulo: &str, eventos: &[Value]| -> (i64, String) {
        let conn = no_a.abrir_banco(&banc.caminho);
        let cid = conv_banco::criar(&conn, None, "claude", Some(&banc.caminho), titulo, &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn, cid, &dev_a.device_id, 1, &dev_a.os, false).unwrap();
        for (i, ev) in eventos.iter().enumerate() {
            conv_banco::gravar_evento(&conn, cid, i, ev).unwrap();
        }
        let u = conv_banco::uuid_da_conversa(&conn, cid).unwrap();
        (cid, u)
    };
    let (cid1, _) = criar_conv(&banc1, "Agente B1", &[]);
    let (cid2, _) = criar_conv(&banc2, "Agente B2", &[]);
    let (ag1, ag2) = {
        let conn1 = no_a.abrir_banco(&banc1.caminho);
        let conn2 = no_a.abrir_banco(&banc2.caminho);
        let l1 = conv_banco::ler(&conn1, cid1).unwrap();
        let l2 = conv_banco::ler(&conn2, cid2).unwrap();
        chat_banco::com(|ch| {
            let a1 = chat_banco::registrar(ch, &banc1.caminho, &l1)?;
            let a2 = chat_banco::registrar(ch, &banc2.caminho, &l2)?;
            // Garante bancada_id populado
            ch.execute("UPDATE agentes SET bancada_id = ?1 WHERE id = ?2", rusqlite::params![bid1, a1.id])?;
            ch.execute("UPDATE agentes SET bancada_id = ?1 WHERE id = ?2", rusqlite::params![bid2, a2.id])?;
            Ok((a1, a2))
        })
        .unwrap()
    };
    let canal_misto_id: i64 = chat_banco::com(|ch| {
        ch.execute("INSERT INTO canais (especie, nome, criado_em) VALUES ('canal', 'Misto B1+B2', '2026-01-01')", [])?;
        let k = ch.last_insert_rowid();
        chat_banco::entrar(ch, k, ag1.id)?;
        chat_banco::entrar(ch, k, ag2.id)?;
        chat_banco::dizer(ch, k, "ajuda", Some(ag1.id), "Ajuda do canal misto B1+B2")?;
        Ok(k)
    })
    .unwrap();
    let u_canal_misto: String = chat_banco::com(|ch| {
        Ok(ch.query_row("SELECT uuid FROM canais WHERE id = ?1", [canal_misto_id], |r| r.get(0))?)
    })
    .unwrap();
    assert!(!u_canal_misto.is_empty());

    // Ambos C1 e C2 assinam atenção de B1!
    let mut cli1 = Cli::abrir(&no_c1, no_a.addr(), CanalTransporte::Urgente).await;
    let mut cli2 = Cli::abrir(&no_c2, no_a.addr(), CanalTransporte::Urgente).await;
    cli1.enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid1, "apos_cursor": 0 })).await;
    cli2.enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid1, "apos_cursor": 0 })).await;

    // M5: C2 (autorizado para B1+B2) RECEBE a ajuda do canal misto; C1 (só B1) JAMAIS recebe!
    let s_c2 = cli2
        .esperar(
            Duration::from_secs(8),
            |v| v["tipo"] == "sinal_atencao" && v["pendencia_tipo"] == "ajuda" && v["destino"] == u_canal_misto.as_str(),
            "C2 deve receber ajuda do canal misto B1+B2",
        )
        .await;
    assert_eq!(s_c2["bancada_id"], json!(bid1));
    let sinais_c1 = cli1
        .coletar(Duration::from_millis(1600), |v| {
            v["tipo"] == "sinal_atencao" && v["destino"] == u_canal_misto.as_str()
        })
        .await;
    assert!(
        sinais_c1.is_empty(),
        "M5: C1 autorizado só para B1 jamais pode receber ajuda de canal que mistura B2: {sinais_c1:?}"
    );

    // M6: Kill-switch derruba assinaturas sem corrida — mesmo disparando assinar + kill-switch concorrentemente!
    let g_ks = Arc::clone(&no_a.gerente);
    let ks_task = tokio::spawn(async move {
        g_ks.atualizar_config(AtualizarConfigRede {
            controle_remoto_bloqueado: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    });
    cli1.enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid1, "apos_cursor": 0 })).await;
    ks_task.await.unwrap();
    // Cria uma pergunta nova em B1 após o kill-switch: NENHUM sinal pode chegar a C1 nem C2!
    let _ = criar_conv(&banc1, "Pergunta pós kill-switch", &[pergunta("Não deve vazar!")]);
    let pos_c1 = cli1.coletar(Duration::from_millis(1800), |v| v["tipo"] == "sinal_atencao").await;
    let pos_c2 = cli2.coletar(Duration::from_millis(1800), |v| v["tipo"] == "sinal_atencao").await;
    assert!(pos_c1.is_empty(), "M6 C1 não pode receber sinal após kill-switch: {pos_c1:?}");
    assert!(pos_c2.is_empty(), "M6 C2 não pode receber sinal após kill-switch: {pos_c2:?}");

    // Desliga kill-switch para testar N3 (`companion_p256.json` corrompido falha fechado!)
    no_a.gerente
        .atualizar_config(AtualizarConfigRede {
            controle_remoto_bloqueado: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    let comando = "echo n3-corrompido";
    let sha = sha256_comando_hex(comando);
    let (cid_p, uuid_p) = criar_conv(
        &banc1,
        "Permissão N3",
        &[json!({ "tipo": "permissao", "titulo": "Executar N3", "comando": comando,
                  "opcoes": [{ "id": "opt_once", "nome": "Uma vez", "tipo": "allow_once" }],
                  "resposta": null, "hora": db::agora() })],
    );
    no_a.gerente.definir_companion_optin(&banc1.caminho, cid_p, true).unwrap();

    // Corrompe `companion_p256.json` em disco: qualquer tentativa de Permissao (v2 ou v1) deve FALHAR FECHADO!
    std::fs::write(no_a.tmp.path().join("companion_p256.json"), b"{json corrompido!!!").unwrap();
    let (kp, spki) = nova_chave_p256();
    let exp = agora_unix() + 120;
    let r_corromp = req_id();
    let sig_v2 = assinar_v2(&kp, Some(&spki), &r_corromp, &uuid_p, 0, "opt_once", &sha, exp);
    let resp_v2 = cli1
        .chamar(
            serde_json::to_value(MensagemRpc::ConversaCmd {
                request_uuid: r_corromp,
                workspace_id: bid1.clone(),
                conversa_uuid: uuid_p.clone(),
                geracao_esperada: 1,
                acao: AcaoConversaRemota::Permissao {
                    evento: 0,
                    opcao: "opt_once".into(),
                    sha256_comando: sha.clone(),
                    expira_em: exp,
                },
                assinatura_permissao: None,
                assinatura_permissao_v2: Some(sig_v2),
            })
            .unwrap(),
            "conversa_cmd_resp",
        )
        .await;
    assert_eq!(resp_v2["ok"], json!(false), "N3 pins corrompido deve falhar fechado (v2): {resp_v2}");
    assert_eq!(resp_v2["codigo"], json!("assinatura_permissao_invalida"), "{resp_v2}");

    let r_corromp_v1 = req_id();
    let c1_sk = no_c1.signing_key(&dono_id);
    let sig_v1 = assinar_permissao_remota(&c1_sk, &r_corromp_v1, &uuid_p, 0, "opt_once", &sha, exp);
    let resp_v1 = cli1
        .chamar(
            serde_json::to_value(MensagemRpc::ConversaCmd {
                request_uuid: r_corromp_v1,
                workspace_id: bid1.clone(),
                conversa_uuid: uuid_p.clone(),
                geracao_esperada: 1,
                acao: AcaoConversaRemota::Permissao {
                    evento: 0,
                    opcao: "opt_once".into(),
                    sha256_comando: sha.clone(),
                    expira_em: exp,
                },
                assinatura_permissao: Some(sig_v1),
                assinatura_permissao_v2: None,
            })
            .unwrap(),
            "conversa_cmd_resp",
        )
        .await;
    assert_eq!(resp_v1["ok"], json!(false), "N3 pins corrompido deve falhar fechado (v1): {resp_v1}");
    assert_eq!(resp_v1["codigo"], json!("assinatura_permissao_invalida"), "{resp_v1}");

    let _ = pub_a;
    no_a.gerente.pausar_rede().await.unwrap();
    no_c1.gerente.pausar_rede().await.unwrap();
    no_c2.gerente.pausar_rede().await.unwrap();
}

// ============================================================================================================
// 13-16. v0.7.2: bancadas liberadas ao Companion (resolução canônica no pareamento + edição pós-pareamento)
// ============================================================================================================

/// A (Desktop) com duas bancadas na Rede Pessoal (`atelier` e `Segunda`) e C (futuro Companion) ainda sem parear.
struct Duo {
    no_a: NoTeste,
    no_c: NoTeste,
    banc_a: Workspace,
    bid_a: String,
    bid_b: String,
    dono_id: String,
    dev_a: DeviceLocal,
}

async fn montar_duo(prefixo: &str) -> Duo {
    let no_a = NoTeste::novo(&format!("{prefixo}-a"));
    let (banc_a, bid_a) = criar_workspace_com_item(no_a.tmp.path(), "atelier", "atelier");
    let (banc_b, bid_b) = criar_workspace_com_item(no_a.tmp.path(), "Segunda", "segunda");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.workspaces.push(banc_b);
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    let no_c = NoTeste::novo(&format!("{prefixo}-c"));
    let criada = no_a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    let dev_a = no_a.device();
    Duo { no_a, no_c, banc_a, bid_a, bid_b, dono_id: criada.dono_id, dev_a }
}

impl Duo {
    async fn abrir_cli(&self) -> Cli {
        Cli::abrir(&self.no_c, self.no_a.addr(), CanalTransporte::Urgente).await
    }

    /// `(device_id, x25519_pub)` do Companion pareado, como o desktop o enxerga.
    fn companion(&self) -> (String, [u8; 32], Vec<String>) {
        let est = self.no_a.gerente.estado_atual().unwrap();
        let d = est
            .dispositivos
            .iter()
            .find(|d| d.registro.papel == PapelDispositivo::Companion)
            .expect("Companion pareado");
        (d.registro.device_id.clone(), d.registro.x25519_pub, d.workspaces_autorizados.clone())
    }

    fn nova_conversa(&self, titulo: &str) -> String {
        let conn = self.no_a.abrir_banco(&self.banc_a.caminho);
        let cid = conv_banco::criar(&conn, None, "claude", Some(&self.banc_a.caminho), titulo, &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn, cid, &self.dev_a.device_id, 1, &self.dev_a.os, false).unwrap();
        ligar_para_teste(&self.banc_a.caminho, cid, &[]);
        conv_banco::uuid_da_conversa(&conn, cid).unwrap()
    }
}

async fn hello(cli: &mut Cli) -> Value {
    cli.chamar(
        json!({ "tipo": "companion_hello", "request_uuid": req_id(), "protocolo_versao": 1,
                "app_versao": "0.7.2", "device_id": "dev-android", "bancadas_solicitadas": [] }),
        "companion_hello_resp",
    )
    .await
}

fn autorizadas_do_hello(r: &Value) -> Vec<String> {
    let mut v: Vec<String> = r["bancadas_autorizadas"]
        .as_array()
        .unwrap_or_else(|| panic!("hello sem bancadas_autorizadas: {r}"))
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    v.sort();
    v
}

fn ordenadas(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

async fn listar_conversas(cli: &mut Cli, bid: &str) -> Value {
    cli.chamar(
        json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }),
        "conversa_listar_resp",
    )
    .await
}

#[tokio::test]
async fn e2e_13_pareamento_por_nome_resolve_para_uuid_e_hello_lista_a_workspace() {
    let mut d = montar_duo("e13").await;
    let uuid_conv = d.nova_conversa("Conversa do atelier");
    // o que a UI antiga mandava: o NOME da bancada
    parear_companion(&mut d.no_a, &d.no_c, vec!["atelier".into()], "Android Companion").await;

    let mut cli = d.abrir_cli().await;
    let r = hello(&mut cli).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(autorizadas_do_hello(&r), vec![d.bid_a.clone()], "o nome tem de virar o UUID canônico");

    let lista = listar_conversas(&mut cli, &d.bid_a).await;
    assert_eq!(lista["ok"], json!(true), "{lista}");
    assert_eq!(lista["conversas"][0]["conversa_uuid"], json!(uuid_conv));
    // a outra bancada continua fechada para o celular
    let outra = listar_conversas(&mut cli, &d.bid_b).await;
    assert_eq!(outra["ok"], json!(false), "{outra}");

    // a UI do desktop recebe os UUIDs canônicos do Companion (e nada para o próprio PC)
    let (_, _, ui) = d.companion();
    assert_eq!(ui, vec![d.bid_a.clone()]);
    let est = d.no_a.gerente.estado_atual().unwrap();
    let par = est.dispositivos.iter().find(|x| x.registro.papel == PapelDispositivo::Par).unwrap();
    assert!(par.workspaces_autorizados.is_empty());

    d.no_a.gerente.pausar_rede().await.unwrap();
    d.no_c.gerente.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn e2e_14_pareamento_por_uuid_prefixo_e_caminho_funciona_igual_e_desconhecida_da_erro() {
    let mut d = montar_duo("e14").await;

    // erro explícito: nunca grava lista vazia calada nem abre a janela
    let e = d
        .no_a
        .gerente
        .iniciar_pareamento(PapelDispositivo::Companion, vec!["atelier".into(), "bancada-fantasma".into()])
        .await
        .unwrap_err();
    assert!(e.to_string().contains("'bancada-fantasma' não encontrada"), "{e}");
    let e = d
        .no_a
        .gerente
        .iniciar_pareamento(PapelDispositivo::Companion, vec![format!("bancada:{}", Uuid::new_v4())])
        .await
        .unwrap_err();
    assert!(e.to_string().contains("não encontrada"), "{e}");

    // nome ambíguo pede o ID; bancada local ainda fora da rede é recusada com aviso claro
    let (extra, _) = criar_workspace_com_item(d.no_a.tmp.path(), "ATELIER", "atelier-dois");
    d.no_a.cfg.write().unwrap().workspaces.push(extra);
    let e = d
        .no_a
        .gerente
        .iniciar_pareamento(PapelDispositivo::Companion, vec!["atelier".into(), "Atelier".into()])
        .await
        .unwrap_err();
    assert!(e.to_string().contains("2 bancadas") && e.to_string().contains("informe o ID"), "{e}");
    let e = d
        .no_a
        .gerente
        .iniciar_pareamento(PapelDispositivo::Companion, vec!["ATELIER".into()])
        .await
        .unwrap_err();
    assert!(e.to_string().contains("não está compartilhada"), "{e}");

    // UUID puro + `bancada:<uuid>` + caminho da pasta, com repetição (deduplicada)
    let dados = d
        .no_a
        .gerente
        .iniciar_pareamento(
            PapelDispositivo::Companion,
            vec![d.bid_a.clone(), format!("bancada:{}", d.bid_b), d.banc_a.caminho.clone(), d.bid_a.clone()],
        )
        .await
        .unwrap();
    assert_eq!(dados.workspaces_autorizados, vec![d.bid_a.clone(), d.bid_b.clone()]);
    d.no_a.gerente.cancelar_pareamento();
    parear_companion(&mut d.no_a, &d.no_c, vec![d.bid_a.clone(), format!("bancada:{}", d.bid_b)], "Android").await;

    let mut cli = d.abrir_cli().await;
    let r = hello(&mut cli).await;
    assert_eq!(autorizadas_do_hello(&r), ordenadas(vec![d.bid_a.clone(), d.bid_b.clone()]), "{r}");

    d.no_a.gerente.pausar_rede().await.unwrap();
    d.no_c.gerente.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn e2e_15_atualizar_workspaces_libera_e_revoga_na_hora_sem_novo_pareamento() {
    let mut d = montar_duo("e15").await;
    let uuid_conv = d.nova_conversa("Conversa do atelier");
    // celular pareado "sem nenhuma bancada" (o caso do Paulo: lista legada que nunca bateu com UUID)
    parear_companion(&mut d.no_a, &d.no_c, vec![], "Android Companion").await;
    let (comp_id, comp_x25519, ui) = d.companion();
    assert!(ui.is_empty());

    let mut cli = d.abrir_cli().await;
    let r = hello(&mut cli).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert!(autorizadas_do_hello(&r).is_empty(), "{r}");
    let l = listar_conversas(&mut cli, &d.bid_a).await;
    assert_eq!(l["ok"], json!(false), "sem bancada liberada nada lista: {l}");

    // entradas inválidas não gravam nada (nem parcialmente)
    for ruim in [vec!["atelier".to_string(), "fantasma".to_string()], vec!["bancada:zzz".to_string()]] {
        let e = d.no_a.gerente.atualizar_workspaces_companion(&comp_id, ruim).await.unwrap_err();
        assert!(e.to_string().contains("não encontrada"), "{e}");
    }
    assert!(d.companion().2.is_empty());

    // ADICIONAR por nome: vale já na mesma conexão (hello e conversa_listar), sem derrubar nada
    let r = d.no_a.gerente.atualizar_workspaces_companion(&comp_id, vec!["atelier".into()]).await.unwrap();
    assert_eq!(r, vec![d.bid_a.clone()]);
    let h = hello(&mut cli).await;
    assert_eq!(autorizadas_do_hello(&h), vec![d.bid_a.clone()], "{h}");
    let l = listar_conversas(&mut cli, &d.bid_a).await;
    assert_eq!(l["ok"], json!(true), "{l}");
    assert_eq!(l["conversas"][0]["conversa_uuid"], json!(uuid_conv));
    assert_eq!(d.companion().2, vec![d.bid_a.clone()]);

    // idempotente: mesma lista não muda nada
    let seq_antes = CatalogoDono::abrir(&d.no_a.gerente.caminho_catalogo())
        .unwrap()
        .reconstruir_estado_atual()
        .unwrap()
        .cabeca_log
        .seq;
    let r = d.no_a.gerente.atualizar_workspaces_companion(&comp_id, vec![d.bid_a.clone()]).await.unwrap();
    assert_eq!(r, vec![d.bid_a.clone()]);
    let seq_depois = CatalogoDono::abrir(&d.no_a.gerente.caminho_catalogo())
        .unwrap()
        .reconstruir_estado_atual()
        .unwrap()
        .cabeca_log
        .seq;
    assert_eq!(seq_antes, seq_depois, "lista idêntica não pode gerar evento no log");

    // acrescentar a segunda (UUID) mantendo a primeira
    let r = d
        .no_a
        .gerente
        .atualizar_workspaces_companion(&comp_id, vec![d.bid_a.clone(), format!("bancada:{}", d.bid_b)])
        .await
        .unwrap();
    assert_eq!(r, ordenadas(vec![d.bid_a.clone(), d.bid_b.clone()]));
    let h = hello(&mut cli).await;
    assert_eq!(autorizadas_do_hello(&h), ordenadas(vec![d.bid_a.clone(), d.bid_b.clone()]));

    // REMOVER a primeira: acesso some na hora e a conexão aberta do celular é derrubada
    let r = d.no_a.gerente.atualizar_workspaces_companion(&comp_id, vec![d.bid_b.clone()]).await.unwrap();
    assert_eq!(r, vec![d.bid_b.clone()]);
    assert!(cli.proximo(Duration::from_secs(5)).await.is_none(), "conexão do celular deveria ter caído");
    let mut cli2 = d.abrir_cli().await;
    let h = hello(&mut cli2).await;
    assert_eq!(autorizadas_do_hello(&h), vec![d.bid_b.clone()], "{h}");
    let l = listar_conversas(&mut cli2, &d.bid_a).await;
    assert_eq!(l["ok"], json!(false), "bancada removida não lista mais: {l}");
    assert_eq!(d.companion().2, vec![d.bid_b.clone()]);

    // esvaziar tudo e liberar de novo a mesma bancada removida
    let r = d.no_a.gerente.atualizar_workspaces_companion(&comp_id, vec![]).await.unwrap();
    assert!(r.is_empty());
    let r = d.no_a.gerente.atualizar_workspaces_companion(&comp_id, vec!["atelier".into()]).await.unwrap();
    assert_eq!(r, vec![d.bid_a.clone()]);

    // fronteira de chaves: o celular só tem K_rede, K_catalogo e K_bancada — nunca K_cofre_sync nem K_canal
    let cat = CatalogoDono::abrir(&d.no_a.gerente.caminho_catalogo()).unwrap();
    let envs = cat.listar_envelopes_para_destinatario(&comp_x25519).unwrap();
    assert!(!envs.is_empty());
    for e in &envs {
        assert!(
            matches!(e.tipo_chave, TipoChave::Rede | TipoChave::Catalogo | TipoChave::Workspace),
            "envelope proibido para Companion: {:?} {}",
            e.tipo_chave,
            e.escopo_id
        );
    }
    let anel_c = d.no_c.chaveiro.carregar_anel(&d.dono_id).unwrap().unwrap();
    assert!(anel_c.k_cofre_sync.is_empty() && anel_c.k_canal.is_empty(), "Companion nunca recebe K_cofre_sync/K_canal");

    d.no_a.gerente.pausar_rede().await.unwrap();
    d.no_c.gerente.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn e2e_16_atualizar_workspaces_recusa_computador_revogado_e_quem_nao_e_admin() {
    let mut d = montar_duo("e16").await;
    parear_companion(&mut d.no_a, &d.no_c, vec![d.bid_a.clone()], "Android Companion").await;
    let (comp_id, _, _) = d.companion();

    // Computador (par) nunca recebe bancadas por aqui
    let e = d.no_a.gerente.atualizar_workspaces_companion(&d.dev_a.device_id, vec![d.bid_a.clone()]).await.unwrap_err();
    assert!(e.to_string().contains("não é um celular"), "{e}");
    // dispositivo inexistente
    assert!(d.no_a.gerente.atualizar_workspaces_companion("nao-existe", vec![]).await.is_err());
    // o próprio celular não é admin: não pode se auto-liberar bancadas
    assert!(d.no_c.gerente.atualizar_workspaces_companion(&comp_id, vec![d.bid_b.clone()]).await.is_err());
    assert_eq!(d.companion().2, vec![d.bid_a.clone()], "nada pode ter mudado");

    // revogado: recusa
    d.no_a.gerente.revogar_dispositivo(&comp_id, Some("teste".into())).await.unwrap();
    let e = d.no_a.gerente.atualizar_workspaces_companion(&comp_id, vec![d.bid_b.clone()]).await.unwrap_err();
    assert!(e.to_string().contains("não está ativo"), "{e}");
    let est = d.no_a.gerente.estado_atual().unwrap();
    let revogado = est.dispositivos.iter().find(|x| x.registro.device_id == comp_id).unwrap();
    assert!(revogado.workspaces_autorizados.is_empty(), "revogado não expõe bancadas na UI");

    d.no_a.gerente.pausar_rede().await.unwrap();
    d.no_c.gerente.pausar_rede().await.unwrap();
}


// ============================================================================================================
// 17. escrita e permissões liberadas por padrão; o toggle local do celular vira somente leitura
// ============================================================================================================

#[tokio::test]
async fn e2e_17_somente_leitura_bloqueia_escrita_e_permissao_e_o_estado_da_ui_reflete() {
    let mut c = montar("e17", false).await;
    let (_cid, uuid) = c.conversa(&c.banc.clone(), "Escrita", &[]);
    let dev_c = c.no_c.device().device_id;
    let pub_a = c.pub_a;
    let bid = c.bid.clone();

    let ui_somente_leitura = |c: &Cenario| {
        let est = c.no_a.gerente.estado_atual().unwrap();
        let d = est.dispositivos.iter().find(|d| d.registro.papel == PapelDispositivo::Companion).unwrap();
        d.somente_leitura
    };
    assert!(!ui_somente_leitura(&c), "padrão: celular escreve");

    let cmd = async |c: &mut Cenario, acao: AcaoConversaRemota| -> Value {
        let _ = c.no_c.rx_tela.resubscribe();
        let req = req_id();
        c.no_c
            .gerente
            .enviar_rpc_para_par(
                &pub_a,
                &MensagemRpc::ConversaCmd {
                    request_uuid: req.clone(),
                    workspace_id: bid.clone(),
                    conversa_uuid: uuid.clone(),
                    geracao_esperada: 1,
                    acao,
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .await
            .unwrap();
        esperar_evento_tela(
            &mut c.no_c.rx_tela,
            Duration::from_secs(8),
            |ev| ev["evento"] == "conversa_cmd_resp" && ev["request_uuid"] == req.as_str(),
            "conversa_cmd_resp",
        )
        .await
    };
    let enviar = || AcaoConversaRemota::Enviar { texto: "oi".into(), anexos_uuids: vec![], referencias: vec![] };
    let permissao = || AcaoConversaRemota::Permissao {
        evento: 0,
        opcao: "opt_once".into(),
        sha256_comando: "00".repeat(32),
        expira_em: agora_unix() + 120,
    };

    // padrão (sem nenhum opt-in): a trava de escrita não nega; a próxima barreira (a política de referências, ou o
    // evento inexistente) é que fala, nunca `companion_sem_opt_in`
    let r = cmd(&mut c, permissao()).await;
    assert_ne!(r["codigo"], json!("companion_sem_opt_in"), "liberado por padrão: {r}");

    // o admin restringe o celular: escrita e permissão voltam a ser negadas, e a UI mostra o interruptor
    assert!(c.no_a.gerente.definir_companion_somente_leitura(&dev_c, true).await.unwrap());
    assert!(ui_somente_leitura(&c));
    for acao in [enviar(), permissao()] {
        let r = cmd(&mut c, acao).await;
        assert_eq!(r["ok"], json!(false), "{r}");
        assert_eq!(r["codigo"], json!("companion_sem_opt_in"), "{r}");
        assert!(r["erro"].as_str().unwrap_or("").contains("somente leitura") || r["motivo"].as_str().unwrap_or("").contains("somente leitura") || r.to_string().contains("somente leitura"), "{r}");
    }
    // `Parar` e a leitura seguem valendo em somente leitura
    let r = cmd(&mut c, AcaoConversaRemota::Parar).await;
    assert_ne!(r["codigo"], json!("companion_sem_opt_in"), "{r}");

    // persistiu em config.toml (local) e religar remove a marca
    assert!(c.no_a.cfg.read().unwrap().local.companions_somente_leitura.contains(&dev_c));
    assert!(!c.no_a.gerente.definir_companion_somente_leitura(&dev_c, false).await.unwrap());
    assert!(!ui_somente_leitura(&c));
    assert!(c.no_a.cfg.read().unwrap().local.companions_somente_leitura.is_empty());
    let r = cmd(&mut c, permissao()).await;
    assert_ne!(r["codigo"], json!("companion_sem_opt_in"), "{r}");

    // alvo inválido: desconhecido ou computador (Par) nunca grava nada
    assert!(c.no_a.gerente.definir_companion_somente_leitura("nao-existe", true).await.is_err());
    assert!(c.no_a.gerente.definir_companion_somente_leitura(&c.dev_a.device_id, true).await.is_err());
    assert!(c.no_a.cfg.read().unwrap().local.companions_somente_leitura.is_empty());
    c.encerrar().await;
}

// ============================================================================================================
// 18. só conversa realmente ligada no PC: lista, `em_andamento` da memória e sinal de atenção
// ============================================================================================================

#[tokio::test]
async fn e2e_18_conversa_desligada_nao_lista_e_nao_gera_sinal_mesmo_com_turno_preso_no_banco() {
    let mut c = montar("e18", true).await;
    let (id_on, uuid_on) = c.conversa(&c.banc.clone(), "Ligada", &[pergunta("Ativa?")]);
    let (id_off, uuid_off) = c.conversa_desligada(&c.banc.clone(), "Desligada", &[pergunta("Fantasma?")]);
    // o SQLite diz "executando" nas duas: o estado preso de uma conversa que foi desligada no meio do turno
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        conn.execute("UPDATE conversas SET mandatario_turno_ativo = 'executando'", []).unwrap();
        conn.execute("UPDATE conversas SET agente = 'codex' WHERE id = ?1", [id_on]).unwrap();
        conn.execute("UPDATE conversas SET agente = 'opencode' WHERE id = ?1", [id_off]).unwrap();
    }
    let bid = c.bid.clone();
    c.cli().enviar(&json!({ "tipo": "sinal_atencao_assinar", "bancada_id": bid, "apos_cursor": 0 })).await;
    let s = c
        .cli()
        .esperar(Duration::from_secs(8), |v| v["tipo"] == "sinal_atencao" && v["pendencia_tipo"] == "pergunta", "pergunta da ligada")
        .await;
    assert_eq!(s["titulo"], json!("Ativa?"));
    assert_eq!(s["destino"], json!(uuid_on));

    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    let lista = r["conversas"].as_array().unwrap();
    let uuids: Vec<&str> = lista.iter().map(|x| x["conversa_uuid"].as_str().unwrap()).collect();
    assert_eq!(uuids, vec![uuid_on.as_str()], "só a ligada aparece: {r}");
    assert_eq!(lista[0]["agente"], "codex");
    assert_eq!(lista[0]["aberta"], true);
    assert_eq!(lista[0]["em_andamento"], json!(false), "o `executando` preso do banco não vale");
    assert_eq!(lista[0]["pendencias"], json!(1));

    // nenhum sinal da desligada, nem no que ainda chega
    let extras = c.cli().coletar(Duration::from_millis(2500), |v| v["tipo"] == "sinal_atencao").await;
    assert!(extras.iter().all(|v| v["destino"] != uuid_off.as_str() && v["titulo"] != "Fantasma?"), "{extras:?}");

    // ligou de verdade (agente trabalhando): entra na lista com `em_andamento` real e passa a sinalizar
    atelier_core::conversa::forcar_estado_viva_para_teste(
        &c.banc.caminho,
        id_off,
        EstadoVivaResumo { sessao_ligada: true, trabalhando: true, pendencias: 1 },
    );
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    let off = r["conversas"].as_array().unwrap().iter().find(|x| x["conversa_uuid"] == uuid_off.as_str()).expect("ligou: aparece");
    assert_eq!(off["agente"], "opencode");
    assert_eq!(off["aberta"], true);
    assert_eq!(off["em_andamento"], json!(true));
    let s2 = c
        .cli()
        .esperar(Duration::from_secs(8), |v| v["tipo"] == "sinal_atencao" && v["titulo"] == "Fantasma?", "ligada, agora sinaliza")
        .await;
    assert_eq!(s2["destino"], json!(uuid_off));

    // desligou outra vez: some da lista e o sinal que estava aberto é resolvido
    atelier_core::conversa::limpar_estado_viva_para_teste(&c.banc.caminho, id_off);
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid }), "conversa_listar_resp")
        .await;
    assert!(r["conversas"].as_array().unwrap().iter().all(|x| x["conversa_uuid"] != uuid_off.as_str()), "{r}");
    c.cli()
        .esperar(Duration::from_secs(8), |v| v["tipo"] == "sinal_atencao" && v["titulo"] == "Fantasma?" && v["resolvido"] == true, "sinal da desligada resolvido")
        .await;
    let _ = id_on;
    c.encerrar().await;
}


// ============================================================================================================
// 19. histórico efêmero + lazy: `conversa_assinar` manda só a última página leve e o resto vem por `conversa_historico_*`
// ============================================================================================================

#[tokio::test]
async fn e2e_19_assinar_manda_foto_enxuta_e_historico_pagina_sob_demanda() {
    let mut c = montar("e19", true).await;
    // 30 trocas com ferramenta (300 KB de saída e de diff) e pensamento de 100 KB: ~15 MB de JSON, bem acima do frame de 4 MiB
    let mut eventos: Vec<Value> = Vec::new();
    for i in 0..30 {
        eventos.push(json!({ "tipo": "usuario", "texto": format!("pergunta {i}") }));
        eventos.push(json!({ "tipo": "pensamento", "texto": "p".repeat(100 * 1024) }));
        eventos.push(json!({ "tipo": "ferramenta", "id": format!("t{i}"), "titulo": "Edit", "kind": "edit", "nome": "Edit",
                             "status": "completed", "locais": ["a.rs"], "saida": "s".repeat(300 * 1024),
                             "diffs": [{ "caminho": "a.rs", "antes": "a".repeat(150 * 1024), "depois": "b".repeat(150 * 1024) }] }));
        eventos.push(json!({ "tipo": "texto", "texto": format!("resposta {i}") }));
    }
    let (cid, uuid) = c.conversa(&c.banc.clone(), "Gigante", &eventos);
    let bruto: usize = {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        let ev = conv_banco::eventos(&conn, cid).unwrap();
        assert_eq!(ev.len(), eventos.len());
        serde_json::to_vec(&ev).unwrap().len()
    };
    assert!(bruto > 12_000_000, "{bruto}");

    let bid = c.bid.clone();
    c.cli().enviar(&json!({ "tipo": "conversa_assinar", "bancada_id": bid, "conversa_uuid": uuid })).await;
    let foto = c
        .cli()
        .esperar(Duration::from_secs(15), |v| v["tipo"] == "conversa_streaming" && v["evento"]["op"] == "tudo", "foto inicial enxuta")
        .await;
    let f = &foto["evento"];
    assert_eq!(f["meta"]["agente"], "claude");
    let tam = serde_json::to_vec(&foto).unwrap().len();
    assert!(tam < 1_600_000, "a foto tem {tam} bytes (o frame do canal é 4 MiB)");
    let pagina = f["eventos"].as_array().unwrap();
    // 12 mensagens visíveis = 6 trocas (usuário + texto); pensamento fora, ferramenta sem saída nem conteúdo de diff
    assert_eq!(pagina.iter().filter(|e| matches!(e["tipo"].as_str(), Some("usuario" | "texto"))).count(), 12);
    assert!(pagina.iter().all(|e| e["tipo"] != "pensamento" && e["tipo"] != "retorno"));
    for e in pagina.iter().filter(|e| e["tipo"] == "ferramenta") {
        assert!(e.get("saida").is_none(), "{e}");
        assert_eq!(e["diffs"], json!([{ "caminho": "a.rs" }]));
    }
    let seqs: Vec<i64> = pagina.iter().map(|e| e["seq"].as_i64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "ordem crescente: {seqs:?}");
    assert_eq!(*seqs.last().unwrap(), eventos.len() as i64 - 1, "o último evento real mantém o seq do fio");
    assert_eq!(f["tem_mais"], json!(true));
    assert_eq!(f["primeiro_seq"], json!(seqs[0]));
    assert!(f.get("trabalhando").is_some() && f["conversa"].is_object(), "o resto do quadro segue na foto");

    // páginas anteriores sob demanda, até o começo, sem buraco nem repetição
    let mut vistos: Vec<i64> = seqs.clone();
    let mut cursor = f["primeiro_seq"].as_i64();
    let mut paginas = 0;
    loop {
        let bid = c.bid.clone();
        let r = c
            .cli()
            .chamar(
                json!({ "tipo": "conversa_historico_req", "request_uuid": req_id(), "bancada_id": bid, "conversa_uuid": uuid,
                        "antes_de": cursor, "limite": 10 }),
                "conversa_historico_resp",
            )
            .await;
        assert_eq!(r["ok"], json!(true), "{r}");
        assert_eq!(r["conversa_uuid"], json!(uuid));
        assert!(serde_json::to_vec(&r).unwrap().len() < 1_600_000);
        let ev = r["eventos"].as_array().unwrap();
        let s: Vec<i64> = ev.iter().map(|e| e["seq"].as_i64().unwrap()).collect();
        assert!(s.iter().all(|x| Some(*x) < cursor), "só eventos antes do cursor: {s:?} / {cursor:?}");
        vistos.extend(s);
        paginas += 1;
        if r["tem_mais"] != json!(true) {
            break;
        }
        cursor = r["primeiro_seq"].as_i64();
        assert!(cursor.is_some() && paginas < 10);
    }
    vistos.sort_unstable();
    let esperado: Vec<i64> = (0..eventos.len() as i64).filter(|i| i % 4 != 1).collect(); // tudo menos o pensamento
    assert_eq!(vistos, esperado, "o histórico inteiro, uma vez só");

    // vale também em somente leitura (é leitura), mas nunca fora da bancada autorizada nem de conversa desconhecida
    let dev_c = c.no_c.device().device_id;
    c.no_a.gerente.definir_companion_somente_leitura(&dev_c, true).await.unwrap();
    let bid = c.bid.clone();
    let r = c
        .cli()
        .chamar(json!({ "tipo": "conversa_historico_req", "request_uuid": req_id(), "bancada_id": bid, "conversa_uuid": uuid }), "conversa_historico_resp")
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(r["eventos"].as_array().unwrap().len(), pagina_len_15(&r));
    for (workspace, conversa) in [(c.bid.clone(), "inexistente".to_string()), (c.bid_oculta.clone(), uuid.clone()), (c.bid_privada.clone(), uuid.clone())] {
        let r = c
            .cli()
            .chamar(json!({ "tipo": "conversa_historico_req", "request_uuid": req_id(), "bancada_id": workspace, "conversa_uuid": conversa }), "conversa_historico_resp")
            .await;
        assert_eq!(r["ok"], json!(false), "{r}");
        assert!(r["eventos"].as_array().is_none_or(Vec::is_empty));
        assert!(r["erro"].as_str().is_some_and(|e| !e.is_empty()));
    }
    c.encerrar().await;
}

/// O `limite` padrão (15 mensagens visíveis) mais as ferramentas que vão junto.
fn pagina_len_15(r: &Value) -> usize {
    let ev = r["eventos"].as_array().unwrap();
    assert_eq!(ev.iter().filter(|e| matches!(e["tipo"].as_str(), Some("usuario" | "texto"))).count(), 15);
    ev.len()
}

fn instalar_agente_falso_claude() {
    static INSTALADO: std::sync::Once = std::sync::Once::new();
    INSTALADO.call_once(|| {
        let casa = home_global();
        let falso = apoio::exemplo("agente_falso");
        let sufixo = std::env::consts::EXE_SUFFIX;
        for destino in [
            casa.join(format!("bin/claude{sufixo}")),
            casa.join(format!("acp/claude/claude-agent-acp{sufixo}")),
        ] {
            std::fs::create_dir_all(destino.parent().unwrap()).unwrap();
            std::fs::copy(&falso, destino).unwrap();
        }
    });
}

#[tokio::test]
async fn e2e_20_tirar_da_fila_preserva_fila_visivel_na_foto_e_no_delta() {
    instalar_agente_falso_claude();

    let mut c = montar("e20", true).await;
    let (cid, uuid) = c.conversa(&c.banc, "Fila", &[]);
    let caminho = c.banc.caminho.clone();
    let (guarda, mut quadros, _, _) = conversa::assinar_conversa_remota(&caminho, cid).unwrap();
    for (texto, oculto, retorno) in [
        ("{{demora 60}}", false, None),
        ("Cancelar esta", false, None),
        ("Manter esta", false, None),
        ("Interna", true, None),
        ("Relato", false, Some(json!([]))),
    ] {
        conversa::enviar_cmd(
            &caminho,
            cid,
            Cmd::Enviar {
                texto: texto.into(),
                anexos: vec![],
                referencias: vec![],
                oculto,
                da_fila: None,
                retorno,
            },
        )
        .unwrap();
    }
    let fila = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let quadro: Value = serde_json::from_str(&quadros.recv().await.unwrap()).unwrap();
            if let Some(fila) = quadro["fila"].as_array().filter(|fila| fila.len() == 4) {
                break fila.clone();
            }
        }
    })
    .await
    .expect("quatro mensagens na fila do ator");

    let bid = c.bid.clone();
    c.cli().enviar(&json!({ "tipo": "conversa_assinar", "bancada_id": bid, "conversa_uuid": uuid })).await;
    let foto = c.cli().esperar(
        Duration::from_secs(10),
        |v| v["tipo"] == "conversa_streaming" && v["conversa_uuid"] == uuid && v["evento"]["op"] == "tudo",
        "foto com a fila visível",
    ).await;
    assert_eq!(foto["evento"]["fila"], json!(&fila[..2]));

    let req = req_id();
    c.cli().enviar(&json!({
        "tipo": "conversa_cmd", "request_uuid": req, "bancada_id": bid,
        "conversa_uuid": uuid, "geracao_esperada": 1,
        "acao": { "acao": "tirar_da_fila", "id": fila[0]["id"] }
    })).await;
    let mut aceito = false;
    let mut recebeu_delta = false;
    c.cli().esperar(
        Duration::from_secs(10),
        |v| {
            if v["tipo"] == "conversa_cmd_resp" && v["request_uuid"] == req {
                assert_eq!(v["ok"], true, "{v}");
                aceito = true;
            }
            if v["tipo"] == "conversa_streaming" && v["conversa_uuid"] == uuid
                && v["evento"]["op"] == "meta"
            {
                assert_eq!(v["evento"]["fila"], json!([fila[1]]));
                recebeu_delta = true;
            }
            aceito && recebeu_delta
        },
        "confirmação de tirar_da_fila e delta com a mensagem restante",
    ).await;

    conversa::enviar_cmd(&caminho, cid, Cmd::Encerrar).unwrap();
    drop(guarda);
    c.encerrar().await;
}

// ============================================================================================================
// Onda 1A: ingresso direto por Nome/IP, push `companion_estado_rede` e Companion na Rede inteira
// ============================================================================================================

use atelier_core::rede::ingresso_direto::{
    MotivoRecusaIngresso, iniciar_ingresso_direto_cliente, motivo_de_erro,
};
use atelier_core::rede::pareamento::SolicitacaoDelegacao;
use x25519_dalek::{PublicKey as PubX25519, StaticSecret as SecretoX25519};

/// Celular "cru": chaves novas e a solicitação de ingresso (papel `Companion`).
fn celular_cru(nome: &str) -> (SolicitacaoDelegacao, [u8; 32], [u8; 32]) {
    let mut ed = [0u8; 32];
    let mut x = [0u8; 32];
    getrandom::getrandom(&mut ed).unwrap();
    getrandom::getrandom(&mut x).unwrap();
    let device_pub = SigningKey::from_bytes(&ed).verifying_key().to_bytes();
    (
        SolicitacaoDelegacao {
            device_id: Uuid::new_v4().to_string(),
            device_pub,
            x25519_pub: PubX25519::from(&SecretoX25519::from(x)).to_bytes(),
            nome: nome.into(),
            papel: PapelDispositivo::Companion,
            os: "android".into(),
            agentes_disponiveis: Vec::new(),
        },
        x,
        ed,
    )
}

fn cabeca_log(no: &NoTeste) -> i64 {
    CatalogoDono::abrir(&no.gerente.caminho_catalogo())
        .unwrap()
        .reconstruir_estado_atual()
        .unwrap()
        .cabeca_log
        .seq
}

fn companions_no_log(no: &NoTeste) -> usize {
    CatalogoDono::abrir(&no.gerente.caminho_catalogo())
        .unwrap()
        .reconstruir_estado_atual()
        .unwrap()
        .dispositivos
        .values()
        .filter(|r| r.papel == PapelDispositivo::Companion)
        .count()
}

#[tokio::test]
async fn e2e_30_ingresso_direto_mesmo_sas_zero_vazamento_antes_de_aprovar_e_depois_autentica() {
    let mut d = montar_duo("e30").await;
    let seq_antes = cabeca_log(&d.no_a);
    let (sol, x_sec, _) = celular_cru("Pixel do Paulo");

    let pendente = iniciar_ingresso_direto_cliente(d.no_a.addr(), &sol, &x_sec, Duration::from_secs(3))
        .await
        .unwrap();
    assert_eq!(pendente.sas.len(), 6);

    // o PC mostra o pop-up com o MESMO SAS, o nome, o SO e o IP de origem
    let ev = esperar_evento_tela(
        &mut d.no_a.rx_tela,
        Duration::from_secs(5),
        |ev| ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor",
        "pop-up de ingresso direto",
    )
    .await;
    assert_eq!(ev["metodo"], "ingresso_direto");
    assert_eq!(ev["sas"], pendente.sas.as_str());
    assert_eq!(ev["candidato_nome"], "Pixel do Paulo");
    assert_eq!(ev["candidato_os"], "android");
    assert_eq!(ev["papel"], "companion");
    assert_eq!(ev["origem_ip"], "127.0.0.1");
    // ... e o mesmo pedido aparece em `estado_atual()` (UI remontada)
    let pend = d.no_a.gerente.estado_atual().unwrap().pareamento.pendente_aprovacao.unwrap();
    assert_eq!(pend.sessao_id, ev["sessao_id"].as_str().unwrap());
    assert_eq!(pend.metodo, "ingresso_direto");
    assert_eq!(pend.sas.as_deref(), Some(pendente.sas.as_str()));
    assert_eq!(pend.origem_ip.as_deref(), Some("127.0.0.1"));

    // ZERO segredo antes do Aceitar: nada entra no log e nenhum Companion existe
    assert_eq!(cabeca_log(&d.no_a), seq_antes, "Delegar só pode ser gravado depois da aprovação humana");
    assert_eq!(companions_no_log(&d.no_a), 0);

    let sessao = ev["sessao_id"].as_str().unwrap().to_string();
    let g = Arc::clone(&d.no_a.gerente);
    let aprovar = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        g.confirmar_sas(&sessao, true).unwrap();
    });
    let bv = pendente
        .aguardar_aprovacao(Duration::from_secs(10), |bv| async move { Ok(bv) })
        .await
        .unwrap();
    aprovar.await.unwrap();
    let concluido = esperar_evento_tela(
        &mut d.no_a.rx_tela,
        Duration::from_secs(5),
        |ev| ev["evento"] == "pareamento_concluido" && ev["metodo"] == "ingresso_direto",
        "conclusão do ingresso direto",
    )
    .await;
    assert_eq!(concluido["sessao_id"], ev["sessao_id"]);
    assert_eq!(bv.dono_id, d.dono_id);
    assert!(bv.atestado.is_some() && !bv.envelopes.is_empty());
    assert!(bv.envelopes.iter().all(|e| e.tipo_chave != TipoChave::CofreSync && e.tipo_chave != TipoChave::Canal));
    assert_eq!(companions_no_log(&d.no_a), 1);
    assert!(cabeca_log(&d.no_a) > seq_antes);
    // o pedido pendente some da UI depois de decidido
    assert!(d.no_a.gerente.estado_atual().unwrap().pareamento.pendente_aprovacao.is_none());
    d.no_a.gerente.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn e2e_31_ingresso_direto_recusa_humana_bloqueio_e_limite_de_taxa_sem_vazar_nada() {
    let mut d = montar_duo("e31").await;
    let seq_antes = cabeca_log(&d.no_a);
    let (sol, x_sec, _) = celular_cru("Celular recusado");

    // Recusar no PC
    let p = iniciar_ingresso_direto_cliente(d.no_a.addr(), &sol, &x_sec, Duration::from_secs(3)).await.unwrap();
    let ev = esperar_evento_tela(
        &mut d.no_a.rx_tela,
        Duration::from_secs(5),
        |ev| ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor",
        "pop-up",
    )
    .await;
    d.no_a.gerente.confirmar_sas(ev["sessao_id"].as_str().unwrap(), false).unwrap();
    let err = p
        .aguardar_aprovacao(Duration::from_secs(5), |bv| async move { Ok(bv) })
        .await
        .err()
        .unwrap();
    assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::RecusadoPeloUsuario));
    assert_eq!(cabeca_log(&d.no_a), seq_antes);
    assert_eq!(companions_no_log(&d.no_a), 0);

    // controle remoto bloqueado: recusa limpa imediata
    d.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    let err = iniciar_ingresso_direto_cliente(d.no_a.addr(), &sol, &x_sec, Duration::from_secs(3))
        .await
        .err()
        .unwrap();
    assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::ControleRemotoBloqueado));
    d.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(false), ..Default::default() })
        .await
        .unwrap();

    // Um pedido pendente por vez; o 4º pedido do minuto no mesmo IP leva limite de taxa (já foram 2 acima).
    let p1 = iniciar_ingresso_direto_cliente(d.no_a.addr(), &sol, &x_sec, Duration::from_secs(3)).await.unwrap();
    let err = iniciar_ingresso_direto_cliente(d.no_a.addr(), &sol, &x_sec, Duration::from_secs(3))
        .await
        .err()
        .unwrap();
    // o 3º pedido do minuto já passou do limite (1 recusado + 1 bloqueado + este pendente = 3)
    assert!(
        matches!(
            motivo_de_erro(&err),
            Some(MotivoRecusaIngresso::Ocupado | MotivoRecusaIngresso::LimiteTaxa)
        ),
        "{err}"
    );
    drop(p1);
    let err = iniciar_ingresso_direto_cliente(d.no_a.addr(), &sol, &x_sec, Duration::from_secs(3))
        .await
        .err()
        .unwrap();
    assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::LimiteTaxa), "{err}");
    assert_eq!(cabeca_log(&d.no_a), seq_antes, "recusas nunca tocam o log");
    d.no_a.gerente.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn e2e_32_push_estado_rede_instantaneo_bancadas_somente_leitura_tema_e_pares() {
    let mut d = montar_duo("e32").await;
    parear_companion(&mut d.no_a, &d.no_c, vec![], "Android Companion").await;
    let (comp_id, _, _) = d.companion();
    let mut cli = d.abrir_cli().await;
    let r = hello(&mut cli).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    // Multi-PC no hello: o PC que responde aparece como `local`, online, com endereço e sem escopos ainda
    let pares = r["pares_rede"].as_array().expect("hello traz pares_rede");
    assert_eq!(pares.len(), 1, "{r}");
    assert_eq!(pares[0]["device_id"], d.dev_a.device_id.as_str());
    assert_eq!(pares[0]["local"], true);
    assert_eq!(pares[0]["online"], true);
    assert_eq!(pares[0]["enderecos"], json!([d.no_a.addr().to_string()]));
    assert_eq!(pares[0]["escopos"], json!([]));

    // Admin autoriza uma bancada: o celular recebe o quadro na hora, na MESMA conexão (sem novo hello)
    d.no_a.gerente.atualizar_workspaces_companion(&comp_id, vec![d.bid_a.clone()]).await.unwrap();
    let est = cli
        .esperar(Duration::from_secs(5), |v| v["tipo"] == "companion_estado_rede", "push de bancadas")
        .await;
    assert_eq!(est["bancadas_autorizadas"], json!([d.bid_a.clone()]), "{est}");
    assert_eq!(est["somente_leitura"], false);
    assert_eq!(est["pares_rede"][0]["escopos"], json!([d.bid_a.clone()]));
    assert_eq!(est["escopos_detalhe"], json!([{ "id": d.bid_a, "nome": d.banc_a.nome }]), "{est}");
    assert_eq!(est["pares_rede"][0]["escopos_detalhe"], est["escopos_detalhe"], "{est}");

    // somente leitura
    d.no_a.gerente.definir_companion_somente_leitura(&comp_id, true).await.unwrap();
    let est = cli
        .esperar(Duration::from_secs(5), |v| v["tipo"] == "companion_estado_rede", "push de somente leitura")
        .await;
    assert_eq!(est["somente_leitura"], true, "{est}");

    // tema ativo
    d.no_a.cfg.write().unwrap().preferencias.tema = "dracula".into();
    let est = cli
        .esperar(Duration::from_secs(6), |v| v["tipo"] == "companion_estado_rede", "push de tema")
        .await;
    assert_eq!(est["tema_ativo"], "dracula", "{est}");

    // sem mudança nenhuma, nada é empurrado de novo
    let extras = cli.coletar(Duration::from_millis(1500), |v| v["tipo"] == "companion_estado_rede").await;
    assert!(extras.is_empty(), "push repetido sem mudança: {extras:?}");
    d.no_a.gerente.pausar_rede().await.unwrap();
    d.no_c.gerente.pausar_rede().await.unwrap();
}

/// Pareia `cliente` como `Par` na rede de `servidor` (QR + aprovação humana).
async fn parear_par(servidor: &mut NoTeste, cliente: &NoTeste, nome: &str) {
    let dados_qr = servidor.gerente.iniciar_pareamento(PapelDispositivo::Par, vec![]).await.unwrap();
    let cli_g = Arc::clone(&cliente.gerente);
    let nome = nome.to_string();
    let qr_payload = dados_qr.qr_payload.clone();
    let h = tokio::spawn(async move {
        cli_g
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(qr_payload),
                papel: Some(PapelDispositivo::Par),
                nome_dispositivo: Some(nome),
                ..Default::default()
            })
            .await
    });
    let ev = esperar_evento_tela(
        &mut servidor.rx_tela,
        Duration::from_secs(10),
        |ev| ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor",
        "aprovação do Par",
    )
    .await;
    servidor.gerente.confirmar_sas(ev["sessao_id"].as_str().unwrap(), true).unwrap();
    assert!(matches!(h.await.unwrap().unwrap(), ResultadoEntrarRede::Concluido { .. }));
}

#[tokio::test]
async fn e2e_33_outro_pc_admin_autoriza_bancadas_e_o_celular_conectado_no_primeiro_recebe_o_push() {
    let mut d = montar_duo("e33").await;
    // PC-B entra como Par (admin) e passa a sincronizar o log com PC-A
    let no_b = NoTeste::novo("e33-b");
    parear_par(&mut d.no_a, &no_b, "PC-B").await;
    no_b.gerente.conectar_e_registrar_par(d.no_a.addr(), CanalTransporte::Urgente).await.unwrap();

    // O celular entra DEPOIS (ingresso direto em A); B precisa enxergá-lo via log sincronizado
    let (sol, x_sec, ed_sec) = celular_cru("Celular multi-admin");
    let pendente = iniciar_ingresso_direto_cliente(d.no_a.addr(), &sol, &x_sec, Duration::from_secs(3))
        .await
        .unwrap();
    let ev = esperar_evento_tela(
        &mut d.no_a.rx_tela,
        Duration::from_secs(5),
        |ev| ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor",
        "pop-up",
    )
    .await;
    d.no_a.gerente.confirmar_sas(ev["sessao_id"].as_str().unwrap(), true).unwrap();
    let bv = pendente
        .aguardar_aprovacao(Duration::from_secs(10), |bv| async move { Ok(bv) })
        .await
        .unwrap();
    // o `PayloadExtra` leva o endereço do PC-A para o Multi-PC
    assert!(!bv.enderecos_pares.is_empty());

    // B vê o celular (sincronização do log) e é admin: consegue listá-lo na lista de dispositivos
    let comp_id = sol.device_id.clone();
    let inicio = Instant::now();
    loop {
        let ve = no_b
            .gerente
            .estado_atual()
            .map(|e| e.dispositivos.iter().any(|x| x.registro.device_id == comp_id))
            .unwrap_or(false);
        if ve {
            break;
        }
        assert!(inicio.elapsed() < Duration::from_secs(15), "PC-B não viu o Companion pelo log sincronizado");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // O celular conecta em A com a identidade/atestado reais do pacote e abre a sessão urgente
    let mut cli = Cli { conn: conectar_celular_cru(d.no_a.addr(), &sol, &ed_sec, &x_sec, &bv).await };
    let r = hello(&mut cli).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert!(autorizadas_do_hello(&r).is_empty(), "{r}");

    // PC-B (outro admin) libera a bancada ao celular: o log sincroniza para A e A empurra o estado ao celular
    let liberadas = no_b
        .gerente
        .atualizar_workspaces_companion(&comp_id, vec![d.bid_a.clone()])
        .await
        .unwrap();
    assert_eq!(liberadas, vec![d.bid_a.clone()]);
    let est = cli
        .esperar(
            Duration::from_secs(15),
            |v| v["tipo"] == "companion_estado_rede" && v["bancadas_autorizadas"] == json!([d.bid_a.clone()]),
            "push de bancadas autorizadas por OUTRO PC admin",
        )
        .await;
    assert_eq!(est["bancadas_autorizadas"], json!([d.bid_a.clone()]), "{est}");
    // Multi-PC: o celular enxerga os dois computadores da rede
    let nomes: Vec<&str> = est["pares_rede"].as_array().unwrap().iter().map(|p| p["nome"].as_str().unwrap()).collect();
    assert!(nomes.contains(&"PC-B"), "{est}");

    let caminho = &d.banc_a.caminho;
    let conn = d.no_a.abrir_banco(caminho);
    let cid = conv_banco::criar(&conn, None, "claude", Some(caminho), "Revogação", &json!({})).unwrap();
    conv_banco::assumir_arvore_bastao(&conn, cid, &d.dev_a.device_id, 1, &d.dev_a.os, false).unwrap();
    let uuid = conv_banco::uuid_da_conversa(&conn, cid).unwrap();
    drop(conn);
    let (guarda, mut local, _, _) = conversa::assinar_conversa_remota(caminho, cid).unwrap();

    cli.enviar(&json!({ "tipo": "conversa_assinar", "bancada_id": d.bid_a, "conversa_uuid": uuid })).await;
    cli.esperar(
        Duration::from_secs(5),
        |v| v["tipo"] == "conversa_streaming" && v["conversa_uuid"] == uuid && v["evento"]["op"] == "tudo",
        "foto inicial da conversa no celular",
    ).await;
    assert_eq!(conversa::assinantes_remotos(caminho, cid), 2);

    no_b.gerente.atualizar_workspaces_companion(&comp_id, vec![]).await.unwrap();
    cli.esperar(
        Duration::from_secs(15),
        |v| v["tipo"] == "companion_estado_rede" && v["bancadas_autorizadas"] == json!([]),
        "revogação por PC-B na conexão aberta com PC-A",
    ).await;
    aguardar_ate_assinantes(caminho, cid, 1).await;

    conversa::enviar_cmd(caminho, cid, Cmd::Mudou).unwrap();
    let delta = tokio::time::timeout(Duration::from_secs(5), local.recv()).await.unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&delta).unwrap()["op"], "meta");
    let vazados = cli.coletar(
        Duration::from_millis(500),
        |v| v["tipo"] == "conversa_streaming" && v["conversa_uuid"] == uuid,
    ).await;
    assert!(vazados.is_empty(), "{vazados:?}");
    assert!(autorizadas_do_hello(&hello(&mut cli).await).is_empty());
    conversa::enviar_cmd(caminho, cid, Cmd::Encerrar).unwrap();
    drop(guarda);
    d.no_a.gerente.pausar_rede().await.unwrap();
    no_b.gerente.pausar_rede().await.unwrap();
}

/// Conecta o celular cru ao PC usando só o que o pacote de boas-vindas entregou.
async fn conectar_celular_cru(
    addr: SocketAddr,
    sol: &SolicitacaoDelegacao,
    ed_sec: &[u8; 32],
    x_sec: &[u8; 32],
    bv: &atelier_core::rede::pareamento::PacoteBoasVindas,
) -> Conn {
    use atelier_core::rede::cripto::abrir_envelope_chave;
    use atelier_core::rede::transporte::{IdentidadeTransporte, OpcoesTransporte, ValidadorConexao, conectar_canal_rede};
    use atelier_core::rede::vigencia::assinar_atestado;
    struct Aceita;
    impl ValidadorConexao for Aceita {
        fn validar_par(
            &self,
            _: &[u8; 32],
            _: &atelier_core::rede::AtestadoVigencia,
        ) -> atelier_core::rede::ResRede<()> {
            Ok(())
        }
    }
    let env = bv.envelopes.iter().find(|e| e.tipo_chave == TipoChave::Rede).unwrap();
    let k = abrir_envelope_chave(x_sec, env).unwrap();
    let signing = SigningKey::from_bytes(ed_sec);
    assert_eq!(signing.verifying_key().to_bytes(), sol.device_pub);
    let mut atestado = bv.atestado.clone().unwrap();
    assinar_atestado(&mut atestado, &signing);
    let identidade = IdentidadeTransporte {
        chave_privada: signing,
        atestado,
        k_rede_vigentes: vec![(env.chave_versao, k)],
    };
    conectar_canal_rede(addr, CanalTransporte::Urgente, &identidade, &Aceita, OpcoesTransporte::default())
        .await
        .unwrap()
}

async fn api_local_da_onda(c: &Cenario) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let estado = atelier_core::api::Estado::com_rede_para_teste(
        c.no_a.abrir_banco(&c.banc.caminho),
        c.no_a.cfg.clone(),
        broadcast::channel(16).0,
        c.no_a.gerente.clone(),
    );
    let tarefa = tokio::spawn(async move {
        axum::serve(listener, atelier_core::api::rotas(estado))
            .await
            .unwrap();
    });
    (addr, tarefa)
}

async fn ws_local_da_onda(
    addr: SocketAddr,
    rota: &str,
    caminho: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{addr}/api/{rota}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Host", "127.0.0.1".parse().unwrap());
    req.headers_mut()
        .insert("Origin", "http://localhost:1420".parse().unwrap());
    req.headers_mut().insert(
        "x-atelier-workspace",
        atelier_core::api::codificar_workspace(caminho)
            .parse()
            .unwrap(),
    );
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

#[tokio::test]
async fn e2e_34_mesas_listar_combina_foto_do_desktop_e_fallback() {
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut c = montar("e34", true).await;
    let conn = c.no_a.abrir_banco(&c.banc.caminho);
    let (id, codigo): (i64, String) = conn
        .query_row(
            "SELECT id, codigo FROM itens WHERE titulo = 'Base Principal'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let chave = format!("item:{id}");
    let (cid, uuid) = c.conversa(
        &c.banc.clone(),
        "Conversa da bancada",
        &[pergunta("Confirma?")],
    );
    conn.execute("UPDATE conversas SET item_id = ? WHERE id = ?", [id, cid])
        .unwrap();
    db::upsert_bancada(
        &conn,
        &db::EntradaBancadaLocal {
            chave: chave.clone(),
            nome: None,
            usado_em: 42,
            arquivado_em: None,
        },
    )
    .unwrap();

    let bid = c.bid.clone();
    let listar = || json!({"tipo": "companion_mesas_listar_req", "request_uuid": req_id(), "bancada_id": bid});
    let r = c
        .cli()
        .chamar(listar(), "companion_mesas_listar_resp")
        .await;
    assert_eq!(r["ok"], true, "{r}");
    let mesas = r["mesas"].as_array().unwrap();
    assert_eq!(mesas.len(), 2);
    let mesa = &mesas[0];
    assert_eq!(mesa["chave"], chave);
    assert_eq!(mesa["titulo"], "Base Principal");
    assert_eq!(mesa["documento_tipo"], "Nota");
    assert_eq!(mesa["documento_codigo"], codigo);
    assert_eq!(mesa["aberta"], false);
    assert_eq!(mesa["conversas_ativas"], 1);
    assert_eq!(mesa["total_conversas"], 1);
    assert_eq!(mesa["pendencias"], 1);
    assert_eq!(mesa["abas"][0]["tipo"], "documento");
    assert_eq!(mesa["abas"][1]["ref_id"], uuid);
    assert_eq!(mesas[1]["titulo"], "Geral");
    assert!(!mesas[1]["abas"].as_array().unwrap().is_empty());

    let r = listar_conversas(c.cli(), &bid).await;
    let conversa = &r["conversas"][0];
    assert_eq!(conversa["mesa_chave"], chave);
    assert_eq!(conversa["documento_codigo"], codigo);
    assert_eq!(conversa["documento_titulo"], "Base Principal");

    let (addr, servidor) = api_local_da_onda(&c).await;
    let janela = req_id();
    let mut tela = ws_local_da_onda(
        addr,
        &format!("tela/eventos?janela={janela}"),
        &c.banc.caminho,
    )
    .await;
    let pronto = tokio::time::timeout(Duration::from_secs(5), tela.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(pronto.to_text().unwrap()).unwrap()["acao"],
        "foto_da_tela_pronta"
    );
    let corpo = json!({
        "texto": "Geral em foco",
        "janela": janela,
        "estruturado": [
            {"chave": "geral", "titulo": "Geral", "ativa": true, "abas": [
                {"tipo": "visao", "titulo": "Visão do Desktop", "ref_id": "1", "ativa": true}
            ]},
            {"chave": chave, "titulo": "Base Principal", "doc_codigo": codigo, "ativa": false, "abas": [
                {"tipo": "conversa", "titulo": "Conversa do Desktop", "ref_id": cid.to_string(), "ativa": true}
            ]}
        ]
    }).to_string();
    let mut http = TcpStream::connect(addr).await.unwrap();
    http.write_all(format!(
        "POST /api/tela/estado HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}",
        corpo.len(),
    ).as_bytes()).await.unwrap();
    let mut resposta = String::new();
    http.read_to_string(&mut resposta).await.unwrap();
    assert!(resposta.starts_with("HTTP/1.1 200"), "{resposta}");

    let r = c
        .cli()
        .chamar(listar(), "companion_mesas_listar_resp")
        .await;
    assert_eq!(r["mesas"][0]["chave"], "geral");
    assert_eq!(r["mesas"][0]["ativa"], true);
    assert_eq!(r["mesas"][0]["abas"][0]["titulo"], "Visão do Desktop");
    let mesa = &r["mesas"][1];
    assert_eq!(mesa["aberta"], true);
    assert_eq!(mesa["abas"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(mesa["abas"][0]["ref_id"], uuid);
    assert_eq!(mesa["abas"][0]["ativa"], true);
    tela.close(None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let r = c
                .cli()
                .chamar(listar(), "companion_mesas_listar_resp")
                .await;
            if r["mesas"][0]["aberta"] == false {
                assert_eq!(r["mesas"][0]["chave"], chave);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a janela fechada deve retirar o snapshot");
    servidor.abort();
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_35_documento_ler_limita_conteudo_e_respeita_workspace_e_modo_leitura() {
    let mut d = montar_duo("e35").await;
    parear_companion(
        &mut d.no_a,
        &d.no_c,
        vec![d.bid_a.clone()],
        "Android Companion",
    )
    .await;
    let (comp_id, _, _) = d.companion();
    let conn = d.no_a.abrir_banco(&d.banc_a.caminho);
    let prop =
        db::criar_propriedade(&conn, &json!({"nome": "Texto E2E", "especie": "texto"})).unwrap();
    let md = format!("# Cabeçalho\n{}", "€".repeat(175_000));
    let id = db::criar_item(&conn, &json!({"titulo": "Documento de teste", "corpo": md, "props": { (prop.to_string()): "valor" }})).unwrap();
    let codigo = db::ler_item(&conn, id).unwrap().codigo;
    for n in 0..23 {
        db::anotar(&conn, id, &format!("Nota {n}"), "Paulo").unwrap();
    }
    let caminho_alheio = d
        .no_a
        .cfg
        .read()
        .unwrap()
        .workspaces
        .iter()
        .find(|w| w.nome == "Segunda")
        .unwrap()
        .caminho
        .clone();
    let alheio = d.no_a.abrir_banco(&caminho_alheio);
    let codigo_alheio: String = alheio
        .query_row("SELECT codigo FROM itens LIMIT 1", [], |r| r.get(0))
        .unwrap();
    d.no_a
        .gerente
        .definir_companion_somente_leitura(&comp_id, true)
        .await
        .unwrap();
    let mut cli = d.abrir_cli().await;
    for referencia in [format!("#{codigo}"), codigo.clone(), format!("item:{id}")] {
        let r = cli.chamar(json!({
            "tipo": "companion_documento_ler_req", "request_uuid": req_id(), "bancada_id": d.bid_a, "codigo": referencia,
        }), "companion_documento_ler_resp").await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["codigo"], codigo);
        assert_eq!(r["titulo"], "Documento de teste");
        let corpo = r["corpo"].as_str().unwrap();
        assert!(corpo.starts_with("# Cabeçalho\n"));
        assert!(corpo.len() <= 512 * 1024 && corpo.len() > 512 * 1024 - 4);
        assert_eq!(r["propriedades"][0]["nome"], "Texto E2E");
        assert_eq!(r["propriedades"][0]["valor"], "valor");
        assert_eq!(r["notas"].as_array().unwrap().len(), 20);
        assert_eq!(r["notas"][0]["texto"], "Nota 22");
        assert_eq!(r["notas"][19]["texto"], "Nota 3");
    }
    let r = cli.chamar(json!({
        "tipo": "companion_documento_ler_req", "request_uuid": req_id(), "bancada_id": d.bid_b, "codigo": codigo_alheio,
    }), "companion_documento_ler_resp").await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(
        r["erro"]
            .as_str()
            .unwrap()
            .contains("bancada_nao_autorizada")
    );
    assert_eq!(r["corpo"], "");
    d.no_a.gerente.pausar_rede().await.unwrap();
    d.no_c.gerente.pausar_rede().await.unwrap();
}

async fn rpc_terminal(cli: &mut Cli, acao: &str, bid: &str, campos: Value) -> Value {
    let mut req = json!({
        "tipo": format!("companion_terminal_{acao}_req"), "request_uuid": req_id(), "bancada_id": bid,
    });
    req.as_object_mut()
        .unwrap()
        .extend(campos.as_object().unwrap().clone());
    cli.chamar(req, &format!("companion_terminal_{acao}_resp"))
        .await
}

async fn assinar_terminal(cli: &mut Cli, bid: &str, tid: &str) -> Value {
    cli.enviar(
        &json!({"tipo": "companion_terminal_assinar", "bancada_id": bid, "terminal_id": tid}),
    )
    .await;
    cli.esperar(
        Duration::from_secs(5),
        |v| {
            if v["tipo"] == "erro_controle" {
                panic!("erro ao assinar terminal {tid}: {v}");
            }
            v["tipo"] == "companion_terminal_saida" && v["terminal_id"] == tid
        },
        "histórico inicial do PTY",
    )
    .await
}

fn bytes_terminal(v: &Value) -> Vec<u8> {
    B64.decode(v["dados_b64"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn e2e_36_terminal_pty_real_compartilha_saida_e_corta_assinaturas() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let mut c = montar("e36", true).await;
    let bid = c.bid.clone();
    let dev = c.no_c.device().device_id;
    let caminho = c.banc.caminho.clone();
    let pasta = Path::new(&caminho).join("itens/teste-terminal");
    std::fs::create_dir_all(&pasta).unwrap();
    let conn = c.no_a.abrir_banco(&caminho);
    let id: i64 = conn
        .query_row("SELECT id FROM itens LIMIT 1", [], |r| r.get(0))
        .unwrap();
    conn.execute(
        "UPDATE itens SET pasta = ?1 WHERE id = ?2",
        rusqlite::params![pasta.to_str().unwrap(), id],
    )
    .unwrap();
    let chave = format!("item:{id}");
    let abrir = || json!({"mesa_chave": chave, "cols": 80, "rows": 24});
    let r = rpc_terminal(c.cli(), "abrir", &bid, abrir()).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["terminal"]["mesa_chave"], chave);
    assert_eq!(r["terminal"]["cwd_relativo"], "itens/teste-terminal");
    let tid = r["terminal"]["terminal_id"].as_str().unwrap().to_owned();
    assert!(tid.starts_with("term-"));
    let campos_terminal = || json!({"terminal_id": tid});
    let escrita = |texto: &str| json!({"terminal_id": tid, "dados_b64": B64.encode(texto)});

    let inicial = assinar_terminal(c.cli(), &bid, &tid).await;
    assert_eq!(inicial["encerrado"], false);
    if r["terminal"]["titulo"] == "fish" {
        // O Fish consulta o emulador antes de abrir o prompt. Simula a resposta do xterm.
        let mut consulta = bytes_terminal(&inicial);
        for resposta in ["\x1b[?1;2c", "\x1b[1;1R\x1b[?1;2c"] {
            if !consulta.windows(4).any(|p| p == b"\x1b[0c") {
                c.cli()
                    .esperar(
                        Duration::from_secs(5),
                        |v| {
                            if v["tipo"] == "companion_terminal_saida" && v["terminal_id"] == tid {
                                consulta.extend(bytes_terminal(v));
                            }
                            consulta.windows(4).any(|p| p == b"\x1b[0c")
                        },
                        "consulta do Fish ao emulador",
                    )
                    .await;
            }
            consulta.clear();
            let req = req_id();
            c.cli()
                .enviar(&json!({
                    "tipo": "companion_terminal_escrever_req", "request_uuid": req,
                    "bancada_id": bid, "terminal_id": tid, "dados_b64": B64.encode(resposta),
                }))
                .await;
            c.cli()
                .esperar(
                    Duration::from_secs(5),
                    |v| {
                        if v["tipo"] == "companion_terminal_saida" && v["terminal_id"] == tid {
                            consulta.extend(bytes_terminal(v));
                        }
                        if v["request_uuid"] != req {
                            return false;
                        }
                        assert_eq!(v["ok"], true, "{v}");
                        true
                    },
                    "resposta à sonda do Fish",
                )
                .await;
        }
    }
    let pedido = json!({
        "tipo": "companion_terminal_escrever_req", "request_uuid": req_id(), "bancada_id": bid,
        "terminal_id": tid, "dados_b64": B64.encode("echo COMPANION_PTY_OK\r"),
    });
    // A saída pode preceder a resposta RPC. Acumula os chunks e exige a linha impressa pelo shell.
    c.cli().enviar(&pedido).await;
    let mut saida = Vec::new();
    let mut confirma = false;
    c.cli()
        .esperar(
            Duration::from_secs(10),
            |v| {
                if v["request_uuid"] == pedido["request_uuid"] {
                    assert_eq!(v["ok"], true, "{v}");
                    confirma = true;
                } else if v["tipo"] == "companion_terminal_saida" && v["terminal_id"] == tid {
                    saida.extend(bytes_terminal(v));
                }
                confirma
                    && String::from_utf8_lossy(&saida)
                        .split(['\r', '\n'])
                        .any(|l| l.trim() == "COMPANION_PTY_OK")
            },
            "resposta de escrita e linha COMPANION_PTY_OK do shell",
        )
        .await;

    // Desktop abre um PTY com o protocolo anterior e compartilha sua saída na bancada indicada.
    let (addr, servidor) = api_local_da_onda(&c).await;
    let shell_desktop = if cfg!(unix) { "&shell=bash" } else { "" };
    let mut desktop = ws_local_da_onda(
        addr,
        &format!("terminal?sessao=8675&mesa={chave}{shell_desktop}"),
        &caminho,
    )
    .await;
    desktop
        .send(Message::Text(
            json!({"t": "i", "d": "echo DESKTOP_PTY_OK\r"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut bytes = Vec::new();
        while let Some(msg) = desktop.next().await {
            bytes.extend(msg.unwrap().into_data());
            if String::from_utf8_lossy(&bytes)
                .split(['\r', '\n'])
                .any(|l| l.trim() == "DESKTOP_PTY_OK")
            {
                return;
            }
        }
        panic!("WebSocket Desktop encerrou antes da saída");
    })
    .await
    .unwrap();
    let hist = assinar_terminal(c.cli(), &bid, "8675").await;
    assert!(
        String::from_utf8_lossy(&bytes_terminal(&hist))
            .split(['\r', '\n'])
            .any(|l| l.trim() == "DESKTOP_PTY_OK")
    );
    let r = rpc_terminal(c.cli(), "listar", &bid, json!({"mesa_chave": chave})).await;
    assert_eq!(r["terminais"].as_array().unwrap().len(), 2, "{r}");
    desktop
        .send(Message::Text(
            json!({"t": "i", "d": "exit\r"}).to_string().into(),
        ))
        .await
        .unwrap();
    c.cli()
        .esperar(
            Duration::from_secs(5),
            |v| {
                v["tipo"] == "companion_terminal_saida"
                    && v["terminal_id"] == "8675"
                    && v["encerrado"] == true
            },
            "fim do terminal Desktop",
        )
        .await;
    servidor.abort();

    let fora = c.banc_oculta.caminho.clone();
    #[cfg(unix)]
    let fora = {
        let link = Path::new(&caminho).join("itens/link-fora");
        std::os::unix::fs::symlink(&fora, &link).unwrap();
        link.to_string_lossy().into_owned()
    };
    conn.execute(
        "UPDATE itens SET pasta = ?1 WHERE id = ?2",
        rusqlite::params![fora, id],
    ).unwrap();
    let r = rpc_terminal(c.cli(), "abrir", &bid, abrir()).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["terminal"]["cwd_relativo"], ".", "pasta fora do Workspace deve cair na raiz: {r}");
    let tid_fallback = r["terminal"]["terminal_id"].as_str().unwrap();
    let r = rpc_terminal(c.cli(), "fechar", &bid, json!({"terminal_id": tid_fallback})).await;
    assert_eq!(r["ok"], true, "{r}");

    let g = c.no_a.gerente.clone();
    g.definir_companion_somente_leitura(&dev, true)
        .await
        .unwrap();
    for (acao, campos) in [
        ("abrir", abrir()),
        ("escrever", escrita("echo NEGADO\r")),
        ("fechar", campos_terminal()),
    ] {
        let r = rpc_terminal(c.cli(), acao, &bid, campos).await;
        assert_eq!(r["ok"], false, "{r}");
        assert!(
            r["erro"].as_str().unwrap().contains("somente_leitura"),
            "{r}"
        );
    }
    let r = rpc_terminal(c.cli(), "listar", &bid, json!({})).await;
    assert_eq!(r["terminais"][0]["terminal_id"], tid);
    let hist = assinar_terminal(c.cli(), &bid, &tid).await;
    assert!(String::from_utf8_lossy(&bytes_terminal(&hist)).contains("COMPANION_PTY_OK"));
    g.definir_companion_somente_leitura(&dev, false)
        .await
        .unwrap();

    g.atualizar_config(AtualizarConfigRede {
        controle_remoto_bloqueado: Some(true),
        ..Default::default()
    })
    .await
    .unwrap();
    atelier_core::terminal::escrever(&tid, &caminho, b"echo SEM_STREAM\r").unwrap();
    for (acao, campos) in [
        ("abrir", abrir()),
        ("escrever", escrita("echo NEGADO\r")),
        ("fechar", campos_terminal()),
    ] {
        let pedido = json!({
            "tipo": format!("companion_terminal_{acao}_req"), "request_uuid": req_id(), "bancada_id": bid,
        });
        let mut pedido = pedido.as_object().unwrap().clone();
        pedido.extend(campos.as_object().unwrap().clone());
        c.cli().enviar(&Value::Object(pedido.clone())).await;
        let r = c
            .cli()
            .esperar(
                Duration::from_secs(5),
                |v| {
                    assert_ne!(
                        v["tipo"], "companion_terminal_saida",
                        "assinatura ativa sob kill-switch: {v}"
                    );
                    v["request_uuid"] == pedido["request_uuid"]
                },
                "recusa do kill-switch",
            )
            .await;
        assert_eq!(r["ok"], false);
        assert!(
            r["erro"]
                .as_str()
                .unwrap()
                .contains("controle_remoto_bloqueado"),
            "{r}"
        );
    }
    assert!(
        c.cli()
            .coletar(Duration::from_millis(250), |v| v["tipo"]
                == "companion_terminal_saida")
            .await
            .is_empty()
    );
    g.atualizar_config(AtualizarConfigRede {
        controle_remoto_bloqueado: Some(false),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(
        assinar_terminal(c.cli(), &bid, &tid).await["encerrado"],
        false
    );

    g.atualizar_workspaces_companion(&dev, vec![])
        .await
        .unwrap();
    atelier_core::terminal::escrever(&tid, &caminho, b"echo SEM_WORKSPACE\r").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Ok(quadro) = c.cli().conn.receber_quadro().await {
            if let QuadroTransporte::Dados(bytes) = quadro
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
            {
                assert_ne!(
                    v["tipo"], "companion_terminal_saida",
                    "assinatura ativa após revogação: {v}"
                );
            }
        }
    })
    .await
    .expect("revogação deve derrubar a conexão e seu stream");
    let mut cli = Cli::abrir(&c.no_c, c.no_a.addr(), CanalTransporte::Urgente).await;
    let r = rpc_terminal(&mut cli, "listar", &bid, json!({})).await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(
        r["erro"]
            .as_str()
            .unwrap()
            .contains("bancada_nao_autorizada")
    );
    g.atualizar_workspaces_companion(&dev, vec![bid.clone()])
        .await
        .unwrap();
    assert_eq!(
        assinar_terminal(&mut cli, &bid, &tid).await["encerrado"],
        false
    );
    let req = req_id();
    cli.enviar(&json!({
        "tipo": "companion_terminal_fechar_req", "request_uuid": req, "bancada_id": bid, "terminal_id": tid,
    })).await;
    let (mut fechou, mut encerrou) = (false, false);
    cli.esperar(
        Duration::from_secs(5),
        |v| {
            if v["request_uuid"] == req {
                assert_eq!(v["ok"], true, "{v}");
                fechou = true;
            }
            if v["tipo"] == "companion_terminal_saida"
                && v["terminal_id"] == tid
                && v["encerrado"] == true
            {
                encerrou = true;
            }
            fechou && encerrou
        },
        "resposta de fechamento e fim do terminal Companion",
    )
    .await;
    c.encerrar().await;
}

// ============================================================================================================
// Contrato RPC v1 aditivo do redesign do Companion (v0.9.2): mesas_v2, documentos, histórico e escopos
// ============================================================================================================

/// Janela da tela do Desktop de mentira: o WebSocket de eventos (que segura o snapshot) e o POST do estado.
struct TelaDeTeste {
    addr: SocketAddr,
    servidor: tokio::task::JoinHandle<()>,
    ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    janela: String,
}

impl TelaDeTeste {
    async fn abrir(c: &Cenario) -> Self {
        use futures_util::StreamExt;
        let (addr, servidor) = api_local_da_onda(c).await;
        let janela = req_id();
        let mut ws = ws_local_da_onda(addr, &format!("tela/eventos?janela={janela}"), &c.banc.caminho).await;
        let pronto = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(pronto.to_text().unwrap()).unwrap()["acao"], "foto_da_tela_pronta");
        Self { addr, servidor, ws, janela }
    }

    async fn foto(&self, mesas: Value) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let corpo = json!({ "texto": "foto", "janela": self.janela, "estruturado": mesas }).to_string();
        let mut http = TcpStream::connect(self.addr).await.unwrap();
        http.write_all(
            format!(
                "POST /api/tela/estado HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}",
                corpo.len(),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut resposta = String::new();
        http.read_to_string(&mut resposta).await.unwrap();
        assert!(resposta.starts_with("HTTP/1.1 200"), "{resposta}");
    }

    async fn fechar(mut self) {
        self.ws.close(None).await.unwrap();
        self.servidor.abort();
    }
}

async fn mesas_v2(cli: &mut Cli, bid: &str) -> Value {
    let r = cli
        .chamar(
            json!({"tipo": "companion_mesas_listar_req", "request_uuid": req_id(), "bancada_id": bid, "versao": 2}),
            "companion_mesas_listar_resp",
        )
        .await;
    assert_eq!(r["ok"], true, "{r}");
    r
}

fn mesa_da<'a>(r: &'a Value, chave: &str) -> Option<&'a Value> {
    r["mesas"].as_array().unwrap().iter().find(|m| m["chave"] == chave)
}

#[tokio::test]
async fn e2e_37_mesas_v2_nao_fabrica_mesa_nem_aba_e_guarda_a_ultima_foto() {
    let mut c = montar("e37", true).await;
    let conn = c.no_a.abrir_banco(&c.banc.caminho);
    let tipo_id: i64 = conn.query_row("SELECT id FROM tipos WHERE nome = 'Nota'", [], |r| r.get(0)).unwrap();
    let novo_doc = |titulo: &str| -> (i64, String) {
        let id = db::criar_item(&conn, &json!({ "titulo": titulo, "tipo_id": tipo_id })).unwrap();
        (id, db::ler_item(&conn, id).unwrap().codigo)
    };
    // 1: documento com conversa ligada, mas SEM bancada (a mesa fantasma da v1); 2: com bancada de verdade;
    // 3: bancada arquivada; 4: documento aberto como aba dentro da Geral
    let (id_fantasma, _) = novo_doc("Documento fantasma");
    let (id_real, codigo_real) = novo_doc("Documento com bancada");
    let (id_arquivada, _) = novo_doc("Documento arquivado");
    let (id_na_geral, codigo_na_geral) = novo_doc("Documento aberto na Geral");
    for (id, arquivado_em) in [(id_real, None), (id_arquivada, Some(7))] {
        db::upsert_bancada(
            &conn,
            &db::EntradaBancadaLocal { chave: format!("item:{id}"), nome: None, usado_em: 10, arquivado_em },
        )
        .unwrap();
    }
    let bid = c.bid.clone();
    let banc = c.banc.clone();
    let (cid_fantasma, uuid_fantasma) = c.conversa(&banc, "Conversa do fantasma", &[]);
    conn.execute("UPDATE conversas SET item_id = ? WHERE id = ?", [id_fantasma, cid_fantasma]).unwrap();
    let (cid_geral, uuid_geral) = c.conversa(&banc, "Conversa na aba", &[pergunta("Confirma?")]);
    let (_cid_solta, uuid_solta) = c.conversa(&banc, "Conversa ligada sem aba", &[]);
    // histórico do banco que NUNCA vira aba
    let (_cid_antiga, uuid_antiga) = c.conversa_desligada(&banc, "Conversa antiga", &[]);

    // sem versão: o comportamento do APK v0.9.0 (mesa derivada da conversa, aba sintética, sem campos novos)
    let r = c
        .cli()
        .chamar(
            json!({"tipo": "companion_mesas_listar_req", "request_uuid": req_id(), "bancada_id": bid}),
            "companion_mesas_listar_resp",
        )
        .await;
    let legado = mesa_da(&r, &format!("item:{id_fantasma}")).expect("a v1 ainda deriva a mesa da conversa");
    assert!(legado.get("abas_fonte").is_none() && legado.get("conversas_ligadas").is_none(), "{legado}");
    assert!(mesa_da(&r, "geral").unwrap()["abas"][0].get("aba_id").is_none());

    // v2 sem nenhuma foto: só Geral + bancadas reais não arquivadas; nunca abas inventadas
    let r = mesas_v2(c.cli(), &bid).await;
    let chaves: Vec<&str> = r["mesas"].as_array().unwrap().iter().map(|m| m["chave"].as_str().unwrap()).collect();
    assert!(chaves.contains(&"geral") && chaves.contains(&format!("item:{id_real}").as_str()), "{chaves:?}");
    assert!(!chaves.contains(&format!("item:{id_fantasma}").as_str()), "mesa fantasma: {chaves:?}");
    assert!(!chaves.contains(&format!("item:{id_arquivada}").as_str()), "bancada arquivada: {chaves:?}");
    assert_eq!(chaves.len(), 2, "só a Geral e a bancada real: {chaves:?}");
    for m in r["mesas"].as_array().unwrap() {
        assert_eq!(m["abas_fonte"], "indisponivel", "{m}");
        assert!(m["abas_em"].is_null() && m["abas"] == json!([]), "{m}");
    }
    let geral = mesa_da(&r, "geral").unwrap();
    assert_eq!(geral["total_conversas"], 3, "as conversas sem documento contam na Geral: {geral}");
    assert!(geral["conversas_ligadas"].as_array().unwrap().contains(&json!(uuid_geral)), "{geral}");
    assert!(geral["conversas_ligadas"].as_array().unwrap().contains(&json!(uuid_solta)), "{geral}");
    assert!(!geral["conversas_ligadas"].as_array().unwrap().contains(&json!(uuid_antiga)), "{geral}");

    // um terminal do Companion na Geral aparece em `terminais` enquanto a bancada não está ao vivo
    let r_term = rpc_terminal(c.cli(), "abrir", &bid, json!({"mesa_chave": "geral", "cols": 80, "rows": 24})).await;
    assert_eq!(r_term["ok"], true, "{r_term}");
    let tid = r_term["terminal"]["terminal_id"].as_str().unwrap().to_owned();
    let r = mesas_v2(c.cli(), &bid).await;
    assert_eq!(mesa_da(&r, "geral").unwrap()["terminais"], json!([tid]));
    assert_eq!(mesa_da(&r, "geral").unwrap()["terminais_ativos"], 1);

    // a tela mostra a Geral (com um documento aberto como aba) e a bancada real
    let tela = TelaDeTeste::abrir(&c).await;
    let fotografar = || {
        json!([
            {"chave": "geral", "titulo": "Geral", "ativa": true, "doc_codigo": null, "abas": [
                {"tipo": "visao", "titulo": "Visão do Desktop", "ref_id": "1", "ativa": false},
                {"tipo": "documento", "titulo": "Documento aberto na Geral", "ref_id": format!("item:{id_na_geral}"), "ativa": true},
                {"tipo": "conversa", "titulo": "Conversa na aba", "ref_id": cid_geral.to_string(), "ativa": false},
            ]},
            {"chave": format!("item:{id_real}"), "titulo": "Documento com bancada", "doc_codigo": codigo_real, "ativa": false, "abas": [
                {"tipo": "documento", "titulo": "Documento com bancada", "ref_id": format!("item:{id_real}"), "ativa": true},
            ]},
        ])
    };
    tela.foto(fotografar()).await;
    let r = mesas_v2(c.cli(), &bid).await;
    let geral = mesa_da(&r, "geral").unwrap();
    assert_eq!(geral["abas_fonte"], "ao_vivo", "{geral}");
    let em_ao_vivo = geral["abas_em"].as_str().expect("hora da foto").to_owned();
    assert!(em_ao_vivo.ends_with('Z') && em_ao_vivo.contains('T'), "RFC 3339: {em_ao_vivo}");
    let abas = geral["abas"].as_array().unwrap();
    // exatamente as 3 janelas do Desktop + o terminal do Companion: nenhuma conversa do histórico, nenhum documento inventado
    assert_eq!(abas.len(), 4, "{geral}");
    assert_eq!(abas[0]["aba_id"], "visao:1");
    assert_eq!(abas[1]["tipo"], "documento");
    assert_eq!(abas[1]["doc_codigo"], codigo_na_geral, "documento aberto dentro da Geral resolve o código: {geral}");
    assert_eq!(abas[1]["ref_id"], codigo_na_geral);
    assert_eq!(abas[1]["aba_id"], format!("documento:{codigo_na_geral}"));
    assert_eq!(abas[2]["conversa_uuid"], uuid_geral);
    assert_eq!(abas[2]["ref_id"], uuid_geral);
    assert_eq!(abas[2]["agente"], "claude");
    assert_eq!(abas[2]["pendencias"], 1);
    assert_eq!(abas[3]["tipo"], "terminal");
    assert_eq!(abas[3]["terminal_id"], tid);
    for u in [&uuid_antiga, &uuid_fantasma] {
        assert!(!abas.iter().any(|a| a["conversa_uuid"] == *u || a["ref_id"] == *u), "histórico virou aba: {geral}");
    }
    // o que está ligado mas fora das abas vai nos campos próprios
    assert_eq!(geral["conversas_ligadas"], json!([uuid_solta]), "{geral}");
    assert!(!geral["conversas_ligadas"].as_array().unwrap().contains(&json!(uuid_geral)), "{geral}");
    assert!(geral.get("terminais").is_none(), "o terminal já está em `abas`: {geral}");
    let real = mesa_da(&r, &format!("item:{id_real}")).unwrap();
    assert_eq!(real["abas_fonte"], "ao_vivo");
    assert_eq!(real["documento_codigo"], codigo_real);
    assert_eq!(real["abas"][0]["doc_codigo"], codigo_real);

    // `companion_documentos_listar` enxerga a bancada aberta
    let r = c
        .cli()
        .chamar(
            json!({"tipo": "companion_documentos_listar", "request_uuid": req_id(), "bancada_id": bid, "busca": "Documento com bancada"}),
            "companion_documentos_listar_resp",
        )
        .await;
    assert_eq!(r["documentos"][0]["mesa_chave"], format!("item:{id_real}"), "{r}");
    assert_eq!(r["documentos"][0]["tem_mesa_aberta"], true);

    // a janela fecha (ou o usuário troca de Workspace): a última foto continua, marcada como tal
    tela.fechar().await;
    let ultima = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let r = mesas_v2(c.cli(), &bid).await;
            if mesa_da(&r, "geral").unwrap()["abas_fonte"] == "ultima_foto" {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a foto ao vivo some com a janela, a última fica");
    let geral = mesa_da(&ultima, "geral").unwrap();
    assert_eq!(geral["abas_em"], em_ao_vivo);
    assert_eq!(geral["aberta"], false);
    let abas = geral["abas"].as_array().unwrap();
    assert_eq!(abas.len(), 3, "só as abas da foto, sem terminais marcados como vivos: {geral}");
    assert!(!abas.iter().any(|a| a["tipo"] == "terminal"), "{geral}");
    assert_eq!(abas[1]["doc_codigo"], codigo_na_geral);
    assert_eq!(geral["terminais"], json!([tid]), "o terminal ainda roda: vai fora de `abas`");
    assert_eq!(mesa_da(&ultima, &format!("item:{id_real}")).unwrap()["abas_fonte"], "ultima_foto");
    // a bancada sem foto continua indisponível (nenhuma aba inventada)
    let sem_foto = rpc_terminal(c.cli(), "fechar", &bid, json!({"terminal_id": tid})).await;
    assert_eq!(sem_foto["ok"], true, "{sem_foto}");
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_38_documentos_listar_busca_favoritos_visoes_paginacao_e_escopo() {
    let mut c = montar("e38", true).await;
    let conn = c.no_a.abrir_banco(&c.banc.caminho);
    let tipo_nota: i64 = conn.query_row("SELECT id FROM tipos WHERE nome = 'Nota'", [], |r| r.get(0)).unwrap();
    let tipo_ideia = db::criar_tipo(&conn, &json!({"nome": "Ideia", "icone": "💡"})).unwrap();
    let criar = |titulo: &str, tipo: i64| db::criar_item(&conn, &json!({"titulo": titulo, "tipo_id": tipo})).unwrap();
    let alfa = criar("Alfa planejamento", tipo_nota);
    criar("Beta ideia solta", tipo_ideia);
    let gama = criar("Gama apagado", tipo_nota);
    let delta = criar("Delta favorito", tipo_ideia);
    conn.execute("UPDATE itens SET favorito = 1 WHERE id = ?", [delta]).unwrap();
    db::apagar_item(&conn, gama, "teste").unwrap();
    let visao_ideias = db::criar_visao(&conn, &json!({"nome": "Ideias", "icone": "💡", "grupo": "Pessoal", "filtro": {"tipos": [tipo_ideia]}})).unwrap();
    db::upsert_bancada(&conn, &db::EntradaBancadaLocal { chave: format!("item:{alfa}"), nome: None, usado_em: 1, arquivado_em: None }).unwrap();
    let codigo_alfa = db::ler_item(&conn, alfa).unwrap().codigo;
    let bid = c.bid.clone();
    let listar = |extra: Value| {
        let mut req = json!({"tipo": "companion_documentos_listar", "request_uuid": req_id(), "bancada_id": bid});
        req.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        req
    };
    let titulos = |r: &Value| -> Vec<String> {
        r["documentos"].as_array().unwrap().iter().map(|d| d["titulo"].as_str().unwrap().to_owned()).collect()
    };

    let r = c.cli().chamar(listar(json!({})), "companion_documentos_listar_resp").await;
    assert_eq!(r["bancada_id"], bid);
    assert_eq!(r["ok"], true, "{r}");
    let todos = titulos(&r);
    assert_eq!(todos.len(), 4, "a Base Principal + 3 vivos; a lixeira fica de fora: {todos:?}");
    assert!(!todos.contains(&"Gama apagado".to_string()), "{todos:?}");
    assert!(r["proximo_deslocamento"].is_null());
    let doc_alfa = r["documentos"].as_array().unwrap().iter().find(|d| d["codigo"] == codigo_alfa).unwrap();
    assert_eq!(doc_alfa["tipo_doc"], "Nota");
    assert_eq!(doc_alfa["tipo_icone"], "📝");
    assert_eq!(doc_alfa["favorito"], false);
    assert_eq!(doc_alfa["mesa_chave"], format!("item:{alfa}"), "tem bancada gravada: {doc_alfa}");
    assert_eq!(doc_alfa["tem_mesa_aberta"], false);
    assert!(doc_alfa["atualizado_em"].is_string());
    let sem_bancada = r["documentos"].as_array().unwrap().iter().find(|d| d["titulo"] == "Beta ideia solta").unwrap();
    assert!(sem_bancada["mesa_chave"].is_null(), "{sem_bancada}");
    // visões com contagem (a das Ideias: Beta + Delta)
    let visao = r["visoes"].as_array().unwrap().iter().find(|v| v["id"] == visao_ideias).expect("a visão criada");
    assert_eq!((visao["nome"].as_str(), visao["icone"].as_str(), visao["grupo"].as_str()), (Some("Ideias"), Some("💡"), Some("Pessoal")));
    assert_eq!(visao["contagem"], 2, "{visao}");
    assert!(r["visoes"].as_array().unwrap().iter().any(|v| v["contagem"] == 4), "Todos os itens conta os 4: {}", r["visoes"]);

    // busca, favoritos e visão
    let r = c.cli().chamar(listar(json!({"busca": "planejamento"})), "companion_documentos_listar_resp").await;
    assert_eq!(titulos(&r), ["Alfa planejamento"]);
    let r = c.cli().chamar(listar(json!({"busca": codigo_alfa})), "companion_documentos_listar_resp").await;
    assert_eq!(titulos(&r), ["Alfa planejamento"], "o código também acha");
    let r = c.cli().chamar(listar(json!({"somente_favoritos": true})), "companion_documentos_listar_resp").await;
    assert_eq!(titulos(&r), ["Delta favorito"]);
    assert_eq!(r["documentos"][0]["favorito"], true);
    let r = c.cli().chamar(listar(json!({"visao_id": visao_ideias})), "companion_documentos_listar_resp").await;
    let mut ideias = titulos(&r);
    ideias.sort();
    assert_eq!(ideias, ["Beta ideia solta", "Delta favorito"]);
    let r = c
        .cli()
        .chamar(listar(json!({"visao_id": visao_ideias, "somente_favoritos": true, "busca": "delta"})), "companion_documentos_listar_resp")
        .await;
    assert_eq!(titulos(&r), ["Delta favorito"]);
    // o fio tolera a visão como texto numérico ("12") ou nula: nenhuma quebra de tipo derruba a lista
    let r = c.cli().chamar(listar(json!({"visao_id": visao_ideias.to_string()})), "companion_documentos_listar_resp").await;
    assert_eq!(r["ok"], true, "{r}");
    let mut ideias = titulos(&r);
    ideias.sort();
    assert_eq!(ideias, ["Beta ideia solta", "Delta favorito"], "visao_id como texto");
    let r = c.cli().chamar(listar(json!({"visao_id": null})), "companion_documentos_listar_resp").await;
    assert_eq!((r["ok"].as_bool(), r["documentos"].as_array().unwrap().len()), (Some(true), 4), "{r}");
    let r = c.cli().chamar(listar(json!({"visao_id": 9_999_999})), "companion_documentos_listar_resp").await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["erro"].as_str().unwrap().starts_with("visao_nao_encontrada"), "{r}");

    // paginação
    let r1 = c.cli().chamar(listar(json!({"limite": 3})), "companion_documentos_listar_resp").await;
    assert_eq!(r1["documentos"].as_array().unwrap().len(), 3);
    assert_eq!(r1["proximo_deslocamento"], 3);
    let r2 = c.cli().chamar(listar(json!({"limite": 3, "deslocamento": 3})), "companion_documentos_listar_resp").await;
    assert_eq!(r2["documentos"].as_array().unwrap().len(), 1);
    assert!(r2["proximo_deslocamento"].is_null());
    // as visões (com a contagem) só vão na primeira página
    assert!(!r1["visoes"].as_array().unwrap().is_empty());
    assert_eq!(r2["visoes"], json!([]), "{r2}");
    let mut juntos = titulos(&r1);
    juntos.extend(titulos(&r2));
    juntos.sort();
    let mut esperado = todos.clone();
    esperado.sort();
    assert_eq!(juntos, esperado);

    // teto de 100 por página (e padrão de 40)
    for n in 0..110 {
        criar(&format!("Volume {n:03}"), tipo_nota);
    }
    let r = c.cli().chamar(listar(json!({"limite": 5000})), "companion_documentos_listar_resp").await;
    assert_eq!(r["documentos"].as_array().unwrap().len(), 100);
    assert_eq!(r["proximo_deslocamento"], 100);
    let r = c.cli().chamar(listar(json!({})), "companion_documentos_listar_resp").await;
    assert_eq!(r["documentos"].as_array().unwrap().len(), 40);

    // escopo não autorizado/oculto/desconhecido é recusado, sem vazar nada
    for escopo in [c.bid_oculta.clone(), c.bid_privada.clone(), "inexistente".to_string()] {
        let r = c
            .cli()
            .chamar(
                json!({"tipo": "companion_documentos_listar", "request_uuid": req_id(), "bancada_id": escopo}),
                "companion_documentos_listar_resp",
            )
            .await;
        assert_eq!(r["ok"], false, "{escopo}: {r}");
        assert!(r["erro"].as_str().unwrap().contains("bancada_"), "{r}");
        assert_eq!(r["documentos"], json!([]));
        assert_eq!(r["visoes"], json!([]));
    }
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_39_conversa_listar_com_historico_busca_pagina_e_distingue_estados() {
    let mut c = montar("e39", true).await;
    let banc = c.banc.clone();
    let bid = c.bid.clone();
    let conn = c.no_a.abrir_banco(&c.banc.caminho);
    let (id_doc, _) = {
        let id: i64 = conn.query_row("SELECT id FROM itens WHERE titulo = 'Base Principal'", [], |r| r.get(0)).unwrap();
        (id, ())
    };
    let (cid_viva, uuid_viva) = c.conversa(&banc, "Alpha viva", &[]);
    let (cid_hist, uuid_hist) = c.conversa_desligada(&banc, "Beta histórica", &[]);
    let (cid_aba, uuid_aba) = c.conversa_desligada(&banc, "Gama em aba", &[]);
    let (cid_arq, uuid_arq) = c.conversa_desligada(&banc, "Delta arquivada", &[]);
    conn.execute("UPDATE conversas SET item_id = ? WHERE id = ?", [id_doc, cid_hist]).unwrap();
    conn.execute("UPDATE conversas SET arquivada = 1 WHERE id = ?", [cid_arq]).unwrap();
    for (cid, quando) in [(cid_viva, "2030-01-01T00:00:01Z"), (cid_hist, "2030-01-01T00:00:03Z"), (cid_aba, "2030-01-01T00:00:02Z")] {
        conn.execute("UPDATE conversas SET atualizada_em = ? WHERE id = ?", rusqlite::params![quando, cid]).unwrap();
    }
    let listar = |extra: Value| {
        let mut req = json!({"tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid});
        req.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        req
    };
    let uuids = |r: &Value| -> Vec<String> {
        r["conversas"].as_array().unwrap().iter().map(|v| v["conversa_uuid"].as_str().unwrap().to_owned()).collect()
    };

    // sem o pedido novo: só as ligadas, sem os campos novos
    let r = c.cli().chamar(listar(json!({})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r), [uuid_viva.clone()]);
    for k in ["atualizada_em", "mesa_titulo", "em_aba", "sessao_ligada"] {
        assert!(r["conversas"][0].get(k).is_none(), "{k} vazou no modo antigo: {r}");
    }
    let r = c.cli().chamar(listar(json!({"busca": "Beta"})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r), [uuid_viva.clone()], "`busca` só vale com `incluir_historico`");

    // com histórico: raízes não arquivadas, da mais recente para a mais antiga
    let r = c.cli().chamar(listar(json!({"incluir_historico": true})), "conversa_listar_resp").await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(uuids(&r), [uuid_hist.clone(), uuid_aba.clone(), uuid_viva.clone()], "{r}");
    assert!(!uuids(&r).contains(&uuid_arq));
    let [hist, aba, viva] = [&r["conversas"][0], &r["conversas"][1], &r["conversas"][2]];
    assert_eq!(hist["atualizada_em"], "2030-01-01T00:00:03Z");
    assert_eq!((hist["aberta"].as_bool(), hist["em_aba"].as_bool(), hist["sessao_ligada"].as_bool()), (Some(false), None, None));
    assert_eq!(hist["mesa_titulo"], "Base Principal");
    assert_eq!(hist["documento_titulo"], "Base Principal");
    assert_eq!(hist["em_andamento"], false);
    assert_eq!(aba["mesa_titulo"], "Geral");
    assert_eq!((viva["aberta"].as_bool(), viva["sessao_ligada"].as_bool()), (Some(true), Some(true)));

    // busca por título e paginação
    let r = c.cli().chamar(listar(json!({"incluir_historico": true, "busca": "beta"})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r), [uuid_hist.clone()]);
    let r = c.cli().chamar(listar(json!({"incluir_historico": true, "limite": 2})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r), [uuid_hist.clone(), uuid_aba.clone()]);
    assert_eq!(r["proximo_deslocamento"], 2);
    let r = c.cli().chamar(listar(json!({"incluir_historico": true, "limite": 2, "deslocamento": 2})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r), [uuid_viva.clone()]);
    assert!(r["proximo_deslocamento"].is_null());

    // uma conversa desligada que está numa aba da tela: `em_aba` e `aberta`, mas sem sessão ligada
    let tela = TelaDeTeste::abrir(&c).await;
    tela.foto(json!([{"chave": "geral", "titulo": "Geral", "ativa": true, "doc_codigo": null, "abas": [
        {"tipo": "conversa", "titulo": "Gama em aba", "ref_id": cid_aba.to_string(), "ativa": true},
    ]}]))
    .await;
    let r = c.cli().chamar(listar(json!({"incluir_historico": true})), "conversa_listar_resp").await;
    let aba = r["conversas"].as_array().unwrap().iter().find(|v| v["conversa_uuid"] == uuid_aba).unwrap();
    assert_eq!((aba["aberta"].as_bool(), aba["em_aba"].as_bool(), aba["sessao_ligada"].as_bool()), (Some(true), Some(true), None), "{aba}");
    tela.fechar().await;
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_40_mesas_v2_casa_terminal_do_desktop_sem_duplicar_sem_id_morto_e_acolhe_orfao() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    let mut c = montar("e40", true).await;
    let bid = c.bid.clone();
    let banc = c.banc.clone();
    let caminho = c.banc.caminho.clone();
    let conn = c.no_a.abrir_banco(&caminho);
    let tipo_id: i64 = conn.query_row("SELECT id FROM tipos WHERE nome = 'Nota'", [], |r| r.get(0)).unwrap();

    // conversa ligada a documento na lixeira: some, não cai na Geral
    let id_lixo = db::criar_item(&conn, &json!({ "titulo": "Documento na lixeira", "tipo_id": tipo_id })).unwrap();
    let (cid_lixo, uuid_lixo) = c.conversa(&banc, "Conversa do documento apagado", &[]);
    conn.execute("UPDATE conversas SET item_id = ? WHERE id = ?", [id_lixo, cid_lixo]).unwrap();
    let (_cid_geral, uuid_geral) = c.conversa(&banc, "Conversa da Geral", &[]);
    let r = mesas_v2(c.cli(), &bid).await;
    assert_eq!(mesa_da(&r, "geral").unwrap()["total_conversas"], 1, "documento vivo sem bancada: a conversa não é da Geral: {r}");
    db::apagar_item(&conn, id_lixo, "teste").unwrap();
    let r = mesas_v2(c.cli(), &bid).await;
    let geral = mesa_da(&r, "geral").unwrap();
    assert_eq!(geral["total_conversas"], 1, "a conversa do documento na lixeira não cai na Geral: {geral}");
    assert_eq!(geral["conversas_ligadas"], json!([uuid_geral]), "{geral}");
    assert!(!geral["conversas_ligadas"].as_array().unwrap().contains(&json!(uuid_lixo)));

    // dois terminais do Desktop (protocolo antigo, `sessao=<num>`): um na Geral, outro numa bancada que não existe
    let (addr, servidor) = api_local_da_onda(&c).await;
    let shell = if cfg!(unix) { "&shell=bash" } else { "" };
    let mut desktop_geral = ws_local_da_onda(addr, &format!("terminal?sessao=9101&mesa=geral{shell}"), &caminho).await;
    let mut desktop_orfao = ws_local_da_onda(addr, &format!("terminal?sessao=9102&mesa=item:424242{shell}"), &caminho).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let r = mesas_v2(c.cli(), &bid).await;
            if mesa_da(&r, "geral").unwrap()["terminais_ativos"] == 2 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("o terminal órfão entra na Geral e conta nas 16 vagas");

    // a foto: a aba de terminal carrega o `num` da sessão; a outra aponta para um PTY que nunca existiu
    let tela = TelaDeTeste::abrir(&c).await;
    tela.foto(json!([{"chave": "geral", "titulo": "Geral", "ativa": true, "doc_codigo": null, "abas": [
        {"tipo": "terminal", "titulo": "bash", "ref_id": "9101", "ativa": true},
        {"tipo": "terminal", "titulo": "morto", "ref_id": "9999", "ativa": false, "terminal_id": "9999"},
    ]}]))
    .await;
    let r = mesas_v2(c.cli(), &bid).await;
    let geral = mesa_da(&r, "geral").unwrap();
    assert_eq!(geral["abas_fonte"], "ao_vivo", "{geral}");
    let abas = geral["abas"].as_array().unwrap();
    let do_9101: Vec<_> = abas.iter().filter(|a| a["terminal_id"] == "9101").collect();
    assert_eq!(do_9101.len(), 1, "a aba do Desktop casa o PTY vivo por `sessao`, sem 2ª aba: {geral}");
    assert_eq!((do_9101[0]["ref_id"].as_str(), do_9101[0]["titulo"].as_str()), (Some("9101"), Some("bash")));
    let morta = abas.iter().find(|a| a["titulo"] == "morto").unwrap();
    assert!(morta.get("terminal_id").is_none_or(Value::is_null), "id morto vazou: {morta}");
    // o órfão não some: vira aba (ao vivo) da Geral
    assert_eq!(abas.iter().filter(|a| a["terminal_id"] == "9102").count(), 1, "{geral}");
    assert_eq!(abas.len(), 3, "{geral}");
    assert_eq!(geral["terminais_ativos"], 2);

    // o PTY do Desktop morre: a aba fica sem `terminal_id`, nunca com o id morto
    desktop_geral.send(Message::Text(json!({"t": "i", "d": "exit\r"}).to_string().into())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let r = mesas_v2(c.cli(), &bid).await;
            if mesa_da(&r, "geral").unwrap()["terminais_ativos"] == 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("o PTY do Desktop terminou");
    let r = mesas_v2(c.cli(), &bid).await;
    let abas = mesa_da(&r, "geral").unwrap()["abas"].as_array().unwrap().clone();
    let antiga = abas.iter().find(|a| a["titulo"] == "bash").unwrap();
    assert!(antiga.get("terminal_id").is_none_or(Value::is_null), "PTY morto ainda assinável: {antiga}");

    // a janela fecha: na última foto também não há id morto, e o órfão vai em `terminais` da Geral
    tela.fechar().await;
    let ultima = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let r = mesas_v2(c.cli(), &bid).await;
            if mesa_da(&r, "geral").unwrap()["abas_fonte"] == "ultima_foto" {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a última foto fica");
    let geral = mesa_da(&ultima, "geral").unwrap();
    for a in geral["abas"].as_array().unwrap() {
        assert!(a.get("terminal_id").is_none_or(Value::is_null), "id morto/inassinável em ultima_foto: {a}");
    }
    assert_eq!(geral["terminais"], json!(["9102"]), "o terminal órfão não fica invisível: {geral}");

    desktop_orfao.send(Message::Text(json!({"t": "i", "d": "exit\r"}).to_string().into())).await.unwrap();
    servidor.abort();
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_41_conversa_listar_historico_busca_no_sql_alem_do_limite_antigo() {
    let mut c = montar("e41", true).await;
    let bid = c.bid.clone();
    let banc = c.banc.clone();
    let dev = c.dev_a.device_id.clone();
    let os = c.dev_a.os.clone();
    let conn = c.no_a.abrir_banco(&banc.caminho);
    // 305 conversas recentes e uma agulha antiga: o teto antigo de 300 linhas cortava a agulha antes da busca
    let (cid_agulha, uuid_agulha) = {
        let cid = conv_banco::criar(&conn, None, "claude", Some(&banc.caminho), "Agulha_rara 100% (ação)", &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn, cid, &dev, 1, &os, false).unwrap();
        (cid, conv_banco::uuid_da_conversa(&conn, cid).unwrap())
    };
    conn.execute("UPDATE conversas SET atualizada_em = '2001-01-01T00:00:00Z' WHERE id = ?", [cid_agulha]).unwrap();
    for n in 0..305 {
        let cid = conv_banco::criar(&conn, None, "claude", Some(&banc.caminho), &format!("Palha {n:03}"), &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn, cid, &dev, 1, &os, false).unwrap();
        conn.execute(
            "UPDATE conversas SET atualizada_em = ? WHERE id = ?",
            rusqlite::params![format!("2030-01-01T00:{:02}:{:02}Z", n / 60, n % 60), cid],
        )
        .unwrap();
    }
    let listar = |extra: Value| {
        let mut req = json!({"tipo": "conversa_listar_req", "request_uuid": req_id(), "bancada_id": bid, "incluir_historico": true});
        req.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        req
    };
    let uuids = |r: &Value| -> Vec<String> {
        r["conversas"].as_array().unwrap().iter().map(|v| v["conversa_uuid"].as_str().unwrap().to_owned()).collect()
    };

    // busca (sem caixa) acha a agulha além do limite antigo
    for busca in ["agulha_rara", "AGULHA_RARA", "  Agulha  "] {
        let r = c.cli().chamar(listar(json!({"busca": busca})), "conversa_listar_resp").await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(uuids(&r), [uuid_agulha.clone()], "busca {busca:?}: {r}");
        assert!(r["proximo_deslocamento"].is_null());
    }
    // curingas do LIKE são texto comum: `%` e `_` não casam tudo
    let r = c.cli().chamar(listar(json!({"busca": "100%"})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r), [uuid_agulha.clone()], "{r}");
    let r = c.cli().chamar(listar(json!({"busca": "%zzz%"})), "conversa_listar_resp").await;
    assert!(uuids(&r).is_empty(), "{r}");
    // acento em caixa diferente
    let r = c.cli().chamar(listar(json!({"busca": "AÇÃO"})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r), [uuid_agulha.clone()], "{r}");

    // paginação no SQL: a agulha, a mais antiga, é a última da 306ª posição
    let r = c.cli().chamar(listar(json!({"limite": 100, "deslocamento": 300})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r).len(), 6, "{r}");
    assert_eq!(uuids(&r).last(), Some(&uuid_agulha));
    assert!(r["proximo_deslocamento"].is_null());
    let r = c.cli().chamar(listar(json!({"limite": 100})), "conversa_listar_resp").await;
    assert_eq!(uuids(&r).len(), 100);
    assert_eq!(r["proximo_deslocamento"], 100);
    assert_eq!(r["conversas"][0]["titulo"], "Palha 304", "mais recente primeiro");
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_42_conversa_cmd_resp_informa_bastao_e_fechamento_emite_atrasou() {
    let mut c = montar("e42", true).await;
    let bid = c.bid.clone();
    let dev_local = c.no_a.device().device_id;

    // 1. `geracao_divergente`: geração esperada desatualizada (0 vs atual 1) devolve
    // `nova_geracao: 1` e `novo_mandatario_device_id: dev_local`.
    let (cid_local, uuid_local) = c.conversa(&c.banc, "Divergencia", &[]);
    let req_div = req_id();
    let r_div = c
        .cli()
        .chamar(
            json!({
                "tipo": "conversa_cmd",
                "request_uuid": req_div,
                "bancada_id": bid,
                "conversa_uuid": uuid_local,
                "geracao_esperada": 0,
                "acao": { "acao": "parar" }
            }),
            "conversa_cmd_resp",
        )
        .await;
    assert_eq!(r_div["ok"], false, "{r_div}");
    assert_eq!(r_div["codigo"], "geracao_divergente", "{r_div}");
    assert_eq!(r_div["nova_geracao"], 1, "{r_div}");
    assert_eq!(r_div["novo_mandatario_device_id"], dev_local, "{r_div}");

    // 2. `nao_eh_mandatario`: conversa sob mandato de outro dispositivo devolve
    // `nova_geracao` e `novo_mandatario_device_id` do mandatário real.
    let (_cid_rem, uuid_rem) = c.conversa_de(&c.banc, "OutroPC", "dev-outro-pc-42", &[]);
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        conn.execute(
            "UPDATE conversas SET mandatario_geracao = 4 WHERE uuid = ?1",
            [&uuid_rem],
        )
        .unwrap();
    }
    let req_mand = req_id();
    let r_mand = c
        .cli()
        .chamar(
            json!({
                "tipo": "conversa_cmd",
                "request_uuid": req_mand,
                "bancada_id": bid,
                "conversa_uuid": uuid_rem,
                "geracao_esperada": 4,
                "acao": { "acao": "parar" }
            }),
            "conversa_cmd_resp",
        )
        .await;
    assert_eq!(r_mand["ok"], false, "{r_mand}");
    assert_eq!(r_mand["codigo"], "nao_eh_mandatario", "{r_mand}");
    assert_eq!(r_mand["nova_geracao"], 4, "{r_mand}");
    assert_eq!(r_mand["novo_mandatario_device_id"], "dev-outro-pc-42", "{r_mand}");

    // 3. `ConversaAssinar` + `RecvError::Closed`: quando o ator encerra e fecha o canal,
    // o servidor envia `op: "atrasou"` em vez de morrer em silêncio.
    c.cli()
        .enviar(&json!({
            "tipo": "conversa_assinar",
            "bancada_id": bid,
            "conversa_uuid": uuid_local
        }))
        .await;
    let _foto = c
        .cli()
        .esperar(
            Duration::from_secs(10),
            |v| {
                v["tipo"] == "conversa_streaming"
                    && v["conversa_uuid"] == uuid_local
                    && v["evento"]["op"] == "tudo"
            },
            "foto inicial da conversa antes do encerramento",
        )
        .await;
    conversa::encerrar_viva_para_teste(&c.banc.caminho, cid_local);
    let atrasou = c
        .cli()
        .esperar(
            Duration::from_secs(10),
            |v| {
                v["tipo"] == "conversa_streaming"
                    && v["conversa_uuid"] == uuid_local
                    && v["evento"]["op"] == "atrasou"
            },
            "quadro atrasou ao fechar canal da assinatura",
        )
        .await;
    assert_eq!(atrasou["mandatario_geracao"], 1, "{atrasou}");

    c.encerrar().await;
}

#[tokio::test]
async fn e2e_43_conversa_cmd_enviar_ocupada_enfileira_e_drena_ao_fim_do_turno() {
    instalar_agente_falso_claude();

    let mut c = montar("e43", true).await;
    let (cid, uuid) = c.conversa(&c.banc, "FilaDrena", &[]);
    let caminho = c.banc.caminho.clone();
    let bid = c.bid.clone();

    // Assina a conversa pelo Companion antes de iniciar o turno ocupado.
    c.cli()
        .enviar(&json!({
            "tipo": "conversa_assinar",
            "bancada_id": bid,
            "conversa_uuid": uuid
        }))
        .await;
    let _foto = c
        .cli()
        .esperar(
            Duration::from_secs(10),
            |v| {
                v["tipo"] == "conversa_streaming"
                    && v["conversa_uuid"] == uuid
                    && v["evento"]["op"] == "tudo"
            },
            "foto inicial em e43",
        )
        .await;

    // Dispara um turno que demora ~2s no agente falso para ocupar o ator.
    conversa::enviar_cmd(
        &caminho,
        cid,
        Cmd::Enviar {
            texto: "{{demora 2}} {{diz primeiro turno ok}}".into(),
            anexos: vec![],
            referencias: vec![],
            oculto: false,
            da_fila: None,
            retorno: None,
        },
    )
    .unwrap();
    c.cli()
        .esperar(
            Duration::from_secs(10),
            |v| {
                v["tipo"] == "conversa_streaming"
                    && v["conversa_uuid"] == uuid
                    && v["evento"]["op"] == "meta"
                    && v["evento"]["trabalhando"] == true
            },
            "conversa entrando em trabalhando=true",
        )
        .await;

    // Enquanto ocupada, o Companion envia outra mensagem via `ConversaCmd::Enviar`.
    let texto_fila = "{{diz drenou da fila ok}}";
    let req = req_id();
    c.cli()
        .enviar(&json!({
            "tipo": "conversa_cmd",
            "request_uuid": req,
            "bancada_id": bid,
            "conversa_uuid": uuid,
            "geracao_esperada": 1,
            "acao": {
                "acao": "enviar",
                "texto": texto_fila,
                "anexos_uuids": [],
                "referencias": []
            }
        }))
        .await;

    let mut resp_ok = false;
    let mut viu_na_fila = false;
    let mut viu_usuario_drenado = false;
    let mut viu_resposta_drenada = false;
    let mut viu_fila_vazia_no_fim = false;

    let fim = Instant::now() + Duration::from_secs(15);
    while !(resp_ok
        && viu_na_fila
        && viu_usuario_drenado
        && viu_resposta_drenada
        && viu_fila_vazia_no_fim)
    {
        let resto = fim.saturating_duration_since(Instant::now());
        let Some(v) = c.cli().proximo(resto.max(Duration::from_millis(1))).await else {
            panic!(
                "timeout aguardando enfileiramento/drenagem: resp_ok={resp_ok} viu_na_fila={viu_na_fila} viu_usuario_drenado={viu_usuario_drenado} viu_resposta_drenada={viu_resposta_drenada} viu_fila_vazia_no_fim={viu_fila_vazia_no_fim}"
            );
        };
        if v["tipo"] == "conversa_cmd_resp" && v["request_uuid"] == req {
            assert_eq!(v["ok"], true, "{v}");
            resp_ok = true;
        }
        if v["tipo"] == "conversa_streaming" && v["conversa_uuid"] == uuid {
            let ev = &v["evento"];
            if ev["op"] == "meta" {
                if let Some(fila) = ev["fila"].as_array() {
                    if fila.iter().any(|m| m["texto"] == texto_fila) {
                        viu_na_fila = true;
                    }
                    if viu_na_fila
                        && viu_usuario_drenado
                        && fila.is_empty()
                        && ev["trabalhando"] == false
                    {
                        viu_fila_vazia_no_fim = true;
                    }
                }
            } else if ev["op"] == "ev" {
                if ev["ev"]["tipo"] == "usuario" && ev["ev"]["texto"] == texto_fila {
                    viu_usuario_drenado = true;
                }
                if ev["ev"]["tipo"] == "texto"
                    && ev["ev"]["texto"]
                        .as_str()
                        .is_some_and(|t| t.contains("drenou da fila ok"))
                {
                    viu_resposta_drenada = true;
                }
            }
        }
    }

    conversa::enviar_cmd(&caminho, cid, Cmd::Encerrar).unwrap();
    c.encerrar().await;
}

// ============================================================================================================
// 44/45. `conversa_upload_*`: fotos e arquivos do celular para a conversa (`conversa_upload_anexo`)
// ============================================================================================================

const CHUNK: usize = 512 * 1024;

fn bytes_pseudo(prefixo: &[u8], n: usize, semente: u64) -> Vec<u8> {
    let mut v = prefixo.to_vec();
    let mut s = semente | 1;
    while v.len() < n {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        v.push((s >> 24) as u8);
    }
    v.truncate(n);
    v
}

fn req_iniciar(bid: &str, uuid: &str, geracao: u64, nome: &str, mime: &str, dados: &[u8]) -> Value {
    json!({ "tipo": "conversa_upload_iniciar", "request_uuid": req_id(), "bancada_id": bid, "conversa_uuid": uuid,
            "geracao_esperada": geracao, "nome": nome, "mime": mime, "tamanho_bytes": dados.len(),
            "sha256": sha256_hex(dados), "tamanho_chunk": CHUNK })
}

fn req_chunk(upload_id: &str, indice: u64, dados: &[u8]) -> Value {
    json!({ "tipo": "conversa_upload_chunk", "request_uuid": req_id(), "upload_id": upload_id, "indice": indice,
            "sha256_chunk": sha256_hex(dados), "dados_b64": B64.encode(dados) })
}

fn req_finalizar(upload_id: &str, geracao: u64) -> Value {
    json!({ "tipo": "conversa_upload_finalizar", "request_uuid": req_id(), "upload_id": upload_id,
            "geracao_esperada": geracao })
}

fn req_cancelar(upload_id: &str) -> Value {
    json!({ "tipo": "conversa_upload_cancelar", "request_uuid": req_id(), "upload_id": upload_id })
}

async fn iniciar_upload(cli: &mut Cli, bid: &str, uuid: &str, nome: &str, mime: &str, dados: &[u8]) -> Value {
    cli.chamar(req_iniciar(bid, uuid, 1, nome, mime, dados), "conversa_upload_iniciar_resp").await
}

/// iniciar → todos os chunks → finalizar; devolve a resposta do `finalizar`.
async fn upload_completo(cli: &mut Cli, bid: &str, uuid: &str, nome: &str, mime: &str, dados: &[u8]) -> Value {
    let r = iniciar_upload(cli, bid, uuid, nome, mime, dados).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let id = r["upload_id"].as_str().unwrap().to_string();
    for (i, pedaco) in dados.chunks(CHUNK).enumerate() {
        let ch = cli.chamar(req_chunk(&id, i as u64, pedaco), "conversa_upload_chunk_resp").await;
        assert_eq!(ch["ok"], json!(true), "{ch}");
    }
    cli.chamar(req_finalizar(&id, 1), "conversa_upload_finalizar_resp").await
}

async fn cmd_enviar(cli: &mut Cli, bid: &str, uuid: &str, texto: &str, anexos: Vec<String>) -> Value {
    cli.chamar(
        json!({ "tipo": "conversa_cmd", "request_uuid": req_id(), "bancada_id": bid, "conversa_uuid": uuid,
                "geracao_esperada": 1,
                "acao": { "acao": "enviar", "texto": texto, "anexos_uuids": anexos, "referencias": [] } }),
        "conversa_cmd_resp",
    )
    .await
}

fn parciais(no: &NoTeste) -> usize {
    std::fs::read_dir(no.tmp.path().join("uploads-companion")).map(|d| d.count()).unwrap_or(0)
}

fn pasta_anexos(banc: &Workspace, uuid: &str) -> PathBuf {
    Path::new(&banc.caminho).join("conversas").join(uuid).join("anexos")
}

/// Procura `agulha` nos prompts que o agente falso anotou (`FALSO_LOG`).
fn falso_log_contem(agulha: &str) -> bool {
    fn varrer(d: &Path, agulha: &str) -> bool {
        let Ok(rd) = std::fs::read_dir(d) else { return false };
        rd.flatten().any(|e| {
            let p = e.path();
            if p.is_dir() {
                varrer(&p, agulha)
            } else {
                std::fs::read_to_string(&p).is_ok_and(|t| t.contains(agulha))
            }
        })
    }
    varrer(&home_global().join("falso-log"), agulha)
}

#[tokio::test]
async fn e2e_44_upload_foto_jpeg_pdf_retomada_idempotencia_sha_e_envio_ao_agente() {
    instalar_agente_falso_claude();
    let mut c = montar("e44", true).await;
    let (cid, uuid) = c.conversa(&c.banc.clone(), "Fotos", &[]);
    let bid = c.bid.clone();

    // a capacidade é anunciada no hello
    let h = c
        .cli()
        .chamar(json!({ "tipo": "companion_hello", "request_uuid": req_id(), "protocolo_versao": 1, "app_versao": "0.9.2",
                        "device_id": "d", "bancadas_solicitadas": [] }), "companion_hello_resp")
        .await;
    assert!(h["capacidades"].as_array().unwrap().contains(&json!("conversa_upload_anexo")), "{h}");

    // ---- foto PNG de 3 chunks, com retomada, chunk repetido, fora de ordem e SHA de chunk errado ----
    let png = bytes_pseudo(b"\x89PNG\r\n\x1a\n", 2 * CHUNK + 1234, 7);
    let r = iniciar_upload(c.cli(), &bid, &uuid, "../../segredo/foto.png", "image/png", &png).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let id = r["upload_id"].as_str().unwrap().to_string();
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{id}");
    assert_eq!(r["tamanho_chunk"], json!(CHUNK));
    assert_eq!(r["total_chunks"], json!(3));
    assert_eq!(r["proximo_indice"], json!(0));
    assert!(r["expira_em"].as_i64().unwrap() > agora_unix());
    assert_eq!(parciais(&c.no_a), 1, "o parcial mora fora do workspace");
    assert!(!pasta_anexos(&c.banc, &uuid).exists(), "nada aparece no workspace antes de finalizar");

    let pedacos: Vec<&[u8]> = png.chunks(CHUNK).collect();
    let ch = c.cli().chamar(req_chunk(&id, 0, pedacos[0]), "conversa_upload_chunk_resp").await;
    assert_eq!((ch["ok"].clone(), ch["proximo_indice"].clone(), ch["total_chunks"].clone()), (json!(true), json!(1), json!(3)), "{ch}");
    // a resposta se perdeu e o app repete o mesmo chunk: idempotente
    let ch = c.cli().chamar(req_chunk(&id, 0, pedacos[0]), "conversa_upload_chunk_resp").await;
    assert_eq!((ch["ok"].clone(), ch["proximo_indice"].clone()), (json!(true), json!(1)), "{ch}");
    // retomada: o mesmo arquivo de novo devolve o mesmo upload no ponto em que parou
    let r = iniciar_upload(c.cli(), &bid, &uuid, "foto.png", "image/png", &png).await;
    assert_eq!((r["upload_id"].clone(), r["proximo_indice"].clone()), (json!(id), json!(1)), "{r}");
    // fora de ordem: recusado, com o próximo índice para ressincronizar
    let ch = c.cli().chamar(req_chunk(&id, 2, pedacos[2]), "conversa_upload_chunk_resp").await;
    assert_eq!((ch["ok"].clone(), ch["codigo"].clone(), ch["proximo_indice"].clone()), (json!(false), json!("indice_invalido"), json!(1)), "{ch}");
    // SHA do chunk que não confere: nada é gravado
    let mut ruim = req_chunk(&id, 1, pedacos[1]);
    ruim["sha256_chunk"] = json!("0".repeat(64));
    let ch = c.cli().chamar(ruim, "conversa_upload_chunk_resp").await;
    assert_eq!(ch["codigo"], json!("sha_chunk_divergente"), "{ch}");
    // finalizar antes da hora
    let f = c.cli().chamar(req_finalizar(&id, 1), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["codigo"], json!("upload_incompleto"), "{f}");
    for i in 1..3u64 {
        let ch = c.cli().chamar(req_chunk(&id, i, pedacos[i as usize]), "conversa_upload_chunk_resp").await;
        assert_eq!(ch["ok"], json!(true), "{ch}");
    }
    // geração errada no finalizar
    let f = c.cli().chamar(req_finalizar(&id, 7), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["codigo"], json!("geracao_divergente"), "{f}");
    let f = c.cli().chamar(req_finalizar(&id, 1), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["ok"], json!(true), "{f}");
    assert_eq!(f["upload_id"], json!(id));
    assert_eq!(f["nome"], json!("foto.png"), "só o último segmento do nome");
    assert_eq!(f["anexo_tipo"], json!("imagem"));
    assert_eq!(f["mime"], json!("image/png"));
    assert_eq!(f["tamanho_bytes"], json!(png.len()));
    assert_eq!(f["sha256"], json!(sha256_hex(&png)));
    let destino = pasta_anexos(&c.banc, &uuid).join("foto.png");
    assert_eq!(std::fs::read(&destino).unwrap(), png);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&destino).unwrap().permissions().mode() & 0o111, 0, "sem bit de execução");
    }
    assert_eq!(parciais(&c.no_a), 0, "o parcial saiu da pasta de uploads");

    // ---- JPEG com nome reservado do Windows; PDF e "png" falso com mime mentiroso ----
    let jpeg = bytes_pseudo(b"\xff\xd8\xff\xe0", 3000, 9);
    let f = upload_completo(c.cli(), &bid, &uuid, "CON.jpg", "image/jpeg", &jpeg).await;
    assert_eq!((f["ok"].clone(), f["anexo_tipo"].clone(), f["mime"].clone()), (json!(true), json!("imagem"), json!("image/jpeg")), "{f}");
    assert_eq!(f["nome"], json!("_CON.jpg"), "{f}");
    let pdf = bytes_pseudo(b"%PDF-1.7\n", 40_000, 11);
    let f = upload_completo(c.cli(), &bid, &uuid, "relatorio.pdf", "image/png", &pdf).await;
    assert_eq!((f["anexo_tipo"].clone(), f["mime"].clone()), (json!("arquivo"), json!("application/pdf")), "{f}");
    let id_pdf = f["upload_id"].as_str().unwrap().to_string();
    let falsa = b"isto nao e uma imagem".to_vec();
    let f = upload_completo(c.cli(), &bid, &uuid, ".falsa.png", "image/png", &falsa).await;
    assert_eq!((f["nome"].clone(), f["anexo_tipo"].clone()), (json!("falsa.png"), json!("arquivo")), "{f}");
    assert_eq!(f["mime"], json!("application/octet-stream"), "{f}");
    // colisão de nome: " (2)"
    let png2 = bytes_pseudo(b"\x89PNG\r\n\x1a\n", 900, 13);
    let f = upload_completo(c.cli(), &bid, &uuid, "foto.png", "image/png", &png2).await;
    assert_eq!(f["nome"], json!("foto (2).png"), "{f}");
    assert_eq!(std::fs::read(&destino).unwrap(), png, "o primeiro não foi sobrescrito");

    // ---- SHA total divergente: o parcial é apagado ----
    let dados = bytes_pseudo(b"x", 5000, 15);
    let mut ini = req_iniciar(&bid, &uuid, 1, "x.bin", "application/octet-stream", &dados);
    ini["sha256"] = json!(sha256_hex(b"outra coisa"));
    let r = c.cli().chamar(ini, "conversa_upload_iniciar_resp").await;
    let id_ruim = r["upload_id"].as_str().unwrap().to_string();
    let ch = c.cli().chamar(req_chunk(&id_ruim, 0, &dados), "conversa_upload_chunk_resp").await;
    assert_eq!(ch["ok"], json!(true), "{ch}");
    let f = c.cli().chamar(req_finalizar(&id_ruim, 1), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["codigo"], json!("sha_divergente"), "{f}");
    assert_eq!(parciais(&c.no_a), 0);
    let f = c.cli().chamar(req_finalizar(&id_ruim, 1), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["codigo"], json!("upload_invalido"), "{f}");

    // ---- limites do iniciar ----
    for (tam, chunk, cod) in [(0u64, CHUNK, "arquivo_vazio"), (64 * 1024 * 1024 + 1, CHUNK, "arquivo_grande"), (10, 1024, "tamanho_chunk_invalido")] {
        let mut ini = req_iniciar(&bid, &uuid, 1, "a", "", b"a");
        ini["tamanho_bytes"] = json!(tam);
        ini["tamanho_chunk"] = json!(chunk);
        let r = c.cli().chamar(ini, "conversa_upload_iniciar_resp").await;
        assert_eq!(r["codigo"], json!(cod), "{r}");
    }

    // ---- conversa_cmd: validação dos anexos antes de reservar ----
    let r = cmd_enviar(c.cli(), &bid, &uuid, "   ", vec![]).await;
    assert_eq!(r["codigo"], json!("mensagem_vazia"), "{r}");
    let muitos: Vec<String> = (0..11).map(|_| Uuid::new_v4().simple().to_string()).collect();
    let r = cmd_enviar(c.cli(), &bid, &uuid, "x", muitos).await;
    assert_eq!(r["codigo"], json!("anexos_demais"), "{r}");
    let r = cmd_enviar(c.cli(), &bid, &uuid, "x", vec!["../../etc/passwd".into()]).await;
    assert_eq!(r["codigo"], json!("anexo_id_invalido"), "{r}");
    let r = cmd_enviar(c.cli(), &bid, &uuid, "x", vec![id.clone(), id.clone()]).await;
    assert_eq!(r["codigo"], json!("anexo_id_invalido"), "duplicado: {r}");
    let r = cmd_enviar(c.cli(), &bid, &uuid, "x", vec![Uuid::new_v4().simple().to_string()]).await;
    assert_eq!(r["codigo"], json!("upload_invalido"), "{r}");

    // ---- só a foto, sem legenda: chega ao agente com o texto neutro e como anexo de imagem ----
    let r = cmd_enviar(c.cli(), &bid, &uuid, "", vec![id.clone()]).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let caminho = c.banc.caminho.clone();
    let inicio = Instant::now();
    let usuario = loop {
        let (_, eventos) = conversa::resumo_para_rpc(&caminho, cid).unwrap();
        if let Some(u) = eventos.iter().find(|e| e["tipo"] == "usuario") {
            break u.clone();
        }
        assert!(inicio.elapsed() < Duration::from_secs(10), "a mensagem não chegou à conversa");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(usuario["texto"], json!(""));
    let anexos = usuario["anexos"].as_array().unwrap();
    assert_eq!(anexos.len(), 1, "{usuario}");
    assert_eq!(anexos[0]["tipo"], json!("imagem"));
    assert_eq!(anexos[0]["nome"], json!("foto.png"));
    assert_eq!(anexos[0]["caminho"], json!(destino.canonicalize().unwrap().to_string_lossy()));
    assert_eq!(anexos[0]["tamanho"], json!(png.len()));
    let inicio = Instant::now();
    while !falso_log_contem("[Anexo enviado]") {
        assert!(inicio.elapsed() < Duration::from_secs(15), "o agente não recebeu o texto neutro");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // o mesmo upload não vai em outra mensagem; o PDF ainda pode ir
    let r = cmd_enviar(c.cli(), &bid, &uuid, "de novo", vec![id.clone()]).await;
    assert_eq!(r["codigo"], json!("anexo_ja_enviado"), "{r}");
    // cancelar o que já foi enviado não apaga o arquivo da conversa
    let r = c.cli().chamar(req_cancelar(&id), "conversa_upload_cancelar_resp").await;
    assert_eq!(r["ok"], json!(false), "{r}");
    assert!(destino.exists());
    // cancelar um finalizado não enviado apaga o arquivo
    let caminho_pdf = pasta_anexos(&c.banc, &uuid).join("relatorio.pdf");
    assert!(caminho_pdf.exists());
    let r = c.cli().chamar(req_cancelar(&id_pdf), "conversa_upload_cancelar_resp").await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert!(!caminho_pdf.exists());

    conversa::enviar_cmd(&caminho, cid, Cmd::Encerrar).unwrap();
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_45_upload_sem_oraculo_somente_leitura_geracao_aposentada_kill_switch_e_revogacao() {
    let mut c = montar("e45", true).await;
    let (cid, uuid) = c.conversa(&c.banc.clone(), "Envio", &[]);
    let bid = c.bid.clone();
    let dados = bytes_pseudo(b"\x89PNG\r\n\x1a\n", CHUNK + 10, 21);
    let r = iniciar_upload(c.cli(), &bid, &uuid, "a.png", "image/png", &dados).await;
    let id = r["upload_id"].as_str().unwrap().to_string();

    // OUTRO dispositivo: o id existente e um inventado dão exatamente a mesma resposta
    let mut c2 = NoTeste::novo("e45-c2");
    parear_companion(&mut c.no_a, &c2, vec![c.bid.clone()], "Segundo Android").await;
    let mut cli2 = Cli::abrir(&c2, c.no_a.addr(), CanalTransporte::Urgente).await;
    let inventado = Uuid::new_v4().simple().to_string();
    for alvo in [id.as_str(), inventado.as_str(), "../../x"] {
        let ch = cli2.chamar(req_chunk(alvo, 0, &dados[..CHUNK]), "conversa_upload_chunk_resp").await;
        assert_eq!((ch["ok"].clone(), ch["codigo"].clone()), (json!(false), json!("upload_invalido")), "{ch}");
        assert!(ch["proximo_indice"].is_null() && ch["upload_id"].is_null(), "sem oráculo: {ch}");
        let f = cli2.chamar(req_finalizar(alvo, 1), "conversa_upload_finalizar_resp").await;
        assert_eq!(f["codigo"], json!("upload_invalido"), "{f}");
        let x = cli2.chamar(req_cancelar(alvo), "conversa_upload_cancelar_resp").await;
        assert_eq!(x["codigo"], json!("upload_invalido"), "{x}");
    }
    // o upload do primeiro não foi afetado nem pode ir numa mensagem do segundo
    let r = cmd_enviar(&mut cli2, &bid, &uuid, "", vec![id.clone()]).await;
    assert_eq!(r["codigo"], json!("upload_invalido"), "{r}");
    drop(cli2);
    let _ = &mut c2;
    c.cli = Some(Cli::abrir(&c.no_c, c.no_a.addr(), CanalTransporte::Urgente).await);
    let r = iniciar_upload(c.cli(), &bid, &uuid, "a.png", "image/png", &dados).await;
    assert_eq!((r["upload_id"].clone(), r["proximo_indice"].clone()), (json!(id), json!(0)), "{r}");

    // somente leitura bloqueia novos envios e invalida os IDs descartados
    let dev_c = c.no_c.device().device_id;
    assert!(c.no_a.gerente.definir_companion_somente_leitura(&dev_c, true).await.unwrap());
    let r = iniciar_upload(c.cli(), &bid, &uuid, "b.png", "image/png", b"\x89PNG\r\n\x1a\nzz").await;
    assert_eq!(r["codigo"], json!("companion_sem_opt_in"), "{r}");
    let ch = c.cli().chamar(req_chunk(&id, 0, &dados[..CHUNK]), "conversa_upload_chunk_resp").await;
    assert_eq!(ch["codigo"], json!("upload_invalido"), "{ch}");
    let f = c.cli().chamar(req_finalizar(&id, 1), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["codigo"], json!("upload_invalido"), "{f}");
    let x = c.cli().chamar(req_cancelar(&id), "conversa_upload_cancelar_resp").await;
    assert_eq!(x["codigo"], json!("upload_invalido"), "{x}");
    assert!(!c.no_a.gerente.definir_companion_somente_leitura(&dev_c, false).await.unwrap());

    assert_eq!(parciais(&c.no_a), 0, "somente leitura descarta os uploads pendentes");
    let ch = c.cli().chamar(req_chunk(&id, 0, &dados[..CHUNK]), "conversa_upload_chunk_resp").await;
    assert_eq!(ch["codigo"], json!("upload_invalido"), "{ch}");

    // mudança de geração do Bastão: o novo upload aberto cai (e o parcial some)
    let r = iniciar_upload(c.cli(), &bid, &uuid, "a.png", "image/png", &dados).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let id = r["upload_id"].as_str().unwrap().to_string();
    let ch = c.cli().chamar(req_chunk(&id, 0, &dados[..CHUNK]), "conversa_upload_chunk_resp").await;
    assert_eq!(ch["ok"], json!(true), "{ch}");
    assert_eq!(parciais(&c.no_a), 1);
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        conv_banco::assumir_arvore_bastao(&conn, cid, &c.dev_a.device_id, 2, &c.dev_a.os, false).unwrap();
    }
    let ch = c.cli().chamar(req_chunk(&id, 1, &dados[CHUNK..]), "conversa_upload_chunk_resp").await;
    assert_eq!(ch["codigo"], json!("geracao_divergente"), "{ch}");
    assert_eq!(parciais(&c.no_a), 0, "o parcial da geração antiga foi apagado");
    let ch = c.cli().chamar(req_chunk(&id, 1, &dados[CHUNK..]), "conversa_upload_chunk_resp").await;
    assert_eq!(ch["codigo"], json!("upload_invalido"), "{ch}");
    let r = iniciar_upload(c.cli(), &bid, &uuid, "a.png", "image/png", &dados).await;
    assert_eq!(r["codigo"], json!("geracao_divergente"), "iniciar com a geração velha: {r}");

    // finalizado na geração 2 e a geração muda antes do enviar: o envio recusa e o arquivo some
    let pequeno = bytes_pseudo(b"\x89PNG\r\n\x1a\n", 100, 23);
    let r = c.cli().chamar(req_iniciar(&bid, &uuid, 2, "g2.png", "image/png", &pequeno), "conversa_upload_iniciar_resp").await;
    let id_g2 = r["upload_id"].as_str().unwrap().to_string();
    c.cli().chamar(req_chunk(&id_g2, 0, &pequeno), "conversa_upload_chunk_resp").await;
    let f = c.cli().chamar(req_finalizar(&id_g2, 2), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["ok"], json!(true), "{f}");
    let arq_g2 = pasta_anexos(&c.banc, &uuid).join("g2.png");
    assert!(arq_g2.exists());
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        conv_banco::assumir_arvore_bastao(&conn, cid, &c.dev_a.device_id, 3, &c.dev_a.os, false).unwrap();
    }
    let r = c
        .cli()
        .chamar(
            json!({ "tipo": "conversa_cmd", "request_uuid": req_id(), "bancada_id": bid, "conversa_uuid": uuid,
                    "geracao_esperada": 3,
                    "acao": { "acao": "enviar", "texto": "", "anexos_uuids": [id_g2], "referencias": [] } }),
            "conversa_cmd_resp",
        )
        .await;
    assert_eq!(r["codigo"], json!("geracao_divergente"), "{r}");
    assert!(!arq_g2.exists(), "o finalizado da geração antiga foi apagado");

    // kill-switch: apaga parcial aberto e finalizado não enviado
    let r = c.cli().chamar(req_iniciar(&bid, &uuid, 3, "k.png", "image/png", &pequeno), "conversa_upload_iniciar_resp").await;
    let id_k = r["upload_id"].as_str().unwrap().to_string();
    c.cli().chamar(req_chunk(&id_k, 0, &pequeno), "conversa_upload_chunk_resp").await;
    let f = c.cli().chamar(req_finalizar(&id_k, 3), "conversa_upload_finalizar_resp").await;
    assert_eq!(f["ok"], json!(true), "{f}");
    let outro = bytes_pseudo(b"y", 100, 25);
    let r = c.cli().chamar(req_iniciar(&bid, &uuid, 3, "aberto.bin", "", &outro), "conversa_upload_iniciar_resp").await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(parciais(&c.no_a), 1);
    let arq_k = pasta_anexos(&c.banc, &uuid).join("k.png");
    assert!(arq_k.exists());
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(parciais(&c.no_a), 0, "kill-switch apaga o parcial");
    assert!(!arq_k.exists(), "kill-switch apaga o finalizado não enviado");
    let r = c.cli().chamar(req_iniciar(&bid, &uuid, 3, "z.bin", "", &outro), "conversa_upload_iniciar_resp").await;
    assert_eq!(r["ok"], json!(false), "{r}");
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(false), ..Default::default() })
        .await
        .unwrap();

    // revogação do workspace: apaga o finalizado não enviado daquele workspace
    let f = upload_completo_g(c.cli(), &bid, &uuid, 3, "r.png", &pequeno).await;
    assert_eq!(f["ok"], json!(true), "{f}");
    let arq_r = pasta_anexos(&c.banc, &uuid).join("r.png");
    assert!(arq_r.exists());
    c.no_a.gerente.atualizar_workspaces_companion(&dev_c, vec![c.bid_oculta.clone()]).await.unwrap();
    let inicio = Instant::now();
    while arq_r.exists() {
        assert!(inicio.elapsed() < Duration::from_secs(5), "a revogação não apagou o finalizado");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    c.no_a.gerente.atualizar_workspaces_companion(&dev_c, vec![c.bid.clone()]).await.unwrap();
    // a remoção derrubou a conexão do celular: ele reconecta
    c.cli = Some(Cli::abrir(&c.no_c, c.no_a.addr(), CanalTransporte::Urgente).await);

    // conversa aposentada: recusa iniciar
    {
        let conn = c.no_a.abrir_banco(&c.banc.caminho);
        conn.execute("UPDATE conversas SET aposentada_em = ?1 WHERE id = ?2", rusqlite::params![db::agora(), cid]).unwrap();
    }
    let r = c.cli().chamar(req_iniciar(&bid, &uuid, 3, "ap.png", "image/png", &pequeno), "conversa_upload_iniciar_resp").await;
    assert_eq!(r["codigo"], json!("conversa_aposentada"), "{r}");
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_46_enviar_concorrente_consome_upload_uma_vez_e_retry_idempotente_sem_estado_em_memoria() {
    instalar_agente_falso_claude();
    let mut c = montar("e46", true).await;
    let (cid, uuid) = c.conversa(&c.banc.clone(), "Concorrência", &[]);
    let bid = c.bid.clone();
    let png = bytes_pseudo(b"\x89PNG\r\n\x1a\n", 2000, 31);
    let f = upload_completo(c.cli(), &bid, &uuid, "c.png", "image/png", &png).await;
    assert_eq!(f["ok"], json!(true), "{f}");
    let id = f["upload_id"].as_str().unwrap().to_string();

    // dois `enviar` com o mesmo upload, request_uuid diferentes, disparados sem esperar resposta
    let pedido = |req: &str| {
        json!({ "tipo": "conversa_cmd", "request_uuid": req, "bancada_id": bid, "conversa_uuid": uuid,
                "geracao_esperada": 1,
                "acao": { "acao": "enviar", "texto": "concorrente", "anexos_uuids": [id], "referencias": [] } })
    };
    let (ra, rb) = (req_id(), req_id());
    c.cli().enviar(&pedido(&ra)).await;
    c.cli().enviar(&pedido(&rb)).await;
    let mut resps: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    while resps.len() < 2 {
        let v = c.cli().esperar(Duration::from_secs(10), |v| v["tipo"] == "conversa_cmd_resp", "conversa_cmd_resp").await;
        resps.insert(v["request_uuid"].as_str().unwrap().to_string(), v);
    }
    let oks: Vec<&String> = resps.iter().filter(|(_, v)| v["ok"] == json!(true)).map(|(k, _)| k).collect();
    assert_eq!(oks.len(), 1, "só um leva o anexo: {resps:?}");
    let vencedor = oks[0].clone();
    let perdedor = if vencedor == ra { rb.clone() } else { ra.clone() };
    let r = &resps[&perdedor];
    assert_eq!(r["codigo"], json!("anexo_ja_enviado"), "{r}");
    // o código vai no campo próprio: a mensagem não repete o prefixo "<codigo>: "
    let erro = r["erro"].as_str().unwrap();
    assert!(!erro.starts_with("anexo_ja_enviado"), "prefixo duplicado: {erro}");

    // reinício do PC: o estado dos uploads em memória some, mas o retry do mesmo pedido continua idempotente
    c.no_a.gerente.esquecer_estado_uploads_para_teste();
    let r = c.cli().chamar(pedido(&vencedor), "conversa_cmd_resp").await;
    assert_eq!((r["ok"].clone(), r["duplicata"].clone()), (json!(true), json!(true)), "{r}");
    let r = c.cli().chamar(pedido(&perdedor), "conversa_cmd_resp").await;
    assert_eq!((r["ok"].clone(), r["duplicata"].clone(), r["codigo"].clone()), (json!(false), json!(true), json!("anexo_ja_enviado")), "{r}");
    // um pedido novo com o mesmo upload, sem estado: recusado (e sem prefixo duplicado)
    let r = cmd_enviar(c.cli(), &bid, &uuid, "x", vec![id.clone()]).await;
    assert_eq!(r["codigo"], json!("upload_invalido"), "{r}");
    assert_eq!(r["erro"], json!("upload desconhecido"), "{r}");
    let x = c.cli().chamar(req_cancelar(&id), "conversa_upload_cancelar_resp").await;
    assert_eq!((x["codigo"].clone(), x["erro"].clone()), (json!("upload_invalido"), json!("upload desconhecido")), "{x}");

    // a mensagem vencedora chegou à conversa uma única vez
    let caminho = c.banc.caminho.clone();
    let inicio = Instant::now();
    loop {
        let (_, eventos) = conversa::resumo_para_rpc(&caminho, cid).unwrap();
        let n = eventos.iter().filter(|e| e["tipo"] == "usuario").count();
        if n >= 1 {
            assert_eq!(n, 1, "a mensagem entrou uma vez só");
            break;
        }
        assert!(inicio.elapsed() < Duration::from_secs(10), "a mensagem não chegou à conversa");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    conversa::enviar_cmd(&caminho, cid, Cmd::Encerrar).unwrap();
    c.encerrar().await;
}

async fn upload_completo_g(cli: &mut Cli, bid: &str, uuid: &str, geracao: u64, nome: &str, dados: &[u8]) -> Value {
    let r = cli.chamar(req_iniciar(bid, uuid, geracao, nome, "", dados), "conversa_upload_iniciar_resp").await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let id = r["upload_id"].as_str().unwrap().to_string();
    for (i, pedaco) in dados.chunks(CHUNK).enumerate() {
        cli.chamar(req_chunk(&id, i as u64, pedaco), "conversa_upload_chunk_resp").await;
    }
    cli.chamar(req_finalizar(&id, geracao), "conversa_upload_finalizar_resp").await
}

// ============================================================================================================
// 47-49. `ditado_*`: ditado silencioso do celular no motor nativo do PC (`companion_ditado_nativo`)
// ============================================================================================================

/// Motor falso: cada bloco de áudio acrescenta uma palavra ao texto parcial; guarda o que recebeu e o que foi cancelado.
struct MotorFalso {
    modelo: std::sync::Mutex<Option<(Modelo, bool)>>,
    audios: std::sync::Mutex<Vec<Vec<f32>>>,
    idiomas: std::sync::Mutex<Vec<String>>,
    cancelados: std::sync::atomic::AtomicUsize,
}

impl MotorFalso {
    fn novo(modelo: Option<(Modelo, bool)>) -> Arc<Self> {
        Arc::new(Self {
            modelo: std::sync::Mutex::new(modelo),
            audios: Default::default(),
            idiomas: Default::default(),
            cancelados: Default::default(),
        })
    }

    fn cancelados(&self) -> usize {
        self.cancelados.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl MotorDitado for MotorFalso {
    fn modelo_nativo(&self) -> Option<(Modelo, bool)> {
        self.modelo.lock().unwrap().clone()
    }
    fn ocupado_pela_tela(&self) -> bool {
        false
    }
    fn comecar(&self, _m: &Modelo, idioma: &str, _na_placa: bool) -> Result<Value, String> {
        self.idiomas.lock().unwrap().push(idioma.to_string());
        self.audios.lock().unwrap().clear();
        Ok(json!({ "onde": "cpu" }))
    }
    fn aceitar(&self, audio: &[f32]) -> Result<(String, Value), String> {
        let mut a = self.audios.lock().unwrap();
        a.push(audio.to_vec());
        Ok((["olá", "mundo", "silencioso"][..a.len().min(3)].join(" "), json!({ "onde": "cpu" })))
    }
    fn terminar(&self) -> Result<String, String> {
        Ok("Olá, mundo silencioso.".into())
    }
    fn cancelar(&self) {
        self.cancelados.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

fn pcm16_b64(amostras: &[i16]) -> String {
    B64.encode(amostras.iter().flat_map(|a| a.to_le_bytes()).collect::<Vec<u8>>())
}

async fn ditado_iniciar(cli: &mut Cli) -> Value {
    cli.chamar(json!({ "tipo": "ditado_iniciar", "request_uuid": req_id(), "idioma": "pt" }), "ditado_iniciar_resp").await
}

async fn ditado_audio(cli: &mut Cli, sessao: &str, seq: u64, b64: &str) -> Value {
    cli.chamar(
        json!({ "tipo": "ditado_audio", "request_uuid": req_id(), "sessao_id": sessao, "seq": seq, "pcm16_b64": b64 }),
        "ditado_audio_resp",
    )
    .await
}

async fn ditado_finalizar(cli: &mut Cli, sessao: &str) -> Value {
    cli.chamar(json!({ "tipo": "ditado_finalizar", "request_uuid": req_id(), "sessao_id": sessao }), "ditado_finalizar_resp").await
}

async fn ditado_cancelar(cli: &mut Cli, sessao: &str) -> Value {
    cli.chamar(json!({ "tipo": "ditado_cancelar", "request_uuid": req_id(), "sessao_id": sessao }), "ditado_cancelar_resp").await
}

async fn esperar_ate(prazo: Duration, desc: &str, mut cond: impl FnMut() -> bool) {
    let ini = Instant::now();
    while !cond() {
        assert!(ini.elapsed() < prazo, "demorou demais: {desc}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn e2e_47_ditado_fluxo_completo_limites_indisponivel_e_cancelar() {
    let mut c = montar("e47", true).await;
    let motor = MotorFalso::novo(Some((modelo_cohere(), true)));
    c.no_a.gerente.usar_motor_ditado_teste(motor.clone());

    // a capacidade é anunciada no hello
    let h = hello(c.cli()).await;
    assert!(h["capacidades"].as_array().unwrap().contains(&json!("companion_ditado_nativo")), "{h}");

    // ---- iniciar → 3 blocos PCM16 → finalizar ----
    let r = ditado_iniciar(c.cli()).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let sid = r["sessao_id"].as_str().unwrap().to_string();
    assert!(sid.len() == 32 && sid.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{sid}");
    assert_eq!(r["motor"], json!("cohere-transcribe-2.0-Q4_K_M/cpu"), "{r}");
    assert!(r.get("erro").is_none() && r.get("codigo").is_none(), "{r}");
    assert_eq!(*motor.idiomas.lock().unwrap(), vec!["pt-BR".to_string()]);

    let r1 = ditado_audio(c.cli(), &sid, 0, &pcm16_b64(&[0, 16384, -16384])).await;
    assert_eq!((r1["ok"].clone(), r1["texto"].clone(), r1["seq"].clone()), (json!(true), json!("olá"), json!(0)), "{r1}");
    assert_eq!(r1["sessao_id"], json!(sid));
    assert_eq!(r1["motor"], json!("cohere-transcribe-2.0-Q4_K_M/cpu"));
    let r2 = ditado_audio(c.cli(), &sid, 1, &pcm16_b64(&[32767, -32768])).await;
    assert_eq!((r2["texto"].clone(), r2["seq"].clone()), (json!("olá mundo"), json!(1)), "{r2}");
    // quadro repetido (a resposta se perdeu): mesma resposta, sem alimentar o motor de novo
    let r2b = ditado_audio(c.cli(), &sid, 1, &pcm16_b64(&[32767, -32768])).await;
    assert_eq!(r2b["texto"], json!("olá mundo"), "{r2b}");
    let r3 = ditado_audio(c.cli(), &sid, 2, &pcm16_b64(&[256])).await;
    assert_eq!(r3["texto"], json!("olá mundo silencioso"), "{r3}");
    assert_eq!(
        *motor.audios.lock().unwrap(),
        vec![vec![0.0, 0.5, -0.5], vec![32767.0 / 32768.0, -1.0], vec![256.0 / 32768.0]],
        "i16 little-endian → f32 (÷ 32768)"
    );

    let f = ditado_finalizar(c.cli(), &sid).await;
    assert_eq!((f["ok"].clone(), f["texto"].clone(), f["sessao_id"].clone()), (json!(true), json!("Olá, mundo silencioso."), json!(sid)), "{f}");
    let depois = ditado_audio(c.cli(), &sid, 3, &pcm16_b64(&[1])).await;
    assert_eq!((depois["ok"].clone(), depois["codigo"].clone()), (json!(false), json!("sessao_invalida")), "{depois}");
    let depois = ditado_finalizar(c.cli(), &sid).await;
    assert_eq!(depois["codigo"], json!("sessao_invalida"), "{depois}");

    // ---- limites do quadro de áudio: a sessão sobrevive a quadro ruim ----
    let r = ditado_iniciar(c.cli()).await;
    let sid = r["sessao_id"].as_str().unwrap().to_string();
    let grande = B64.encode(vec![0u8; 256 * 1024 + 2]);
    let e = ditado_audio(c.cli(), &sid, 0, &grande).await;
    assert_eq!((e["ok"].clone(), e["codigo"].clone()), (json!(false), json!("audio_grande")), "{e}");
    let no_limite = B64.encode(vec![0u8; 256 * 1024]);
    let ok = ditado_audio(c.cli(), &sid, 0, &no_limite).await;
    assert_eq!(ok["ok"], json!(true), "256 KiB exatos passam: {ok}");
    for ruim in [B64.encode([1u8, 2, 3]), "isto não é base64!!".to_string()] {
        let e = ditado_audio(c.cli(), &sid, 1, &ruim).await;
        assert_eq!((e["ok"].clone(), e["codigo"].clone()), (json!(false), json!("audio_invalido")), "{e}");
    }
    let ok = ditado_audio(c.cli(), &sid, 1, &pcm16_b64(&[5, 6])).await;
    assert_eq!(ok["ok"], json!(true), "{ok}");

    // ---- cancelar ----
    let x = ditado_cancelar(c.cli(), &sid).await;
    assert_eq!(x["ok"], json!(true), "{x}");
    assert!(x.get("codigo").is_none() && x.get("erro").is_none(), "{x}");
    esperar_ate(Duration::from_secs(3), "motor limpo", || motor.cancelados() >= 1).await;
    let x = ditado_cancelar(c.cli(), &sid).await;
    assert_eq!((x["ok"].clone(), x["codigo"].clone()), (json!(false), json!("sessao_invalida")), "{x}");
    let e = ditado_audio(c.cli(), &sid, 2, &pcm16_b64(&[1])).await;
    assert_eq!(e["codigo"], json!("sessao_invalida"), "{e}");

    // ---- nenhum modelo nativo baixado: o app cai no reconhecedor do celular ----
    *motor.modelo.lock().unwrap() = None;
    let r = ditado_iniciar(c.cli()).await;
    assert_eq!(r["ok"], json!(false), "{r}");
    assert_eq!(r["codigo"], json!("ditado_indisponivel"), "{r}");
    assert_eq!(r["erro"], json!("Nenhum modelo nativo de ditado baixado neste PC"), "{r}");
    assert!(r.get("sessao_id").is_none(), "{r}");
    // o Nemotron baixado no lugar: roda no processador
    *motor.modelo.lock().unwrap() = Some((modelo_nemotron(), false));
    let r = ditado_iniciar(c.cli()).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(r["motor"], json!("nemotron-3.5-asr-streaming-0.6b-onnx-int4/cpu"), "{r}");
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_48_ditado_outro_dispositivo_sem_oraculo_e_ocupado() {
    let mut c = montar("e48", true).await;
    let motor = MotorFalso::novo(Some((modelo_cohere(), true)));
    c.no_a.gerente.usar_motor_ditado_teste(motor.clone());
    let r = ditado_iniciar(c.cli()).await;
    let sid = r["sessao_id"].as_str().unwrap().to_string();
    ditado_audio(c.cli(), &sid, 0, &pcm16_b64(&[1, 2])).await;

    // OUTRO celular: o id existente e um inventado dão exatamente a mesma resposta
    let c2 = NoTeste::novo("e48-c2");
    parear_companion(&mut c.no_a, &c2, vec![c.bid.clone()], "Segundo Android").await;
    let mut cli2 = Cli::abrir(&c2, c.no_a.addr(), CanalTransporte::Urgente).await;
    let inventado = Uuid::new_v4().simple().to_string();
    for alvo in [sid.as_str(), inventado.as_str(), "../../x"] {
        let a = ditado_audio(&mut cli2, alvo, 0, &pcm16_b64(&[1])).await;
        let f = ditado_finalizar(&mut cli2, alvo).await;
        let x = ditado_cancelar(&mut cli2, alvo).await;
        for r in [&a, &f, &x] {
            assert_eq!((r["ok"].clone(), r["codigo"].clone()), (json!(false), json!("sessao_invalida")), "{r}");
            assert_eq!(r["erro"], json!("sessão de ditado desconhecida"), "{r}");
            assert!(r.get("texto").is_none() && r.get("sessao_id").is_none(), "sem oráculo: {r}");
        }
    }
    // com a sessão do primeiro ativa, o segundo não abre a dele
    let o = ditado_iniciar(&mut cli2).await;
    assert_eq!((o["ok"].clone(), o["codigo"].clone()), (json!(false), json!("ditado_ocupado")), "{o}");
    assert!(o.get("sessao_id").is_none(), "{o}");
    // e o primeiro segue ditando, sem ter sido tocado
    let r = ditado_audio(c.cli(), &sid, 1, &pcm16_b64(&[3])).await;
    assert_eq!((r["ok"].clone(), r["texto"].clone()), (json!(true), json!("olá mundo")), "{r}");
    assert_eq!(motor.cancelados(), 0);

    // o primeiro termina: o segundo já pode
    let f = ditado_finalizar(c.cli(), &sid).await;
    assert_eq!(f["ok"], json!(true), "{f}");
    let o = ditado_iniciar(&mut cli2).await;
    assert_eq!(o["ok"], json!(true), "{o}");
    // e agora é o primeiro que fica de fora
    let r = ditado_iniciar(c.cli()).await;
    assert_eq!(r["codigo"], json!("ditado_ocupado"), "{r}");
    drop(cli2);
    c2.gerente.pausar_rede().await.unwrap();
    c.encerrar().await;
}

#[tokio::test]
async fn e2e_49_ditado_descartado_em_kill_switch_desconexao_e_revogacao() {
    let mut c = montar("e49", true).await;
    let motor = MotorFalso::novo(Some((modelo_cohere(), true)));
    c.no_a.gerente.usar_motor_ditado_teste(motor.clone());

    // ---- kill-switch: a sessão cai na hora e as chamadas são negadas ----
    let r = ditado_iniciar(c.cli()).await;
    let sid = r["sessao_id"].as_str().unwrap().to_string();
    assert_eq!(ditado_audio(c.cli(), &sid, 0, &pcm16_b64(&[1])).await["ok"], json!(true));
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    esperar_ate(Duration::from_secs(3), "motor limpo pelo kill-switch", || motor.cancelados() == 1).await;
    let e = ditado_audio(c.cli(), &sid, 1, &pcm16_b64(&[1])).await;
    assert_eq!((e["ok"].clone(), e["codigo"].clone()), (json!(false), json!("controle_remoto_bloqueado")), "{e}");
    let e = ditado_iniciar(c.cli()).await;
    assert_eq!(e["codigo"], json!("controle_remoto_bloqueado"), "{e}");
    c.no_a
        .gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(false), ..Default::default() })
        .await
        .unwrap();
    let e = ditado_audio(c.cli(), &sid, 1, &pcm16_b64(&[1])).await;
    assert_eq!(e["codigo"], json!("sessao_invalida"), "a sessão não volta sozinha: {e}");

    // ---- a conexão do celular cai: a sessão acaba e o motor é devolvido ----
    let r = ditado_iniciar(c.cli()).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let sid = r["sessao_id"].as_str().unwrap().to_string();
    assert_eq!(ditado_audio(c.cli(), &sid, 0, &pcm16_b64(&[1])).await["ok"], json!(true));
    c.cli = None;
    esperar_ate(Duration::from_secs(10), "motor limpo pela queda da conexão", || motor.cancelados() == 2).await;
    c.cli = Some(Cli::abrir(&c.no_c, c.no_a.addr(), CanalTransporte::Urgente).await);
    let e = ditado_audio(c.cli(), &sid, 1, &pcm16_b64(&[1])).await;
    assert_eq!(e["codigo"], json!("sessao_invalida"), "{e}");

    // ---- revogação do celular: a sessão cai e ele não ditaria mais ----
    let r = ditado_iniciar(c.cli()).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let dev_c = c.no_c.device().device_id;
    c.no_a.gerente.revogar_dispositivo(&dev_c, Some("teste".into())).await.unwrap();
    esperar_ate(Duration::from_secs(10), "motor limpo pela revogação", || motor.cancelados() == 3).await;
    // a conexão foi derrubada; uma nova nem autentica
    assert!(c.no_c.gerente.conectar_par(c.no_a.addr(), CanalTransporte::Urgente).await.is_err(), "revogado não conecta");
    c.encerrar().await;
}

// ============================================================================================================
// 50. `conversa_cmd` `enviar` com o mesmo `request_uuid` é idempotente e o hello anuncia upload e ditado nativo
// ============================================================================================================

#[tokio::test]
async fn e2e_50_enviar_com_mesmo_request_uuid_e_idempotente_e_hello_anuncia_upload_e_ditado() {
    instalar_agente_falso_claude();
    let mut c = montar("e50", true).await;
    let (cid, uuid) = c.conversa(&c.banc.clone(), "Idempotente", &[]);
    let bid = c.bid.clone();

    let h = c
        .cli()
        .chamar(
            json!({ "tipo": "companion_hello", "request_uuid": req_id(), "protocolo_versao": 1, "app_versao": "0.9.2",
                    "device_id": "d", "bancadas_solicitadas": [] }),
            "companion_hello_resp",
        )
        .await;
    assert_eq!(h["ok"], json!(true), "{h}");
    let caps = h["capacidades"].as_array().unwrap();
    for cap in ["conversa_upload_anexo", "companion_ditado_nativo"] {
        assert!(caps.contains(&json!(cap)), "o hello precisa anunciar {cap}: {h}");
    }

    let req = req_id();
    let texto = "mensagem-idempotente-e50";
    let pedido = json!({ "tipo": "conversa_cmd", "request_uuid": req, "bancada_id": bid, "conversa_uuid": uuid,
                         "geracao_esperada": 1,
                         "acao": { "acao": "enviar", "texto": texto, "anexos_uuids": [], "referencias": [] } });
    let r1 = c.cli().chamar(pedido.clone(), "conversa_cmd_resp").await;
    assert_eq!((r1["ok"].clone(), r1["duplicata"].clone()), (json!(true), json!(false)), "{r1}");
    // a resposta se perdeu: o app repete o mesmo pedido (mesmo request_uuid), mesmo duas vezes
    for _ in 0..2 {
        let r = c.cli().chamar(pedido.clone(), "conversa_cmd_resp").await;
        assert_eq!(r["ok"], json!(true), "o retry devolve ok: {r}");
        assert_eq!(r["duplicata"], json!(true), "{r}");
        assert_eq!(r["request_uuid"], json!(req), "{r}");
    }

    let caminho = c.banc.caminho.clone();
    let inicio = Instant::now();
    loop {
        let (_, eventos) = conversa::resumo_para_rpc(&caminho, cid).unwrap();
        if eventos.iter().any(|e| e["tipo"] == "usuario" && e["texto"] == texto) {
            break;
        }
        assert!(inicio.elapsed() < Duration::from_secs(10), "a mensagem não chegou à conversa");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // dá tempo de um eventual envio duplicado aparecer, e confere que a mensagem entrou uma única vez
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, eventos) = conversa::resumo_para_rpc(&caminho, cid).unwrap();
    let n = eventos.iter().filter(|e| e["tipo"] == "usuario" && e["texto"] == texto).count();
    assert_eq!(n, 1, "o retry não duplica a mensagem: {eventos:?}");

    conversa::enviar_cmd(&caminho, cid, Cmd::Encerrar).unwrap();
    c.encerrar().await;
}
