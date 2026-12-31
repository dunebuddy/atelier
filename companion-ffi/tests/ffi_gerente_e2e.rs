#![cfg(not(target_os = "android"))]

//! E2E do Companion FFI contra o desktop real. Os literais JSON do fio (`bancada_id`,
//! `bancadas_solicitadas`, `bancadas_autorizadas`) e a chave `sync_meta.bancada_id` são nomes
//! congelados da v0.7.5: aqui o valor é o id do Workspace.

use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use atelier_companion_ffi::{
    ErroCompanionFfi, EventoTelaFfi, ParRedeFfi, SessaoTransporteFfi, decodificar_qr_v1,
};
use atelier_core::workspace::{self, Config, Workspace};
use atelier_core::conversa::banco as conversas;
use atelier_core::db;
use atelier_core::rede::PapelDispositivo;
use atelier_core::rede::chaveiro::ChaveiroMemoria;
use atelier_core::rede::gerente::{AtualizarConfigRede, RedeGerente, ReqEntrarRede, ResultadoEntrarRede};
use atelier_core::rede::tela::EventoEntradaTela;
use atelier_core::rede::tela_captura::{FabricaSimulada, TelaSimulada};
use atelier_core::rede::tela_seguranca::ConfigTelaRemota;
use atelier_core::rede::tipos::CanalTransporte;
use atelier_core::sync::identidade::DeviceLocal;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::runtime::Builder;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

struct CofreIsolado<'a>(&'a Path);

impl Drop for CofreIsolado<'_> {
    fn drop(&mut self) {
        atelier_core::cofre::desregistrar_pasta_isolada(self.0);
    }
}

fn proximo_rpc(ffi: &SessaoTransporteFfi, tipo: &str, pedido: Option<&str>) -> Value {
    let fim = Instant::now() + Duration::from_secs(6);
    loop {
        let restante = fim.saturating_duration_since(Instant::now());
        assert!(!restante.is_zero(), "Prazo esgotado esperando {tipo}");
        let quadro = ffi
            .receber_quadro_urgente(restante.as_millis().max(1) as u32)
            .unwrap()
            .unwrap_or_else(|| panic!("Nenhum quadro chegou enquanto aguardava {tipo}"));
        let quadro: Value = serde_json::from_str(&quadro).unwrap();
        if quadro["tipo"] == tipo && pedido.is_none_or(|id| quadro["request_uuid"] == id) {
            return quadro;
        }
    }
}

/// `ATELIER_HOME` é global do processo: os testes deste binário rodam um por vez.
static TRAVA_AMBIENTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn pareia_e_troca_rpcs_com_desktop_real_em_loopback() {
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let pasta = temp.path();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes do binário; nenhum desktop de outro teste está vivo.
    unsafe { std::env::set_var("ATELIER_HOME", pasta) };
    atelier_core::cofre::registrar_pasta_isolada(pasta);
    let _cofre = CofreIsolado(pasta);
    let desktop = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta).unwrap();
    let pasta_workspace = pasta.join("bancada");
    std::fs::create_dir_all(pasta_workspace.join("itens")).unwrap();
    let caminho = pasta_workspace.to_str().unwrap().to_owned();
    let banco = db::abrir_com_device(workspace::banco_da(&caminho), &dev).unwrap();
    let workspace_id: String = banco
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let conversa_id = conversas::criar(
        &banco,
        None,
        "claude",
        Some(&caminho),
        "Conversa real",
        &json!({}),
    )
    .unwrap();
    conversas::assumir_arvore_bastao(&banco, conversa_id, &dev.device_id, 1, &dev.os, false)
        .unwrap();
    let conversa_uuid = conversas::uuid_da_conversa(&banco, conversa_id).unwrap();
    // A listagem do Companion só mostra conversa viva; aqui a conversa é gravada direto no banco, sem ator.
    let caminho_viva = caminho.clone();
    atelier_core::conversa::forcar_estado_viva_para_teste(
        &caminho,
        conversa_id,
        atelier_core::conversa::EstadoVivaResumo { sessao_ligada: true, trabalhando: false, pendencias: 0 },
    );
    let pasta_trabalho = pasta_workspace.join("conversas").join(&conversa_uuid);
    std::fs::create_dir_all(&pasta_trabalho).unwrap();
    let arquivo = vec![0xa5; 600_000]; // cruza a fronteira de dois chunks
    std::fs::write(pasta_trabalho.join("arquivo.bin"), &arquivo).unwrap();

    let mut cfg = Config::default();
    cfg.preferencias.tema = "dracula".into();
    cfg.ativa = Some(caminho.clone());
    cfg.workspaces.push(Workspace {
        nome: "E2E Companion".into(),
        caminho,
    });
    let (tela, mut eventos) = broadcast::channel(128);
    let gerente = Arc::new(
        RedeGerente::novo(
            pasta.to_path_buf(),
            Arc::new(ChaveiroMemoria::novo()),
            Arc::new(RwLock::new(cfg)),
            tela,
        )
        .com_loopback_teste(true)
        .com_reconexao_automatica_teste(false)
        .com_watcher_habilitado_teste(false),
    );
    desktop
        .block_on(gerente.criar_rede_pessoal("desktop-e2e".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();
    let dados_qr = desktop
        .block_on(gerente.iniciar_pareamento(PapelDispositivo::Companion, vec![workspace_id.clone()]))
        .unwrap();
    let endereco = gerente.enderecos_ouvintes()[0].to_string();
    let qr = decodificar_qr_v1(dados_qr.qr_payload.clone()).unwrap();
    assert_eq!(qr.v, 1);
    assert_eq!(qr.enderecos, [endereco.clone()]);
    assert!(matches!(
        decodificar_qr_v1("{}".into()),
        Err(ErroCompanionFfi::QrInvalido)
    ));

    let (resultado_tx, resultado_rx) = oneshot::channel();
    let aprovador = Arc::clone(&gerente);
    let aprovacao = desktop.spawn(async move {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let ev = eventos.recv().await.unwrap();
                if ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor" {
                    aprovador
                        .confirmar_sas(ev["sessao_id"].as_str().unwrap(), true)
                        .unwrap();
                    let _ = resultado_tx.send(());
                    break;
                }
            }
        })
        .await
        .unwrap();
    });

    let ffi = SessaoTransporteFfi::nova().unwrap();
    let identidade = ffi.gerar_identidade_json("Android E2E".into()).unwrap();
    let pareado = ffi
        .parear_com_qr(identidade, dados_qr.qr_payload, "Android E2E".into())
        .unwrap();
    desktop.block_on(resultado_rx).unwrap();
    desktop.block_on(aprovacao).unwrap();
    assert_eq!(pareado.mandatario_device_id, dev.device_id);
    assert_eq!(pareado.mandatario_nome, dev.nome);
    assert_eq!(pareado.enderecos, [endereco.clone()]);
    assert!(pareado.vigencia_ate > 0);

    let info = ffi
        .conectar(pareado.estado_json.clone(), Vec::new())
        .unwrap();
    assert_eq!(info.endereco, endereco);
    assert_eq!(info.mandatario_device_id, dev.device_id);
    assert_eq!(info.device_id, pareado.device_id);
    assert!(ffi.esta_conectado());

    // O JSON segue o CompanionHello de QuadrosRpc.kt, que não carrega request_uuid.
    let hello = json!({
        "tipo": "companion_hello", "protocolo_versao": 1, "app_versao": "0.6.0",
        "device_id": info.device_id, "bancadas_solicitadas": [workspace_id], "ultimo_cursor_atencao": 0,
    });
    let resp = std::thread::scope(|threads| {
        let recebe = threads.spawn(|| proximo_rpc(&ffi, "companion_hello_resp", None));
        ffi.enviar_quadro_urgente(hello.to_string()).unwrap();
        recebe.join().unwrap()
    });
    assert_eq!(resp["ok"], true, "{resp}");
    assert_eq!(resp["versao"], 1);
    assert_eq!(resp["tema_ativo"], "dracula");
    assert_eq!(resp["bancadas_autorizadas"], json!([workspace_id]));

    let pedido = Uuid::new_v4().to_string();
    ffi.enviar_quadro_urgente(
        json!({
            "tipo": "conversa_listar_req", "request_uuid": pedido, "bancada_id": workspace_id,
        })
        .to_string(),
    )
    .unwrap();
    let lista = proximo_rpc(&ffi, "conversa_listar_resp", Some(&pedido));
    assert_eq!(lista["ok"], true, "{lista}");
    assert_eq!(lista["conversas"][0]["conversa_uuid"], conversa_uuid);
    assert_eq!(lista["conversas"][0]["titulo"], "Conversa real");

    let pedido = Uuid::new_v4().to_string();
    ffi.enviar_quadro_urgente(json!({
        "tipo": "conversa_arquivo_abrir_req", "request_uuid": pedido, "bancada_id": workspace_id,
        "conversa_uuid": conversa_uuid, "caminho_relativo": "arquivo.bin", "incluir_diff": false,
    }).to_string()).unwrap();
    let descritor = proximo_rpc(&ffi, "conversa_arquivo_abrir_resp", Some(&pedido));
    assert_eq!(descritor["ok"], true, "{descritor}");
    assert_eq!(descritor["total_chunks"], 2);
    assert_eq!(
        ffi.baixar_transferencia_p0(descritor.to_string()).unwrap(),
        arquivo
    );

    ffi.enviar_quadro_urgente(
        json!({
            "tipo": "sinal_atencao_assinar", "bancada_id": workspace_id, "apos_cursor": 0,
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(ffi.receber_quadro_urgente(100).unwrap(), None);
    conversas::gravar_evento(&banco, conversa_id, 0, &json!({
        "tipo": "pergunta", "titulo": "Pergunta criada no desktop", "resposta": null, "hora": db::agora(),
    })).unwrap();
    atelier_core::conversa::forcar_estado_viva_para_teste(
        &caminho_viva,
        conversa_id,
        atelier_core::conversa::EstadoVivaResumo { sessao_ligada: true, trabalhando: false, pendencias: 1 },
    );
    let sinal = proximo_rpc(&ffi, "sinal_atencao", None);
    assert_eq!(sinal["pendencia_tipo"], "pergunta");
    assert_eq!(sinal["bancada_id"], workspace_id);
    assert_eq!(sinal["destino"], conversa_uuid);
    assert_eq!(sinal["titulo"], "Pergunta criada no desktop");

    desktop
        .block_on(gerente.atualizar_config(AtualizarConfigRede {
            controle_remoto_bloqueado: Some(true),
            ..Default::default()
        }))
        .unwrap();
    ffi.enviar_quadro_urgente(hello.to_string()).unwrap();
    let recusado = proximo_rpc(&ffi, "companion_hello_resp", None);
    assert_eq!(recusado["ok"], false);
    assert_eq!(recusado["versao"], 0);
    assert!(
        recusado["erro"]
            .as_str()
            .unwrap()
            .contains("controle remoto bloqueado")
    );
    assert!(recusado.get("tema_ativo").is_none());
    assert_eq!(
        ffi.baixar_transferencia_p0(descritor.to_string()),
        Err(ErroCompanionFfi::TransferenciaRecusada)
    );

    desktop
        .block_on(gerente.atualizar_config(AtualizarConfigRede {
            controle_remoto_bloqueado: Some(false),
            ..Default::default()
        }))
        .unwrap();
    ffi.desconectar();
    assert!(!ffi.esta_conectado());
    ffi.conectar(pareado.estado_json, vec![endereco]).unwrap();
    assert!(ffi.esta_conectado());
    assert_eq!(
        ffi.enviar_quadro_urgente("{}".into()),
        Err(ErroCompanionFfi::QuadroInvalido)
    );
    assert_eq!(
        ffi.enviar_quadro_urgente(" ".repeat(4 * 1024 * 1024)),
        Err(ErroCompanionFfi::QuadroInvalido)
    );
    ffi.enviar_quadro_urgente(hello.to_string()).unwrap();
    assert_eq!(proximo_rpc(&ffi, "companion_hello_resp", None)["ok"], true);

    desktop.block_on(gerente.pausar_rede()).unwrap();
    assert_eq!(
        ffi.receber_quadro_urgente(2_000),
        Err(ErroCompanionFfi::Desconectado)
    );
    assert!(!ffi.esta_conectado());
}

// ---------------------------------------------------------------------------------------------
// Onda 1A: ingresso direto por nome/IP e Multi-PC
// ---------------------------------------------------------------------------------------------

struct CofreDono(std::path::PathBuf);

impl Drop for CofreDono {
    fn drop(&mut self) {
        atelier_core::cofre::desregistrar_pasta_isolada(&self.0);
    }
}

/// Um computador da Rede Pessoal em loopback (pasta, gerente, config e eventos de tela próprios).
struct NoDesktop {
    _temp: tempfile::TempDir,
    _cofre: CofreDono,
    pasta: std::path::PathBuf,
    cfg: Arc<RwLock<Config>>,
    gerente: Arc<RedeGerente>,
    eventos: broadcast::Receiver<Value>,
    dev: DeviceLocal,
}

impl NoDesktop {
    fn novo() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let pasta = temp.path().to_path_buf();
        atelier_core::cofre::registrar_pasta_isolada(&pasta);
        let dev = DeviceLocal::carregar_ou_criar_em(&pasta).unwrap();
        let cfg = Arc::new(RwLock::new(Config::default()));
        let (tela, eventos) = broadcast::channel(512);
        let gerente = Arc::new(
            RedeGerente::novo(pasta.clone(), Arc::new(ChaveiroMemoria::novo()), Arc::clone(&cfg), tela)
                .com_loopback_teste(true)
                .com_reconexao_automatica_teste(false)
                .com_watcher_habilitado_teste(false),
        );
        Self { _cofre: CofreDono(pasta.clone()), _temp: temp, pasta, cfg, gerente, eventos, dev }
    }

    /// Cria um Workspace com um item e o registra na configuração do computador. Devolve o id canônico.
    fn criar_workspace(&self, slug: &str) -> String {
        let dir = self.pasta.join("workspaces").join(slug);
        std::fs::create_dir_all(dir.join("itens")).unwrap();
        let caminho = dir.to_str().unwrap().to_owned();
        let banco = db::abrir_com_device(workspace::banco_da(&caminho), &self.dev).unwrap();
        let tipo_id = db::criar_tipo(&banco, &json!({ "nome": "Nota", "icone": "📝" })).unwrap();
        db::criar_item(&banco, &json!({ "titulo": format!("Base {slug}"), "tipo_id": tipo_id })).unwrap();
        let id: String = banco
            .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
            .unwrap();
        let mut cfg = self.cfg.write().unwrap();
        cfg.workspaces.push(Workspace { nome: slug.into(), caminho: caminho.clone() });
        cfg.ativa.get_or_insert(caminho);
        id
    }

    fn endereco(&self) -> std::net::SocketAddr {
        self.gerente.enderecos_ouvintes()[0]
    }

    fn companions_no_log(&self) -> usize {
        self.gerente
            .estado_atual()
            .map(|e| e.dispositivos.iter().filter(|d| d.registro.papel == PapelDispositivo::Companion).count())
            .unwrap_or(0)
    }

    /// Espera o pop-up de aprovação (evento `pareamento_sas` do lado servidor).
    fn esperar_pop_up(&mut self, desktop: &tokio::runtime::Runtime) -> Value {
        desktop.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let ev = self.eventos.recv().await.unwrap();
                    if ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor" {
                        return ev;
                    }
                }
            })
            .await
            .expect("o PC não mostrou o pop-up de aprovação")
        })
    }

    fn decidir(&self, sessao_id: &str, aceitar: bool) {
        self.gerente.confirmar_sas(sessao_id, aceitar).unwrap();
    }
}

