//! Onda 2A / Fatia 3A: sincronização do chat entre computadores, de ponta a ponta.
//!
//! Dois (ou três) `RedeGerente` conectados por mTLS em loopback, no mesmo processo:
//! - o nó **A** (o computador do Paulo) usa um `chat.db` só dele (`usar_chat_isolado_teste`, em memória);
//! - o nó **B** (onde o agente roda) usa o `chat.db` global do processo, em `ATELIER_HOME`, que é a pasta dele.
//!
//! Cobre o Sync P1 do chat (geral, diretório e canal customizado; ao vivo e depois de ficar offline), a cifra
//! opaca por canal, o `sinal_atencao`, a passividade (o P1 nunca acorda agente), o RPC `chat.chamar` com as travas
//! anti-RCE e a idempotência, a retrocompatibilidade com pares v0.5.3, `POST /api/sync/notificar` com
//! `escopo = "chat"` sem bancada ativa e os ganchos da quarentena de arquivos de terceiros.
//!
//! O agente da conversa de teste se chama `fantasma`: não existe nesta máquina, então nada de agente de verdade
//! é aberto quando o chamado chega.
#![cfg(feature = "rede")]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use atelier_core::api::{Estado, rotas};
use atelier_core::workspace::{self, Workspace, Config};
use atelier_core::cofre;
use atelier_core::conversa::banco as conv_banco;
use atelier_core::conversa::chat::dominio::{LicencaRemota, PedidoChamadoRemoto};
use atelier_core::conversa::chat::sync as chat_sync;
use atelier_core::conversa::chat::banco as chat_banco;
use atelier_core::db;
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::gerente::{
    AtualizarConfigRede, CANAL_GERAL_UUID, RedeGerente, ReqEntrarRede, ResultadoEntrarRede,
};
use atelier_core::rede::rpc::MensagemRpc;
use atelier_core::rede::sync_chat::{
    abrir_e_validar_op_chat, hmac_op_id, selar_op_chat,
};
use atelier_core::rede::tipos::{CanalTransporte, PapelDispositivo};
use atelier_core::sync::identidade::{DeviceLocal, agora_ms};
use ed25519_dalek::SigningKey;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use uuid::Uuid;

// ---------- infraestrutura isolada ----------

/// A pasta do nó B: é também o `ATELIER_HOME` do processo (o `chat.db` global mora nela). Criada uma vez só.
fn home_global() -> &'static Path {
    static HOME: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let p = std::env::temp_dir().join(format!("atelier-sync-chat-e2e-home-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        cofre::registrar_pasta_isolada(&p);
        // SAFETY: roda uma vez, antes de qualquer teste tocar o chat global; nenhum outro código lê `ATELIER_HOME` em paralelo.
        unsafe { std::env::set_var("ATELIER_HOME", &p) };
        p
    });
    HOME.as_path()
}

struct PastaTemp {
    caminho: PathBuf,
    apagar: bool,
}

