#![cfg(not(target_os = "android"))]

//! E2E do Companion FFI contra o desktop real. Os literais JSON do fio (`bancada_id`,
//! `bancadas_solicitadas`, `bancadas_autorizadas`) e a chave `sync_meta.bancada_id` são nomes
//! congelados da v0.7.5: aqui o valor é o id do Workspace.

use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use atelier_companion_ffi::{ErroCompanionFfi, ParRedeFfi, SessaoTransporteFfi, decodificar_qr_v1};
use atelier_core::workspace::{self, Config, Workspace};
use atelier_core::conversa::banco as conversas;
use atelier_core::db;
use atelier_core::rede::PapelDispositivo;
use atelier_core::rede::chaveiro::ChaveiroMemoria;
use atelier_core::rede::gerente::{AtualizarConfigRede, RedeGerente, ReqEntrarRede, ResultadoEntrarRede};
use atelier_core::rede::tipos::CanalTransporte;
use atelier_core::sync::identidade::DeviceLocal;
use serde_json::{Value, json};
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