fn construir_desktop() -> tokio::runtime::Runtime {
    Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}

fn hello_ffi(ffi: &SessaoTransporteFfi, device_id: &str) -> Value {
    let hello = json!({
        "tipo": "companion_hello", "protocolo_versao": 1, "app_versao": "0.8.0",
        "device_id": device_id, "bancadas_solicitadas": [], "ultimo_cursor_atencao": 0,
    });
    std::thread::scope(|threads| {
        let recebe = threads.spawn(|| proximo_rpc(ffi, "companion_hello_resp", None));
        ffi.enviar_quadro_urgente(hello.to_string()).unwrap();
        recebe.join().unwrap()
    })
}

#[test]
fn ingresso_direto_por_ip_e_por_host_mesmo_sas_aprovacao_entrega_estado_e_autentica() {
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = construir_desktop();
    let mut pc = NoDesktop::novo();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes deste binário.
    unsafe { std::env::set_var("ATELIER_HOME", &pc.pasta) };
    let workspace_id = pc.criar_workspace("principal");
    desktop
        .block_on(pc.gerente.criar_rede_pessoal("ingresso-e2e".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();
    let addr = pc.endereco();
    let log_antes = pc.gerente.estado_atual().unwrap().dispositivos.len();

    // 1) por IP:porta
    let ffi = SessaoTransporteFfi::nova().unwrap();
    let identidade = ffi.gerar_identidade_json("Pixel por IP".into()).unwrap();
    let desafio = ffi
        .iniciar_ingresso_direto(identidade, addr.to_string(), "Pixel por IP".into())
        .unwrap();
    assert_eq!(desafio.sas.len(), 6);
    assert_eq!(desafio.endereco_resolvido, addr.to_string());
    assert!(!desafio.nome_servidor.is_empty());
    // o PC mostra o MESMO código, o nome do celular e de onde ele bateu
    let ev = pc.esperar_pop_up(&desktop);
    assert_eq!(ev["metodo"], "ingresso_direto");
    assert_eq!(ev["sas"], desafio.sas.as_str());
    assert_eq!(ev["sessao_id"], desafio.sessao_id.as_str());
    assert_eq!(ev["candidato_nome"], "Pixel por IP");
    assert_eq!(ev["origem_ip"], "127.0.0.1");
    assert_eq!(ev["papel"], "companion");
    let pendente = pc.gerente.estado_atual().unwrap().pareamento.pendente_aprovacao.unwrap();
    assert_eq!(pendente.sas.as_deref(), Some(desafio.sas.as_str()));
    // ZERO segredo antes do Aceitar: nenhum Companion no log do PC
    assert_eq!(pc.companions_no_log(), 0);
    assert_eq!(pc.gerente.estado_atual().unwrap().dispositivos.len(), log_antes);

    let g = Arc::clone(&pc.gerente);
    let sessao = desafio.sessao_id.clone();
    let aceitar = desktop.spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        g.confirmar_sas(&sessao, true).unwrap();
    });
    let pareado = ffi.aguardar_aprovacao_ingresso(desafio.sessao_id.clone()).unwrap();
    desktop.block_on(aceitar).unwrap();
    assert_eq!(pareado.mandatario_device_id, pc.dev.device_id);
    assert!(pareado.vigencia_ate > 0);
    assert!(pareado.enderecos.contains(&addr.to_string()));
    assert_eq!(pc.companions_no_log(), 1);
    // o pedido decidido sai da tela do PC e não pode ser reaproveitado
    assert!(pc.gerente.estado_atual().unwrap().pareamento.pendente_aprovacao.is_none());
    assert_eq!(
        ffi.aguardar_aprovacao_ingresso(desafio.sessao_id.clone()).err(),
        Some(ErroCompanionFfi::IngressoInexistente)
    );

    // o estado entregue autentica `companion_hello` (ainda sem Workspaces: o admin libera depois)
    let info = ffi.conectar(pareado.estado_json.clone(), Vec::new()).unwrap();
    assert_eq!(info.mandatario_device_id, pc.dev.device_id);
    let resp = hello_ffi(&ffi, &info.device_id);
    assert_eq!(resp["ok"], true, "{resp}");
    assert_eq!(resp["bancadas_autorizadas"], json!([]));
    assert_eq!(resp["pares_rede"][0]["device_id"], pc.dev.device_id.as_str());

    // push instantâneo: o admin libera o Workspace e o celular recebe na mesma conexão
    desktop
        .block_on(pc.gerente.atualizar_workspaces_companion(&pareado.device_id, vec![workspace_id.clone()]))
        .unwrap();
    let push = proximo_rpc(&ffi, "companion_estado_rede", None);
    assert_eq!(push["bancadas_autorizadas"], json!([workspace_id.clone()]), "{push}");
    assert_eq!(push["pares_rede"][0]["escopos"], json!([workspace_id.clone()]));
    ffi.desconectar();

    // 2) por nome de host (`localhost:porta`): mesmo caminho, outro celular
    let ffi2 = SessaoTransporteFfi::nova().unwrap();
    let identidade2 = ffi2.gerar_identidade_json("Tablet por nome".into()).unwrap();
    let desafio2 = ffi2
        .iniciar_ingresso_direto(identidade2, format!("localhost:{}", addr.port()), "Tablet por nome".into())
        .unwrap();
    assert!(
        desafio2.endereco_resolvido.ends_with(&format!(":{}", addr.port())),
        "{}",
        desafio2.endereco_resolvido
    );
    let ev2 = pc.esperar_pop_up(&desktop);
    assert_eq!(ev2["sas"], desafio2.sas.as_str());
    assert_eq!(ev2["candidato_nome"], "Tablet por nome");
    pc.decidir(ev2["sessao_id"].as_str().unwrap(), true);
    let pareado2 = ffi2.aguardar_aprovacao_ingresso(desafio2.sessao_id).unwrap();
    assert_eq!(pareado2.mandatario_device_id, pc.dev.device_id);
    assert_eq!(pc.companions_no_log(), 2);
    ffi2.conectar(pareado2.estado_json, Vec::new()).unwrap();
    assert!(ffi2.esta_conectado());
    ffi2.desconectar();

    desktop.block_on(pc.gerente.pausar_rede()).unwrap();
}