impl PastaTemp {
    fn nova(nome: &str) -> Self {
        let p = std::env::temp_dir().join(format!("atelier-sync-chat-{nome}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        cofre::registrar_pasta_isolada(&p);
        Self { caminho: p, apagar: true }
    }

    fn global() -> Self {
        Self { caminho: home_global().to_path_buf(), apagar: false }
    }

    fn path(&self) -> &Path {
        &self.caminho
    }
}

impl Drop for PastaTemp {
    fn drop(&mut self) {
        if self.apagar {
            cofre::desregistrar_pasta_isolada(&self.caminho);
            let _ = std::fs::remove_dir_all(&self.caminho);
        }
    }
}

fn escrever_device_local(pasta: &Path, device_id: &str, nome: &str, os: &str) -> DeviceLocal {
    let dev = DeviceLocal {
        device_id: device_id.to_string(),
        encarnacao_id: Uuid::new_v4().to_string(),
        nome: nome.to_string(),
        os: os.to_string(),
    };
    std::fs::write(pasta.join("device.toml"), toml::to_string_pretty(&dev).unwrap()).unwrap();
    dev
}

struct NoTeste {
    tmp: PastaTemp,
    chaveiro: Arc<ChaveiroMemoria>,
    cfg: Arc<RwLock<Config>>,
    gerente: Arc<RedeGerente>,
    tela: Tela,
    tx_tela_texto: broadcast::Sender<String>,
    /// `Some`: o `chat.db` próprio deste nó; `None`: usa o global do processo.
    chat: Option<Arc<Mutex<Connection>>>,
}

impl NoTeste {
    fn novo(nome: &str, global: bool, sem_sync_chat_nos_pares: bool) -> Self {
        let tmp = if global { PastaTemp::global() } else { PastaTemp::nova(nome) };
        let dev_id = format!("dev-{nome}-{}", Uuid::new_v4().simple());
        let dev = escrever_device_local(tmp.path(), &dev_id, nome, "linux");
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let cfg = Arc::new(RwLock::new(Config::default()));
        let (tx_tela, rx_tela) = broadcast::channel(1024);
        let (tx_tela_texto, _rx_tela_texto) = broadcast::channel(1024);
        let gerente = Arc::new(
            RedeGerente::novo(tmp.path().to_path_buf(), chaveiro.clone(), cfg.clone(), tx_tela)
                .com_tela_texto(tx_tela_texto.clone())
                .com_loopback_teste(true)
                .com_watcher_habilitado_teste(false)
                .com_reconexao_automatica_teste(false)
                .com_pares_sem_sync_chat_teste(sem_sync_chat_nos_pares),
        );
        gerente.configurar_estado_cfg(cfg.clone(), tmp.path().join("config.toml"));
        let chat = if global {
            None
        } else {
            let conn = chat_banco::abrir_com_device(Path::new(":memory:"), &dev).unwrap();
            gerente.usar_chat_isolado_teste(conn);
            Some(gerente.chat_isolado_teste().expect("conexão isolada"))
        };
        Self { tmp, chaveiro, cfg, gerente, tela: Tela::nova(rx_tela), tx_tela_texto, chat }
    }

    fn device(&self) -> DeviceLocal {
        DeviceLocal::carregar_ou_criar_em(self.tmp.path()).unwrap()
    }

    fn addr(&self) -> SocketAddr {
        self.gerente.enderecos_ouvintes()[0]
    }

    fn pub_ed25519(&self, dono_id: &str) -> [u8; 32] {
        self.chaveiro.carregar_anel(dono_id).unwrap().unwrap().device_ed25519_pub()
    }

    fn signing_key(&self, dono_id: &str) -> SigningKey {
        let anel = self.chaveiro.carregar_anel(dono_id).unwrap().unwrap();
        SigningKey::from_bytes(&anel.device_ed25519_priv)
    }

    fn caminho_workspace(&self, nome: &str) -> Option<String> {
        self.cfg.read().unwrap().workspaces.iter().find(|b| b.nome == nome).map(|b| b.caminho.clone())
    }

    fn abrir_banco(&self, caminho: &str) -> Connection {
        db::abrir_com_device(&workspace::banco_da(caminho), &self.device()).unwrap()
    }

    /// Escreve no chat deste nó como o app faria: numa transação local que registra as ops e avisa a rede.
    fn escrever<T>(&self, f: impl FnOnce(&Connection) -> db::Res<T>) -> T {
        let r = match &self.chat {
            Some(c) => {
                let g = c.lock().unwrap();
                chat_banco::transacao_local(&g, f).unwrap()
            }
            None => chat_banco::com(f).unwrap(),
        };
        // o nó isolado não registra o notificador global: avisa direto
        self.gerente.notificar_chat_sujo(None);
        r
    }

    /// Lê o chat deste nó.
    fn ler<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        match &self.chat {
            Some(c) => f(&c.lock().unwrap()),
            None => chat_banco::com_sem_sync(|c| Ok(f(c))).unwrap(),
        }
    }
}

fn criar_workspace_com_item(pasta_atelier: &Path, nome: &str, slug: &str) -> (Workspace, String) {
    let dir = pasta_atelier.join("bancadas").join(slug);
    std::fs::create_dir_all(dir.join("itens")).unwrap();
    let caminho = dir.to_string_lossy().to_string();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    let conn = db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap();
    let tipo_id = db::criar_tipo(&conn, &json!({ "nome": "Nota", "icone": "📝" })).unwrap();
    db::criar_item(&conn, &json!({ "titulo": format!("Item de {nome}"), "tipo_id": tipo_id, "corpo": "corpo" })).unwrap();
    let workspace_id: String = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
        .unwrap();
    (Workspace { nome: nome.to_string(), caminho }, workspace_id)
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
        assert!(inicio.elapsed() < prazo, "timeout ({prazo:?}) aguardando condição: {descricao}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Os eventos de tela de um nó: guarda tudo o que já passou, para a espera não perder o que veio antes.
struct Tela {
    rx: broadcast::Receiver<Value>,
    vistos: Vec<Value>,
}

impl Tela {
    fn nova(rx: broadcast::Receiver<Value>) -> Self {
        Self { rx, vistos: Vec::new() }
    }

    fn puxar(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(v) => self.vistos.push(v),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }

    /// Quantos eventos já vistos satisfazem `serve`.
    fn contar(&mut self, serve: impl Fn(&Value) -> bool) -> usize {
        self.puxar();
        self.vistos.iter().filter(|v| serve(v)).count()
    }

    /// Onde a lista de eventos está agora: `espera_depois` só olha o que vier depois.
    fn marca(&mut self) -> usize {
        self.puxar();
        self.vistos.len()
    }

    /// Espera um evento que satisfaz `serve` (os já vistos contam).
    async fn espera(&mut self, prazo: Duration, serve: impl Fn(&Value) -> bool, descricao: &str) -> Value {
        self.espera_depois(0, prazo, serve, descricao).await
    }

    async fn espera_depois(&mut self, marca: usize, prazo: Duration, serve: impl Fn(&Value) -> bool, descricao: &str) -> Value {
        let inicio = Instant::now();
        loop {
            self.puxar();
            if let Some(v) = self.vistos[marca..].iter().find(|v| serve(v)) {
                return v.clone();
            }
            assert!(inicio.elapsed() < prazo, "timeout ({prazo:?}) esperando evento de tela: {descricao}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

fn evento_de(ev: &Value, nome: &str) -> bool {
    ev.get("acao").and_then(Value::as_str) == Some("rede") && ev.get("evento").and_then(Value::as_str) == Some(nome)
}

async fn parear(
    servidor: &mut NoTeste,
    cliente: &NoTeste,
    papel: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
    nome_dispositivo: &str,
) {
    let marca = servidor.tela.marca();
    let dados_qr = servidor.gerente.iniciar_pareamento(papel, workspaces_autorizados).await.unwrap();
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
                ..Default::default()
            })
            .await
    });
    let sessao_id = servidor
        .tela
        .espera_depois(
            marca,
            Duration::from_secs(10),
            |ev| evento_de(ev, "pareamento_sas") && ev.get("lado").and_then(Value::as_str) == Some("servidor"),
            "pedido de aprovação do pareamento",
        )
        .await["sessao_id"]
        .as_str()
        .unwrap()
        .to_string();
    servidor.gerente.confirmar_sas(&sessao_id, true).unwrap();
    let res = h.await.unwrap().unwrap();
    assert!(matches!(res, ResultadoEntrarRede::Concluido { .. }));
}

async fn http_req(porta: u16, metodo: &str, caminho: &str, corpo: Option<&Value>) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", porta)).await.unwrap();
    let req = match corpo {
        Some(v) => {
            let b = v.to_string();
            format!(
                "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                b.len()
            )
        }
        None => format!("{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"),
    };
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let resp_str = String::from_utf8(resp).unwrap();
    let (cab, body) = resp_str.split_once("\r\n\r\n").expect("resposta HTTP sem separador");
    let status: u16 = cab.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    let parsed: Value = serde_json::from_str(body.trim())
        .unwrap_or_else(|e| panic!("corpo JSON inválido ({e}) [status {status}]: {body}"));
    (status, parsed)
}

// ---------- helpers do chat ----------

fn existe_texto(no: &NoTeste, texto: &str) -> bool {
    no.ler(|c| {
        c.query_row("SELECT EXISTS (SELECT 1 FROM mensagens WHERE texto = ?)", [texto], |r| r.get(0)).unwrap()
    })
}

fn uuid_do_canal(no: &NoTeste, id: i64) -> String {
    no.ler(|c| c.query_row("SELECT uuid FROM canais WHERE id = ?", [id], |r| r.get(0)).unwrap())
}

fn uuid_da_mensagem(no: &NoTeste, texto: &str) -> String {
    no.ler(|c| c.query_row("SELECT uuid FROM mensagens WHERE texto = ?", [texto], |r| r.get(0)).unwrap())
}

/// Pede o `chat.chamar` na mão (com um `request_uuid` conhecido) e espera a resposta na tela do remetente.
async fn chamar_na_mao(
    de: &mut NoTeste,
    para_pub: &[u8; 32],
    msg: MensagemRpc,
    request_uuid: &str,
) -> Value {
    let serve = |ev: &Value| evento_de(ev, "chat_chamar_resp") && ev.get("request_uuid").and_then(Value::as_str) == Some(request_uuid);
    // a mesma resposta pode já ter passado antes (a primeira entrega): só vale a que chega depois do envio
    let antes = de.tela.contar(serve);
    de.gerente.enviar_rpc_para_par(para_pub, &msg).await.unwrap();
    let inicio = Instant::now();
    loop {
        if de.tela.contar(serve) > antes {
            return de.tela.vistos.iter().rfind(|v| serve(v)).cloned().unwrap();
        }
        assert!(inicio.elapsed() < Duration::from_secs(8), "timeout esperando a resposta do chat.chamar");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[allow(clippy::too_many_arguments)]
fn chat_chamar(
    request_uuid: &str,
    canal_uuid: &str,
    mensagem_uuid: &str,
    chamado_uuid: &str,
    agente_uuid: &str,
    workspace_id: &str,
    conversa_uuid: &str,
    geracao_esperada: u64,
) -> MensagemRpc {
    MensagemRpc::ChatChamar {
        request_uuid: request_uuid.into(),
        canal_uuid: canal_uuid.into(),
        mensagem_uuid: mensagem_uuid.into(),
        chamado_uuid: chamado_uuid.into(),
        agente_uuid: agente_uuid.into(),
        workspace_id: workspace_id.into(),
        conversa_uuid: conversa_uuid.into(),
        geracao_esperada,
        licenca: LicencaRemota::Pede,
    }
}


fn contem(palheiro: &[u8], agulha: &[u8]) -> bool {
    !agulha.is_empty() && palheiro.windows(agulha.len()).any(|w| w == agulha)
}

fn sha256_hex(dados: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(dados))
}

fn agora_i64() -> i64 {
    i64::try_from(agora_ms()).unwrap()
}

// ---------- 1, 2, 3, 5 e 6: o par A (Paulo) e B (executor) ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_1_sync_p1_passividade_chat_chamar_notificar_e_quarentena() {
    // ---- montagem: A cria a rede, pareia B, e só depois eles se conectam ----
    let mut a = NoTeste::novo("chat-a", false, false);
    let mut b = NoTeste::novo("chat-b", true, false);
    let (banc_a, workspace_id) = criar_workspace_com_item(a.tmp.path(), "Principal", "principal");
    {
        let mut cfg = a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
        workspace::salvar_em(&a.tmp.path().join("config.toml"), &cfg).unwrap();
    }
    let criada = a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    let dono_id = criada.dono_id.clone();
    parear(&mut a, &b, PapelDispositivo::Par, Vec::new(), "Par B").await;
    let dev_a = a.device();
    let dev_b = b.device();
    let pub_a = a.pub_ed25519(&dono_id);
    let pub_b = b.pub_ed25519(&dono_id);

    // ---- 1a. offline: cada lado escreve antes de existir conexão ----
    let texto_a_geral = format!("A-geral-offline-{}", Uuid::new_v4());
    let texto_b_geral = format!("B-geral-offline-{}", Uuid::new_v4());
    let texto_a_custom = format!("A-custom-offline-{}", Uuid::new_v4());
    let texto_ajuda = format!("A-ajuda-offline-{}", Uuid::new_v4());
    let (canal_custom_id, agente_a_id, agente_a_uuid) = a.escrever(|c| {
        c.execute(
            "INSERT INTO canais (especie, nome, assunto, criado_em) VALUES ('canal', 'revisao', 'revisar', datetime('now'))",
            [],
        )?;
        let canal = c.last_insert_rowid();
        let ag = chat_banco::conhecer(c, "/caminho/falso/a", 7, "ontem", "Revisão A", "fantasma")?;
        chat_banco::entrar(c, 1, ag.id)?;
        chat_banco::entrar(c, canal, ag.id)?;
        chat_banco::dizer(c, 1, "fala", None, &texto_a_geral)?;
        chat_banco::dizer(c, canal, "fala", None, &texto_a_custom)?;
        let uuid: String = c.query_row("SELECT uuid FROM agentes WHERE id = ?", [ag.id], |r| r.get(0))?;
        Ok((canal, ag.id, uuid))
    });
    let canal_custom_uuid = uuid_do_canal(&a, canal_custom_id);
    assert!(!canal_custom_uuid.is_empty(), "o canal customizado ganhou uuid");
    // ninguém chama `garantir_chave_canal`: o admin cria a `K_canal` do canal novo sozinho (geral e diretório já nascem com ela)
    aguardar_ate(
        Duration::from_secs(10),
        || {
            a.chaveiro
                .carregar_anel(&dono_id)
                .unwrap()
                .unwrap()
                .k_canal_vigente(&canal_custom_uuid)
                .is_some()
        },
        "o admin A cria K_canal do canal customizado novo sem chamada manual",
    )
    .await;
    b.escrever(|c| {
        chat_banco::dizer(c, 1, "fala", None, &texto_b_geral)?;
        Ok(())
    });
    // o pedido de ajuda de um agente de A, sem resposta: vai acender o sinal de atenção em B
    a.escrever(|c| {
        chat_banco::dizer(c, canal_custom_id, "ajuda", Some(agente_a_id), &texto_ajuda)?;
        Ok(())
    });
    assert!(b.ler(|c| c.query_row("SELECT COUNT(*) FROM canais WHERE uuid = ?", [&canal_custom_uuid], |r| r.get::<_, i64>(0)).unwrap()) == 0);

    b.gerente.conectar_e_registrar_par(a.addr(), CanalTransporte::Urgente).await.unwrap();

    aguardar_ate(
        Duration::from_secs(20),
        || {
            existe_texto(&b, &texto_a_geral)
                && existe_texto(&b, &texto_a_custom)
                && existe_texto(&b, &texto_ajuda)
                && existe_texto(&a, &texto_b_geral)
        },
        "geral, canal customizado e pedido de ajuda convergem depois do offline",
    )
    .await;
    // o diretório levou o agente de A e o canal customizado é o mesmo (mesmo uuid) dos dois lados
    assert_eq!(
        b.ler(|c| c.query_row("SELECT COUNT(*) FROM agentes WHERE uuid = ?", [&agente_a_uuid], |r| r.get::<_, i64>(0)).unwrap()),
        1,
        "o agente de A chegou ao diretório de B"
    );
    assert_eq!(
        b.ler(|c| c.query_row("SELECT COUNT(*) FROM canais WHERE uuid = ?", [&canal_custom_uuid], |r| r.get::<_, i64>(0)).unwrap()),
        1
    );

    // sinal de atenção: só o pedido de ajuda acende (e uma vez só); a tela reage à mudança
    let sinal = b
        .tela
        .espera(Duration::from_secs(10), |ev| evento_de(ev, "sinal_atencao"), "sinal de atenção do pedido de ajuda")
        .await;
    assert_eq!(sinal["tipo"], json!("pedido_ajuda_chat"));
    b.tela
        .espera(
            Duration::from_secs(10),
            |ev| evento_de(ev, "sync_chat") && ev["canal_uuid"] == json!(CANAL_GERAL_UUID),
            "evento de sync_chat do canal geral na tela de B",
        )
        .await;
    assert_eq!(b.tela.contar(|ev| evento_de(ev, "sinal_atencao")), 1, "um pedido de ajuda, um sinal");

    aguardar_ate(
        Duration::from_secs(15),
        || {
            let (ea, eb) = (a.gerente.estado_atual().unwrap(), b.gerente.estado_atual().unwrap());
            ea.p1_em_dia && eb.p1_em_dia && ea.pendencias_sync == 0 && eb.pendencias_sync == 0 && a.gerente.pendencias_chat() == 0
        },
        "P1 em dia e sem pendência de chat nos dois lados",
    )
    .await;

    // ---- 1b. a cifra: opaca, com AAD amarrado ao canal, e adulteração não passa ----
    {
        let anel_a = a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
        let anel_b = b.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
        let sk_a = a.signing_key(&dono_id);
        let estado_b = CatalogoDono::abrir(&b.gerente.caminho_catalogo()).unwrap().reconstruir_estado_atual().unwrap();
        let op = a
            .ler(|c| chat_sync::listar_ops_canal_desde(c, CANAL_GERAL_UUID, 0, 1000).unwrap())
            .into_iter()
            .find(|o| o.payload_json.contains(&texto_a_geral))
            .expect("op da fala de A no diário do canal geral");
        let (versao, quadro) = selar_op_chat(&op, &dono_id, &dev_a.device_id, &anel_a, &sk_a).unwrap();
        assert_eq!(versao, 1);
        let (_, k_geral) = anel_a.k_canal_vigente(CANAL_GERAL_UUID).unwrap();
        assert_eq!(quadro.op_id, hmac_op_id(k_geral, &op.op_id), "o id da op no fio é o HMAC com K_canal");
        assert_ne!(quadro.op_id, op.op_id);
        assert_eq!(quadro.op_id.len(), 64);
        for segredo in [texto_a_geral.as_bytes(), op.op_id.as_bytes(), b"mensagens", dev_a.device_id.as_bytes()] {
            assert!(!contem(&quadro.envelope_cifrado, segredo), "o envelope não pode vazar {:?}", String::from_utf8_lossy(segredo));
        }
        let aberta = abrir_e_validar_op_chat(CANAL_GERAL_UUID, &pub_a, &quadro, &anel_b, &estado_b, &dono_id, &dev_b.device_id, agora_i64()).unwrap();
        assert!(aberta.op.payload_json.contains(&texto_a_geral));
        assert!(!aberta.sinal_atencao, "uma fala comum não pede atenção");
        assert_eq!(aberta.op.autor.id, dono_id, "o autor humano vai como o dono da rede, não como o device");
        // AAD: o mesmo envelope não vale em outro canal
        assert!(abrir_e_validar_op_chat(&canal_custom_uuid, &pub_a, &quadro, &anel_b, &estado_b, &dono_id, &dev_b.device_id, agora_i64()).is_err());
        // adulterações
        let mut ruim = quadro.clone();
        *ruim.envelope_cifrado.last_mut().unwrap() ^= 0x01;
        assert!(abrir_e_validar_op_chat(CANAL_GERAL_UUID, &pub_a, &ruim, &anel_b, &estado_b, &dono_id, &dev_b.device_id, agora_i64()).is_err());
        let mut ruim = quadro.clone();
        ruim.op_id = hmac_op_id(k_geral, "outra-op");
        assert!(abrir_e_validar_op_chat(CANAL_GERAL_UUID, &pub_a, &ruim, &anel_b, &estado_b, &dono_id, &dev_b.device_id, agora_i64()).is_err());
        let mut ruim = quadro.clone();
        ruim.assinatura_ed25519[0] ^= 0x01;
        assert!(abrir_e_validar_op_chat(CANAL_GERAL_UUID, &pub_a, &ruim, &anel_b, &estado_b, &dono_id, &dev_b.device_id, agora_i64()).is_err());
        // quem assina precisa ser o remetente do quadro
        assert!(abrir_e_validar_op_chat(CANAL_GERAL_UUID, &pub_b, &quadro, &anel_b, &estado_b, &dono_id, &dev_b.device_id, agora_i64()).is_err());
        // Opus G2: op forjada com `op.device_id == local_device_id` assinada por outro Par é rejeitada imediatamente
        let mut op_spoof = op.clone();
        op_spoof.device_id = dev_b.device_id.clone();
        let (_, quadro_spoof) = selar_op_chat(&op_spoof, &dono_id, &dev_a.device_id, &anel_a, &sk_a).unwrap();
        let err_spoof = abrir_e_validar_op_chat(
            CANAL_GERAL_UUID,
            &pub_a,
            &quadro_spoof,
            &anel_b,
            &estado_b,
            &dono_id,
            &dev_b.device_id,
            agora_i64(),
        )
        .unwrap_err();
        assert!(
            matches!(err_spoof, atelier_core::rede::tipos::ErroRede::NaoAutorizado(_)),
            "op forjada com device_id local deveria ser NaoAutorizado, veio: {err_spoof:?}"
        );
        // o pedido de ajuda sai com o aviso de atenção autenticado
        let op_ajuda = a
            .ler(|c| chat_sync::listar_ops_canal_desde(c, &canal_custom_uuid, 0, 1000).unwrap())
            .into_iter()
            .find(|o| o.tabela == "mensagens" && o.payload_json.contains(&texto_ajuda))
            .expect("op do pedido de ajuda");
        let (_, q_ajuda) = selar_op_chat(&op_ajuda, &dono_id, &dev_a.device_id, &anel_a, &sk_a).unwrap();
        let aberta_ajuda =
            abrir_e_validar_op_chat(&canal_custom_uuid, &pub_a, &q_ajuda, &anel_b, &estado_b, &dono_id, &dev_b.device_id, agora_i64()).unwrap();
        assert!(aberta_ajuda.sinal_atencao);
    }

    // ---- 1c. ao vivo, nos dois sentidos, no geral e no canal customizado ----
    let texto_vivo_a = format!("A-geral-vivo-{}", Uuid::new_v4());
    let texto_vivo_b = format!("B-custom-vivo-{}", Uuid::new_v4());
    a.escrever(|c| {
        chat_banco::dizer(c, 1, "fala", None, &texto_vivo_a)?;
        Ok(())
    });
    let canal_custom_em_b: i64 =
        b.ler(|c| c.query_row("SELECT id FROM canais WHERE uuid = ?", [&canal_custom_uuid], |r| r.get(0)).unwrap());
    b.escrever(|c| {
        chat_banco::dizer(c, canal_custom_em_b, "fala", None, &texto_vivo_b)?;
        Ok(())
    });
    aguardar_ate(
        Duration::from_secs(15),
        || existe_texto(&b, &texto_vivo_a) && existe_texto(&a, &texto_vivo_b),
        "mensagens ao vivo nos dois sentidos",
    )
    .await;

    // ---- 1d. canal novo ao vivo, sem `garantir_chave_canal`: a chave viaja pelo catálogo e o canal sincroniza sozinho ----
    {
        let tem_chave = |no: &NoTeste, canal: &str| {
            no.chaveiro.carregar_anel(&dono_id).unwrap().unwrap().k_canal_vigente(canal).is_some()
        };
        let versao_geral = |no: &NoTeste| {
            no.chaveiro.carregar_anel(&dono_id).unwrap().unwrap().k_canal_vigente(CANAL_GERAL_UUID).map(|(v, _)| v)
        };
        let geral_antes = versao_geral(&a);
        let texto_novo_a = format!("A-canal-novo-{}", Uuid::new_v4());
        let texto_novo_b = format!("B-canal-novo-{}", Uuid::new_v4());
        let canal_novo_a_id = a.escrever(|c| {
            c.execute("INSERT INTO canais (especie, nome, assunto, criado_em) VALUES ('canal', 'novo-a', 'ao vivo', datetime('now'))", [])?;
            let id = c.last_insert_rowid();
            chat_banco::dizer(c, id, "fala", None, &texto_novo_a)?;
            Ok(id)
        });
        let canal_novo_a = uuid_do_canal(&a, canal_novo_a_id);
        assert!(!canal_novo_a.is_empty());
        aguardar_ate(
            Duration::from_secs(20),
            || tem_chave(&a, &canal_novo_a),
            "A cria a K_canal do canal novo",
        )
        .await;
        aguardar_ate(
            Duration::from_secs(20),
            || tem_chave(&b, &canal_novo_a),
            "a K_canal do canal novo chega a B pelo catálogo",
        )
        .await;
        aguardar_ate(
            Duration::from_secs(20),
            || existe_texto(&b, &texto_novo_a),
            "a mensagem do canal novo chega a B",
        )
        .await;
        assert_eq!(
            b.ler(|c| c.query_row("SELECT COUNT(*) FROM canais WHERE uuid = ?", [&canal_novo_a], |r| r.get::<_, i64>(0)).unwrap()),
            1
        );
        // as mensagens seguintes do canal novo seguem ao vivo
        let texto_novo_a2 = format!("A-canal-novo-2-{}", Uuid::new_v4());
        a.escrever(|c| {
            chat_banco::dizer(c, canal_novo_a_id, "fala", None, &texto_novo_a2)?;
            Ok(())
        });
        aguardar_ate(Duration::from_secs(15), || existe_texto(&b, &texto_novo_a2), "a segunda mensagem do canal novo").await;
        // o mesmo, criado em B (também `Par` admin)
        let canal_novo_b_id = b.escrever(|c| {
            c.execute("INSERT INTO canais (especie, nome, assunto, criado_em) VALUES ('canal', 'novo-b', 'ao vivo', datetime('now'))", [])?;
            let id = c.last_insert_rowid();
            chat_banco::dizer(c, id, "fala", None, &texto_novo_b)?;
            Ok(id)
        });
        let canal_novo_b = uuid_do_canal(&b, canal_novo_b_id);
        aguardar_ate(
            Duration::from_secs(20),
            || tem_chave(&a, &canal_novo_b) && existe_texto(&a, &texto_novo_b),
            "o canal novo de B chega a A com a chave e a mensagem",
        )
        .await;
        // `geral` e `diretorio` continuam como estavam: nenhuma chave nova, nenhuma rotação
        assert_eq!(versao_geral(&a), geral_antes);
        assert_eq!(versao_geral(&b), geral_antes);
        // e a chave do canal novo é uma só (v1) dos dois lados, criada pelo log assinado
        for no in [&a, &b] {
            let anel = no.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
            assert_eq!(anel.k_canal_vigente(&canal_novo_a).map(|(v, _)| v), Some(1));
            assert_eq!(anel.k_canal_vigente(&canal_novo_b).map(|(v, _)| v), Some(1));
        }
    }

    // ---- 2. passividade + 3. chat.chamar ----
    // a conversa nasce em A, com o Bastão de B (geração 1), e chega a B pelo P1 da bancada
    let (conv_uuid, conv_sem_bastao_uuid) = {
        let conn_a = a.abrir_banco(&banc_a.caminho);
        let cid = conv_banco::criar(&conn_a, None, "fantasma", Some(&banc_a.caminho), "Conversa do agente de B", &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn_a, cid, &dev_b.device_id, 1, &dev_b.os, false).unwrap();
        let cid2 = conv_banco::criar(&conn_a, None, "fantasma", Some(&banc_a.caminho), "Conversa que fica com A", &json!({})).unwrap();
        conv_banco::assumir_arvore_bastao(&conn_a, cid2, &dev_a.device_id, 1, &dev_a.os, false).unwrap();
        (conv_banco::uuid_da_conversa(&conn_a, cid).unwrap(), conv_banco::uuid_da_conversa(&conn_a, cid2).unwrap())
    };
    a.gerente.notificar_workspace_sujo(&banc_a.caminho);
    aguardar_ate(
        Duration::from_secs(15),
        || {
            b.caminho_workspace("Principal").is_some_and(|cam| {
                let conn_b = b.abrir_banco(&cam);
                conv_banco::conversa_id_por_uuid(&conn_b, &conv_uuid).unwrap().is_some()
                    && conv_banco::conversa_id_por_uuid(&conn_b, &conv_sem_bastao_uuid).unwrap().is_some()
            })
        },
        "as conversas chegam a B pelo P1 da bancada",
    )
    .await;
    let caminho_b = b.caminho_workspace("Principal").unwrap();
    let (conv_id_b, criada_em) = {
        let conn_b = b.abrir_banco(&caminho_b);
        let id = conv_banco::conversa_id_por_uuid(&conn_b, &conv_uuid).unwrap().unwrap();
        let criada: String = conn_b.query_row("SELECT criada_em FROM conversas WHERE id = ?", [id], |r| r.get(0)).unwrap();
        (id, criada)
    };
    {
        let conn_b = b.abrir_banco(&caminho_b);
        let l = conv_banco::ler(&conn_b, conv_id_b).unwrap();
        assert_eq!((l.mandatario_device_id.as_str(), l.mandatario_geracao), (dev_b.device_id.as_str(), 1));
    }

    // o agente da conversa roda em B (diretório) e A o conhece pelo P1
    let agente_b_uuid = b.escrever(|c| {
        let ag = chat_banco::conhecer(c, &caminho_b, conv_id_b, &criada_em, "Revisão B", "fantasma")?;
        chat_banco::entrar(c, 1, ag.id)?;
        Ok(c.query_row("SELECT uuid FROM agentes WHERE id = ?", [ag.id], |r| r.get::<_, String>(0))?)
    });
    assert_eq!(agente_b_uuid, chat_sync::agente_uuid_deterministico(&conv_uuid));
    aguardar_ate(
        Duration::from_secs(15),
        || a.ler(|c| c.query_row("SELECT COUNT(*) FROM agentes WHERE uuid = ?", [&agente_b_uuid], |r| r.get::<_, i64>(0)).unwrap()) == 1,
        "o agente de B chega ao diretório de A",
    )
    .await;

    // o Paulo (em A) chama o agente de B: mensagem + chamado na fila, de teto `pede`
    let texto_chamado = format!("chamando o agente de B {}", Uuid::new_v4());
    let chamado_uuid = Uuid::new_v4().to_string();
    a.escrever(|c| {
        let ag_id: i64 = c.query_row("SELECT id FROM agentes WHERE uuid = ?", [&agente_b_uuid], |r| r.get(0))?;
        let m = chat_banco::dizer(c, 1, "fala", None, &texto_chamado)?;
        c.execute(
            "INSERT INTO chamados (uuid, mensagem, agente, estado, licenca, licenca_teto, origem_remota, executor_device_id, executor_geracao)
             VALUES (?, ?, ?, 'fila', 'pede', 'pede', 0, ?, 1)",
            params![chamado_uuid, m, ag_id, dev_b.device_id],
        )?;
        Ok(())
    });
    aguardar_ate(
        Duration::from_secs(15),
        || {
            b.ler(|c| c.query_row("SELECT COUNT(*) FROM chamados WHERE uuid = ?", [&chamado_uuid], |r| r.get::<_, i64>(0)).unwrap()) == 1
        },
        "o chamado chega a B pelo ChatOpsLote",
    )
    .await;
    // PASSIVO: gravar o chamado vindo do P1 não acorda ninguém (nem abre o ator da conversa em B)
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let estado_chamado: (String, i64) = b.ler(|c| {
        c.query_row("SELECT estado, origem_remota FROM chamados WHERE uuid = ?", [&chamado_uuid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    });
    assert_eq!(estado_chamado.0, "fila", "o P1 não executa chamado: ele continua na fila");
    // o que chega pelo P1 já entra marcado como de outro computador: o despachante daqui nunca o reenvia
    assert_eq!(estado_chamado.1, 1);
    assert!(!atelier_core::conversa::na_memoria(&caminho_b, conv_id_b), "a conversa de B não foi aberta pelo P1");

    let canal_geral_uuid = CANAL_GERAL_UUID.to_string();
    let mensagem_uuid = uuid_da_mensagem(&a, &texto_chamado);
    let pedido = PedidoChamadoRemoto {
        canal_uuid: canal_geral_uuid.clone(),
        mensagem_uuid: mensagem_uuid.clone(),
        chamado_uuid: chamado_uuid.clone(),
        agente_uuid: agente_b_uuid.clone(),
        workspace_id: workspace_id.clone(),
        conversa_uuid: conv_uuid.clone(),
        executor_device_id: dev_b.device_id.clone(),
        licenca: LicencaRemota::Pede,
    };
    let resp = a.gerente.enviar_rpc_chat_chamar(pedido.clone()).await.unwrap();
    assert!(resp.ok && !resp.duplicata, "o chat.chamar de um Par com Bastão e geração certos passa: {resp:?}");
    let remoto: (i64, String, String) = b.ler(|c| {
        c.query_row(
            "SELECT origem_remota, licenca_teto, executor_device_id FROM chamados WHERE uuid = ?",
            [&chamado_uuid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    });
    assert_eq!(remoto, (1, "pede".to_string(), dev_b.device_id.clone()), "o RPC marca o chamado como remoto, com teto `pede`");
    assert!(atelier_core::conversa::na_memoria(&caminho_b, conv_id_b), "só o RPC acorda o agente: a conversa de B abriu");
    let contar_requests = |req: &str| -> (i64, String, String) {
        let conn_b = b.abrir_banco(&caminho_b);
        conn_b
            .query_row(
                "SELECT COUNT(*), COALESCE(MIN(acao), ''), COALESCE(MIN(status), '') FROM conversa_rpc_requests WHERE request_uuid = ?1",
                [req],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    };
    assert_eq!(contar_requests(&resp.request_uuid), (1, "chat_chamar".to_string(), "concluido".to_string()));

    // a segunda entrega do mesmo request_uuid não reexecuta
    let rep = chamar_na_mao(
        &mut a,
        &pub_b,
        chat_chamar(&resp.request_uuid, &canal_geral_uuid, &mensagem_uuid, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_uuid, 1),
        &resp.request_uuid,
    )
    .await;
    assert_eq!((rep["ok"].clone(), rep["duplicata"].clone()), (json!(true), json!(true)), "duplicata sem reexecutar: {rep}");
    assert_eq!(contar_requests(&resp.request_uuid).0, 1, "continua uma reserva só");

    // Opus M2 (1): `nao_encontrado` transitório (mensagem ainda não chegou) não grava reserva e permite retry com o mesmo request_uuid
    let req_retry = Uuid::new_v4().to_string();
    let msg_ainda_nao_chegou = Uuid::new_v4().to_string();
    let r_miss = chamar_na_mao(
        &mut a,
        &pub_b,
        chat_chamar(&req_retry, &canal_geral_uuid, &msg_ainda_nao_chegou, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_uuid, 1),
        &req_retry,
    )
    .await;
    assert_eq!((r_miss["ok"].clone(), r_miss["codigo"].clone()), (json!(false), json!("nao_encontrado")), "{r_miss}");
    assert_eq!(contar_requests(&req_retry).0, 0, "nao_encontrado transitório não deve queimar a reserva");
    // Agora o mesmo request_uuid chega com a mensagem existente e deve concluir com sucesso!
    let r_retry_ok = chamar_na_mao(
        &mut a,
        &pub_b,
        chat_chamar(&req_retry, &canal_geral_uuid, &mensagem_uuid, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_uuid, 1),
        &req_retry,
    )
    .await;
    assert_eq!((r_retry_ok["ok"].clone(), r_retry_ok["duplicata"].clone()), (json!(true), json!(false)), "{r_retry_ok}");
    assert_eq!(contar_requests(&req_retry), (1, "chat_chamar".to_string(), "concluido".to_string()));

    // Opus M2 (2): reserva já existente em estado `pendente` devolve `ok: false, codigo: "em_andamento", duplicata: true`
    let req_pend = Uuid::new_v4().to_string();
    {
        let conn_b = b.abrir_banco(&caminho_b);
        assert_eq!(
            db::reservar_rpc_request(&conn_b, &req_pend, &conv_uuid, 1, &dev_a.device_id, atelier_core::rede::sync_chat::ACAO_CHAT_CHAMAR).unwrap(),
            db::ReservaRpcRequest::Reservado
        );
    }
    let r_pend = chamar_na_mao(
        &mut a,
        &pub_b,
        chat_chamar(&req_pend, &canal_geral_uuid, &mensagem_uuid, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_uuid, 1),
        &req_pend,
    )
    .await;
    assert_eq!(
        (r_pend["ok"].clone(), r_pend["codigo"].clone(), r_pend["duplicata"].clone()),
        (json!(false), json!("em_andamento"), json!(true)),
        "reserva pendente nunca pode responder ok:true: {r_pend}"
    );

    // Carbon GRAVE 3: `chat.chamar` para agente `situacao: "remota"` sem a bancada clonada no remetente A
    {
        let (banc_b_only, bid_b_only) = criar_workspace_com_item(b.tmp.path(), "SoNoB", "so-no-b");
        {
            let mut cfg_b = b.cfg.write().unwrap();
            cfg_b.workspaces.push(banc_b_only.clone());
            workspace::salvar_em(&b.tmp.path().join("config.toml"), &cfg_b).unwrap();
        }
        // Publica a bancada a partir de B, mantendo Selective Sync em A sem essa bancada local
        b.gerente.publicar_workspace_local(&banc_b_only.caminho).unwrap();
        let (conv_rem_id, conv_rem_uuid, criada_rem) = {
            let conn_b = b.abrir_banco(&banc_b_only.caminho);
            let cid = conv_banco::criar(&conn_b, None, "fantasma", Some(&banc_b_only.caminho), "Conversa remota de B", &json!({})).unwrap();
            let cu = conv_banco::uuid_da_conversa(&conn_b, cid).unwrap();
            let cr: String = conn_b.query_row("SELECT criada_em FROM conversas WHERE id = ?", [cid], |r| r.get(0)).unwrap();
            (cid, cu, cr)
        };
        let ag_rem_uuid = b.escrever(|c| {
            let ag = chat_banco::conhecer(c, &banc_b_only.caminho, conv_rem_id, &criada_rem, "Remoto B", "fantasma")?;
            chat_banco::entrar(c, 1, ag.id)?;
            Ok(c.query_row("SELECT uuid FROM agentes WHERE id = ?", [ag.id], |r| r.get::<_, String>(0))?)
        });
        aguardar_ate(
            Duration::from_secs(15),
            || a.ler(|c| c.query_row("SELECT COUNT(*) FROM agentes WHERE uuid = ?", [&ag_rem_uuid], |r| r.get::<_, i64>(0)).unwrap()) == 1,
            "o agente remoto de B chega ao diretório de A",
        )
        .await;
        // Garante que a bancada `SoNoB` NÃO está clonada em A
        {
            let mut cfg_a = a.cfg.write().unwrap();
            cfg_a.workspaces.retain(|x| x.nome != "SoNoB");
            workspace::salvar_em(&a.tmp.path().join("config.toml"), &cfg_a).unwrap();
        }
        let texto_rem = format!("chamando agente remoto sem bancada em A {}", Uuid::new_v4());
        let chamado_rem_uuid = Uuid::new_v4().to_string();
        a.escrever(|c| {
            let ag_id: i64 = c.query_row("SELECT id FROM agentes WHERE uuid = ?", [&ag_rem_uuid], |r| r.get(0))?;
            let m = chat_banco::dizer(c, 1, "fala", None, &texto_rem)?;
            c.execute(
                "INSERT INTO chamados (uuid, mensagem, agente, estado, licenca, licenca_teto, origem_remota, executor_device_id, executor_geracao)
                 VALUES (?, ?, ?, 'fila', 'pede', 'pede', 0, ?, 0)",
                params![chamado_rem_uuid, m, ag_id, dev_b.device_id],
            )?;
            Ok(())
        });
        let msg_rem_uuid = uuid_da_mensagem(&a, &texto_rem);
        let resp_rem = a
            .gerente
            .enviar_rpc_chat_chamar(PedidoChamadoRemoto {
                canal_uuid: canal_geral_uuid.clone(),
                mensagem_uuid: msg_rem_uuid,
                chamado_uuid: chamado_rem_uuid,
                agente_uuid: ag_rem_uuid,
                workspace_id: bid_b_only,
                conversa_uuid: conv_rem_uuid,
                executor_device_id: dev_b.device_id.clone(),
                licenca: LicencaRemota::Pede,
            })
            .await
            .unwrap();
        assert!(
            resp_rem.ok,
            "chat.chamar para agente remoto sem bancada local em A deve funcionar usando executor_geracao do chamado: {resp_rem:?}"
        );
    }

    // kill-switch de B
    b.gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(true), ..Default::default() })
        .await
        .unwrap();
    let req_kill = Uuid::new_v4().to_string();
    let r = chamar_na_mao(
        &mut a,
        &pub_b,
        chat_chamar(&req_kill, &canal_geral_uuid, &mensagem_uuid, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_uuid, 1),
        &req_kill,
    )
    .await;
    assert_eq!((r["ok"].clone(), r["codigo"].clone()), (json!(false), json!("controle_remoto_bloqueado")), "{r}");
    assert_eq!(contar_requests(&req_kill).0, 0, "bloqueado antes de reservar");
    b.gerente
        .atualizar_config(AtualizarConfigRede { controle_remoto_bloqueado: Some(false), ..Default::default() })
        .await
        .unwrap();

    // geração divergente
    let req_ger = Uuid::new_v4().to_string();
    let r = chamar_na_mao(
        &mut a,
        &pub_b,
        chat_chamar(&req_ger, &canal_geral_uuid, &mensagem_uuid, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_uuid, 99),
        &req_ger,
    )
    .await;
    assert_eq!((r["ok"].clone(), r["codigo"].clone()), (json!(false), json!("geracao_divergente")), "{r}");
    assert_eq!(contar_requests(&req_ger).0, 0);

    // conversa sem o Bastão em B (o Bastão é de A)
    let req_sem = Uuid::new_v4().to_string();
    let r = chamar_na_mao(
        &mut a,
        &pub_b,
        chat_chamar(&req_sem, &canal_geral_uuid, &mensagem_uuid, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_sem_bastao_uuid, 1),
        &req_sem,
    )
    .await;
    assert_eq!((r["ok"].clone(), r["codigo"].clone()), (json!(false), json!("nao_eh_mandatario")), "{r}");
    assert_eq!(contar_requests(&req_sem).0, 0);

    // Companion pareado com A nunca chama agente
    let mut comp = NoTeste::novo("chat-comp", false, false);
    parear(&mut a, &comp, PapelDispositivo::Companion, vec![workspace_id.clone()], "Companion").await;
    comp.gerente.conectar_e_registrar_par(a.addr(), CanalTransporte::Urgente).await.unwrap();
    let req_comp = Uuid::new_v4().to_string();
    let r = chamar_na_mao(
        &mut comp,
        &pub_a,
        chat_chamar(&req_comp, &canal_geral_uuid, &mensagem_uuid, &chamado_uuid, &agente_b_uuid, &workspace_id, &conv_uuid, 1),
        &req_comp,
    )
    .await;
    assert_eq!((r["ok"].clone(), r["codigo"].clone()), (json!(false), json!("papel_nao_autorizado")), "{r}");
    comp.gerente.pausar_rede().await.unwrap();

    // ---- 5. POST /api/sync/notificar com escopo "chat", sem bancada ativa ----
    let cfg_sem_workspace = Arc::new(RwLock::new(Config::default()));
    let estado_api = Estado::com_rede_para_teste(
        a.abrir_banco(&banc_a.caminho),
        cfg_sem_workspace,
        a.tx_tela_texto.clone(),
        Arc::clone(&a.gerente),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let porta_http = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, rotas(estado_api)).await;
    });
    // uma escrita de fora (como o atelier-mcp faria), sem passar pelo notificador do app
    let texto_mcp = format!("A-mcp-externo-{}", Uuid::new_v4());
    {
        let g = a.chat.as_ref().unwrap().lock().unwrap();
        chat_banco::transacao_local(&g, |c| {
            chat_banco::dizer(c, 1, "fala", None, &texto_mcp)?;
            Ok(())
        })
        .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!existe_texto(&b, &texto_mcp), "sem aviso, a escrita externa fica esperando");
    let (st, resp_http) = http_req(porta_http, "POST", "/api/sync/notificar", Some(&json!({ "origem": "mcp", "escopo": "chat" }))).await;
    assert_eq!(st, 200, "escopo chat dispensa bancada ativa: {resp_http}");
    assert_eq!((resp_http["ok"].clone(), resp_http["ativo"].clone()), (json!(true), json!(true)));
    aguardar_ate(Duration::from_secs(10), || existe_texto(&b, &texto_mcp), "a escrita externa chega a B depois do aviso").await;
    // com `canal_uuid` o aviso vale só para o canal
    let texto_mcp2 = format!("A-mcp-externo-canal-{}", Uuid::new_v4());
    {
        let g = a.chat.as_ref().unwrap().lock().unwrap();
        chat_banco::transacao_local(&g, |c| {
            chat_banco::dizer(c, 1, "fala", None, &texto_mcp2)?;
            Ok(())
        })
        .unwrap();
    }
    let (st, _) = http_req(
        porta_http,
        "POST",
        "/api/sync/notificar",
        Some(&json!({ "escopo": "chat", "canal_uuid": CANAL_GERAL_UUID })),
    )
    .await;
    assert_eq!(st, 200);
    aguardar_ate(Duration::from_secs(10), || existe_texto(&b, &texto_mcp2), "o aviso por canal também empurra").await;
    // os outros escopos continuam exigindo bancada; um escopo desconhecido continua inválido
    let (st, _) = http_req(porta_http, "POST", "/api/sync/notificar", Some(&json!({ "escopo": "bancada" }))).await;
    assert_eq!(st, 404, "escopo bancada sem bancada ativa segue falhando");
    let (st, _) = http_req(porta_http, "POST", "/api/sync/notificar", Some(&json!({ "escopo": "nada" }))).await;
    assert_eq!(st, 400);
    srv.abort();

    // ---- 6. quarentena: dono local registrado e arquivo em quarentena fora da fila P2 ----
    {
        use atelier_core::sync::quarentena::ler_dono_local;
        aguardar_ate(
            Duration::from_secs(10),
            || {
                ler_dono_local(&b.abrir_banco(&caminho_b)).unwrap().as_deref() == Some(dono_id.as_str())
                    && ler_dono_local(&a.abrir_banco(&banc_a.caminho)).unwrap().as_deref() == Some(dono_id.as_str())
            },
            "dono local registrado no atelier.db das duas bancadas",
        )
        .await;
    }
    {
        let conn_b = b.abrir_banco(&caminho_b);
        for (nome, estado) in [("a.bin", "remoto"), ("b.bin", "remoto"), ("c.exe", atelier_core::sync::arquivos::ESTADO_QUARENTENA)] {
            let dados = nome.as_bytes();
            let chunks = json!([{ "indice": 0, "blake3": blake3::hash(dados).to_hex().to_string(), "tamanho": dados.len() }]);
            let hlc = atelier_core::sync::identidade::Hlc { wall_ms: agora_ms(), logical: 0, device_id: dev_a.device_id.clone() }.to_string();
            conn_b
                .execute(
                    "INSERT INTO sync_arquivos
                     (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel,
                      hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, NULL, NULL, NULL, ?8, 0)",
                    params![
                        Uuid::new_v4().to_string(),
                        format!("itens/quarentena-e2e/{nome}"),
                        dados.len() as i64,
                        sha256_hex(dados),
                        chunks.to_string(),
                        hlc,
                        dev_a.device_id,
                        estado,
                    ],
                )
                .unwrap();
        }
    }
    let enfileirados = b.gerente.enfileirar_p2_pendentes_workspace(&workspace_id).unwrap();
    assert_eq!(enfileirados, 2, "o arquivo em quarentena não entra na fila de download");

    b.gerente.pausar_rede().await.unwrap();
    a.gerente.pausar_rede().await.unwrap();
}

// ---------- 4. retrocompatibilidade com pares v0.5.3 ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_2_par_sem_suporta_sync_chat_nao_recebe_nada_de_chat() {
    // os dois nós tratam o outro como v0.5.3: ninguém anuncia `suporta_sync_chat`
    let mut a = NoTeste::novo("v053-a", false, true);
    let mut b = NoTeste::novo("v053-b", false, true);
    let (banc_a, workspace_id) = criar_workspace_com_item(a.tmp.path(), "Principal", "principal");
    {
        let mut cfg = a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
        workspace::salvar_em(&a.tmp.path().join("config.toml"), &cfg).unwrap();
    }
    let criada = a.gerente.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
    let dono_id = criada.dono_id.clone();
    parear(&mut a, &b, PapelDispositivo::Par, Vec::new(), "Par B").await;
    let dev_a = a.device();
    let pub_b = b.pub_ed25519(&dono_id);
    let texto = format!("so-existe-em-a-{}", Uuid::new_v4());
    a.escrever(|c| {
        chat_banco::dizer(c, 1, "fala", None, &texto)?;
        Ok(())
    });
    b.gerente.conectar_e_registrar_par(a.addr(), CanalTransporte::Urgente).await.unwrap();

    // o P1 das bancadas segue normal...
    aguardar_ate(
        Duration::from_secs(15),
        || b.caminho_workspace("Principal").is_some() && a.gerente.estado_atual().unwrap().p1_em_dia,
        "o P1 da bancada continua funcionando com o par v0.5.3",
    )
    .await;
    // ...e o chat não vai: o par não anunciou suporte, então nada de Chat* sai para ele
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!a.gerente.par_suporta_sync_chat(&pub_b), "o par não anunciou suporte");
    assert!(!existe_texto(&b, &texto), "nenhum ChatOpsLote saiu para o par v0.5.3");
    assert_eq!(
        b.ler(|c| c.query_row("SELECT COUNT(*) FROM chat_sync_watermarks", [], |r| r.get::<_, i64>(0)).unwrap()),
        0,
        "nenhum ChatWatermarksPedido nem ChatOpsLote circulou"
    );
    // nenhum ErroControle derrubou a conexão: as duas pontas continuam online
    assert_eq!(a.tela.contar(|ev| ev.to_string().contains("ErroControle")), 0);
    assert_eq!(b.tela.contar(|ev| ev.to_string().contains("ErroControle")), 0);
    // e o `chat.chamar` nem sai
    let ped = PedidoChamadoRemoto {
        canal_uuid: CANAL_GERAL_UUID.into(),
        mensagem_uuid: "m".into(),
        chamado_uuid: "c".into(),
        agente_uuid: "a".into(),
        workspace_id,
        conversa_uuid: "x".into(),
        executor_device_id: b.device().device_id,
        licenca: LicencaRemota::Pede,
    };
    let err = a.gerente.enviar_rpc_chat_chamar(ped).await.unwrap_err();
    let _ = (err, dev_a);
    b.gerente.pausar_rede().await.unwrap();
    a.gerente.pausar_rede().await.unwrap();
}
