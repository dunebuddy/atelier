#![cfg(not(target_os = "android"))]

//! E2E do Companion FFI contra o desktop real. Os literais JSON do fio (`bancada_id`,
//! `bancadas_solicitadas`, `bancadas_autorizadas`) e a chave `sync_meta.bancada_id` são nomes
//! congelados da v0.7.5: aqui o valor é o id do Workspace.

use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use atelier_companion_ffi::{ErroCompanionFfi, SessaoTransporteFfi, decodificar_qr_v1};
use atelier_core::workspace::{self, Config, Workspace};
use atelier_core::conversa::banco as conversas;
use atelier_core::db;
use atelier_core::rede::PapelDispositivo;
use atelier_core::rede::chaveiro::ChaveiroMemoria;
use atelier_core::rede::gerente::{AtualizarConfigRede, RedeGerente};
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

#[test]
fn pareia_e_troca_rpcs_com_desktop_real_em_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let pasta = temp.path();
    // SAFETY: este binário de integração roda um único teste, antes de iniciar o desktop.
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