#[test]
fn ingresso_direto_recusa_humana_bloqueio_cancelamento_e_limite_de_taxa_sem_vazar_nada() {
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = construir_desktop();
    let mut pc = NoDesktop::novo();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes deste binário.
    unsafe { std::env::set_var("ATELIER_HOME", &pc.pasta) };
    pc.criar_workspace("principal");
    desktop
        .block_on(pc.gerente.criar_rede_pessoal("recusas-e2e".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();
    let alvo = pc.endereco().to_string();
    let tocar = |nome: &str| {
        let ffi = SessaoTransporteFfi::nova().unwrap();
        let identidade = ffi.gerar_identidade_json(nome.into()).unwrap();
        (ffi, identidade)
    };

    // pedido 1: o Paulo recusa no PC -> o celular recebe só a recusa, sem Companion nenhum
    let (ffi, identidade) = tocar("Celular recusado");
    let desafio = ffi.iniciar_ingresso_direto(identidade, alvo.clone(), "Celular recusado".into()).unwrap();
    let ev = pc.esperar_pop_up(&desktop);
    assert_eq!(ev["sas"], desafio.sas.as_str());
    pc.decidir(ev["sessao_id"].as_str().unwrap(), false);
    assert_eq!(
        ffi.aguardar_aprovacao_ingresso(desafio.sessao_id).err(),
        Some(ErroCompanionFfi::IngressoRecusado)
    );
    assert_eq!(pc.companions_no_log(), 0);
    assert!(!ffi.esta_conectado());

    // pedido 2: controle remoto bloqueado -> recusa limpa e imediata, sem pop-up
    desktop
        .block_on(pc.gerente.atualizar_config(AtualizarConfigRede {
            controle_remoto_bloqueado: Some(true),
            ..Default::default()
        }))
        .unwrap();
    let (ffi, identidade) = tocar("Celular bloqueado");
    assert_eq!(
        ffi.iniciar_ingresso_direto(identidade, alvo.clone(), "Celular bloqueado".into()).err(),
        Some(ErroCompanionFfi::IngressoRecusado)
    );
    desktop
        .block_on(pc.gerente.atualizar_config(AtualizarConfigRede {
            controle_remoto_bloqueado: Some(false),
            ..Default::default()
        }))
        .unwrap();
    assert!(pc.gerente.estado_atual().unwrap().pareamento.pendente_aprovacao.is_none());

    // pedido 3: o celular desiste enquanto o PC espera -> o pedido pendente é liberado
    let (ffi, identidade) = tocar("Celular que desiste");
    let desafio = ffi.iniciar_ingresso_direto(identidade, alvo.clone(), "Celular que desiste".into()).unwrap();
    pc.esperar_pop_up(&desktop);
    std::thread::scope(|threads| {
        let espera = threads.spawn(|| ffi.aguardar_aprovacao_ingresso(desafio.sessao_id.clone()));
        std::thread::sleep(Duration::from_millis(300));
        ffi.cancelar_ingresso_direto(desafio.sessao_id.clone());
        assert_eq!(espera.join().unwrap().err(), Some(ErroCompanionFfi::IngressoCancelado));
    });
    let fim = Instant::now() + Duration::from_secs(5);
    while pc.gerente.estado_atual().unwrap().pareamento.pendente_aprovacao.is_some() {
        assert!(Instant::now() < fim, "o pedido cancelado continuou pendente no PC");
        std::thread::sleep(Duration::from_millis(50));
    }

    // pedido 4: o limite é de 3 pedidos por minuto por IP -> recusa por limite de taxa
    let (ffi, identidade) = tocar("Celular insistente");
    assert_eq!(
        ffi.iniciar_ingresso_direto(identidade, alvo, "Celular insistente".into()).err(),
        Some(ErroCompanionFfi::IngressoRecusado)
    );
    assert_eq!(pc.companions_no_log(), 0, "recusas nunca criam Companion nem tocam o log");
    assert_eq!(
        SessaoTransporteFfi::nova().unwrap().aguardar_aprovacao_ingresso("inexistente".into()).err(),
        Some(ErroCompanionFfi::IngressoInexistente)
    );
    desktop.block_on(pc.gerente.pausar_rede()).unwrap();
}

#[test]
fn multi_pc_celular_pareado_em_um_pc_conecta_no_outro_com_conectar_par() {
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = construir_desktop();
    let mut a = NoDesktop::novo();
    let b = NoDesktop::novo();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes deste binário.
    unsafe { std::env::set_var("ATELIER_HOME", &a.pasta) };
    let ws_a = a.criar_workspace("do-pc-a");
    desktop
        .block_on(a.gerente.criar_rede_pessoal("multi-pc".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();

    // PC-B entra como Par (admin) por QR + aprovação humana em A, e passa a sincronizar com A
    let qr_par = desktop.block_on(a.gerente.iniciar_pareamento(PapelDispositivo::Par, vec![])).unwrap();
    let gb = Arc::clone(&b.gerente);
    let entrada = desktop.spawn(async move {
        gb.entrar_na_rede(ReqEntrarRede {
            qr_payload: Some(qr_par.qr_payload),
            papel: Some(PapelDispositivo::Par),
            nome_dispositivo: Some("PC-B".into()),
            ..Default::default()
        })
        .await
    });
    let ev = a.esperar_pop_up(&desktop);
    a.decidir(ev["sessao_id"].as_str().unwrap(), true);
    assert!(matches!(
        desktop.block_on(entrada).unwrap().unwrap(),
        ResultadoEntrarRede::Concluido { .. }
    ));
    desktop
        .block_on(b.gerente.conectar_e_registrar_par(a.endereco(), CanalTransporte::Urgente))
        .unwrap();
    let ws_b = b.criar_workspace("do-pc-b");

    // o celular pareia em A (já com PC-B no log do pacote) com o Workspace de A liberado
    let qr = desktop
        .block_on(a.gerente.iniciar_pareamento(PapelDispositivo::Companion, vec![ws_a.clone()]))
        .unwrap();
    let ffi = SessaoTransporteFfi::nova().unwrap();
    let identidade = ffi.gerar_identidade_json("Pixel multi-PC".into()).unwrap();
    let pareado = std::thread::scope(|threads| {
        let pareia = threads.spawn(|| ffi.parear_com_qr(identidade, qr.qr_payload, "Pixel multi-PC".into()));
        let ev = a.esperar_pop_up(&desktop);
        a.decidir(ev["sessao_id"].as_str().unwrap(), true);
        pareia.join().unwrap().unwrap()
    });
    assert_eq!(pareado.mandatario_device_id, a.dev.device_id);
    let id_b = b.dev.device_id.clone();
    assert!(
        pareado.pares.iter().any(|p| p.device_id == id_b),
        "o pacote de pareamento deve listar o PC-B da rede: {:?}",
        pareado.pares.iter().map(|p| &p.nome).collect::<Vec<_>>()
    );

    // PC-B enxerga o celular pelo log sincronizado e (como admin) libera o Workspace dele
    let fim = Instant::now() + Duration::from_secs(15);
    while !b
        .gerente
        .estado_atual()
        .map(|e| e.dispositivos.iter().any(|d| d.registro.device_id == pareado.device_id))
        .unwrap_or(false)
    {
        assert!(Instant::now() < fim, "PC-B não viu o Companion pelo log sincronizado");
        std::thread::sleep(Duration::from_millis(100));
    }
    // (o Workspace de B é publicado na Rede Pessoal antes de poder ser liberado ao celular)
    b.gerente.notificar_catalogo_mudou();
    let fim = Instant::now() + Duration::from_secs(15);
    loop {
        match desktop.block_on(b.gerente.atualizar_workspaces_companion(&pareado.device_id, vec![ws_b.clone()])) {
            Ok(liberadas) => {
                assert_eq!(liberadas, vec![ws_b.clone()]);
                break;
            }
            Err(e) => {
                assert!(Instant::now() < fim, "PC-B não conseguiu liberar o próprio Workspace: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    // `conectar_par` no PC-B: o certificado e o atestado dele são conferidos contra o log do pacote
    let enderecos_b = vec![b.endereco().to_string()];
    let atualizado = ffi
        .atualizar_pares_estado_json(
            pareado.estado_json.clone(),
            vec![ParRedeFfi { device_id: id_b.clone(), nome: "PC-B".into(), enderecos: enderecos_b.clone(), mandatario: false }],
        )
        .unwrap();
    let par_b = atualizado.pares.iter().find(|p| p.device_id == id_b).expect("PC-B no estado");
    assert_eq!(par_b.enderecos, enderecos_b);
    // `conectar` continua preso ao computador do pareamento: PC-B não autentica por ele
    assert_eq!(
        ffi.conectar(atualizado.estado_json.clone(), enderecos_b.clone()).err(),
        Some(ErroCompanionFfi::ConexaoIndisponivel)
    );
    let info = ffi
        .conectar_par(atualizado.estado_json.clone(), Some(id_b.clone()), Vec::new())
        .unwrap();
    assert_eq!(info.mandatario_device_id, id_b);
    assert_eq!(info.device_id, pareado.device_id);
    let resp = hello_ffi(&ffi, &info.device_id);
    assert_eq!(resp["ok"], true, "{resp}");
    assert_eq!(resp["bancadas_autorizadas"], json!([ws_b.clone()]), "o PC-B lista os Workspaces dele");
    ffi.desconectar();

    // `None` = qualquer PC ativo da mesma rede: conecta e informa em qual
    let info_qualquer = ffi.conectar_par(atualizado.estado_json.clone(), None, Vec::new()).unwrap();
    assert!(
        info_qualquer.mandatario_device_id == a.dev.device_id || info_qualquer.mandatario_device_id == id_b,
        "{}",
        info_qualquer.mandatario_device_id
    );
    ffi.desconectar();
    // PC desconhecido na rede
    assert_eq!(
        ffi.conectar_par(atualizado.estado_json.clone(), Some("nao-existe".into()), Vec::new()).err(),
        Some(ErroCompanionFfi::EstadoInvalido)
    );

    // push instantâneo vindo de OUTRO PC: conectado em A, o celular recebe quando PC-B libera algo
    ffi.conectar_par(atualizado.estado_json, Some(a.dev.device_id.clone()), Vec::new()).unwrap();
    let resp = hello_ffi(&ffi, &pareado.device_id);
    assert_eq!(resp["ok"], true, "{resp}");
    assert_eq!(resp["bancadas_autorizadas"], json!([ws_a.clone()]));
    desktop
        .block_on(b.gerente.atualizar_workspaces_companion(&pareado.device_id, vec![ws_a.clone(), ws_b.clone()]))
        .unwrap();
    let fim = Instant::now() + Duration::from_secs(15);
    loop {
        let push = proximo_rpc(&ffi, "companion_estado_rede", None);
        let mut ids: Vec<String> = serde_json::from_value(push["bancadas_autorizadas"].clone()).unwrap();
        ids.sort();
        let mut esperados = vec![ws_a.clone(), ws_b.clone()];
        esperados.sort();
        if ids == esperados {
            break;
        }
        assert!(Instant::now() < fim, "PC-A não empurrou a liberação feita pelo PC-B: {push}");
    }
    ffi.desconectar();
    desktop.block_on(a.gerente.pausar_rede()).unwrap();
    desktop.block_on(b.gerente.pausar_rede()).unwrap();
}

// ---------------------------------------------------------------------------------------------
// Onda 3B: Portal Remoto de Tela (`CANAL_TELA = 0x03`) + elevação ECDSA P-256
// ---------------------------------------------------------------------------------------------

mod p256_teste {
    use super::*;

    type U256 = [u64; 4]; // little-endian limbs

    const ZERO: U256 = [0, 0, 0, 0];
    const UM: U256 = [1, 0, 0, 0];
    const P: U256 = [
        0xFFFF_FFFF_FFFF_FFFF,
        0x0000_0000_FFFF_FFFF,
        0x0000_0000_0000_0000,
        0xFFFF_FFFF_0000_0001,
    ];
    const P_MENOS_2: U256 = [
        0xFFFF_FFFF_FFFF_FFFD,
        0x0000_0000_FFFF_FFFF,
        0x0000_0000_0000_0000,
        0xFFFF_FFFF_0000_0001,
    ];
    const N: U256 = [
        0xF3B9_CAC2_FC63_2551,
        0xBCE6_FAAD_A717_9E84,
        0xFFFF_FFFF_FFFF_FFFF,
        0xFFFF_FFFF_0000_0000,
    ];
    const N_MENOS_2: U256 = [
        0xF3B9_CAC2_FC63_254F,
        0xBCE6_FAAD_A717_9E84,
        0xFFFF_FFFF_FFFF_FFFF,
        0xFFFF_FFFF_0000_0000,
    ];
    const GX: U256 = [
        0xF4A1_3945_D898_C296,
        0x7703_7D81_2DEB_33A0,
        0xF8BC_E6E5_63A4_40F2,
        0x6B17_D1F2_E12C_4247,
    ];
    const GY: U256 = [
        0xCBB6_4068_37BF_51F5,
        0x2BCE_3357_6B31_5ECE,
        0x8EE7_EB4A_7C0F_9E16,
        0x4FE3_42E2_FE1A_7F9B,
    ];
    const A: U256 = [
        0xFFFF_FFFF_FFFF_FFFC,
        0x0000_0000_FFFF_FFFF,
        0x0000_0000_0000_0000,
        0xFFFF_FFFF_0000_0001,
    ];

    fn cmp(a: &U256, b: &U256) -> std::cmp::Ordering {
        for i in (0..4).rev() {
            match a[i].cmp(&b[i]) {
                std::cmp::Ordering::Equal => continue,
                o => return o,
            }
        }
        std::cmp::Ordering::Equal
    }

    fn add_raw(a: &U256, b: &U256) -> (U256, bool) {
        let mut r = [0u64; 4];
        let mut c = 0u128;
        for i in 0..4 {
            let s = u128::from(a[i]) + u128::from(b[i]) + c;
            r[i] = s as u64;
            c = s >> 64;
        }
        (r, c != 0)
    }

    fn sub_raw(a: &U256, b: &U256) -> (U256, bool) {
        let mut r = [0u64; 4];
        let mut borrow = 0u128;
        for i in 0..4 {
            let av = u128::from(a[i]);
            let bv = u128::from(b[i]) + borrow;
            if av >= bv {
                r[i] = (av - bv) as u64;
                borrow = 0;
            } else {
                r[i] = ((1u128 << 64) + av - bv) as u64;
                borrow = 1;
            }
        }
        (r, borrow != 0)
    }

    fn add_mod(a: &U256, b: &U256, m: &U256) -> U256 {
        let (r, carry) = add_raw(a, b);
        if carry || cmp(&r, m) != std::cmp::Ordering::Less {
            sub_raw(&r, m).0
        } else {
            r
        }
    }

    fn sub_mod(a: &U256, b: &U256, m: &U256) -> U256 {
        let (r, borrow) = sub_raw(a, b);
        if borrow { add_raw(&r, m).0 } else { r }
    }

    fn bit(a: &U256, idx: usize) -> bool {
        ((a[idx / 64] >> (idx % 64)) & 1) == 1
    }

    fn mul_mod(a: &U256, b: &U256, m: &U256) -> U256 {
        let mut acc = ZERO;
        for i in (0..256).rev() {
            acc = add_mod(&acc, &acc, m);
            if bit(b, i) {
                acc = add_mod(&acc, a, m);
            }
        }
        acc
    }

    fn pow_mod(base: &U256, exp: &U256, m: &U256) -> U256 {
        let mut res = UM;
        let mut b = *base;
        for i in 0..256 {
            if bit(exp, i) {
                res = mul_mod(&res, &b, m);
            }
            b = mul_mod(&b, &b, m);
        }
        res
    }

    fn de_be(bytes: &[u8; 32]) -> U256 {
        let mut r = [0u64; 4];
        for i in 0..4 {
            let off = (3 - i) * 8;
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[off..off + 8]);
            r[i] = u64::from_be_bytes(b);
        }
        r
    }

    fn para_be(a: &U256) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..4 {
            let off = (3 - i) * 8;
            out[off..off + 8].copy_from_slice(&a[i].to_be_bytes());
        }
        out
    }

    #[derive(Clone, Copy)]
    enum Ponto {
        Infinito,
        Afim(U256, U256),
    }

    fn ponto_duplicar(pt: Ponto) -> Ponto {
        let Ponto::Afim(x, y) = pt else {
            return Ponto::Infinito;
        };
        if y == ZERO {
            return Ponto::Infinito;
        }
        let x2 = mul_mod(&x, &x, &P);
        let tres_x2 = add_mod(&add_mod(&x2, &x2, &P), &x2, &P);
        let num = add_mod(&tres_x2, &A, &P);
        let den = add_mod(&y, &y, &P);
        let lam = mul_mod(&num, &pow_mod(&den, &P_MENOS_2, &P), &P);
        let x3 = sub_mod(&sub_mod(&mul_mod(&lam, &lam, &P), &x, &P), &x, &P);
        let y3 = sub_mod(&mul_mod(&lam, &sub_mod(&x, &x3, &P), &P), &y, &P);
        Ponto::Afim(x3, y3)
    }

    fn ponto_somar(p1: Ponto, p2: Ponto) -> Ponto {
        match (p1, p2) {
            (Ponto::Infinito, q) | (q, Ponto::Infinito) => q,
            (Ponto::Afim(x1, y1), Ponto::Afim(x2, y2)) => {
                if x1 == x2 {
                    if y1 == y2 {
                        return ponto_duplicar(p1);
                    }
                    return Ponto::Infinito;
                }
                let num = sub_mod(&y2, &y1, &P);
                let den = sub_mod(&x2, &x1, &P);
                let lam = mul_mod(&num, &pow_mod(&den, &P_MENOS_2, &P), &P);
                let x3 = sub_mod(&sub_mod(&mul_mod(&lam, &lam, &P), &x1, &P), &x2, &P);
                let y3 = sub_mod(&mul_mod(&lam, &sub_mod(&x1, &x3, &P), &P), &y1, &P);
                Ponto::Afim(x3, y3)
            }
        }
    }

    fn ponto_mul(k: &U256, base: Ponto) -> Ponto {
        let mut acc = Ponto::Infinito;
        for i in (0..256).rev() {
            acc = ponto_duplicar(acc);
            if bit(k, i) {
                acc = ponto_somar(acc, base);
            }
        }
        acc
    }

    fn der_int(bytes: &[u8; 32]) -> Vec<u8> {
        let mut s = bytes.as_slice();
        while s.len() > 1 && s[0] == 0 {
            s = &s[1..];
        }
        let mut out = Vec::with_capacity(s.len() + 3);
        out.push(0x02);
        if s[0] & 0x80 != 0 {
            out.push((s.len() + 1) as u8);
            out.push(0x00);
        } else {
            out.push(s.len() as u8);
        }
        out.extend_from_slice(s);
        out
    }

    pub struct ParP256Teste {
        d: U256,
        pub ponto: [u8; 65],
        pub spki_der: Vec<u8>,
    }

    impl ParP256Teste {
        pub fn de_semente(semente: &[u8]) -> Self {
            let hash: [u8; 32] = Sha256::digest(semente).into();
            let mut d = de_be(&hash);
            if cmp(&d, &N) != std::cmp::Ordering::Less {
                d = sub_raw(&d, &N).0;
            }
            if d == ZERO {
                d = UM;
            }
            let Ponto::Afim(qx, qy) = ponto_mul(&d, Ponto::Afim(GX, GY)) else {
                panic!("ponto P-256 inválido");
            };
            let mut ponto = [0u8; 65];
            ponto[0] = 0x04;
            ponto[1..33].copy_from_slice(&para_be(&qx));
            ponto[33..65].copy_from_slice(&para_be(&qy));
            const PREFIXO_SPKI_P256: [u8; 26] = [
                0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
                0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
            ];
            let mut spki_der = Vec::with_capacity(91);
            spki_der.extend_from_slice(&PREFIXO_SPKI_P256);
            spki_der.extend_from_slice(&ponto);
            Self { d, ponto, spki_der }
        }

        pub fn assinar_der(&self, msg: &[u8]) -> Vec<u8> {
            let z_bytes: [u8; 32] = Sha256::digest(msg).into();
            let mut z = de_be(&z_bytes);
            if cmp(&z, &N) != std::cmp::Ordering::Less {
                z = sub_raw(&z, &N).0;
            }
            let mut h_k = Sha256::new();
            h_k.update(para_be(&self.d));
            h_k.update(z_bytes);
            let k_bytes: [u8; 32] = h_k.finalize().into();
            let mut k = de_be(&k_bytes);
            if cmp(&k, &N) != std::cmp::Ordering::Less {
                k = sub_raw(&k, &N).0;
            }
            if k == ZERO {
                k = UM;
            }
            let Ponto::Afim(rx, _) = ponto_mul(&k, Ponto::Afim(GX, GY)) else {
                panic!("R inválido");
            };
            let r = if cmp(&rx, &N) != std::cmp::Ordering::Less {
                sub_raw(&rx, &N).0
            } else {
                rx
            };
            let k_inv = pow_mod(&k, &N_MENOS_2, &N);
            let rd = mul_mod(&r, &self.d, &N);
            let s = mul_mod(&k_inv, &add_mod(&z, &rd, &N), &N);
            let mut corpo = der_int(&para_be(&r));
            corpo.extend_from_slice(&der_int(&para_be(&s)));
            let mut der = Vec::with_capacity(corpo.len() + 2);
            der.push(0x30);
            der.push(corpo.len() as u8);
            der.extend_from_slice(&corpo);
            der
        }
    }
}

fn hex_minusculo(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn agora_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn esperar_evento_tela<F>(ffi: &SessaoTransporteFfi, desc: &str, mut pred: F) -> EventoTelaFfi
where
    F: FnMut(&EventoTelaFfi) -> bool,
{
    let fim = Instant::now() + Duration::from_secs(6);
    loop {
        let restante = fim.saturating_duration_since(Instant::now());
        assert!(!restante.is_zero(), "Prazo esgotado esperando {desc}");
        if let Some(ev) = ffi
            .receber_evento_tela(restante.as_millis().clamp(1, 500) as u32)
            .unwrap()
            && pred(&ev)
        {
            return ev;
        }
    }
}

#[test]
fn portal_tela_e2e_abertura_quadros_ack_recusa_sem_p256_elevacao_e_entrada() {
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = construir_desktop();
    let temp = tempfile::tempdir().unwrap();
    let pasta = temp.path().to_path_buf();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes deste binário.
    unsafe { std::env::set_var("ATELIER_HOME", &pasta) };
    atelier_core::cofre::registrar_pasta_isolada(&pasta);
    let _cofre = CofreDono(pasta.clone());

    let dev = DeviceLocal::carregar_ou_criar_em(&pasta).unwrap();
    let cfg = Arc::new(RwLock::new(Config::default()));
    let (tela_tx, mut eventos) = broadcast::channel(512);
    let simulada = TelaSimulada::nova(&[("m1", 256, 128), ("m2", 128, 128)], [10, 20, 30, 255]);
    let fabrica = FabricaSimulada::nova(simulada.clone());
    let gerente = Arc::new(
        RedeGerente::novo(
            pasta.clone(),
            Arc::new(ChaveiroMemoria::novo()),
            Arc::clone(&cfg),
            tela_tx,
        )
        .com_loopback_teste(true)
        .com_reconexao_automatica_teste(false)
        .com_watcher_habilitado_teste(false)
        .com_backend_tela_teste(Arc::new(fabrica.clone())),
    );
    desktop
        .block_on(gerente.criar_rede_pessoal("tela-e2e".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();

    // Pareia o Companion por QR.
    let qr = desktop
        .block_on(gerente.iniciar_pareamento(PapelDispositivo::Companion, vec![]))
        .unwrap();
    let ffi = SessaoTransporteFfi::nova().unwrap();
    let identidade = ffi.gerar_identidade_json("Pixel Tela E2E".into()).unwrap();
    let pareado = std::thread::scope(|threads| {
        let pareia =
            threads.spawn(|| ffi.parear_com_qr(identidade, qr.qr_payload, "Pixel Tela E2E".into()));
        let ev = desktop.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let ev = eventos.recv().await.unwrap();
                    if ev["evento"] == "pareamento_sas" && ev["lado"] == "servidor" {
                        return ev;
                    }
                }
            })
            .await
            .unwrap()
        });
        gerente
            .confirmar_sas(ev["sessao_id"].as_str().unwrap(), true)
            .unwrap();
        pareia.join().unwrap().unwrap()
    });

    // Conecta no canal urgente (prova independência do CANAL_TELA).
    let info = ffi
        .conectar_par(pareado.estado_json.clone(), None, Vec::new())
        .unwrap();
    assert_eq!(info.mandatario_device_id, dev.device_id);
    assert!(ffi.esta_conectado());

    // 1) Portal de Tela desligado -> recusa fail-closed `tela_desabilitada`.
    let err_desligada = ffi
        .abrir_tela_remota(
            pareado.estado_json.clone(),
            None,
            Vec::new(),
            None,
            0,
            15,
        )
        .unwrap_err();
    match err_desligada {
        ErroCompanionFfi::TelaRecusada(msg) => {
            assert!(msg.contains("tela_desabilitada"), "mensagem inesperada: {msg}");
        }
        outro => panic!("esperava TelaRecusada(tela_desabilitada), veio {outro:?}"),
    }

    // 2) Habilita o Portal de Tela para este Companion (com controle liberado).
    gerente
        .tela_salvar_config(ConfigTelaRemota {
            habilitada: true,
            permitir_controle: true,
            companions_permitidos: vec![pareado.device_id.clone()],
            versao_politica: 0,
        })
        .unwrap();

    // 3) Abre a sessão no PC atualmente conectado (par_device_id = None -> herda o conectado).
    let aberta = ffi
        .abrir_tela_remota(
            pareado.estado_json.clone(),
            None,
            Vec::new(),
            None,
            0,
            15,
        )
        .unwrap();
    assert_eq!(aberta.modo, "somente_ver");
    assert_eq!(aberta.hospedeiro_device_id, dev.device_id);
    assert_eq!(aberta.monitor_ativo, "m1");
    assert_eq!(aberta.monitores.len(), 2);
    assert_eq!((aberta.largura, aberta.altura), (256, 128));

    // 4) Recebe o primeiro quadro completo WebP e envia ACK.
    let ev1 = esperar_evento_tela(&ffi, "primeiro quadro", |e| {
        matches!(e, EventoTelaFfi::Quadro { .. })
    });
    let EventoTelaFfi::Quadro {
        geracao,
        largura,
        altura,
        completo,
        tiles,
    } = ev1
    else {
        unreachable!()
    };
    assert_eq!(geracao, 1);
    assert_eq!((largura, altura), (256, 128));
    assert!(completo);
    assert_eq!(tiles.len(), 2);
    for t in &tiles {
        assert_eq!(&t.dados[0..4], b"RIFF");
        assert_eq!(&t.dados[8..12], b"WEBP");
    }
    ffi.enviar_ack_tela(geracao).unwrap();

    // 5) Altera um pedaço da tela simulada -> recebe quadro parcial com 1 tile e envia ACK.
    simulada.pintar("m1", 8, 8, 24, 24, [240, 20, 30, 255]);
    let ev2 = esperar_evento_tela(&ffi, "quadro parcial", |e| {
        matches!(e, EventoTelaFfi::Quadro { geracao: g, .. } if *g > 1)
    });
    let EventoTelaFfi::Quadro {
        geracao: g2,
        completo: c2,
        tiles: t2,
        ..
    } = ev2
    else {
        unreachable!()
    };
    assert!(!c2);
    assert_eq!(t2.len(), 1);
    assert_eq!((t2[0].x, t2[0].y), (0, 0));
    ffi.enviar_ack_tela(g2).unwrap();

    // 6) Recusa de elevação sem P-256:
    //    (a) sem assinatura -> `assinatura_ausente`
    let exp = agora_unix() + 60;
    ffi.elevar_controle_tela("nonce-sem-ass".into(), exp, String::new(), String::new())
        .unwrap();
    let rec1 = esperar_evento_tela(&ffi, "recusa sem assinatura", |e| {
        matches!(e, EventoTelaFfi::Estado { .. })
    });
    assert_eq!(
        rec1,
        EventoTelaFfi::Estado {
            modo: "somente_ver".into(),
            motivo: Some("assinatura_ausente".into()),
            monitor_ativo: "m1".into(),
        }
    );

    //    (b) com assinatura P-256 válida mas chave ainda NÃO fixada -> `chave_p256_nao_fixada`
    let par_p256 = p256_teste::ParP256Teste::de_semente(b"companion-p256-e2e-v1");
    let spki_b64 = BASE64.encode(&par_p256.spki_der);
    let msg_nao_fixada = ffi.mensagem_elevar_controle_tela(
        aberta.sessao_id.clone(),
        aberta.hospedeiro_device_id.clone(),
        pareado.device_id.clone(),
        "nonce-antes-pin".into(),
        exp,
    );
    let ass_nao_fixada = BASE64.encode(par_p256.assinar_der(&msg_nao_fixada));
    ffi.elevar_controle_tela("nonce-antes-pin".into(), exp, spki_b64.clone(), ass_nao_fixada)
        .unwrap();
    let rec2 = esperar_evento_tela(&ffi, "recusa chave não fixada", |e| {
        matches!(e, EventoTelaFfi::Estado { .. })
    });
    assert_eq!(
        rec2,
        EventoTelaFfi::Estado {
            modo: "somente_ver".into(),
            motivo: Some("chave_p256_nao_fixada".into()),
            monitor_ativo: "m1".into(),
        }
    );

    // Entrada em SomenteVer é descartada pelo hospedeiro.
    ffi.enviar_mouse_botao_tela(0, true, 0.5, 0.5).unwrap();
    ffi.enviar_mouse_botao_tela(0, false, 0.5, 0.5).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        fabrica.entrada.eventos().is_empty(),
        "entrada em SomenteVer não pode chegar ao injetor"
    );

    // 7) Fixa a chave P-256 do Companion no hospedeiro (`companion_p256.json`) e eleva para Controlar!
    let comp_pub = gerente
        .estado_atual()
        .unwrap()
        .dispositivos
        .iter()
        .find(|d| d.registro.device_id == pareado.device_id)
        .expect("companion no log")
        .registro
        .device_pub;
    let mapa_pins = json!({
        hex_minusculo(&comp_pub): hex_minusculo(&par_p256.ponto),
    });
    std::fs::write(pasta.join("companion_p256.json"), mapa_pins.to_string()).unwrap();

    let exp2 = agora_unix() + 90;
    let msg = ffi.mensagem_elevar_controle_tela(
        aberta.sessao_id.clone(),
        aberta.hospedeiro_device_id.clone(),
        pareado.device_id.clone(),
        "nonce-elevacao-ok".into(),
        exp2,
    );
    assert!(msg.starts_with(b"atelier-tela-controlar-v1\0"));
    let ass_b64 = BASE64.encode(par_p256.assinar_der(&msg));
    ffi.elevar_controle_tela("nonce-elevacao-ok".into(), exp2, spki_b64, ass_b64)
        .unwrap();
    let elevado = esperar_evento_tela(&ffi, "elevação aceita", |e| {
        matches!(e, EventoTelaFfi::Estado { modo, .. } if modo == "controlar")
    });
    assert_eq!(
        elevado,
        EventoTelaFfi::Estado {
            modo: "controlar".into(),
            motivo: None,
            monitor_ativo: "m1".into(),
        }
    );

    // 8) Envia mouse + colar texto e confere no injetor simulado do hospedeiro.
    ffi.enviar_mouse_move_tela(0.25, 0.5).unwrap();
    ffi.enviar_mouse_botao_tela(0, true, 0.25, 0.5).unwrap();
    ffi.enviar_mouse_botao_tela(0, false, 0.25, 0.5).unwrap();
    ffi.enviar_colar_texto_tela("olá portal android!".into())
        .unwrap();

    let fim_inj = Instant::now() + Duration::from_secs(5);
    loop {
        let evs = fabrica.entrada.eventos();
        let tem_clique = evs.iter().any(|e| {
            matches!(
                e.evento,
                EventoEntradaTela::MouseBotao {
                    botao: 0,
                    pressionado: true,
                    ..
                }
            )
        });
        let tem_texto = evs.iter().any(|e| {
            matches!(
                &e.evento,
                EventoEntradaTela::ColarTexto { texto } if texto == "olá portal android!"
            )
        });
        if tem_clique && tem_texto {
            break;
        }
        assert!(Instant::now() < fim_inj, "entradas não chegaram ao injetor: {evs:?}");
        std::thread::sleep(Duration::from_millis(30));
    }

    // 9) Troca de monitor e rebaixamento manual para SomenteVer.
    ffi.trocar_monitor_tela("m2".into()).unwrap();
    esperar_evento_tela(&ffi, "troca para m2", |e| {
        matches!(e, EventoTelaFfi::Estado { monitor_ativo, .. } if monitor_ativo == "m2")
    });
    ffi.rebaixar_ver_tela().unwrap();
    esperar_evento_tela(&ffi, "rebaixado para somente_ver", |e| {
        matches!(e, EventoTelaFfi::Estado { modo, .. } if modo == "somente_ver")
    });

    // 10) Fecha a sessão de tela: canal urgente permanece ativo e sessão no servidor some.
    ffi.fechar_tela_remota();
    assert!(ffi.esta_conectado(), "fechar tela não deve derrubar o canal urgente");
    let fim_fecha = Instant::now() + Duration::from_secs(5);
    while !gerente.portal_tela().sessoes().is_empty() {
        assert!(Instant::now() < fim_fecha, "sessão de tela não fechou no hospedeiro");
        std::thread::sleep(Duration::from_millis(40));
    }

    ffi.desconectar();
    desktop.block_on(gerente.pausar_rede()).unwrap();
}

// ---------------------------------------------------------------------------------------------
// Upload chunked de anexos (`conversa_upload_*`) pelo FFI contra o desktop real
// ---------------------------------------------------------------------------------------------

/// PNG falso (assinatura + bytes pseudoaleatórios determinísticos): o servidor detecta o tipo pelos bytes.
fn png_de_teste(tamanho: usize) -> Vec<u8> {
    let mut dados = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
    while dados.len() < tamanho {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        dados.push((s >> 24) as u8);
    }
    dados
}

fn sha256_hex(dados: &[u8]) -> String {
    hex_minusculo(&Sha256::digest(dados))
}

/// Mensagem de erro de uma recusa do PC: `"<codigo>: <erro>"`.
fn recusa(erro: Result<impl std::fmt::Debug, ErroCompanionFfi>) -> String {
    match erro {
        Err(ErroCompanionFfi::UploadRecusado(texto)) => texto,
        outro => panic!("esperava UploadRecusado, veio {outro:?}"),
    }
}

#[test]
fn upload_anexo_ffi_multi_chunk_finaliza_envia_na_conversa_e_recusa_com_codigo() {
    const CHUNK: usize = 512 * 1024;
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = construir_desktop();
    let mut pc = NoDesktop::novo();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes deste binário.
    unsafe { std::env::set_var("ATELIER_HOME", &pc.pasta) };
    let workspace_id = pc.criar_workspace("principal");
    let caminho_ws = pc.cfg.read().unwrap().workspaces[0].caminho.clone();
    desktop
        .block_on(pc.gerente.criar_rede_pessoal("upload-e2e".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();

    // conversa sob mandato deste PC (Bastão local, geração 1), gravada direto no banco
    let banco = db::abrir_com_device(workspace::banco_da(&caminho_ws), &pc.dev).unwrap();
    let conversa_id =
        conversas::criar(&banco, None, "claude", Some(&caminho_ws), "Conversa com anexo", &json!({})).unwrap();
    conversas::assumir_arvore_bastao(&banco, conversa_id, &pc.dev.device_id, 1, &pc.dev.os, false).unwrap();
    let conversa_uuid = conversas::uuid_da_conversa(&banco, conversa_id).unwrap();
    atelier_core::conversa::forcar_estado_viva_para_teste(
        &caminho_ws,
        conversa_id,
        atelier_core::conversa::EstadoVivaResumo { sessao_ligada: true, trabalhando: false, pendencias: 0 },
    );

    // pareia o celular (com o Workspace liberado) e conecta
    let qr = desktop
        .block_on(pc.gerente.iniciar_pareamento(PapelDispositivo::Companion, vec![workspace_id.clone()]))
        .unwrap();
    let ffi = SessaoTransporteFfi::nova().unwrap();
    let identidade = ffi.gerar_identidade_json("Pixel upload".into()).unwrap();
    let pareado = std::thread::scope(|threads| {
        let pareia = threads.spawn(|| ffi.parear_com_qr(identidade, qr.qr_payload, "Pixel upload".into()));
        let ev = pc.esperar_pop_up(&desktop);
        pc.decidir(ev["sessao_id"].as_str().unwrap(), true);
        pareia.join().unwrap().unwrap()
    });
    let info = ffi.conectar(pareado.estado_json, Vec::new()).unwrap();

    // 1) o hello anuncia a capacidade
    let hello = hello_ffi(&ffi, &info.device_id);
    assert_eq!(hello["ok"], true, "{hello}");
    assert!(
        hello["capacidades"].as_array().unwrap().contains(&json!("conversa_upload_anexo")),
        "{hello}"
    );

    // 2) iniciar -> chunks (2: 512 KiB + resto) -> finalizar
    let png = png_de_teste(CHUNK + 150_000);
    let sha = sha256_hex(&png);
    let iniciado = ffi
        .iniciar_upload_anexo(
            workspace_id.clone(),
            conversa_uuid.clone(),
            1,
            "foto.png".into(),
            Some("image/png".into()),
            png.len() as u64,
            sha.clone(),
        )
        .unwrap();
    assert_eq!(iniciado.total_chunks, 2);
    assert_eq!(iniciado.tamanho_chunk, CHUNK as u64);
    assert_eq!(iniciado.proximo_indice, 0);
    assert_eq!(iniciado.upload_id.len(), 32);
    for (i, pedaco) in png.chunks(CHUNK).enumerate() {
        let ack = ffi
            .enviar_chunk_upload_anexo(iniciado.upload_id.clone(), i as u64, pedaco.to_vec())
            .unwrap();
        assert_eq!((ack.indice, ack.proximo_indice, ack.total_chunks), (i as u64, i as u64 + 1, 2));
        assert_eq!(ack.upload_id, iniciado.upload_id);
    }
    // enquanto falta finalizar, a geração errada é recusada com código estável
    let ruim = recusa(ffi.finalizar_upload_anexo(iniciado.upload_id.clone(), 7));
    assert!(ruim.starts_with("geracao_divergente: "), "{ruim}");
    let finalizado = ffi.finalizar_upload_anexo(iniciado.upload_id.clone(), 1).unwrap();
    assert_eq!(finalizado.upload_id, iniciado.upload_id);
    assert_eq!(finalizado.anexo_tipo, "imagem");
    assert_eq!(finalizado.nome, "foto.png");
    assert_eq!(finalizado.tamanho_bytes, png.len() as u64);
    assert_eq!(finalizado.sha256, sha);

    // o arquivo montado já está na pasta da conversa, byte a byte
    let destino = Path::new(&caminho_ws).join("conversas").join(&conversa_uuid).join("anexos").join("foto.png");
    assert_eq!(std::fs::read(&destino).unwrap(), png);

    // 3) conversa_cmd enviar só com a foto (texto vazio) é aceito e vira evento da conversa
    let pedido = Uuid::new_v4().to_string();
    ffi.enviar_quadro_urgente(
        json!({
            "tipo": "conversa_cmd", "request_uuid": pedido, "bancada_id": workspace_id,
            "conversa_uuid": conversa_uuid, "geracao_esperada": 1,
            "acao": { "acao": "enviar", "texto": "", "anexos_uuids": [iniciado.upload_id], "referencias": [] },
        })
        .to_string(),
    )
    .unwrap();
    let resp = proximo_rpc(&ffi, "conversa_cmd_resp", Some(&pedido));
    assert_eq!(resp["ok"], true, "{resp}");
    let fim = Instant::now() + Duration::from_secs(10);
    let usuario = loop {
        let (_, eventos) = atelier_core::conversa::resumo_para_rpc(&caminho_ws, conversa_id).unwrap();
        if let Some(u) = eventos.iter().find(|e| e["tipo"] == "usuario") {
            break u.clone();
        }
        assert!(Instant::now() < fim, "a mensagem com anexo não chegou à conversa");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(usuario["texto"], "");
    let anexos = usuario["anexos"].as_array().unwrap();
    assert_eq!(anexos.len(), 1, "{usuario}");
    assert_eq!(anexos[0]["tipo"], "imagem");
    assert_eq!(anexos[0]["nome"], "foto.png");
    assert_eq!(anexos[0]["tamanho"], png.len());
    assert_eq!(anexos[0]["caminho"], destino.canonicalize().unwrap().to_string_lossy().as_ref());

    // 4) negativos: hash do arquivo diferente do declarado, upload cancelado e dados locais inválidos
    let pequeno = png_de_teste(4_096);
    let outro_sha = sha256_hex(b"nao e este arquivo");
    let falso = ffi
        .iniciar_upload_anexo(
            workspace_id.clone(),
            conversa_uuid.clone(),
            1,
            "enganoso.png".into(),
            Some("image/png".into()),
            pequeno.len() as u64,
            outro_sha,
        )
        .unwrap();
    ffi.enviar_chunk_upload_anexo(falso.upload_id.clone(), 0, pequeno.clone()).unwrap();
    let ruim = recusa(ffi.finalizar_upload_anexo(falso.upload_id.clone(), 1));
    assert!(ruim.starts_with("sha_divergente: "), "{ruim}");
    assert!(!Path::new(&caminho_ws).join("conversas").join(&conversa_uuid).join("anexos").join("enganoso.png").exists());

    let a_cancelar = ffi
        .iniciar_upload_anexo(
            workspace_id.clone(),
            conversa_uuid.clone(),
            1,
            "cancelado.png".into(),
            Some("image/png".into()),
            pequeno.len() as u64,
            sha256_hex(&pequeno),
        )
        .unwrap();
    ffi.cancelar_upload_anexo(a_cancelar.upload_id.clone()).unwrap();
    let ruim = recusa(ffi.enviar_chunk_upload_anexo(a_cancelar.upload_id, 0, pequeno.clone()));
    assert!(ruim.starts_with("upload_invalido: "), "{ruim}");
    // cancelar o que já foi enviado numa mensagem é recusado e não apaga o arquivo da conversa
    recusa(ffi.cancelar_upload_anexo(iniciado.upload_id.clone()));
    assert!(destino.exists());

    assert_eq!(
        ffi.iniciar_upload_anexo(workspace_id, conversa_uuid, 1, "vazio.png".into(), None, 0, sha),
        Err(ErroCompanionFfi::UploadInvalido)
    );
    assert_eq!(
        ffi.enviar_chunk_upload_anexo("curto".into(), 0, vec![1]),
        Err(ErroCompanionFfi::UploadInvalido)
    );

    ffi.desconectar();
    desktop.block_on(pc.gerente.pausar_rede()).unwrap();
}

#[test]
fn companion_offline_3_rotacoes_legado_sem_x25519_push_vivo_e_revogacao() {
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = construir_desktop();
    let mut pc = NoDesktop::novo();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes deste binário.
    unsafe { std::env::set_var("ATELIER_HOME", &pc.pasta) };
    let ws_id = pc.criar_workspace("ws-pilar1");
    desktop
        .block_on(pc.gerente.criar_rede_pessoal("pc-pilar1".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();

    // 1. Pareia o Companion principal em K_rede v1.
    let qr = desktop
        .block_on(pc.gerente.iniciar_pareamento(PapelDispositivo::Companion, vec![ws_id.clone()]))
        .unwrap();
    let ffi = SessaoTransporteFfi::nova().unwrap();
    let identidade = ffi.gerar_identidade_json("Pixel Pilar1".into()).unwrap();
    let pareado = std::thread::scope(|threads| {
        let id_c = identidade.clone();
        let ffi_c = Arc::clone(&ffi);
        let pareia = threads.spawn(move || ffi_c.parear_com_qr(id_c, qr.qr_payload, "Pixel Pilar1".into()));
        let ev = pc.esperar_pop_up(&desktop);
        pc.decidir(ev["sessao_id"].as_str().unwrap(), true);
        pareia.join().unwrap().unwrap()
    });
    let comp_device_id = pareado.device_id.clone();

    // Simula celular legado pareado na rc.7: remove o campo `x25519` do estado_pareado JSON!
    let mut estado_legado_val: Value = serde_json::from_str(&pareado.estado_json).unwrap();
    assert!(estado_legado_val.as_object_mut().unwrap().remove("x25519").is_some());
    assert_eq!(estado_legado_val["k_rede"][0], json!(1));
    let estado_legado_json = estado_legado_val.to_string();

    // 2. Com o Companion offline, PC faz 3 rotações reais (pareia + revoga 3 celulares temporários -> K_rede v4).
    let mut rotacionar_com_terceiro = |rotulo: &str| {
        let qr_t = desktop
            .block_on(pc.gerente.iniciar_pareamento(PapelDispositivo::Companion, vec![ws_id.clone()]))
            .unwrap();
        let ffi_t = SessaoTransporteFfi::nova().unwrap();
        let id_t = ffi_t.gerar_identidade_json(rotulo.into()).unwrap();
        let par_t = std::thread::scope(|threads| {
            let pareia = threads.spawn(|| ffi_t.parear_com_qr(id_t, qr_t.qr_payload, rotulo.into()));
            let ev = pc.esperar_pop_up(&desktop);
            pc.decidir(ev["sessao_id"].as_str().unwrap(), true);
            pareia.join().unwrap().unwrap()
        });
        desktop
            .block_on(pc.gerente.revogar_dispositivo(&par_t.device_id, Some(rotulo.into())))
            .unwrap();
    };
    rotacionar_com_terceiro("temp-1");
    rotacionar_com_terceiro("temp-2");
    rotacionar_com_terceiro("temp-3");

    // 3. Companion legado informa sua identidade (preenchimento retroativo de x25519) e conecta em PC:
    //    autentica via K_rede v1 histórica, executa CredenciaisSyncPedido -> CredenciaisSyncResposta,
    //    abre o envelope v4, reabre conexão normal em v4 e disponibiliza novo estado!
    ffi.informar_identidade_json(identidade).unwrap();
    let info = ffi.conectar(estado_legado_json, Vec::new()).unwrap();
    assert_eq!(info.device_id, comp_device_id);
    let estado_v4_json = ffi
        .tomar_estado_atualizado_json()
        .expect("deve devolver estado atualizado com x25519 + K_rede v4");
    let estado_v4_val: Value = serde_json::from_str(&estado_v4_json).unwrap();
    assert_eq!(estado_v4_val["k_rede"][0], json!(4));
    assert!(estado_v4_val.get("x25519").is_some());
    assert!(ffi.tomar_estado_atualizado_json().is_none(), "segunda leitura deve retornar None");

    // Confirma RPC funcional sobre a sessão normal em v4.
    let hello = hello_ffi(&ffi, &comp_device_id);
    assert_eq!(hello["ok"], true, "{hello}");

    // 4. Push ao vivo durante revogação de terceiro (v4 -> v5):
    //    canal_urgente intercepta `credenciais_sync_resposta`, atualiza o estado para v5 e NÃO vaza o quadro para o Kotlin!
    rotacionar_com_terceiro("temp-4-vivo");
    let fim = Instant::now() + Duration::from_secs(6);
    let estado_v5_json = loop {
        if let Some(novo) = ffi.tomar_estado_atualizado_json() {
            break novo;
        }
        // Drena eventuais quadros legítimos (ex.: companion_estado_rede), garantindo que NENHUM seja credenciais_sync_resposta.
        if let Ok(Some(q)) = ffi.receber_quadro_urgente(100) {
            let v: Value = serde_json::from_str(&q).unwrap();
            assert_ne!(
                v["tipo"], "credenciais_sync_resposta",
                "credenciais_sync_resposta jamais pode vazar para a fila do Kotlin"
            );
        }
        assert!(Instant::now() < fim, "push ao vivo credenciais_sync_resposta não atualizou estado para v5");
    };
    let estado_v5_val: Value = serde_json::from_str(&estado_v5_json).unwrap();
    assert_eq!(estado_v5_val["k_rede"][0], json!(5));

    // Reconecta usando o estado v5 atualizado e confirma que tudo funciona!
    ffi.desconectar();
    let info_v5 = ffi.conectar(estado_v5_json.clone(), Vec::new()).unwrap();
    assert_eq!(info_v5.device_id, comp_device_id);
    assert_eq!(hello_ffi(&ffi, &comp_device_id)["ok"], true);
    ffi.desconectar();

    // 5. Revogação do próprio Companion (v5 -> v6):
    //    tentar conectar com estado v5 resulta em AutenticacaoRecusada (0 bytes do servidor).
    desktop
        .block_on(pc.gerente.revogar_dispositivo(&comp_device_id, Some("celular-perdido".into())))
        .unwrap();
    let err_rev = ffi.conectar(estado_v5_json, Vec::new()).err();
    assert_eq!(err_rev, Some(ErroCompanionFfi::AutenticacaoRecusada));

    // E se o estado local do Companion receber o log com a própria revogação, validar/conectar devolve DispositivoRevogado!
    let cat = atelier_core::rede::catalogo::CatalogoDono::abrir(&pc.pasta.join("catalogo_dono.db")).unwrap();
    let eventos_rev = cat.listar_log_dispositivos().unwrap();
    let mut estado_com_rev = estado_v5_val;
    estado_com_rev["log_eventos"] = serde_json::to_value(&eventos_rev).unwrap();
    assert_eq!(
        ffi.conectar(estado_com_rev.to_string(), Vec::new()).err(),
        Some(ErroCompanionFfi::DispositivoRevogado)
    );

    desktop.block_on(pc.gerente.pausar_rede()).unwrap();
}

#[test]
fn companion_ignora_pc_revogado_e_conecta_no_segundo_pc_valido() {
    let _trava = TRAVA_AMBIENTE.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = construir_desktop();
    let mut pc_a = NoDesktop::novo();
    let pc_b = NoDesktop::novo();
    // SAFETY: `TRAVA_AMBIENTE` serializa os testes deste binário.
    unsafe { std::env::set_var("ATELIER_HOME", &pc_a.pasta) };
    let ws_id = pc_a.criar_workspace("ws-c2");

    // 1. PC-A cria a Rede Pessoal (K_rede v1) e pareia PC-B (Par) e o Companion (ambos em v1).
    desktop
        .block_on(pc_a.gerente.criar_rede_pessoal("pc-a".into(), vec!["127.0.0.1".into()], 0))
        .unwrap();

    // Pareia PC-B em PC-A.
    let qr_b = desktop
        .block_on(pc_a.gerente.iniciar_pareamento(PapelDispositivo::Par, Vec::new()))
        .unwrap();
    let gb = Arc::clone(&pc_b.gerente);
    let entrada_b = desktop.spawn(async move {
        gb.entrar_na_rede(ReqEntrarRede {
            qr_payload: Some(qr_b.qr_payload),
            papel: Some(PapelDispositivo::Par),
            nome_dispositivo: Some("pc-b-revogado".into()),
            ..Default::default()
        })
        .await
    });
    let ev_b = pc_a.esperar_pop_up(&desktop);
    pc_a.decidir(ev_b["sessao_id"].as_str().unwrap(), true);
    assert!(matches!(
        desktop.block_on(entrada_b).unwrap().unwrap(),
        ResultadoEntrarRede::Concluido { .. }
    ));
    let id_b = pc_b.dev.device_id.clone();
    let addr_b = pc_b.gerente.enderecos_ouvintes()[0].to_string();
    let addr_a = pc_a.gerente.enderecos_ouvintes()[0].to_string();

    // Pareia o Companion em PC-A (em K_rede v1).
    let qr_comp = desktop
        .block_on(pc_a.gerente.iniciar_pareamento(PapelDispositivo::Companion, vec![ws_id]))
        .unwrap();
    let ffi = SessaoTransporteFfi::nova().unwrap();
    let identidade = ffi.gerar_identidade_json("Pixel C2".into()).unwrap();
    let pareado = std::thread::scope(|threads| {
        let id_c = identidade.clone();
        let ffi_c = Arc::clone(&ffi);
        let pareia = threads.spawn(move || ffi_c.parear_com_qr(id_c, qr_comp.qr_payload, "Pixel C2".into()));
        let ev = pc_a.esperar_pop_up(&desktop);
        pc_a.decidir(ev["sessao_id"].as_str().unwrap(), true);
        pareia.join().unwrap().unwrap()
    });
    let comp_device_id = pareado.device_id.clone();

    // 2. PC-A revoga PC-B (log avança com Revogar(PC-B) e K_rede v1 -> v2; PC-A guarda histórico {1, 2},
    //    enquanto PC-B continua ouvindo com K_rede v1!).
    desktop
        .block_on(pc_a.gerente.revogar_dispositivo(&id_b, Some("pc-b-substituido".into())))
        .unwrap();

    // Atualiza o log no estado local do Companion para conter a revogação de PC-B (enquanto o
    // próprio Companion continua ATIVO e com K_rede v1, de modo que PC-B aceita o handshake mTLS+HMAC
    // e o validador cliente do Companion rejeita PC-B com `ErroRede::DispositivoRevogado`!).
    let cat_a = atelier_core::rede::catalogo::CatalogoDono::abrir(&pc_a.pasta.join("catalogo_dono.db")).unwrap();
    let eventos_com_rev_b = cat_a.listar_log_dispositivos().unwrap();
    let mut estado_val: Value = serde_json::from_str(&pareado.estado_json).unwrap();
    estado_val["log_eventos"] = serde_json::to_value(&eventos_com_rev_b).unwrap();
    // Lista explícita com o PC revogado PRIMEIRO e o PC válido em SEGUNDO!
    estado_val["enderecos"] = json!([addr_b, addr_a]);
    estado_val["pares"] = json!([]);

    // 3. Companion tenta conectar: PC-B dispara `ErroRede::DispositivoRevogado` no validador do cliente,
    //    mas o Companion ignora PC-B (`continue`) e conecta normalmente em PC-A (atualizando K_rede para v2)!
    ffi.informar_identidade_json(identidade).unwrap();
    let info = ffi
        .conectar(estado_val.to_string(), vec![addr_b, addr_a.clone()])
        .expect("Companion deve ignorar PC-B revogado e conectar em PC-A sem disparar DispositivoRevogado");
    assert_eq!(info.device_id, comp_device_id);
    assert_eq!(info.endereco, addr_a);
    assert_eq!(hello_ffi(&ffi, &comp_device_id)["ok"], true);

    ffi.desconectar();
    desktop.block_on(pc_b.gerente.pausar_rede()).unwrap();
    desktop.block_on(pc_a.gerente.pausar_rede()).unwrap();
}
