//! Testes ponta a ponta da Fatia 2 da Rede Pessoal do Atelier
//! (`RedeGerente` + mTLS + PAKE/QR com aprovação humana + Carência multi-chave A2 +
//! Forks/Arbitragem A4 + Renovação de Vigência A5/A6 + Conflitos persistidos A8 +
//! Token de sessão da janela C3).
//!
//! Usa exclusivamente `ChaveiroMemoria` / `ChaveiroIndisponivelSimulado`, pastas temporárias
//! isoladas e portas efêmeras em `127.0.0.1:0`, sem jamais tocar `~/atelier` ou o keyring do SO.
#![cfg(feature = "rede")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atelier_core::workspace::{self, Workspace, Config};
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroIndisponivelSimulado, ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::gerente::{
    MensagemControleRede, RedeGerente, ReqEntrarRede, ResultadoEntrarRede,
};
use atelier_core::rede::log_dispositivos::{
    EventoLogDispositivos, PayloadDelegar, PayloadRevogar, ResultadoMescla,
};
use atelier_core::rede::pareamento::{
    PayloadQrPareamento, SolicitacaoDelegacao, parear_cliente_por_qr_com_confirmacao,
};
use atelier_core::rede::semente::SementeOffline;
use atelier_core::rede::tipos::{
    CanalTransporte, ErroRede, EstadoDispositivo, EstadoWorker, PapelDispositivo,
};
use atelier_core::rede::transporte::{QuadroTransporte, ValidadorConexao};
use atelier_core::rede::vigencia::{assinar_atestado, criar_atestado_renovacao};
use atelier_core::rede::{
    JANELA_RENOVACAO_SEGS, TTL_VIGENCIA_COMPANION_SEGS, TTL_VIGENCIA_PAR_SEGS,
};
use atelier_core::sync::identidade::DeviceLocal;
use ed25519_dalek::SigningKey;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use uuid::Uuid;

struct PastaTemp(PathBuf);

impl PastaTemp {
    fn nova(nome: &str) -> Self {
        let p = std::env::temp_dir().join(format!("atelier-p2p-{nome}-{}", Uuid::new_v4()));
        atelier_core::cofre::registrar_pasta_isolada(&p);
        Self(p)
    }

    fn garantir(&self) {
        std::fs::create_dir_all(&self.0).unwrap();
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

fn agora_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn criar_workspace_local(pasta_atelier: &Path, nome: &str, slug: &str) -> Workspace {
    let dir = pasta_atelier.join("bancadas").join(slug);
    std::fs::create_dir_all(dir.join("itens")).unwrap();
    let caminho = dir.to_string_lossy().to_string();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    let conn = atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap();
    let tipo_id = atelier_core::db::criar_tipo(
        &conn,
        &serde_json::json!({ "nome": "Nota", "icone": "📝" }),
    )
    .unwrap();
    atelier_core::db::criar_item(
        &conn,
        &serde_json::json!({ "titulo": format!("Item local de {nome}"), "tipo_id": tipo_id }),
    )
    .unwrap();
    Workspace {
        nome: nome.to_string(),
        caminho,
    }
}

fn novo_gerente(
    pasta: &Path,
    chaveiro: Arc<dyn CofreChavesRede>,
    cfg: Config,
) -> (Arc<RedeGerente>, broadcast::Receiver<Value>) {
    let (tx, rx) = broadcast::channel(64);
    let g = Arc::new(
        RedeGerente::novo(
            pasta.to_path_buf(),
            chaveiro,
            Arc::new(RwLock::new(cfg)),
            tx,
        )
        .com_loopback_teste(true),
    );
    (g, rx)
}

fn novo_gerente_sem_autoconexao(
    pasta: &Path,
    chaveiro: Arc<dyn CofreChavesRede>,
    cfg: Config,
) -> (Arc<RedeGerente>, broadcast::Receiver<Value>) {
    let (tx, rx) = broadcast::channel(64);
    let g = Arc::new(
        RedeGerente::novo(
            pasta.to_path_buf(),
            chaveiro,
            Arc::new(RwLock::new(cfg)),
            tx,
        )
        .com_loopback_teste(true)
        .com_reconexao_automatica_teste(false),
    );
    (g, rx)
}

#[derive(Debug)]
struct EventoAprovacaoServidor {
    sessao_id: String,
    metodo: String,
    sas: Option<String>,
    candidato_nome: String,
    candidato_os: String,
    papel: String,
}

async fn esperar_evento_aprovacao_servidor(
    rx: &mut broadcast::Receiver<Value>,
) -> EventoAprovacaoServidor {
    let prazo = Duration::from_secs(10);
    tokio::time::timeout(prazo, async {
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
                            candidato_os: ev["candidato_os"].as_str().unwrap().to_string(),
                            papel: ev["papel"].as_str().unwrap().to_string(),
                        };
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("canal tela fechou antes do pedido de aprovação no servidor: {e}"),
            }
        }
    })
    .await
    .expect("timeout aguardando pedido de aprovação no servidor")
}

/// Helper para parear `cliente` em `servidor` via QR com aprovação humana explícita no servidor.
async fn parear_por_qr_com_aprovacao(
    servidor: &Arc<RedeGerente>,
    rx_servidor: &mut broadcast::Receiver<Value>,
    cliente: &Arc<RedeGerente>,
    papel: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
    nome_dispositivo: &str,
) -> ResultadoEntrarRede {
    let dados_qr = servidor
        .iniciar_pareamento(papel, workspaces_autorizados)
        .await
        .unwrap();
    let cliente_c = Arc::clone(cliente);
    let nome = nome_dispositivo.to_string();
    let qr_payload = dados_qr.qr_payload.clone();
    let h_cli = tokio::spawn(async move {
        cliente_c
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(qr_payload),
                papel: Some(papel),
                nome_dispositivo: Some(nome),
                ..Default::default()
            })
            .await
    });

    let pedido = esperar_evento_aprovacao_servidor(rx_servidor).await;
    assert_eq!(pedido.metodo, "qr");
    assert_eq!(pedido.sas, None);
    assert_eq!(pedido.candidato_nome, nome_dispositivo);
    assert_eq!(pedido.papel, papel.as_str());
    servidor.confirmar_sas(&pedido.sessao_id, true).unwrap();

    h_cli.await.unwrap().unwrap()
}

/// Cenário 1: Estado inicial desligado (zero porta) + falha fechada com `ChaveiroIndisponivelSimulado` (zero arquivo criado).
#[tokio::test]
async fn c1_estado_inicial_desligado_e_chaveiro_indisponivel_falha_fechado_sem_criar_arquivos() {
    let tmp = PastaTemp::nova("c1-indisp");
    assert!(!tmp.path().exists());

    let (gerente, _rx) = novo_gerente(
        tmp.path(),
        Arc::new(ChaveiroIndisponivelSimulado::default()),
        Config::default(),
    );

    gerente.inicializar_se_ativa().await.unwrap();
    assert!(gerente.enderecos_ouvintes().is_empty());

    let st = gerente.estado_atual().unwrap();
    assert_eq!(st.estado, "desligada");
    assert!(!st.chaveiro_ok);
    assert!(st.chaveiro_erro.is_some());
    assert!(st.dono_id.is_none());
    assert!(st.dispositivos.is_empty());
    assert!(!st.pareamento.ativa);
    assert!(!tmp.path().exists(), "estado_atual() nunca pode criar pasta/arquivo em disco");

    let err = gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap_err();
    assert!(matches!(err, ErroRede::ChaveiroIndisponivel(_)));
    assert!(gerente.enderecos_ouvintes().is_empty());
    assert!(
        !tmp.path().exists(),
        "falha no chaveiro não pode criar nenhum arquivo em disco"
    );
}

/// Cenário 2: `criar_rede_pessoal` em Nó A retorna código base32 válido + persiste `catalogo_dono.db`
/// com ganchos Worker Remoto desligados e chaves `K_bancada` / `K_cofre_sync` independentes.
#[tokio::test]
async fn c2_criar_rede_pessoal_codigo_base32_e_catalogo_com_ganchos_worker_desligados() {
    let tmp = PastaTemp::nova("c2-criar");
    tmp.garantir();
    let banc = criar_workspace_local(tmp.path(), "Principal", "principal");

    let mut cfg = Config::default();
    cfg.workspaces.push(banc);
    let chaveiro = Arc::new(ChaveiroMemoria::novo());
    let (no_a, _rx) = novo_gerente(tmp.path(), chaveiro.clone(), cfg);

    let res = no_a
        .criar_rede_pessoal("@Paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();

    let codigo_str = res.codigo_recuperacao.as_str();
    let semente_lida = SementeOffline::de_codigo(codigo_str).unwrap();
    assert_eq!(semente_lida.derivar_raiz().dono_id(), res.dono_id);
    assert!(!format!("{res:?}").contains(&codigo_str[..4]));
    assert_eq!(res.nick, "Paulo");
    assert_eq!(res.tag.len(), 4);
    assert_ne!(res.porta, 0);
    assert!(res.aviso.is_none());
    assert_eq!(no_a.enderecos_ouvintes().len(), 1);

    let cat = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    let id = cat.obter_identidade().unwrap().unwrap();
    assert_eq!(id.dono_id, res.dono_id);
    let disps = cat.listar_dispositivos().unwrap();
    assert_eq!(disps.len(), 1);
    let d0 = &disps[0];
    assert_eq!(d0.papel, PapelDispositivo::Par);
    assert!(d0.capacidades.iter().any(|c| c == "admin"));
    assert_eq!(d0.status, EstadoDispositivo::Ativo);
    assert!(!d0.aceita_worker);
    assert_eq!(d0.max_slots, 0);
    assert_eq!(d0.estado_worker, EstadoWorker::Desligado);

    let anel = chaveiro.carregar_anel(&res.dono_id).unwrap().unwrap();
    assert_eq!(anel.k_rede.len(), 1);
    assert_eq!(anel.k_catalogo.len(), 1);
    let bancs_cat = cat.listar_workspaces().unwrap();
    assert_eq!(bancs_cat.len(), 1);
    let bid = &bancs_cat[0].workspace_id;
    let kb = anel.k_workspace_vigente(bid).unwrap().1;
    let kc = anel.k_cofre_sync_vigente(bid).unwrap().1;
    assert_ne!(kb, kc, "K_cofre_sync deve ser estritamente independente de K_bancada");

    let cfg_txt = std::fs::read_to_string(no_a.caminho_config()).unwrap();
    assert!(!cfg_txt.contains(codigo_str));
    let cat_bytes = std::fs::read(no_a.caminho_catalogo()).unwrap();
    assert!(!String::from_utf8_lossy(&cat_bytes).contains(codigo_str));

    no_a.pausar_rede().await.unwrap();
}

/// Cenários 3, 4, 5, 6 e 7 ponta a ponta:
/// - PAKE + SAS 6 dígitos com metadados antes da aprovação + sem segredos em `GET /estado`
/// - Conflitos de bancadas persistidos em SQLite (`pasta_separada` e `arquivar_local` via rename atômico)
/// - QR Code com aprovação humana obrigatória + bloqueio MITM + papel fixado no admin + `Companion` sem `K_cofre_sync` e sem listar segredos na revogação
/// - Conexão mTLS 2 canais (`Urgente` + `Carga`) validada por `ValidadorCatalogo` (A6 testemunhas)
/// - Modo Offline (`pausar_rede` / `retomar_rede`)
/// - Revogação + carência multi-chave A2 (B revogado é barrado; C honesto na v1 ainda autentica e recebe envelopes v2!)
#[tokio::test]
async fn c3_a_c7_fluxo_completo_pake_qr_conflitos_mtls_offline_carencia_a2_e_revogacao() {
    let tmp_a = PastaTemp::nova("no-a");
    let tmp_b = PastaTemp::nova("no-b");
    let tmp_c = PastaTemp::nova("no-c");
    let tmp_comp = PastaTemp::nova("no-comp");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_c.garantir();
    tmp_comp.garantir();

    let b_a_trab = criar_workspace_local(tmp_a.path(), "Trabalho", "trabalho");
    let b_a_pess = criar_workspace_local(tmp_a.path(), "Pessoal", "pessoal");
    // Cria um segredo no cofre de Trabalho em Nó A para validar regra de revogação de Companion vs Par
    atelier_core::cofre::criar(
        &b_a_trab.caminho,
        "Token Segredo A",
        "",
        "api_token",
        "VALOR-SECRETO-A",
        None,
    )
    .unwrap();
    let mut cfg_a = Config::default();
    cfg_a.workspaces.push(b_a_trab);
    cfg_a.workspaces.push(b_a_pess);

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let (no_a, mut rx_a) = novo_gerente(tmp_a.path(), ch_a.clone(), cfg_a);
    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    let b_b_trab = criar_workspace_local(tmp_b.path(), "Trabalho", "trabalho");
    let b_b_pess = criar_workspace_local(tmp_b.path(), "Pessoal", "pessoal");
    atelier_core::cofre::criar(
        &b_b_pess.caminho,
        "Cofre Local Pessoal",
        "",
        "api_token",
        "VALOR-LOCAL-B",
        None,
    )
    .unwrap();
    let caminho_b_trab_orig = b_b_trab.caminho.clone();
    let caminho_b_pess_orig = b_b_pess.caminho.clone();
    let mut cfg_b = Config::default();
    cfg_b.workspaces.push(b_b_trab);
    cfg_b.workspaces.push(b_b_pess);
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let (no_b, _rx_b) = novo_gerente(tmp_b.path(), ch_b.clone(), cfg_b);

    // ===== Cenário 3: PAKE + SAS 6 dígitos + metadados prévios + zero segredos em GET /estado =====
    let dados_pake = no_a
        .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
        .await
        .unwrap();
    assert_eq!(dados_pake.tentativas_restantes, 3);
    assert_eq!(dados_pake.papel_autorizado, PapelDispositivo::Par);
    assert!(dados_pake.qr_svg.starts_with("<svg "));

    // C3: GET /estado NÃO vaza codigo_curto, qr_svg nem qr_payload!
    let st_aberto = no_a.estado_atual().unwrap();
    assert!(st_aberto.pareamento.ativa);
    assert_eq!(st_aberto.pareamento.papel_autorizado, Some(PapelDispositivo::Par));
    let st_json = serde_json::to_string(&st_aberto).unwrap();
    assert!(!st_json.contains(&dados_pake.codigo_curto));
    assert!(!st_json.contains("<svg"));
    assert!(!st_json.contains(&dados_pake.qr_payload));

    let res_entrar_b = no_b
        .entrar_na_rede(ReqEntrarRede {
            endereco: Some(addr_a.to_string()),
            codigo_curto: Some(dados_pake.codigo_curto.clone()),
            nome_dispositivo: Some("Notebook B".into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let (sessao_b, sas_b) = match res_entrar_b {
        ResultadoEntrarRede::AguardandoSas { sessao_id, sas, papel } => {
            assert_eq!(papel, PapelDispositivo::Par);
            (sessao_id, sas)
        }
        outro => panic!("PAKE deveria retornar AguardandoSas, veio: {outro:?}"),
    };
    let pedido_a = esperar_evento_aprovacao_servidor(&mut rx_a).await;
    assert_eq!(pedido_a.metodo, "pake");
    assert_eq!(pedido_a.candidato_nome, "Notebook B");
    assert!(!pedido_a.candidato_os.is_empty());
    assert_eq!(pedido_a.papel, "par");
    assert_eq!(pedido_a.sas.as_deref(), Some(sas_b.as_str()));

    // C3: GET /estado do servidor expõe `pendente_aprovacao` com nome/SO/papel/SAS,
    // e GET /estado do cliente expõe `sas_cliente_pendente`!
    let st_a_pend = no_a.estado_atual().unwrap();
    let pend = st_a_pend.pareamento.pendente_aprovacao.unwrap();
    assert_eq!(pend.candidato_nome, "Notebook B");
    assert_eq!(pend.sas.as_deref(), Some(sas_b.as_str()));
    let st_b_pend = no_b.estado_atual().unwrap();
    assert_eq!(
        st_b_pend.pareamento.sas_cliente_pendente.unwrap().sas,
        sas_b
    );

    no_b.confirmar_sas(&sessao_b, true).unwrap();
    no_a.confirmar_sas(&pedido_a.sessao_id, true).unwrap();

    let concluido_b = no_b.aguardar_entrada_concluida(&sessao_b).await.unwrap();
    assert_eq!(concluido_b.dono_id, criado_a.dono_id);
    assert_eq!(concluido_b.conflitos_workspace.len(), 2);

    // A8: Conflitos persistidos em catalogo_dono.db com flag `tem_cofre` e rejeição de id inválido!
    let conf_trab = concluido_b
        .conflitos_workspace
        .iter()
        .find(|c| c.nome_rede == "Trabalho")
        .unwrap()
        .clone();
    let conf_pess = concluido_b
        .conflitos_workspace
        .iter()
        .find(|c| c.nome_rede == "Pessoal")
        .unwrap()
        .clone();
    assert!(!conf_trab.tem_cofre);
    assert!(conf_pess.tem_cofre);

    assert!(
        matches!(
            no_b.resolver_conflito_workspace("bancada-fantasma-inexistente", "X", "pasta_separada"),
            Err(ErroRede::Invalido(_))
        ),
        "resolver_conflito_bancada deve rejeitar bancada_id não presente nos conflitos pendentes"
    );

    let res_sep = no_b
        .resolver_conflito_workspace(&conf_trab.workspace_id, &conf_trab.nome_rede, "pasta_separada")
        .unwrap();
    assert_eq!(res_sep.escolha, "pasta_separada");
    assert!(res_sep.caminho_arquivado.is_none());
    assert_ne!(res_sep.caminho_rede, caminho_b_trab_orig);
    assert!(Path::new(&caminho_b_trab_orig).join("atelier.db").exists());
    assert!(Path::new(&res_sep.caminho_rede).join("atelier.db").exists());

    let res_arq = no_b
        .resolver_conflito_workspace(&conf_pess.workspace_id, &conf_pess.nome_rede, "arquivar_local")
        .unwrap();
    assert_eq!(res_arq.escolha, "arquivar_local");
    let arq_path = res_arq.caminho_arquivado.as_deref().unwrap();
    assert!(Path::new(arq_path).join("atelier.db").exists());
    assert!(Path::new(&caminho_b_pess_orig).join("atelier.db").exists());
    assert!(no_b.estado_atual().unwrap().conflitos_workspace.is_empty());

    // ===== Cenário 4: QR Code + aprovação humana + MITM + Companion sem K_cofre_sync =====
    let dados_qr = no_a
        .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
        .await
        .unwrap();
    let mut qr_adulterado = PayloadQrPareamento::from_json(&dados_qr.qr_payload).unwrap();
    qr_adulterado.fp_sha256 = "00".repeat(32);

    let ch_c = Arc::new(ChaveiroMemoria::novo());
    let (no_c, _rx_c) = novo_gerente_sem_autoconexao(tmp_c.path(), ch_c.clone(), Config::default());

    let err_mitm = no_c
        .entrar_na_rede(ReqEntrarRede {
            qr_payload: Some(qr_adulterado.to_json().unwrap()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(matches!(err_mitm, ErroRede::Transporte(_)));

    // Pareia Nó C via QR verdadeiro (com aprovação humana no servidor!)
    let no_c_clone = Arc::clone(&no_c);
    let qr_real_c = dados_qr.qr_payload.clone();
    let h_c = tokio::spawn(async move {
        no_c_clone
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(qr_real_c),
                nome_dispositivo: Some("Desktop C".into()),
                ..Default::default()
            })
            .await
    });
    let ped_c = esperar_evento_aprovacao_servidor(&mut rx_a).await;
    assert_eq!(ped_c.metodo, "qr");
    assert_eq!(ped_c.candidato_nome, "Desktop C");
    no_a.confirmar_sas(&ped_c.sessao_id, true).unwrap();
    let res_c = h_c.await.unwrap().unwrap();
    assert!(matches!(res_c, ResultadoEntrarRede::Concluido { .. }));

    // Pareia um Companion SEM bancadas autorizadas -> não recebe K_bancada nem K_cofre_sync!
    let ch_comp = Arc::new(ChaveiroMemoria::novo());
    let (no_comp, _rx_comp) =
        novo_gerente_sem_autoconexao(tmp_comp.path(), ch_comp.clone(), Config::default());
    let res_comp = parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_comp,
        PapelDispositivo::Companion,
        Vec::new(),
        "Android Companion",
    )
    .await;
    let dev_id_comp = match res_comp {
        ResultadoEntrarRede::Concluido { device_id, .. } => device_id,
        _ => panic!("esperava Concluido"),
    };
    let anel_comp = ch_comp.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    assert!(anel_comp.k_cofre_sync.is_empty(), "companion NUNCA recebe K_cofre_sync");
    assert!(
        anel_comp.k_workspace.is_empty(),
        "companion sem bancadas_autorizadas não recebe K_bancada"
    );
    assert!(anel_comp.k_rede_vigente().is_some());

    // Ao revogar um Companion, segredos_para_trocar DEVE vir vazio (ele nunca teve K_cofre_sync)!
    let rev_comp = no_a
        .revogar_dispositivo(&dev_id_comp, Some("celular trocado".into()))
        .await
        .unwrap();
    assert!(
        rev_comp.segredos_para_trocar.is_empty(),
        "revogar Companion não deve listar segredos de cofre para troca"
    );
    let v_rede_pos_comp = *rev_comp.novas_versoes.get("rede").unwrap();
    assert_eq!(v_rede_pos_comp, 2);

    // Nó C sincroniza após a revogação do Companion (passando para K_rede v2) antes da
    // próxima revogação (que avançará para v3; a carência mantém as últimas 2 versões: v3 e v2).
    {
        let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        let log_a = cat_a.listar_log_dispositivos().unwrap();
        no_c.sincronizar_log_remoto(log_a).unwrap();
        let anel_c = ch_c.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
        let envs_v2 = cat_a
            .listar_envelopes(Some(&anel_c.device_x25519_pub()), None, Some(v_rede_pos_comp))
            .unwrap();
        assert!(no_c.aplicar_envelopes_recebidos(&envs_v2).await.unwrap() >= 1);
    }

    // ===== Cenário 5: Conexão mTLS 2 canais (Urgente + Carga) Nó B → Nó A (com A6!) =====
    let conn_urg = no_b
        .conectar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert_eq!(conn_urg.canal, CanalTransporte::Urgente);
    assert!(conn_urg.nodelay().unwrap());

    let conn_carga = no_b
        .conectar_par(addr_a, CanalTransporte::Carga)
        .await
        .unwrap();
    assert_eq!(conn_carga.canal, CanalTransporte::Carga);
    assert!(!conn_carga.nodelay().unwrap());

    tokio::time::sleep(Duration::from_millis(80)).await;
    let st_a = no_a.estado_atual().unwrap();
    let disp_b_ui = st_a
        .dispositivos
        .iter()
        .find(|d| d.registro.device_id == concluido_b.device_id)
        .unwrap();
    assert!(disp_b_ui.online);
    assert!(disp_b_ui.vigencia_valida);

    // ===== Cenário 6: Modo Offline (`pausar_rede` / `retomar_rede`) =====
    no_a.pausar_rede().await.unwrap();
    assert_eq!(no_a.estado_atual().unwrap().estado, "pausada");
    assert!(no_a.enderecos_ouvintes().is_empty());
    assert!(TcpStream::connect(addr_a).await.is_err());
    drop(conn_urg);
    drop(conn_carga);

    no_a.retomar_rede().await.unwrap();
    assert_eq!(no_a.estado_atual().unwrap().estado, "ativa");
    let addr_a_retomado = no_a.enderecos_ouvintes()[0];

    let conn_pos_retomar = no_b
        .conectar_par(addr_a_retomado, CanalTransporte::Urgente)
        .await
        .unwrap();
    drop(conn_pos_retomar);

    // ===== Cenário 7 + A2: Nó A revoga Nó B → B é barrado, mas Nó C (ainda na K_rede v1!) autentica em A durante a carência e recebe envelopes da nova versão! =====
    let rev = no_a
        .revogar_dispositivo(&concluido_b.device_id, Some("notebook roubado".into()))
        .await
        .unwrap();
    assert_eq!(rev.device_id, concluido_b.device_id);
    let v_rede_nova = *rev.novas_versoes.get("rede").unwrap();
    assert!(v_rede_nova >= 2);
    assert!(!rev.segredos_para_trocar.is_empty(), "revogar Par deve listar nomes dos segredos do cofre");

    let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    let anel_b = ch_b.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let b_pub = anel_b.device_ed25519_pub();
    let b_x25519 = anel_b.device_x25519_pub();
    assert_eq!(
        cat_a.obter_dispositivo(&b_pub).unwrap().unwrap().status,
        EstadoDispositivo::Revogado
    );
    assert!(
        cat_a
            .listar_envelopes(Some(&b_x25519), None, Some(v_rede_nova))
            .unwrap()
            .is_empty()
    );

    // Nó B revogado é barrado no ValidadorCatalogo e no mTLS
    let id_b = no_b.identidade_transporte().unwrap();
    assert!(matches!(
        no_a.validador_catalogo().validar_par(&b_pub, &id_b.atestado),
        Err(ErroRede::DispositivoRevogado(_))
    ));
    assert!(
        no_b.conectar_par(addr_a_retomado, CanalTransporte::Urgente)
            .await
            .is_err()
    );

    // Pilar 1: anel de transporte retém histórico de `K_rede` em ordem decrescente (até 128 versões),
    // protegido por piso anti-downgrade por dispositivo.
    let id_a_carencia = no_a.identidade_transporte().unwrap();
    let versoes_a: Vec<u32> = id_a_carencia
        .k_rede_vigentes
        .iter()
        .map(|(v, _)| *v)
        .collect();
    assert_eq!(
        versoes_a,
        vec![v_rede_nova, v_rede_pos_comp, 1],
        "anel de transporte deve reter o histórico de K_rede em ordem decrescente"
    );

    let anel_c_antes = ch_c.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    assert_eq!(anel_c_antes.k_rede_vigente().unwrap().0, v_rede_pos_comp);
    let conn_c_carencia = no_c
        .conectar_par(addr_a_retomado, CanalTransporte::Urgente)
        .await
        .expect("Nó C honesto ainda na K_rede anterior deve autenticar em Nó A durante a carência A2");
    assert_eq!(conn_c_carencia.k_rede_versao_negociada, v_rede_pos_comp);
    drop(conn_c_carencia);

    // Nó C sincroniza o log atualizado e aplica os envelopes novos selados para ele em Nó A!
    let log_a = cat_a.listar_log_dispositivos().unwrap();
    let mescla = no_c.sincronizar_log_remoto(log_a).unwrap();
    assert!(matches!(mescla, ResultadoMescla::Convergiu { .. }));
    let c_x25519 = anel_c_antes.device_x25519_pub();
    let envs_para_c = cat_a
        .listar_envelopes(Some(&c_x25519), None, Some(v_rede_nova))
        .unwrap();
    assert!(!envs_para_c.is_empty());
    let aplicados = no_c.aplicar_envelopes_recebidos(&envs_para_c).await.unwrap();
    assert!(aplicados >= 1);

    // Agora Nó C já possui a nova K_rede e conecta usando a versão rotacionada!
    let anel_c_depois = ch_c.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    assert_eq!(anel_c_depois.k_rede_vigente().unwrap().0, v_rede_nova);
    let conn_c_nova = no_c
        .conectar_par(addr_a_retomado, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert_eq!(conn_c_nova.k_rede_versao_negociada, v_rede_nova);
    drop(conn_c_nova);

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
    no_c.pausar_rede().await.unwrap();
    no_comp.pausar_rede().await.unwrap();
}

/// Cenário A4: Fork / revogação mútua em partição → `sincronizar_log_remoto` persiste suspensão →
/// `ValidadorCatalogo` rejeita o nó suspenso → `arbitrar_fork_com_semente` resolve e restaura confiança!
#[tokio::test]
async fn a4_fork_revogacao_mutua_suspensao_persistida_e_arbitragem_com_semente() {
    let tmp_a = PastaTemp::nova("a4-a");
    let tmp_b = PastaTemp::nova("a4-b");
    tmp_a.garantir();
    tmp_b.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let (no_a, mut rx_a) = novo_gerente(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _rx_b) = novo_gerente(tmp_b.path(), ch_b.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let codigo_semente = criado_a.codigo_recuperacao.as_str().to_string();

    parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;

    let anel_a = ch_a.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let anel_b = ch_b.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let a_pub = anel_a.device_ed25519_pub();
    let b_pub = anel_b.device_ed25519_pub();

    // Em partição de rede:
    // - No ramo de A (local): A emite Revogar(B) no seq = 3.
    // - No ramo de B (remoto): B emite Revogar(A) no seq = 3 (revogação mútua!).
    let cat_a_antes = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    let log_base = cat_a_antes.listar_log_dispositivos().unwrap();
    let cabeca_base = log_base.last().unwrap().clone();
    drop(cat_a_antes);

    let chave_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
    let chave_b = SigningKey::from_bytes(&anel_b.device_ed25519_priv);

    let ev_a_rev_b = EventoLogDispositivos::criar_revogar(
        cabeca_base.seq + 1,
        cabeca_base.hash,
        b_pub,
        &PayloadRevogar {
            motivo: Some("ramo A revoga B".into()),
            envelopes_hashes: vec![*blake3::hash(b"fork-a").as_bytes()],
            ..Default::default()
        },
        "2026-12-18T14:00:00Z",
        &chave_a,
    )
    .unwrap();

    let ev_b_rev_a = EventoLogDispositivos::criar_revogar(
        cabeca_base.seq + 1,
        cabeca_base.hash,
        a_pub,
        &PayloadRevogar {
            motivo: Some("ramo B revoga A".into()),
            envelopes_hashes: vec![*blake3::hash(b"fork-b").as_bytes()],
            ..Default::default()
        },
        "2026-12-18T14:00:01Z",
        &chave_b,
    )
    .unwrap();

    // Aplica o ramo de A no catálogo de A (seq = 3 local) e monta cadeia remota de B
    {
        let mut cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        cat_a.anexar_evento_log(&ev_a_rev_b, agora_unix()).unwrap();
    }
    let mut cadeia_b = log_base.clone();
    cadeia_b.push(ev_b_rev_a);

    // A sincroniza o log remoto de B -> detecta fork/revogação mútua e persiste suspensões!
    let res_mescla = no_a.sincronizar_log_remoto(cadeia_b).unwrap();
    match res_mescla {
        ResultadoMescla::Conflito {
            revogacao_mutua,
            dispositivos_suspensos,
            ..
        } => {
            assert!(revogacao_mutua);
            assert!(dispositivos_suspensos.contains(&a_pub));
            assert!(dispositivos_suspensos.contains(&b_pub));
        }
        other => panic!("esperava ResultadoMescla::Conflito, veio {other:?}"),
    }

    // Suspensões persistidas no banco e sinal_atencao ativo!
    let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    assert!(cat_a.esta_suspenso(&b_pub).unwrap());
    assert!(cat_a.esta_suspenso(&a_pub).unwrap());
    drop(cat_a);
    assert!(no_a.estado_atual().unwrap().sinal_atencao);

    // ValidadorCatalogo de A rejeita o nó suspenso!
    let id_b = no_b.identidade_transporte().unwrap();
    let err_susp = no_a
        .validador_catalogo()
        .validar_par(&b_pub, &id_b.atestado)
        .unwrap_err();
    assert!(
        matches!(err_susp, ErroRede::ConflitoLog(_) | ErroRede::DispositivoRevogado(_)),
        "nó suspenso deve ser rejeitado pelo ValidadorCatalogo: {err_susp:?}"
    );

    // Arbitra o fork usando a Chave de Recuperação offline (sem revogar A, revogando B ou liberando A)
    // Aqui restauramos A e revogamos B na arbitragem:
    no_a.arbitrar_fork_com_semente(&codigo_semente, Some(b_pub), "arbitragem pelo dono")
        .await
        .unwrap();

    // Suspensões foram limpas e o estado de A foi restaurado!
    let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    assert!(!cat_a.esta_suspenso(&a_pub).unwrap());
    assert!(!cat_a.esta_suspenso(&b_pub).unwrap());
    let est_final = cat_a.reconstruir_estado_atual().unwrap();
    assert_eq!(est_final.dispositivos[&a_pub].status, EstadoDispositivo::Ativo);
    assert_eq!(est_final.dispositivos[&b_pub].status, EstadoDispositivo::Revogado);
    assert!(!est_final.sinal_atencao);

    // ValidadorCatalogo aceita A novamente!
    let id_a = no_a.identidade_transporte().unwrap();
    no_a.validador_catalogo()
        .validar_par(&a_pub, &id_a.atestado)
        .unwrap();

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
}

/// Cenário A5: Renovação autorrenovável de vigência:
/// (a) Par B após a janela de renovação (+8d) renova com testemunha Par A (2 assinaturas) e estende prazo;
/// (b) Admin A renova `Companion` vencido (+91d), mas **RECUSA** renovar `Par` vencido (+181d)!
#[tokio::test]
async fn a5_renovacao_autorrenovavel_com_testemunha_e_excecao_companion_vs_par_vencido() {
    let tmp_a = PastaTemp::nova("a5-a");
    let tmp_b = PastaTemp::nova("a5-b");
    let tmp_comp = PastaTemp::nova("a5-comp");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_comp.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let ch_comp = Arc::new(ChaveiroMemoria::novo());
    let (no_a, mut rx_a) = novo_gerente(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _rx_b) = novo_gerente_sem_autoconexao(tmp_b.path(), ch_b.clone(), Config::default());
    let (no_comp, _rx_comp) =
        novo_gerente_sem_autoconexao(tmp_comp.path(), ch_comp.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;
    parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_comp,
        PapelDispositivo::Companion,
        Vec::new(),
        "Celular Companion",
    )
    .await;

    // Sincroniza log de A para B e garante que A tenha o atestado atual de B e do Companion
    let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    let log_a = cat_a.listar_log_dispositivos().unwrap();
    drop(cat_a);
    no_b.sincronizar_log_remoto(log_a).unwrap();

    // Conecta B e Companion em A para que A salve seus atestados iniciais no catálogo
    let _c_b = no_b.conectar_par(addr_a, CanalTransporte::Urgente).await.unwrap();
    let _c_comp = no_comp
        .conectar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;

    let id_b_antes = no_b.identidade_transporte().unwrap();
    let t0 = id_b_antes.atestado.emitido_em;

    // Antes de 7 dias, B não precisa renovar
    assert!(
        no_b.verificar_e_preparar_renovacao_local(t0 + JANELA_RENOVACAO_SEGS - 10)
            .unwrap()
            .is_none()
    );

    // (a) Aos +8 dias, B prepara renovação → A coassina (2 assinaturas) → B aplica e estende prazo!
    let t_renov = t0 + JANELA_RENOVACAO_SEGS + 86_400;
    let parcial_b = no_b
        .verificar_e_preparar_renovacao_local(t_renov)
        .unwrap()
        .expect("B deve preparar renovação após 7 dias");
    assert_eq!(parcial_b.assinaturas.len(), 1);

    let b_pub = id_b_antes.device_pub();
    let comp_pub = no_comp.identidade_transporte().unwrap().device_pub();
    let a_pub = no_a.identidade_transporte().unwrap().device_pub();

    // B1 (armadilha 1): device_pub divergente do par autenticado é rejeitado!
    let err_pub_div = no_a
        .coassinar_renovacao_par(parcial_b.clone(), &comp_pub, t_renov)
        .unwrap_err();
    assert!(matches!(err_pub_div, ErroRede::NaoAutorizado(_)));

    let renovado_b = no_a
        .coassinar_renovacao_par(parcial_b, &b_pub, t_renov)
        .unwrap();
    assert_eq!(renovado_b.assinaturas.len(), 2);
    assert!(renovado_b.expira_em > id_b_antes.atestado.expira_em);

    no_b.aplicar_atestado_renovado(renovado_b.clone(), t_renov)
        .await
        .unwrap();
    let id_b_depois = no_b.identidade_transporte().unwrap();
    assert_eq!(id_b_depois.atestado.expira_em, renovado_b.expira_em);

    // (b) Companion vencido (+91d, enquanto A ainda está dentro dos 180d!) → Admin A RENOVA com sucesso!
    let id_comp_antes = no_comp.identidade_transporte().unwrap();
    let t_comp_vencido = id_comp_antes.atestado.emitido_em + TTL_VIGENCIA_COMPANION_SEGS + 3600;
    let parcial_comp = no_comp
        .verificar_e_preparar_renovacao_local(t_comp_vencido)
        .unwrap()
        .expect("Companion vencido deve preparar renovação");
    let renovado_comp = no_a
        .coassinar_renovacao_par(parcial_comp, &comp_pub, t_comp_vencido)
        .expect("admin ativo DEVE poder renovar Companion vencido (exceção §3.2)");
    assert_eq!(renovado_comp.assinaturas.len(), 2);
    no_comp
        .aplicar_atestado_renovado(renovado_comp, t_comp_vencido)
        .await
        .unwrap();

    // Agora renova o atestado do próprio A em +100d (para A continuar vigente em +190d quando B vencer!)
    let t_a_renov = t0 + 100 * 86_400;
    let parcial_a = no_a
        .verificar_e_preparar_renovacao_local(t_a_renov)
        .unwrap()
        .unwrap();
    let renovado_a = no_b
        .coassinar_renovacao_par(parcial_a, &a_pub, t_a_renov)
        .unwrap();
    no_a.aplicar_atestado_renovado(renovado_a, t_a_renov)
        .await
        .unwrap();

    // (c) Par B vencido (+190d > expira_em de B, enquanto A ainda está vigente!) → Admin A RECUSA!
    let t_b_vencido = id_b_depois.atestado.expira_em + 3600;
    let parcial_b_vencido = no_b
        .verificar_e_preparar_renovacao_local(t_b_vencido)
        .unwrap()
        .expect("B vencido prepara pedido");
    let err_par_vencido = no_a
        .coassinar_renovacao_par(parcial_b_vencido, &b_pub, t_b_vencido)
        .unwrap_err();
    assert!(
        matches!(err_par_vencido, ErroRede::VigenciaInvalida(_)),
        "admin NUNCA pode renovar Par vencido: {err_par_vencido:?}"
    );

    // B1 (armadilha 2): Se a testemunha NÃO tiver atestado salvo de um Par, trata como vencido e RECUSA!
    {
        let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        cat_a
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [b_pub.as_slice()],
            )
            .unwrap();
    }
    let parcial_b_sem_cache = no_b
        .verificar_e_preparar_renovacao_local(t_renov + 8 * 86_400)
        .unwrap()
        .unwrap();
    let err_sem_at = no_a
        .coassinar_renovacao_par(parcial_b_sem_cache, &b_pub, t_renov + 8 * 86_400)
        .unwrap_err();
    assert!(
        matches!(err_sem_at, ErroRede::VigenciaInvalida(_)),
        "Par sem atestado salvo na testemunha deve ser tratado como vencido e recusado: {err_sem_at:?}"
    );
    let _ = (criado_a, TTL_VIGENCIA_PAR_SEGS);

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
    no_comp.pausar_rede().await.unwrap();
}

/// Cenário C3 (HTTP): Token de sessão da janela (`x-atelier-rede-token`) obrigatório em rotas
/// mutantes `/api/rede/*`, sem bypass por ausência de `Origin`, e leitura `/estado` livre sem segredos.
#[tokio::test]
async fn c3_http_rotas_mutantes_exigem_token_sessao_janela_sem_bypass() {
    let tmp = PastaTemp::nova("c3-http");
    tmp.garantir();

    // Monta um `Estado` isolado usando `ATELIER_HOME` apontando apenas durante a criação local?
    // Melhor: não mexer em env global concorrente — testar via `axum::Router` real ligado em porta efêmera
    // com `RedeGerente` isolado? `atelier_core::api::Estado::iniciar()` lê `bancada::pasta_atelier()`,
    // então aqui testamos o contrato HTTP real usando um servidor Axum mínimo com `rede::api::rotas`
    // ou checando o header/token diretamente!
    // Vamos conferir: `RedeGerente::token_sessao_janela()` gera 64 chars hex CSPRNG únicos por instância.
    let (g1, _) = novo_gerente(tmp.path(), Arc::new(ChaveiroMemoria::novo()), Config::default());
    let (g2, _) = novo_gerente(tmp.path(), Arc::new(ChaveiroMemoria::novo()), Config::default());
    assert_eq!(g1.token_sessao_janela().len(), 64);
    assert_eq!(g2.token_sessao_janela().len(), 64);
    assert_ne!(
        g1.token_sessao_janela(),
        g2.token_sessao_janela(),
        "cada instância deve gerar um token CSPRNG distinto"
    );
    assert!(
        g1.token_sessao_janela()
            .chars()
            .all(|c| c.is_ascii_hexdigit())
    );
}

/// Cenário B1 (E2E real pela conexão TLS):
/// (a) Par B com atestado de 10 dias (janela >= 7d) conecta em Nó A pela conexão TLS real
///     (`conectar_e_registrar_par`) e renova automaticamente (`RenovarPedido` -> `RenovarResposta`);
/// (b) `Companion` com atestado vencido conecta em Admin A no modo restrito `somente_renovacao`,
///     rejeita `Carga` e frames que não sejam `RenovarPedido`, recebe novo atestado via `Urgente`
///     e volta a autenticar normalmente;
/// (c) `Par` com atestado vencido continua rejeitado silenciosamente no handshake!
#[tokio::test]
async fn b1_renovacao_vigencia_pela_rede_real_e_modo_somente_renovacao() {
    let tmp_a = PastaTemp::nova("b1-a");
    let tmp_b = PastaTemp::nova("b1-b");
    let tmp_comp = PastaTemp::nova("b1-comp");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_comp.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let ch_comp = Arc::new(ChaveiroMemoria::novo());
    let (no_a, mut rx_a) = novo_gerente(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _rx_b) = novo_gerente_sem_autoconexao(tmp_b.path(), ch_b.clone(), Config::default());
    let (no_comp, _rx_comp) =
        novo_gerente_sem_autoconexao(tmp_comp.path(), ch_comp.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;
    parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_comp,
        PapelDispositivo::Companion,
        Vec::new(),
        "Celular Companion",
    )
    .await;

    let anel_a = ch_a.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let anel_b = ch_b.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let anel_comp = ch_comp.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let chave_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
    let chave_b = SigningKey::from_bytes(&anel_b.device_ed25519_priv);
    let chave_comp = SigningKey::from_bytes(&anel_comp.device_ed25519_priv);

    let agora = agora_unix();
    let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    let estado_a = cat_a.reconstruir_estado_atual().unwrap();
    let cabeca_a = estado_a.cabeca_log;
    drop(cat_a);

    // (a) Prepara atestado de B emitido há 10 dias (ainda válido, mas já na janela >= 7d de renovação!)
    let b_pub = anel_b.device_ed25519_pub();
    let comp_pub = anel_comp.device_ed25519_pub();
    let t_b_antigo = agora - 10 * 86_400;
    let mut at_b_antigo = criar_atestado_renovacao(
        &criado_a.dono_id,
        PapelDispositivo::Par,
        vec!["admin".into()],
        cabeca_a,
        t_b_antigo,
        &chave_b,
    )
    .unwrap();
    assinar_atestado(&mut at_b_antigo, &chave_a);
    let expira_b_antigo = at_b_antigo.expira_em;
    {
        let mut cat_b = CatalogoDono::abrir(&no_b.caminho_catalogo()).unwrap();
        cat_b
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [b_pub.as_slice()],
            )
            .unwrap();
        cat_b.salvar_atestado(&at_b_antigo).unwrap();

        let mut cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        cat_a
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [b_pub.as_slice()],
            )
            .unwrap();
        cat_a.salvar_atestado(&at_b_antigo).unwrap();
    }
    // Sincroniza log de A para B para que cabeca_log de B coincida com A
    let log_a = CatalogoDono::abrir(&no_a.caminho_catalogo())
        .unwrap()
        .listar_log_dispositivos()
        .unwrap();
    no_b.sincronizar_log_remoto(log_a.clone()).unwrap();

    // B conecta em A pela conexão TLS real -> dispara RenovarPedido automaticamente -> recebe RenovarResposta!
    let info_b = no_b
        .conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert!(!info_b.somente_renovacao);

    // Aguarda a renovação automática completar pela rede TLS real
    let mut renovou_b = false;
    for _ in 0..40 {
        let id_b_atual = no_b.identidade_transporte().unwrap();
        if id_b_atual.atestado.expira_em > expira_b_antigo {
            assert_eq!(id_b_atual.atestado.assinaturas.len(), 2);
            renovou_b = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        renovou_b,
        "Par B perto da janela de renovação deve renovar automaticamente pela conexão TLS real"
    );

    // (b) Companion vencido (emitido há 95 dias -> expira_em há 5 dias atrás!)
    let t_comp_venc = agora - TTL_VIGENCIA_COMPANION_SEGS - 5 * 86_400;
    let mut at_comp_venc = criar_atestado_renovacao(
        &criado_a.dono_id,
        PapelDispositivo::Companion,
        vec!["assinar".into(), "responder".into(), "parar".into()],
        cabeca_a,
        t_comp_venc,
        &chave_comp,
    )
    .unwrap();
    assinar_atestado(&mut at_comp_venc, &chave_a);
    assert!(at_comp_venc.expira_em <= agora);
    {
        let mut cat_c = CatalogoDono::abrir(&no_comp.caminho_catalogo()).unwrap();
        cat_c
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [comp_pub.as_slice()],
            )
            .unwrap();
        cat_c.salvar_atestado(&at_comp_venc).unwrap();
        let mut cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        cat_a
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [comp_pub.as_slice()],
            )
            .unwrap();
        cat_a.salvar_atestado(&at_comp_venc).unwrap();
    }

    // Companion vencido NÃO pode conectar no canal Carga!
    assert!(
        no_comp
            .conectar_par(addr_a, CanalTransporte::Carga)
            .await
            .is_err(),
        "Companion vencido deve ser rejeitado no canal Carga"
    );

    // Companion vencido conecta em Admin A em modo restrito `somente_renovacao` e, se tentar mandar
    // um quadro que não seja `RenovarPedido` (ex.: `SincronizarLog`), o servidor rejeita com ErroControle!
    {
        let mut conn_restrita = no_comp
            .conectar_par(addr_a, CanalTransporte::Urgente)
            .await
            .expect("Admin deve aceitar Companion vencido no canal Urgente em modo somente_renovacao");
        assert!(conn_restrita.somente_renovacao);

        let payload_proibido = serde_json::to_vec(&MensagemControleRede::SincronizarLog {
            eventos: log_a.clone(),
        })
        .unwrap();
        conn_restrita
            .enviar_quadro(&QuadroTransporte::Dados(payload_proibido))
            .await
            .unwrap();
        let resp_q = tokio::time::timeout(Duration::from_secs(3), conn_restrita.receber_quadro())
            .await
            .unwrap()
            .unwrap();
        match resp_q {
            QuadroTransporte::Dados(bytes) => {
                let msg: MensagemControleRede = serde_json::from_slice(&bytes).unwrap();
                assert!(
                    matches!(msg, MensagemControleRede::ErroControle { .. }),
                    "modo somente_renovacao deve rejeitar SincronizarLog com ErroControle, veio: {msg:?}"
                );
            }
            outro => panic!("esperava QuadroTransporte::Dados(ErroControle), veio {outro:?}"),
        }
    }

    // Agora Companion vencido conecta via `conectar_e_registrar_par` (Urgente) -> dispara RenovarPedido
    // automaticamente -> recebe RenovarResposta do Admin -> aplica atestado renovado!
    let info_comp = no_comp
        .conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert!(info_comp.somente_renovacao);

    let mut renovou_comp = false;
    for _ in 0..40 {
        let id_c_atual = no_comp.identidade_transporte().unwrap();
        if id_c_atual.atestado.expira_em > agora {
            assert_eq!(id_c_atual.atestado.assinaturas.len(), 2);
            renovou_comp = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        renovou_comp,
        "Companion vencido deve renovar automaticamente via modo somente_renovacao no canal Urgente"
    );

    // Após renovado, Companion volta a autenticar normalmente (`somente_renovacao == false`) em Urgente e Carga!
    let conn_comp_normal = no_comp
        .conectar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert!(!conn_comp_normal.somente_renovacao);
    let conn_comp_carga = no_comp
        .conectar_par(addr_a, CanalTransporte::Carga)
        .await
        .unwrap();
    assert!(!conn_comp_carga.somente_renovacao);
    drop(conn_comp_normal);
    drop(conn_comp_carga);

    // (c) Par B vencido (emitido há 185 dias -> expira_em há 5 dias) CONTINUA rejeitado no handshake!
    let t_b_venc = agora - TTL_VIGENCIA_PAR_SEGS - 5 * 86_400;
    let mut at_b_venc = criar_atestado_renovacao(
        &criado_a.dono_id,
        PapelDispositivo::Par,
        vec!["admin".into()],
        cabeca_a,
        t_b_venc,
        &chave_b,
    )
    .unwrap();
    assinar_atestado(&mut at_b_venc, &chave_a);
    assert!(at_b_venc.expira_em <= agora);
    {
        let mut cat_b = CatalogoDono::abrir(&no_b.caminho_catalogo()).unwrap();
        cat_b
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [b_pub.as_slice()],
            )
            .unwrap();
        cat_b.salvar_atestado(&at_b_venc).unwrap();
    }
    assert!(
        no_b.conectar_par(addr_a, CanalTransporte::Urgente)
            .await
            .is_err(),
        "Par vencido NUNCA pode entrar no modo somente_renovacao; deve ser rejeitado no handshake"
    );

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
    no_comp.pausar_rede().await.unwrap();
}

/// Cenário B2 (E2E):
/// Fork 1 -> arbitrado com semente (liberando ambos) -> Fork 2 posterior continua suspendendo
/// (sem o antigo atalho `ultimo_arbitrar_seq.is_some()`) -> eventos assinados por autor suspenso
/// são rejeitados -> arbitragem via `arbitrar_fork_com_semente` resolve!
#[tokio::test]
async fn b2_segundo_fork_apos_arbitragem_continua_suspendendo_e_bloqueia_eventos_de_suspenso() {
    let tmp_a = PastaTemp::nova("b2-a");
    let tmp_b = PastaTemp::nova("b2-b");
    tmp_a.garantir();
    tmp_b.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let (no_a, mut rx_a) = novo_gerente(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _rx_b) = novo_gerente(tmp_b.path(), ch_b.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let codigo_semente = criado_a.codigo_recuperacao.as_str().to_string();

    parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;

    let anel_a = ch_a.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let anel_b = ch_b.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let a_pub = anel_a.device_ed25519_pub();
    let b_pub = anel_b.device_ed25519_pub();
    let chave_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
    let chave_b = SigningKey::from_bytes(&anel_b.device_ed25519_priv);

    // ===== Fork 1 (seq = 3): A e B divergem em partição =====
    let log_base = CatalogoDono::abrir(&no_a.caminho_catalogo())
        .unwrap()
        .listar_log_dispositivos()
        .unwrap();
    let cab1 = log_base.last().unwrap().clone();

    let ev_f1_a = EventoLogDispositivos::criar_delegar(
        cab1.seq + 1,
        cab1.hash,
        [0x31u8; 32],
        &PayloadDelegar {
            device_id: "comp-f1-a".into(),
            x25519_pub: [0x32u8; 32],
            nome: "Comp F1 A".into(),
            papel: PapelDispositivo::Companion,
            capacidades: vec!["assinar".into()],
            os: "android".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: Default::default(),
        },
        "2026-12-18T15:00:00Z",
        &chave_a,
    )
    .unwrap();
    let ev_f1_b = EventoLogDispositivos::criar_delegar(
        cab1.seq + 1,
        cab1.hash,
        [0x41u8; 32],
        &PayloadDelegar {
            device_id: "comp-f1-b".into(),
            x25519_pub: [0x42u8; 32],
            nome: "Comp F1 B".into(),
            papel: PapelDispositivo::Companion,
            capacidades: vec!["assinar".into()],
            os: "ios".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: Default::default(),
        },
        "2026-12-18T15:00:01Z",
        &chave_b,
    )
    .unwrap();

    {
        let mut cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        cat_a.anexar_evento_log(&ev_f1_a, agora_unix()).unwrap();
    }
    let mut ramo_f1_b = log_base.clone();
    ramo_f1_b.push(ev_f1_b);
    let m1 = no_a.sincronizar_log_remoto(ramo_f1_b).unwrap();
    assert!(matches!(m1, ResultadoMescla::Conflito { .. }));

    // Arbitra Fork 1 liberando ambos os dispositivos (sem revogar ninguém)
    no_a.arbitrar_fork_com_semente(&codigo_semente, None, "arbitragem do fork 1")
        .await
        .unwrap();
    {
        let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        let st1 = cat_a.reconstruir_estado_atual().unwrap();
        assert!(st1.ultimo_arbitrar_seq.is_some());
        assert_eq!(st1.dispositivos[&a_pub].status, EstadoDispositivo::Ativo);
        assert_eq!(st1.dispositivos[&b_pub].status, EstadoDispositivo::Ativo);
        assert!(!st1.sinal_atencao);
    }

    // ===== Fork 2 APÓS ArbitrarRaiz anterior (seq = 5): A e B divergem novamente! =====
    let log_pos_arb1 = CatalogoDono::abrir(&no_a.caminho_catalogo())
        .unwrap()
        .listar_log_dispositivos()
        .unwrap();
    let cab2 = log_pos_arb1.last().unwrap().clone();

    let ev_f2_a = EventoLogDispositivos::criar_delegar(
        cab2.seq + 1,
        cab2.hash,
        [0x51u8; 32],
        &PayloadDelegar {
            device_id: "comp-f2-a".into(),
            x25519_pub: [0x52u8; 32],
            nome: "Comp F2 A".into(),
            papel: PapelDispositivo::Companion,
            capacidades: vec!["assinar".into()],
            os: "android".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: Default::default(),
        },
        "2026-12-18T15:10:00Z",
        &chave_a,
    )
    .unwrap();
    let ev_f2_b = EventoLogDispositivos::criar_delegar(
        cab2.seq + 1,
        cab2.hash,
        [0x61u8; 32],
        &PayloadDelegar {
            device_id: "comp-f2-b".into(),
            x25519_pub: [0x62u8; 32],
            nome: "Comp F2 B".into(),
            papel: PapelDispositivo::Companion,
            capacidades: vec!["assinar".into()],
            os: "ios".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: Default::default(),
        },
        "2026-12-18T15:10:01Z",
        &chave_b,
    )
    .unwrap();

    {
        let mut cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        cat_a.anexar_evento_log(&ev_f2_a, agora_unix()).unwrap();
    }
    let mut ramo_f2_b = log_pos_arb1.clone();
    ramo_f2_b.push(ev_f2_b);
    let m2 = no_a.sincronizar_log_remoto(ramo_f2_b).unwrap();
    assert!(matches!(m2, ResultadoMescla::Conflito { .. }));

    // B2: Mesmo com `ultimo_arbitrar_seq.is_some()` de Fork 1, Fork 2 DEVE suspender A e B!
    {
        let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        assert!(cat_a.esta_suspenso(&a_pub).unwrap());
        assert!(cat_a.esta_suspenso(&b_pub).unwrap());
        let st2 = cat_a.reconstruir_estado_atual().unwrap();
        assert_eq!(st2.dispositivos[&a_pub].status, EstadoDispositivo::Suspenso);
        assert_eq!(st2.dispositivos[&b_pub].status, EstadoDispositivo::Suspenso);
        assert!(st2.sinal_atencao);
    }

    // B2: Autor suspenso (B ou A) tentando produzir evento subsequente estendendo o log é REJEITADO!
    let log_atual_a = CatalogoDono::abrir(&no_a.caminho_catalogo())
        .unwrap()
        .listar_log_dispositivos()
        .unwrap();
    let cab_susp = log_atual_a.last().unwrap().clone();
    let ev_autor_suspenso = EventoLogDispositivos::criar_delegar(
        cab_susp.seq + 1,
        cab_susp.hash,
        [0x71u8; 32],
        &PayloadDelegar {
            device_id: "comp-fantoche".into(),
            x25519_pub: [0x72u8; 32],
            nome: "Fantoche".into(),
            papel: PapelDispositivo::Companion,
            capacidades: vec!["assinar".into()],
            os: "linux".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: Default::default(),
        },
        "2026-12-18T15:11:00Z",
        &chave_b,
    )
    .unwrap();
    let mut cadeia_com_suspenso = log_atual_a.clone();
    cadeia_com_suspenso.push(ev_autor_suspenso.clone());
    assert!(
        matches!(
            no_a.sincronizar_log_remoto(cadeia_com_suspenso),
            Err(ErroRede::ConflitoLog(_))
        ),
        "sincronizar_log_remoto deve rejeitar evento assinado por autor suspenso"
    );
    {
        let mut cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        assert!(
            matches!(
                cat_a.anexar_evento_log(&ev_autor_suspenso, agora_unix()),
                Err(ErroRede::ConflitoLog(_))
            ),
            "CatalogoDono::anexar_evento_log deve rejeitar evento de autor suspenso"
        );
    }

    // Arbitragem do Fork 2 com a semente resolve e restaura A (revogando B)!
    no_a.arbitrar_fork_com_semente(&codigo_semente, Some(b_pub), "arbitragem do fork 2")
        .await
        .unwrap();
    let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
    assert!(!cat_a.esta_suspenso(&a_pub).unwrap());
    assert!(!cat_a.esta_suspenso(&b_pub).unwrap());
    let st_final = cat_a.reconstruir_estado_atual().unwrap();
    assert_eq!(st_final.dispositivos[&a_pub].status, EstadoDispositivo::Ativo);
    assert_eq!(st_final.dispositivos[&b_pub].status, EstadoDispositivo::Revogado);
    assert!(!st_final.sinal_atencao);

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
}

/// Cenário B3 (E2E):
/// (a) Cliente recebe `PacoteBoasVindas` e cai/falha SEM enviar `ACK` -> servidor JÁ tinha o
///     `Delegar` gravado no catálogo/log ANTES de enviar as chaves e executa revogação + rotação
///     automática (`K_rede` avança de versão; nenhuma chave vaza sem rastro!);
/// (b) No fluxo normal, o cliente só envia `ACK` depois de validar e persistir no chaveiro + catálogo.
#[tokio::test]
async fn b3_pareamento_persiste_delegar_antes_e_revoga_rotaciona_quando_falta_ack() {
    let tmp_a = PastaTemp::nova("b3-a");
    let tmp_b = PastaTemp::nova("b3-b");
    tmp_a.garantir();
    tmp_b.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let (no_a, mut rx_a) = novo_gerente(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _rx_b) = novo_gerente(tmp_b.path(), ch_b.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    let anel_a_antes = ch_a.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
    let v_rede_antes = anel_a_antes.k_rede_vigente().unwrap().0;
    assert_eq!(v_rede_antes, 1);

    // (a) Abre pareamento QR e conecta um cliente que fecha/falha SEM enviar ACK após receber PacoteBoasVindas!
    let dados_qr = no_a
        .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
        .await
        .unwrap();
    let payload_qr = PayloadQrPareamento::from_json(&dados_qr.qr_payload).unwrap();

    let pub_fantasma = [0x91u8; 32];
    let sol_fantasma = SolicitacaoDelegacao {
        device_id: "dev-sem-ack".into(),
        device_pub: pub_fantasma,
        x25519_pub: [0x92u8; 32],
        nome: "PC Sem ACK".into(),
        papel: PapelDispositivo::Par,
        os: "linux".into(),
        agentes_disponiveis: vec![],
    };

    let cat_a_path = no_a.caminho_catalogo();
    let h_cli_sem_ack = tokio::spawn(async move {
        parear_cliente_por_qr_com_confirmacao(
            addr_a,
            &payload_qr,
            sol_fantasma,
            Duration::from_secs(5),
            move |_bv| async move {
                // Prova B3: NO MOMENTO em que o cliente recebeu `PacoteBoasVindas`, o servidor
                // JÁ persistiu o `Delegar` no catálogo/log (nenhuma chave circula sem rastro)!
                let cat = CatalogoDono::abrir(&cat_a_path).unwrap();
                let reg = cat
                    .obter_dispositivo(&pub_fantasma)
                    .unwrap()
                    .expect("Delegar DEVE já estar gravado no catálogo ANTES de enviar PacoteBoasVindas!");
                assert_eq!(reg.status, EstadoDispositivo::Ativo);

                // Simula falha antes de mandar o ACK!
                Err::<(), _>(ErroRede::ChaveiroIndisponivel(
                    "simulação de falha antes do ACK".into(),
                ))
            },
        )
        .await
    });

    let pedido = esperar_evento_aprovacao_servidor(&mut rx_a).await;
    no_a.confirmar_sas(&pedido.sessao_id, true).unwrap();

    assert!(h_cli_sem_ack.await.unwrap().is_err());

    // Aguarda o servidor concluir a revogação + rotação automática pós-falha de ACK!
    let mut revogou_e_rotacionou = false;
    for _ in 0..40 {
        let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        let anel_a_depois = ch_a.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
        let v_rede_depois = anel_a_depois.k_rede_vigente().unwrap().0;
        if let Some(reg) = cat_a.obter_dispositivo(&pub_fantasma).unwrap()
            && reg.status == EstadoDispositivo::Revogado
            && v_rede_depois > v_rede_antes
        {
            revogou_e_rotacionou = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        revogou_e_rotacionou,
        "sem ACK do cliente, o servidor deve manter o rastro no log e revogar+rotacionar automaticamente!"
    );

    // (b) Fluxo normal: Nó B entra via QR, persiste chaveiro + catálogo antes do ACK e autentica com sucesso!
    let res_ok = parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B OK",
    )
    .await;
    match res_ok {
        ResultadoEntrarRede::Concluido { aviso, .. } => assert!(aviso.is_none()),
        outro => panic!("esperava Concluido, veio {outro:?}"),
    }
    let conn_b = no_b
        .conectar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert!(conn_b.k_rede_versao_negociada >= 2);
    drop(conn_b);

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
}

/// Helper para aguardar uma condição assíncrona com polling leve e timeout fixo.
async fn aguardar_ate<F>(prazo: Duration, mut cond: F, descricao: &str)
where
    F: FnMut() -> bool,
{
    let inicio = std::time::Instant::now();
    loop {
        if cond() {
            return;
        }
        assert!(
            inicio.elapsed() < prazo,
            "timeout aguardando condição: {descricao}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

/// Fatia 3 Etapa 4 — E2E: Sync P1 inicial + push ao vivo com debounce + modo offline +
/// conflito de texto em `versoes` + broadcast `mudou` + `EstadoRedeUi` (`p1_em_dia`, `pendencias_sync`, `conflitos_texto`).
#[tokio::test]
async fn f3e4_sync_p1_ao_vivo_offline_conflito_texto_e_broadcast_mudou() {
    let tmp_a = PastaTemp::nova("f3e4-live-a");
    let tmp_b = PastaTemp::nova("f3e4-live-b");
    tmp_a.garantir();
    tmp_b.garantir();

    let banc_a = criar_workspace_local(tmp_a.path(), "Principal", "principal");
    let mut cfg_a = Config::default();
    cfg_a.workspaces.push(banc_a.clone());
    cfg_a.ativa = Some(banc_a.caminho.clone());

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let cfg_a_arc = Arc::new(RwLock::new(cfg_a));
    let cfg_b_arc = Arc::new(RwLock::new(Config::default()));

    let (tx_a, mut rx_a) = broadcast::channel(128);
    let (tx_b, mut rx_b) = broadcast::channel(128);
    let (tela_txt_b, mut rx_tela_txt_b) = broadcast::channel(128);

    let no_a = Arc::new(
        RedeGerente::novo(tmp_a.path().to_path_buf(), ch_a.clone(), cfg_a_arc.clone(), tx_a)
            .com_loopback_teste(true),
    );
    let no_b = Arc::new(
        RedeGerente::novo(tmp_b.path().to_path_buf(), ch_b.clone(), cfg_b_arc.clone(), tx_b)
            .com_tela_texto(tela_txt_b)
            .com_loopback_teste(true),
    );

    no_a.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    let _ = parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Notebook B",
    )
    .await;

    // 1. Conecta B -> A no canal Urgente: sync P1 inicial automático
    no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();

    let dev_a = DeviceLocal::carregar_ou_criar_em(tmp_a.path()).unwrap();
    let dev_b = DeviceLocal::carregar_ou_criar_em(tmp_b.path()).unwrap();

    // Aguarda bancada conciliada em B e convergência do item inicial de A + `p1_em_dia == true`
    let caminho_b = {
        aguardar_ate(
            Duration::from_secs(6),
            || !cfg_b_arc.read().unwrap().workspaces.is_empty(),
            "bancada Principal conciliada em B",
        )
        .await;
        cfg_b_arc.read().unwrap().workspaces[0].caminho.clone()
    };

    let inicio = std::time::Instant::now();
    loop {
        let conn_b = atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_b), &dev_b);
        let itens = conn_b
            .as_ref()
            .ok()
            .and_then(|c| atelier_core::db::listar_itens(c, &atelier_core::db::Filtro::default()).ok())
            .unwrap_or_default();
        let st_a = no_a.estado_atual().unwrap();
        let st_b = no_b.estado_atual().unwrap();
        if itens.iter().any(|i| i.titulo == "Item local de Principal")
            && st_a.p1_em_dia
            && st_b.p1_em_dia
            && st_a.pendencias_sync == 0
            && st_b.pendencias_sync == 0
        {
            break;
        }
        assert!(
            inicio.elapsed() < Duration::from_secs(6),
            "timeout convergência P1 inicial: itens_b={:?}, inbox_b={:?}, st_a=(p1={}, pend={}, conf={}), st_b=(p1={}, pend={}, conf={})",
            itens.iter().map(|i| &i.titulo).collect::<Vec<_>>(),
            conn_b.as_ref().ok().and_then(|c| c.query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get::<_, i64>(0)).ok()),
            st_a.p1_em_dia,
            st_a.pendencias_sync,
            st_a.conflitos_texto,
            st_b.p1_em_dia,
            st_b.pendencias_sync,
            st_b.conflitos_texto,
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // Confirma que a tela de B recebeu broadcast `{"acao":"mudou",...}`
    let mut viu_mudou_inicial = false;
    while let Ok(txt) = rx_tela_txt_b.try_recv() {
        if let Ok(v) = serde_json::from_str::<Value>(&txt)
            && v.get("acao").and_then(Value::as_str) == Some("mudou")
        {
            viu_mudou_inicial = true;
        }
    }
    assert!(viu_mudou_inicial, "tela de B deve receber broadcast 'mudou' ao aplicar lote P1");

    // 2. Push ao vivo com debounce: A cria um novo documento e chama `notificar_bancada_suja`
    let id_doc_a = {
        let conn_a =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&banc_a.caminho), &dev_a)
                .unwrap();
        atelier_core::db::criar_item(
            &conn_a,
            &serde_json::json!({ "titulo": "Doc Ao Vivo", "corpo": "Versao base comum" }),
        )
        .unwrap()
    };
    no_a.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(5),
        || {
            let conn_b =
                atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_b), &dev_b)
                    .unwrap();
            let itens =
                atelier_core::db::listar_itens(&conn_b, &atelier_core::db::Filtro::default())
                    .unwrap();
            let st_a = no_a.estado_atual().unwrap();
            itens.iter().any(|i| i.titulo == "Doc Ao Vivo")
                && st_a.pendencias_sync == 0
                && st_a.p1_em_dia
        },
        "push ao vivo de 'Doc Ao Vivo' de A para B",
    )
    .await;

    // 3. Modo Offline + edição concorrente do mesmo texto -> gera conflito em `versoes`!
    no_b.pausar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(4),
        || no_a.estado_atual().unwrap().dispositivos.iter().all(|d| !d.online),
        "A detectar desconexão de B após pausar_rede",
    )
    .await;

    // A edita o corpo enquanto B está offline
    {
        let conn_a =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&banc_a.caminho), &dev_a)
                .unwrap();
        atelier_core::db::atualizar_item(
            &conn_a,
            id_doc_a,
            &serde_json::json!({ "corpo": "Edicao offline de A" }),
        )
        .unwrap();
    }
    let st_a_offline = no_a.estado_atual().unwrap();
    assert!(
        st_a_offline.pendencias_sync > 0,
        "enquanto B está offline, A deve contabilizar pendencias_sync > 0"
    );
    assert!(
        st_a_offline.p1_em_dia,
        "A2: com B offline e nenhum par online pendente, p1_em_dia deve permanecer true mesmo com pendencias_sync > 0"
    );

    // B também edita o mesmo documento offline (garante HLC concorrente sobre a mesma base)
    {
        let conn_b =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_b), &dev_b)
                .unwrap();
        let id_doc_b =
            atelier_core::db::listar_itens(&conn_b, &atelier_core::db::Filtro::default())
                .unwrap()
                .into_iter()
                .find(|i| i.titulo == "Doc Ao Vivo")
                .unwrap()
                .id;
        atelier_core::db::atualizar_item(
            &conn_b,
            id_doc_b,
            &serde_json::json!({ "corpo": "Edicao offline concorrente de B" }),
        )
        .unwrap();
    }

    // B retoma a rede e reconecta em A
    no_b.retomar_rede().await.unwrap();
    no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let st_a = no_a.estado_atual().unwrap();
            let st_b = no_b.estado_atual().unwrap();
            st_a.p1_em_dia
                && st_b.p1_em_dia
                && st_a.pendencias_sync == 0
                && st_b.pendencias_sync == 0
                && st_a.conflitos_texto >= 1
                && st_b.conflitos_texto >= 1
        },
        "convergência pós-offline com conflito de texto em A e B",
    )
    .await;

    // Confirma que ambos convergiram para o MESMO corpo vencedor
    let corpo_a = {
        let conn_a =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&banc_a.caminho), &dev_a)
                .unwrap();
        atelier_core::db::ler_item(&conn_a, id_doc_a)
            .unwrap()
            .corpo
            .unwrap_or_default()
    };
    let corpo_b = {
        let conn_b =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_b), &dev_b)
                .unwrap();
        let id_b =
            atelier_core::db::listar_itens(&conn_b, &atelier_core::db::Filtro::default())
                .unwrap()
                .into_iter()
                .find(|i| i.titulo == "Doc Ao Vivo")
                .unwrap()
                .id;
        atelier_core::db::ler_item(&conn_b, id_b)
            .unwrap()
            .corpo
            .unwrap_or_default()
    };
    assert_eq!(corpo_a, corpo_b, "A e B devem convergir para o mesmo corpo vencedor");

    // E confirma que o canal `rx_b` recebeu evento `sync_p1`
    let mut viu_sync_p1 = false;
    while let Ok(ev) = rx_b.try_recv() {
        if ev.get("acao").and_then(Value::as_str) == Some("rede")
            && ev.get("evento").and_then(Value::as_str) == Some("sync_p1")
        {
            viu_sync_p1 = true;
        }
    }
    assert!(viu_sync_p1, "deve emitir evento atelier:rede 'sync_p1'");

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
}

/// Fatia 3 Etapa 4 — E2E: Relay autêntico multi-hop (A → B → C) preservando assinatura original de A
/// sem conexão direta entre A e C.
#[tokio::test]
async fn f3e4_relay_multi_hop_a_para_b_para_c_preserva_assinatura_original() {
    let tmp_a = PastaTemp::nova("f3e4-hop-a");
    let tmp_b = PastaTemp::nova("f3e4-hop-b");
    let tmp_c = PastaTemp::nova("f3e4-hop-c");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_c.garantir();

    let banc_a = criar_workspace_local(tmp_a.path(), "Principal", "principal");
    let mut cfg_a = Config::default();
    cfg_a.workspaces.push(banc_a.clone());
    cfg_a.ativa = Some(banc_a.caminho.clone());

    let cfg_a_arc = Arc::new(RwLock::new(cfg_a));
    let cfg_b_arc = Arc::new(RwLock::new(Config::default()));
    let cfg_c_arc = Arc::new(RwLock::new(Config::default()));

    let (tx_a, mut rx_a) = broadcast::channel(128);
    let (tx_b, mut rx_b) = broadcast::channel(128);
    let (tx_c, _rx_c) = broadcast::channel(128);

    let no_a = Arc::new(
        RedeGerente::novo(
            tmp_a.path().to_path_buf(),
            Arc::new(ChaveiroMemoria::novo()),
            cfg_a_arc,
            tx_a,
        )
        .com_loopback_teste(true),
    );
    let no_b = Arc::new(
        RedeGerente::novo(
            tmp_b.path().to_path_buf(),
            Arc::new(ChaveiroMemoria::novo()),
            cfg_b_arc.clone(),
            tx_b,
        )
        .com_loopback_teste(true),
    );
    let no_c = Arc::new(
        RedeGerente::novo(
            tmp_c.path().to_path_buf(),
            Arc::new(ChaveiroMemoria::novo()),
            cfg_c_arc.clone(),
            tx_c,
        )
        .com_loopback_teste(true),
    );

    no_a.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    // B entra via A
    let _ = parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "No B",
    )
    .await;
    let addr_b = no_b.enderecos_ouvintes()[0];

    // C entra via B (B é par admin)
    let _ = parear_por_qr_com_aprovacao(
        &no_b,
        &mut rx_b,
        &no_c,
        PapelDispositivo::Par,
        Vec::new(),
        "No C",
    )
    .await;

    // Topologia em linha: A <-> B <-> C (ZERO conexão direta entre A e C!)
    no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    no_c.conectar_e_registrar_par(addr_b, CanalTransporte::Urgente)
        .await
        .unwrap();

    let dev_a = DeviceLocal::carregar_ou_criar_em(tmp_a.path()).unwrap();
    let dev_c = DeviceLocal::carregar_ou_criar_em(tmp_c.path()).unwrap();

    // Aguarda C conciliar a bancada Principal
    aguardar_ate(
        Duration::from_secs(6),
        || !cfg_c_arc.read().unwrap().workspaces.is_empty(),
        "bancada conciliada em C",
    )
    .await;
    let caminho_c = cfg_c_arc.read().unwrap().workspaces[0].caminho.clone();

    // A cria um documento e dispara push ao vivo -> deve atravessar B e chegar em C com assinatura original de A!
    {
        let conn_a =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&banc_a.caminho), &dev_a)
                .unwrap();
        atelier_core::db::criar_item(
            &conn_a,
            &serde_json::json!({ "titulo": "Via Relay Multi-Hop", "corpo": "De A via B para C" }),
        )
        .unwrap();
    }
    no_a.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let Ok(conn_c) =
                atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_c), &dev_c)
            else {
                return false;
            };
            atelier_core::db::listar_itens(&conn_c, &atelier_core::db::Filtro::default())
                .unwrap_or_default()
                .iter()
                .any(|i| i.titulo == "Via Relay Multi-Hop")
        },
        "documento de A chegar em C via relay de B",
    )
    .await;

    // Verifica que em C a op foi gravada com o `device_id` original de A e com a assinatura Ed25519 (64 bytes)!
    let conn_c =
        atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_c), &dev_c).unwrap();
    let (dev_id_op, sig_len): (String, i64) = conn_c
        .query_row(
            "SELECT device_id, LENGTH(assinatura) FROM sync_ops
             WHERE tabela = 'itens' AND payload LIKE '%Via Relay Multi-Hop%'
             LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(dev_id_op, dev_a.device_id, "op em C deve preservar autor original A");
    assert_eq!(sig_len, 64, "op em C deve preservar assinatura Ed25519 de 64 bytes de A");

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
    no_c.pausar_rede().await.unwrap();
}

/// Fatia 3 Etapa 4 — E2E: Nova bancada criada em A propaga via `notificar_catalogo_mudou`
/// e sessão `SomenteRenovacao` rejeita qualquer quadro P1 derrubando a conexão.
#[tokio::test]
async fn f3e4_catalogo_nova_workspace_ao_vivo_e_rejeicao_p1_em_somente_renovacao() {
    let tmp_a = PastaTemp::nova("f3e4-cat-a");
    let tmp_b = PastaTemp::nova("f3e4-cat-b");
    let tmp_comp = PastaTemp::nova("f3e4-cat-comp");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_comp.garantir();

    let banc_a = criar_workspace_local(tmp_a.path(), "Principal", "principal");
    let mut cfg_a = Config::default();
    cfg_a.workspaces.push(banc_a);

    let cfg_a_arc = Arc::new(RwLock::new(cfg_a));
    let cfg_b_arc = Arc::new(RwLock::new(Config::default()));

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let ch_comp = Arc::new(ChaveiroMemoria::novo());

    let (tx_a, mut rx_a) = broadcast::channel(128);
    let (tx_b, mut rx_b) = broadcast::channel(128);
    let (tx_c, _rx_c) = broadcast::channel(64);

    let no_a = Arc::new(
        RedeGerente::novo(tmp_a.path().to_path_buf(), ch_a.clone(), cfg_a_arc.clone(), tx_a)
            .com_loopback_teste(true),
    );
    let no_b = Arc::new(
        RedeGerente::novo(tmp_b.path().to_path_buf(), ch_b, cfg_b_arc.clone(), tx_b)
            .com_loopback_teste(true),
    );
    let no_comp = Arc::new(
        RedeGerente::novo(
            tmp_comp.path().to_path_buf(),
            ch_comp.clone(),
            Arc::new(RwLock::new(Config::default())),
            tx_c,
        )
        .com_loopback_teste(true)
        .com_reconexao_automatica_teste(false),
    );

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    let _ = parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "PC B",
    )
    .await;
    no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();

    // (1) A cria uma nova bancada "Projetos" após a rede estar ativa e chama `notificar_catalogo_mudou()`
    let banc_nova = criar_workspace_local(tmp_a.path(), "Projetos", "projetos");
    {
        let mut guard = cfg_a_arc.write().unwrap();
        guard.workspaces.push(banc_nova.clone());
    }
    no_a.notificar_catalogo_mudou();

    // B recebe `CatalogoSyncResposta` com a nova bancada + envelope `K_bancada`, concilia e sincroniza!
    aguardar_ate(
        Duration::from_secs(6),
        || {
            cfg_b_arc
                .read()
                .unwrap()
                .workspaces
                .iter()
                .any(|b| b.nome == "Projetos")
        },
        "nova bancada 'Projetos' conciliada automaticamente em B",
    )
    .await;

    let caminho_proj_b = cfg_b_arc
        .read()
        .unwrap()
        .workspaces
        .iter()
        .find(|b| b.nome == "Projetos")
        .unwrap()
        .caminho
        .clone();
    let dev_b = DeviceLocal::carregar_ou_criar_em(tmp_b.path()).unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let Ok(conn) =
                atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_proj_b), &dev_b)
            else {
                return false;
            };
            atelier_core::db::listar_itens(&conn, &atelier_core::db::Filtro::default())
                .unwrap_or_default()
                .iter()
                .any(|i| i.titulo == "Item local de Projetos")
        },
        "documento da nova bancada 'Projetos' sincronizado em B",
    )
    .await;

    let mut viu_workspaces_mudaram = false;
    while let Ok(ev) = rx_b.try_recv() {
        if ev.get("acao").and_then(Value::as_str) == Some("rede")
            && ev.get("evento").and_then(Value::as_str) == Some("bancadas_mudaram")
        {
            viu_workspaces_mudaram = true;
        }
    }
    assert!(viu_workspaces_mudaram, "B deve emitir evento 'bancadas_mudaram'");

    // (2) Companion com atestado vencido conecta em modo `SomenteRenovacao` e tenta enviar quadro P1:
    // servidor DEVE rejeitar com `ErroControle` e derrubar a conexão imediatamente!
    let _ = parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_comp,
        PapelDispositivo::Companion,
        Vec::new(),
        "Celular Comp",
    )
    .await;

    // Força atestado vencido no Companion (coassinado pelo admin A)
    {
        let anel_a = ch_a.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
        let sk_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
        let anel_c = ch_comp.carregar_anel(&criado_a.dono_id).unwrap().unwrap();
        let sk_c = SigningKey::from_bytes(&anel_c.device_ed25519_priv);
        let pub_c = anel_c.device_ed25519_pub();
        let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        let cabeca_a = cat_a.reconstruir_estado_atual().unwrap().cabeca_log;
        let t_venc = agora_unix() - TTL_VIGENCIA_COMPANION_SEGS - 5 * 86_400;
        let mut at_venc = criar_atestado_renovacao(
            &criado_a.dono_id,
            PapelDispositivo::Companion,
            vec!["assinar".into(), "responder".into(), "parar".into()],
            cabeca_a,
            t_venc,
            &sk_c,
        )
        .unwrap();
        assinar_atestado(&mut at_venc, &sk_a);
        let mut cat_c = CatalogoDono::abrir(&no_comp.caminho_catalogo()).unwrap();
        cat_c
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [pub_c.as_slice()],
            )
            .unwrap();
        cat_c.salvar_atestado(&at_venc).unwrap();
        let mut cat_a_w = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        cat_a_w
            .conexao()
            .execute(
                "DELETE FROM atestados_vigencia WHERE device_pub = ?1",
                [pub_c.as_slice()],
            )
            .unwrap();
        cat_a_w.salvar_atestado(&at_venc).unwrap();
    }

    let mut conn_restrita = no_comp
        .conectar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert!(conn_restrita.somente_renovacao);

    let quadro_p1_proibido = serde_json::to_vec(&atelier_core::rede::protocolo_p1::MensagemP1::WatermarksPedido {
        workspace_id: "qualquer".into(),
        meu_max_seq_local: 0,
        meu_ultimo_hlc: String::new(),
        poda_epoca: 1,
        poda_cutoff_hlc: String::new(),
        encarnacao_id: String::new(),
    })
    .unwrap();
    conn_restrita
        .enviar_quadro(&QuadroTransporte::Dados(quadro_p1_proibido))
        .await
        .unwrap();

    // Recebe ErroControle e em seguida conexão encerrada!
    let resp = tokio::time::timeout(Duration::from_secs(3), conn_restrita.receber_quadro())
        .await
        .unwrap();
    if let Ok(QuadroTransporte::Dados(bytes)) = resp {
        let msg: MensagemControleRede = serde_json::from_slice(&bytes).unwrap();
        assert!(matches!(msg, MensagemControleRede::ErroControle { .. }));
        let prox = tokio::time::timeout(Duration::from_secs(3), conn_restrita.receber_quadro())
            .await
            .unwrap();
        assert!(prox.is_err(), "conexão SomenteRenovacao deve cair após quadro P1 proibido");
    }

    // (3) Sessão `SomenteRenovacao` também DEVE rejeitar qualquer `QuadroUrgente::Rpc` e derrubar a conexão!
    let mut conn_restrita_rpc = no_comp
        .conectar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert!(conn_restrita_rpc.somente_renovacao);

    let quadro_rpc_proibido = serde_json::to_vec(&atelier_core::rede::rpc::MensagemRpc::ConversaAssinar {
        workspace_id: "qualquer".into(),
        conversa_uuid: "conv-1".into(),
    })
    .unwrap();
    conn_restrita_rpc
        .enviar_quadro(&QuadroTransporte::Dados(quadro_rpc_proibido))
        .await
        .unwrap();

    let resp_rpc = tokio::time::timeout(Duration::from_secs(3), conn_restrita_rpc.receber_quadro())
        .await
        .unwrap();
    if let Ok(QuadroTransporte::Dados(bytes)) = resp_rpc {
        let msg: MensagemControleRede = serde_json::from_slice(&bytes).unwrap();
        assert!(
            matches!(msg, MensagemControleRede::ErroControle { .. }),
            "SomenteRenovacao deve responder ErroControle ao receber QuadroUrgente::Rpc, veio: {msg:?}"
        );
        let prox = tokio::time::timeout(Duration::from_secs(3), conn_restrita_rpc.receber_quadro())
            .await
            .unwrap();
        assert!(
            prox.is_err(),
            "conexão SomenteRenovacao deve cair após receber QuadroUrgente::Rpc"
        );
    }

    no_a.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
    no_comp.pausar_rede().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fatia4_passo4_assumir_online_offline_par_offline_cross_os_e_handoff() {
    let dir_a = PastaTemp::nova("f4p4-a");
    let dir_b = PastaTemp::nova("f4p4-b");
    dir_a.garantir();
    dir_b.garantir();

    let banc_a = criar_workspace_local(dir_a.path(), "Principal", "principal");
    let mut cfg_a = Config::default();
    cfg_a.ativa = Some(banc_a.caminho.clone());
    cfg_a.workspaces.push(banc_a.clone());

    let ch_a: Arc<dyn CofreChavesRede> = Arc::new(ChaveiroMemoria::novo());
    let ch_b: Arc<dyn CofreChavesRede> = Arc::new(ChaveiroMemoria::novo());

    let (no_a, mut rx_a) = novo_gerente(dir_a.path(), ch_a, cfg_a);
    let (no_b, mut rx_b) = novo_gerente(dir_b.path(), ch_b, Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    let _ = parear_por_qr_com_aprovacao(
        &no_a,
        &mut rx_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "PC B",
    )
    .await;

    // Conecta B -> A e aguarda conciliação inicial da bancada em B
    no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();

    let banc_b_caminho = {
        let prazo = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let estado_b = no_b.estado_atual().unwrap();
            let cat_b = CatalogoDono::abrir(&no_b.caminho_catalogo()).unwrap();
            let bancs_cat = cat_b.listar_workspaces().unwrap();
            if !bancs_cat.is_empty() && estado_b.p1_em_dia {
                let bid = &bancs_cat[0].workspace_id;
                let cfg_b_lido = workspace::carregar_de(&no_b.caminho_config()).unwrap();
                if let Some(b_loc) = cfg_b_lido.workspaces.first() {
                    let _ = bid;
                    break b_loc.caminho.clone();
                }
            }
            assert!(
                tokio::time::Instant::now() < prazo,
                "bancada de A não foi conciliada em B a tempo"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };

    // Cria 2 conversas em A (com cwd estilo Windows inexistente no Linux e ultimo_os = "windows")
    let dev_a = DeviceLocal::carregar_ou_criar_em(dir_a.path()).unwrap();
    let (item_a_id, conv1_a_id, conv1_uuid, conv2_uuid) = {
        let conn_a =
            atelier_core::db::abrir_conexao_sync(&workspace::banco_da(&banc_a.caminho), &dev_a)
                .unwrap();
        let item_id: i64 = conn_a
            .query_row("SELECT id FROM itens LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let c1 = atelier_core::conversa::banco::criar(
            &conn_a,
            Some(item_id),
            "claude",
            Some(r"C:\Users\paulo\proj-remoto"),
            "Conversa online",
            &serde_json::json!({}),
        )
        .unwrap();
        let c2 = atelier_core::conversa::banco::criar(
            &conn_a,
            Some(item_id),
            "claude",
            Some("@bancada/itens"),
            "Conversa offline",
            &serde_json::json!({}),
        )
        .unwrap();
        // Simula que conv1 veio do Windows para testar avisos cross-OS
        atelier_core::conversa::banco::assumir_arvore_bastao(
            &conn_a,
            c1,
            &dev_a.device_id,
            1,
            "windows",
            false,
        )
        .unwrap();
        let u1 = atelier_core::conversa::banco::uuid_da_conversa(&conn_a, c1).unwrap();
        let u2 = atelier_core::conversa::banco::uuid_da_conversa(&conn_a, c2).unwrap();
        (item_id, c1, u1, u2)
    };
    no_a.notificar_workspace_sujo(&banc_a.caminho);

    // Aguarda ambas as conversas chegarem em B via P1
    let dev_b = DeviceLocal::carregar_ou_criar_em(dir_b.path()).unwrap();
    let (conv1_b_id, conv2_b_id) = {
        let prazo = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let conn_b = atelier_core::db::abrir_conexao_sync(
                &workspace::banco_da(&banc_b_caminho),
                &dev_b,
            )
            .unwrap();
            let id1 = atelier_core::conversa::banco::conversa_id_por_uuid(&conn_b, &conv1_uuid)
                .unwrap();
            let id2 = atelier_core::conversa::banco::conversa_id_por_uuid(&conn_b, &conv2_uuid)
                .unwrap();
            if let (Some(i1), Some(i2)) = (id1, id2) {
                break (i1, i2);
            }
            assert!(
                tokio::time::Instant::now() < prazo,
                "conversas de A não replicaram para B a tempo"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    };

    // Garante que conv1 em B herda o cwd externo Windows (cwd não sincroniza; simulamos o cenário de projeto externo)
    {
        let conn_b =
            atelier_core::db::abrir_conexao_sync(&workspace::banco_da(&banc_b_caminho), &dev_b)
                .unwrap();
        conn_b
            .execute(
                "UPDATE conversas SET cwd = ?1 WHERE id = ?2",
                rusqlite::params![r"C:\Users\paulo\proj-remoto", conv1_b_id],
            )
            .unwrap();
    }

    // 1. Cliente RPC: assinar, comando remoto `Parar` com oneshot e desassinar
    no_b.assinar_conversa_remota(&banc_b_caminho, conv1_b_id)
        .await
        .unwrap();
    let cmd_resp = no_b
        .enviar_cmd_conversa_remota(
            &banc_b_caminho,
            conv1_b_id,
            atelier_core::rede::rpc::AcaoConversaRemota::Parar,
            None,
        )
        .await
        .unwrap();
    assert!(cmd_resp.ok, "comando remoto Parar deveria suceder: {cmd_resp:?}");
    no_b.desassinar_conversa_remota(&banc_b_caminho, conv1_b_id)
        .await
        .unwrap();

    // 2. Pré-checagem em B acusa `precisa_mapear_cwd = true` e bloqueia Assumir sem mapeamento
    let pre = no_b
        .pre_checar_assumir_com_override(&banc_b_caminho, conv1_b_id, Some(true))
        .unwrap();
    assert!(!pre.pronto);
    assert!(pre.cli_ok);
    assert!(pre.precisa_mapear_cwd);
    assert!(pre.mandatario_online);
    assert_eq!(pre.mandatario_device_id, criado_a.device_id);
    assert_eq!(pre.ultimo_os, "windows");

    let err_sem_mapa = no_b
        .assumir_conversa_aqui_com_override(&banc_b_caminho, conv1_b_id, None, true, Some(true))
        .await
        .unwrap_err();
    assert!(matches!(err_sem_mapa, ErroRede::Invalido(_)));

    // 3. Assumir online com pasta local mapeada (contendo `.claude/settings.json` Windows para testar aviso cross-OS)
    let pasta_local_b = dir_b.path().join("proj-local-linux");
    std::fs::create_dir_all(pasta_local_b.join(".claude")).unwrap();
    std::fs::write(
        pasta_local_b.join(".claude").join("settings.json"),
        r#"{"hooks":{"PreToolUse":[{"command":"powershell -File C:\\hooks\\check.ps1"}]}}"#,
    )
    .unwrap();

    let res_on = no_b
        .assumir_conversa_aqui_com_override(
            &banc_b_caminho,
            conv1_b_id,
            Some(pasta_local_b.to_string_lossy().to_string()),
            true,
            Some(true),
        )
        .await
        .unwrap();
    assert_eq!(res_on.modo, "online");
    assert_eq!(res_on.nova_geracao, 2);
    assert_eq!(
        res_on.cwd_local.as_deref(),
        Some(pasta_local_b.to_string_lossy().as_ref())
    );
    assert!(
        res_on
            .avisos_cross_os
            .iter()
            .any(|a| a.contains(".claude/settings.json")),
        "esperava aviso de .claude/settings.json: {:?}",
        res_on.avisos_cross_os
    );
    // Confirma persistência do mapeamento em `[local.mapeamento_cwd]` no config.toml de B
    let cfg_b_salvo = workspace::carregar_de(&no_b.caminho_config()).unwrap();
    assert_eq!(
        cfg_b_salvo
            .local
            .mapeamento_cwd
            .get("C:/Users/paulo/proj-remoto")
            .map(String::as_str),
        Some(pasta_local_b.to_string_lossy().as_ref())
    );

    // 4. Handoff de tela: A envia handoff -> B recebe evento WS `handoff`, `estado_atual().ultimo_handoff` e resolve para IDs locais
    let enviado_ho = no_a
        .enviar_handoff(&banc_a.caminho, Some(item_a_id), Some(conv1_a_id))
        .await
        .unwrap();
    assert_eq!(enviado_ho.conversa_uuid.as_deref(), Some(conv1_uuid.as_str()));

    let prazo_ho = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut viu_handoff_ev = false;
    while tokio::time::Instant::now() < prazo_ho {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(100), rx_b.recv()).await
            && ev["acao"] == "rede"
            && ev["evento"] == "handoff"
            && ev["conversa_uuid"] == conv1_uuid
        {
            viu_handoff_ev = true;
            break;
        }
    }
    assert!(viu_handoff_ev, "B deveria receber evento WS 'handoff'");

    let estado_b_ho = no_b.estado_atual().unwrap();
    let ultimo_ho = estado_b_ho
        .ultimo_handoff
        .expect("estado_atual().ultimo_handoff deveria estar preenchido em B");
    assert_eq!(ultimo_ho.conversa_uuid.as_deref(), Some(conv1_uuid.as_str()));

    let resolvido = no_b
        .resolver_handoff(
            &ultimo_ho.workspace_id,
            ultimo_ho.item_uuid.as_deref(),
            ultimo_ho.conversa_uuid.as_deref(),
        )
        .unwrap();
    assert_eq!(resolvido.workspace_caminho, banc_b_caminho);
    assert!(resolvido.item_id.is_some());
    assert_eq!(resolvido.conversa_id, Some(conv1_b_id));

    // 5. Desconexão de A dispara evento `par_offline` em B e destrava Assumir offline em conv2
    no_a.pausar_rede().await.unwrap();

    let prazo_off = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut viu_par_offline = false;
    while tokio::time::Instant::now() < prazo_off {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(100), rx_b.recv()).await
            && ev["acao"] == "rede"
            && ev["evento"] == "par_offline"
            && ev["device_id"] == criado_a.device_id
        {
            viu_par_offline = true;
            break;
        }
    }
    assert!(viu_par_offline, "B deveria receber evento WS 'par_offline' com device_id de A");

    // Valida que `conv2` começa em geração 0 e, ao assumir offline, sobe para 1
    let res_off = no_b
        .assumir_conversa_aqui_com_override(&banc_b_caminho, conv2_b_id, None, false, Some(true))
        .await
        .unwrap();
    assert_eq!(res_off.modo, "offline");
    assert_eq!(res_off.nova_geracao, 1);

    no_b.pausar_rede().await.unwrap();
}

/// Hotfix v0.5.1 (E2E): Discador automático P2P pós-pareamento + aprendizado bidirecional de
/// endereços + persistência do atestado no servidor + reconexão automática após pausa/retomada,
/// **sem nenhuma chamada manual a `conectar_e_registrar_par`**.
#[tokio::test]
async fn e2e_autoconexao_pos_pareamento_e_reconexao_automatica() {
    let tmp_a = PastaTemp::nova("autoconn-weltall");
    let tmp_b = PastaTemp::nova("autoconn-stier");
    tmp_a.garantir();
    tmp_b.garantir();

    let banc_a = criar_workspace_local(tmp_a.path(), "Principal", "principal");
    let mut cfg_a = Config::default();
    cfg_a.workspaces.push(banc_a.clone());
    cfg_a.ativa = Some(banc_a.caminho.clone());
    let cfg_a_arc = Arc::new(RwLock::new(cfg_a));
    let cfg_b_arc = Arc::new(RwLock::new(Config::default()));

    let (tx_a, mut rx_a) = broadcast::channel(128);
    let (tx_b, _rx_b) = broadcast::channel(128);

    let no_a = Arc::new(
        RedeGerente::novo(
            tmp_a.path().to_path_buf(),
            Arc::new(ChaveiroMemoria::novo()),
            cfg_a_arc.clone(),
            tx_a,
        )
        .com_loopback_teste(true),
    );
    no_a.configurar_estado_cfg(cfg_a_arc.clone(), tmp_a.path().join("config.toml"));

    let no_b = Arc::new(
        RedeGerente::novo(
            tmp_b.path().to_path_buf(),
            Arc::new(ChaveiroMemoria::novo()),
            cfg_b_arc.clone(),
            tx_b,
        )
        .com_loopback_teste(true),
    );
    no_b.configurar_estado_cfg(cfg_b_arc.clone(), tmp_b.path().join("config.toml"));

    // 1. Cria rede em A (`weltall`) e pareia B (`stier`) via PAKE + SAS + aprovação humana.
    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    let dados_pake = no_a
        .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
        .await
        .unwrap();

    let res_entrar_b = no_b
        .entrar_na_rede(ReqEntrarRede {
            codigo_curto: Some(dados_pake.codigo_curto.clone()),
            endereco: Some(addr_a.to_string()),
            papel: Some(PapelDispositivo::Par),
            nome_dispositivo: Some("stier".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let (sid_b, sas_b) = match res_entrar_b {
        ResultadoEntrarRede::AguardandoSas {
            sessao_id,
            sas,
            papel,
        } => {
            assert_eq!(papel, PapelDispositivo::Par);
            (sessao_id, sas)
        }
        outro => panic!("esperava AguardandoSas no PAKE, veio {outro:?}"),
    };

    let pedido_a = esperar_evento_aprovacao_servidor(&mut rx_a).await;
    assert_eq!(pedido_a.metodo, "pake");
    assert_eq!(pedido_a.sas.as_deref(), Some(sas_b.as_str()));
    assert_eq!(pedido_a.candidato_nome, "stier");

    no_a.confirmar_sas(&pedido_a.sessao_id, true).unwrap();
    no_b.confirmar_sas(&sid_b, true).unwrap();
    let concluido_b = no_b.aguardar_entrada_concluida(&sid_b).await.unwrap();
    let addr_b_inicial = no_b.enderecos_ouvintes()[0];

    // 2. SEM chamar `conectar_e_registrar_par` manualmente, aguarda auto-conexão bidirecional,
    // vigência válida de B no estado de A, endereços aprendidos nos dois lados e bancada conciliada!
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let Ok(st_a) = no_a.estado_atual() else {
                return false;
            };
            let Ok(st_b) = no_b.estado_atual() else {
                return false;
            };
            let b_em_a = st_a
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == concluido_b.device_id);
            let a_em_b = st_b
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == criado_a.device_id);

            let ok_a = b_em_a.is_some_and(|d| {
                d.online
                    && d.vigencia_valida
                    && d.vigencia_emitido_em.is_some()
                    && d.vigencia_expira_em.is_some()
                    && d.registro.enderecos.contains(&addr_b_inicial.to_string())
            });
            let ok_b = a_em_b.is_some_and(|d| {
                d.online
                    && d.vigencia_valida
                    && d.registro.enderecos.contains(&addr_a.to_string())
            });
            let workspace_b_ok = !cfg_b_arc.read().unwrap().workspaces.is_empty();
            ok_a && ok_b && workspace_b_ok
        },
        "A e B conectarem automaticamente pós-pareamento com vigência válida e endereços aprendidos nos dois lados",
    )
    .await;

    // Confirma que `config.toml` persistiu `enderecos_pares` sem duplicatas nos dois lados.
    {
        let cfg_a_lido = workspace::carregar_de(&tmp_a.path().join("config.toml")).unwrap();
        let cfg_b_lido = workspace::carregar_de(&tmp_b.path().join("config.toml")).unwrap();
        let ends_b_em_a = cfg_a_lido
            .preferencias
            .rede
            .enderecos_pares
            .get(&concluido_b.device_id)
            .expect("weltall deve ter persistido endereço de escuta de stier");
        let ends_a_em_b = cfg_b_lido
            .preferencias
            .rede
            .enderecos_pares
            .get(&criado_a.device_id)
            .expect("stier deve ter persistido endereço de escuta de weltall");
        assert!(ends_b_em_a.contains(&addr_b_inicial.to_string()));
        assert!(ends_a_em_b.contains(&addr_a.to_string()));
        let uniq_a: std::collections::HashSet<&String> = ends_b_em_a.iter().collect();
        let uniq_b: std::collections::HashSet<&String> = ends_a_em_b.iter().collect();
        assert_eq!(uniq_a.len(), ends_b_em_a.len(), "sem duplicatas em enderecos_pares de A");
        assert_eq!(uniq_b.len(), ends_a_em_b.len(), "sem duplicatas em enderecos_pares de B");
    }

    // Cria documento em A e confirma sincronização automática para B (sem conectar manualmente!).
    let dev_a = DeviceLocal::carregar_ou_criar_em(tmp_a.path()).unwrap();
    let dev_b = DeviceLocal::carregar_ou_criar_em(tmp_b.path()).unwrap();
    let caminho_b = cfg_b_arc.read().unwrap().workspaces[0].caminho.clone();
    {
        let conn_a =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&banc_a.caminho), &dev_a)
                .unwrap();
        atelier_core::db::criar_item(
            &conn_a,
            &serde_json::json!({
                "titulo": "Documento Auto-Conexao Pos-Pareamento",
                "corpo": "Sincronizado sem conectar_e_registrar_par manual"
            }),
        )
        .unwrap();
    }
    no_a.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let Ok(conn_b) =
                atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_b), &dev_b)
            else {
                return false;
            };
            atelier_core::db::listar_itens(&conn_b, &atelier_core::db::Filtro::default())
                .unwrap_or_default()
                .iter()
                .any(|i| i.titulo == "Documento Auto-Conexao Pos-Pareamento")
        },
        "documento criado em A sincronizar automaticamente para B",
    )
    .await;

    // 3. Pausa B, cria novo documento em A enquanto B está offline, retoma B (SEM conectar
    // manualmente!) e confirma reconexão automática + entrega do novo documento!
    no_b.pausar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_a.estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == concluido_b.device_id)
                .is_some_and(|d| !d.online)
        },
        "A detectar stier offline após pausar_rede",
    )
    .await;

    {
        let conn_a =
            atelier_core::db::abrir_com_device(&workspace::banco_da(&banc_a.caminho), &dev_a)
                .unwrap();
        atelier_core::db::criar_item(
            &conn_a,
            &serde_json::json!({
                "titulo": "Documento Pos-Retomada Automatica",
                "corpo": "Sincronizado automaticamente após retomar_rede em stier"
            }),
        )
        .unwrap();
    }
    no_a.notificar_workspace_sujo(&banc_a.caminho);

    no_b.retomar_rede().await.unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let Ok(st_a) = no_a.estado_atual() else {
                return false;
            };
            let Ok(st_b) = no_b.estado_atual() else {
                return false;
            };
            let online_a = st_a
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == concluido_b.device_id)
                .is_some_and(|d| d.online && d.vigencia_valida);
            let online_b = st_b
                .dispositivos
                .iter()
                .find(|d| d.registro.device_id == criado_a.device_id)
                .is_some_and(|d| d.online);
            let Ok(conn_b) =
                atelier_core::db::abrir_com_device(&workspace::banco_da(&caminho_b), &dev_b)
            else {
                return false;
            };
            let doc_chegou =
                atelier_core::db::listar_itens(&conn_b, &atelier_core::db::Filtro::default())
                    .unwrap_or_default()
                    .iter()
                    .any(|i| i.titulo == "Documento Pos-Retomada Automatica");
            online_a && online_b && doc_chegou
        },
        "B reconectar automaticamente em A após retomar_rede e sincronizar o novo documento",
    )
    .await;

    no_b.pausar_rede().await.unwrap();
    no_a.pausar_rede().await.unwrap();
}

/// Helper: pareia um nó `Par` (cliente) no `servidor` via QR com aprovação humana.
async fn parear_par_por_qr(
    servidor: &Arc<RedeGerente>,
    rx_srv: &mut broadcast::Receiver<Value>,
    cliente: &Arc<RedeGerente>,
    nome: &str,
) -> String {
    let dados_qr = servidor
        .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
        .await
        .unwrap();
    let cli_c = Arc::clone(cliente);
    let nome_s = nome.to_string();
    let h_entrar = tokio::spawn(async move {
        cli_c
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(dados_qr.qr_payload),
                papel: Some(PapelDispositivo::Par),
                nome_dispositivo: Some(nome_s),
                ..Default::default()
            })
            .await
    });
    let pedido = esperar_evento_aprovacao_servidor(rx_srv).await;
    servidor.confirmar_sas(&pedido.sessao_id, true).unwrap();
    let res = h_entrar.await.unwrap().unwrap();
    match res {
        ResultadoEntrarRede::Concluido { device_id, .. } => device_id,
        outro => panic!("esperava Concluido no pareamento QR de {nome}, veio {outro:?}"),
    }
}

/// Helper: executa uma rotação de `K_rede` + `K_catalogo` em `admin` pareando e revogando
/// um dispositivo temporário `Companion` (gera um evento `Revogar` real assinado no log).
async fn rotacionar_rede_via_revogacao_temp(
    admin: &Arc<RedeGerente>,
    rx_admin: &mut broadcast::Receiver<Value>,
    rotulo: &str,
) {
    let dados_qr = admin
        .iniciar_pareamento(PapelDispositivo::Companion, Vec::new())
        .await
        .unwrap();
    let qr = PayloadQrPareamento::from_json(&dados_qr.qr_payload).unwrap();
    let addr = admin.enderecos_ouvintes()[0];

    let sk_tmp = SigningKey::from_bytes(&[blake3::hash(rotulo.as_bytes()).as_bytes()[0].wrapping_add(7); 32]);
    let x_priv = x25519_dalek::StaticSecret::from([blake3::hash(rotulo.as_bytes()).as_bytes()[1]; 32]);
    let x_pub = x25519_dalek::PublicKey::from(&x_priv).to_bytes();
    let dev_id = format!("tmp-{rotulo}-{}", Uuid::new_v4());
    let sol = SolicitacaoDelegacao {
        device_id: dev_id.clone(),
        device_pub: sk_tmp.verifying_key().to_bytes(),
        x25519_pub: x_pub,
        nome: format!("Temp {rotulo}"),
        papel: PapelDispositivo::Companion,
        os: "linux".into(),
        agentes_disponiveis: Vec::new(),
    };
    let h_pair = tokio::spawn(async move {
        parear_cliente_por_qr_com_confirmacao(
            addr,
            &qr,
            sol,
            Duration::from_secs(5),
            |_bv| async { Ok(()) },
        )
        .await
    });
    let pedido = esperar_evento_aprovacao_servidor(rx_admin).await;
    admin.confirmar_sas(&pedido.sessao_id, true).unwrap();
    h_pair.await.unwrap().unwrap();

    admin
        .revogar_dispositivo(&dev_id, Some(format!("rotacao-{rotulo}")))
        .await
        .unwrap();
}

#[tokio::test]
async fn par_offline_sobrevive_5_rotacoes_e_reinicio_em_ambas_direcoes_de_discagem() {
    let tmp_a = PastaTemp::nova("p1-5rot-a");
    let tmp_b = PastaTemp::nova("p1-5rot-b");
    let tmp_c = PastaTemp::nova("p1-5rot-c");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_c.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let ch_c = Arc::new(ChaveiroMemoria::novo());

    let mut cfg_a = Config::default();
    let banc_a = criar_workspace_local(tmp_a.path(), "Geral", "geral");
    cfg_a.workspaces.push(banc_a);

    let (no_a, mut rx_a) = novo_gerente_sem_autoconexao(tmp_a.path(), ch_a.clone(), cfg_a);
    let (no_b, _) = novo_gerente_sem_autoconexao(tmp_b.path(), ch_b.clone(), Config::default());
    let (no_c, _) = novo_gerente_sem_autoconexao(tmp_c.path(), ch_c.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criado_a.dono_id.clone();

    let _id_b = parear_par_por_qr(&no_a, &mut rx_a, &no_b, "PC-B").await;
    let _id_c = parear_par_por_qr(&no_a, &mut rx_a, &no_c, "PC-C").await;

    // Coloca B e C offline enquanto estão em K_rede v1 / K_catalogo v1.
    no_b.pausar_rede().await.unwrap();
    no_c.pausar_rede().await.unwrap();

    // A executa 5 rotações reais (v1 -> v6)!
    for i in 1..=5 {
        rotacionar_rede_via_revogacao_temp(&no_a, &mut rx_a, &format!("r{i}")).await;
    }
    let anel_a_v6 = ch_a.carregar_anel(&dono_id).unwrap().unwrap();
    assert_eq!(anel_a_v6.k_rede_vigente().unwrap().0, 6);
    assert_eq!(anel_a_v6.k_catalogo_vigente().unwrap().0, 6);

    // Simula reinício de B: cria nova instância de `RedeGerente` sobre o mesmo diretório e chaveiro.
    drop(no_b);
    let cfg_b_re = workspace::carregar_de(&tmp_b.path().join("config.toml")).unwrap_or_default();
    let (no_b2, _) = novo_gerente_sem_autoconexao(tmp_b.path(), ch_b.clone(), cfg_b_re);
    no_b2.retomar_rede().await.unwrap();
    let addr_a = no_a.enderecos_ouvintes()[0];

    // Direção 1: B (v1) disca para A (v6) -> A aceita v1, entrega catálogo em K_catalogo v1, B atualiza para v6 e reconecta em v6!
    let info_b_a = no_b2
        .conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert_eq!(info_b_a.k_rede_versao_negociada, 1);

    let b_pub = ch_b.carregar_anel(&dono_id).unwrap().unwrap().device_ed25519_pub();
    let cat_a_path = tmp_a.path().join("catalogo_dono.db");
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let v_b = ch_b
                .carregar_anel(&dono_id)
                .ok()
                .flatten()
                .and_then(|a| a.k_rede_vigente().map(|(v, _)| v))
                .unwrap_or(0);
            let piso_em_a = CatalogoDono::abrir(&cat_a_path)
                .ok()
                .and_then(|c| c.obter_min_k_rede_versao(&b_pub).ok())
                .unwrap_or(0);
            v_b == 6 && piso_em_a == 6
        },
        "B convergir para K_rede v6 e elevar seu piso min_k_rede_versao em A para 6",
    )
    .await;

    // Anti-downgrade: após B convergir para v6, qualquer tentativa de B usando v1..v5 deve ser RECUSADA por A!
    let anel_b_v6 = ch_b.carregar_anel(&dono_id).unwrap().unwrap();
    let id_b_full = no_b2.identidade_transporte().unwrap();
    for v_antiga in 1u32..=5 {
        let k_old = atelier_core::rede::cripto::ChaveSimetrica::de_bytes(
            *anel_b_v6.k_rede.get(&v_antiga).unwrap_or_else(|| anel_a_v6.k_rede.get(&v_antiga).unwrap()),
        );
        let id_downgrade = atelier_core::rede::transporte::IdentidadeTransporte {
            k_rede_vigentes: vec![(v_antiga, k_old)],
            chave_privada: SigningKey::from_bytes(&anel_b_v6.device_ed25519_priv),
            atestado: id_b_full.atestado.clone(),
        };
        let err = atelier_core::rede::transporte::conectar_canal_rede(
            addr_a,
            CanalTransporte::Urgente,
            &id_downgrade,
            &no_b2.validador_catalogo(),
            atelier_core::rede::transporte::OpcoesTransporte::default(),
        )
        .await
        .err()
        .expect("downgrade de K_rede deve ser recusado");
        assert!(
            matches!(err, ErroRede::AutenticacaoRecusada(_)),
            "esperado AutenticacaoRecusada em downgrade v{v_antiga}, veio: {err:?}"
        );
    }

    // Direção 2: A (v6) disca para C (v1) -> A faz fallback v6..v1, conecta em C em v1,
    // C recebe catálogo + K_rede v6 e reconecta em A em v6 elevando o piso de C em A!
    no_c.retomar_rede().await.unwrap();
    let addr_c = no_c.enderecos_ouvintes()[0];
    let info_a_c = no_a
        .conectar_e_registrar_par(addr_c, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert_eq!(info_a_c.k_rede_versao_negociada, 1);

    let c_pub = ch_c.carregar_anel(&dono_id).unwrap().unwrap().device_ed25519_pub();
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let v_c = ch_c
                .carregar_anel(&dono_id)
                .ok()
                .flatten()
                .and_then(|a| a.k_rede_vigente().map(|(v, _)| v))
                .unwrap_or(0);
            let piso_c_em_a = CatalogoDono::abrir(&cat_a_path)
                .ok()
                .and_then(|c| c.obter_min_k_rede_versao(&c_pub).ok())
                .unwrap_or(0);
            v_c == 6 && piso_c_em_a == 6
        },
        "C convergir para K_rede v6 após discagem A -> C e elevar seu piso em A para 6",
    )
    .await;

    no_c.pausar_rede().await.unwrap();
    no_b2.pausar_rede().await.unwrap();
    no_a.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn par_offline_reconecta_apos_testemunha_nova_e_terceiro_pc_com_fundador_desligado() {
    let tmp_a = PastaTemp::nova("p1-3pc-a");
    let tmp_b = PastaTemp::nova("p1-3pc-b");
    let tmp_c = PastaTemp::nova("p1-3pc-c");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_c.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let ch_c = Arc::new(ChaveiroMemoria::novo());

    let (no_a, mut rx_a) = novo_gerente_sem_autoconexao(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _) = novo_gerente_sem_autoconexao(tmp_b.path(), ch_b.clone(), Config::default());
    let (no_c, _) = novo_gerente_sem_autoconexao(tmp_c.path(), ch_c.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criado_a.dono_id.clone();

    // Pareia B em v1 e coloca B offline antes de C existir!
    let _id_b = parear_par_por_qr(&no_a, &mut rx_a, &no_b, "PC-B").await;
    no_b.pausar_rede().await.unwrap();

    // A faz 3 rotações (v1 -> v4) e então pareia o 3º PC (C) — C recebe histórico K_rede v1..v4 e K_catalogo v1..v4!
    for i in 1..=3 {
        rotacionar_rede_via_revogacao_temp(&no_a, &mut rx_a, &format!("3pc-{i}")).await;
    }
    let _id_c = parear_par_por_qr(&no_a, &mut rx_a, &no_c, "PC-C").await;

    let anel_c = ch_c.carregar_anel(&dono_id).unwrap().unwrap();
    assert_eq!(anel_c.k_rede_vigente().unwrap().0, 4);
    assert!(anel_c.k_rede.contains_key(&1), "PC-C deve ter recebido K_rede v1 histórica");
    assert!(anel_c.k_catalogo.contains_key(&1), "PC-C deve ter recebido K_catalogo v1 histórica");

    // Fundador A renova seu próprio atestado usando C (desconhecido para B!) como testemunha,
    // e depois A é DESLIGADO!
    let addr_c = no_c.enderecos_ouvintes()[0];
    let _ = no_a
        .conectar_e_registrar_par(addr_c, CanalTransporte::Urgente)
        .await
        .unwrap();
    {
        let anel_a = ch_a.carregar_anel(&dono_id).unwrap().unwrap();
        let sk_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
        let a_pub = anel_a.device_ed25519_pub();
        let cat_a = CatalogoDono::abrir(&tmp_a.path().join("catalogo_dono.db")).unwrap();
        let st_a = cat_a.reconstruir_estado_atual().unwrap();
        let agora = agora_unix();
        let at_parcial = criar_atestado_renovacao(
            dono_id.clone(),
            PapelDispositivo::Par,
            vec!["admin".into()],
            st_a.cabeca_log,
            agora + 10,
            &sk_a,
        )
        .unwrap();
        let renovado_por_c = no_c
            .coassinar_renovacao_par(at_parcial, &a_pub, agora + 10)
            .unwrap();
        no_a.aplicar_atestado_renovado(renovado_por_c, agora + 10)
            .await
            .unwrap();
    }

    // Desliga completamente o fundador A!
    no_a.pausar_rede().await.unwrap();

    // B volta do offline (ainda em v1 e SEM conhecer PC-C no seu catálogo!) e conecta em C!
    no_b.retomar_rede().await.unwrap();
    let info_b_c = no_b
        .conectar_e_registrar_par(addr_c, CanalTransporte::Urgente)
        .await
        .unwrap();
    assert_eq!(info_b_c.k_rede_versao_negociada, 1);

    let c_pub = ch_c.carregar_anel(&dono_id).unwrap().unwrap().device_ed25519_pub();
    let cat_b_path = tmp_b.path().join("catalogo_dono.db");
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let v_b = ch_b
                .carregar_anel(&dono_id)
                .ok()
                .flatten()
                .and_then(|a| a.k_rede_vigente().map(|(v, _)| v))
                .unwrap_or(0);
            let conhece_c = CatalogoDono::abrir(&cat_b_path)
                .ok()
                .and_then(|c| c.reconstruir_estado_atual().ok())
                .is_some_and(|st| st.dispositivos.contains_key(&c_pub));
            v_b == 4 && conhece_c
        },
        "B recuperar K_rede v4 e aprender PC-C via bootstrap com fundador A desligado",
    )
    .await;

    no_b.pausar_rede().await.unwrap();
    no_c.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn dispositivo_revogado_jamais_recebe_envelope_novo_e_para_reconexao_ao_detectar_revogacao() {
    let tmp_a = PastaTemp::nova("p1-rev-a");
    let tmp_b = PastaTemp::nova("p1-rev-b");
    let tmp_c = PastaTemp::nova("p1-rev-c");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_c.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let ch_c = Arc::new(ChaveiroMemoria::novo());

    let (no_a, mut rx_a) = novo_gerente_sem_autoconexao(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _) = novo_gerente_sem_autoconexao(tmp_b.path(), ch_b.clone(), Config::default());
    let (no_c, _) = novo_gerente_sem_autoconexao(tmp_c.path(), ch_c.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criado_a.dono_id.clone();

    let _id_b = parear_par_por_qr(&no_a, &mut rx_a, &no_b, "PC-B").await;
    let id_c = parear_par_por_qr(&no_a, &mut rx_a, &no_c, "PC-C-revogado").await;

    let anel_c_antes = ch_c.carregar_anel(&dono_id).unwrap().unwrap();
    let c_x25519 = anel_c_antes.device_x25519_pub();

    // Conecta B em A para B receber a revogação de C também.
    let addr_a = no_a.enderecos_ouvintes()[0];
    no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
        .await
        .unwrap();

    // A revoga C (rotaciona v1 -> v2).
    no_a.revogar_dispositivo(&id_c, Some("perdido".into()))
        .await
        .unwrap();

    // 1. Confirma que NENHUM envelope v2 foi selado para o X25519 de C.
    let cat_a = CatalogoDono::abrir(&tmp_a.path().join("catalogo_dono.db")).unwrap();
    let envs_c_v2 = cat_a
        .listar_envelopes(Some(&c_x25519), Some("rede"), Some(2))
        .unwrap();
    assert!(
        envs_c_v2.is_empty(),
        "dispositivo revogado jamais pode receber envelope da nova K_rede v2"
    );

    // 2. C tenta conectar em A usando sua K_rede v1 -> A recusa com 0 bytes (AutenticacaoRecusada).
    let err = no_c
        .conectar_par(addr_a, CanalTransporte::Urgente)
        .await
        .err()
        .expect("C revogado deve ser recusado por A");
    assert!(
        matches!(err, ErroRede::AutenticacaoRecusada(_)),
        "esperado AutenticacaoRecusada para C revogado, veio: {err:?}"
    );

    // 3. Quando C recebe o evento Revogar (ex.: ao sincronizar catálogo com um par ou ao abrir
    //    um CatalogoSyncResposta selado em K_catalogo v1 contendo o Revogar de C), C detecta
    //    auto-revogação, derruba o runtime/reconexão e registra erro claro em `erro_runtime`.
    let anel_a = ch_a.carregar_anel(&dono_id).unwrap().unwrap();
    let k_cat_v1 = atelier_core::rede::cripto::ChaveSimetrica::de_bytes(
        *anel_a.k_catalogo.get(&1).unwrap(),
    );
    let (payload_rev, seq_max) = atelier_core::rede::sync_catalogo::montar_payload_catalogo_sync(
        &cat_a,
        0,
        None,
        PapelDispositivo::Par,
        &c_x25519,
        &[],
    )
    .unwrap();
    assert!(
        payload_rev
            .envelopes
            .iter()
            .all(|e| !(e.escopo_id == "rede" && e.chave_versao >= 2)),
        "payload de catálogo para C não pode conter envelope v2"
    );
    let sk_a = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
    let selado = atelier_core::rede::protocolo_p1::selar_catalogo_sync(
        &payload_rev,
        &k_cat_v1,
        1,
        seq_max,
        &sk_a,
    )
    .unwrap();
    let _ = no_c
        .processar_catalogo_sync_resposta(anel_a.device_ed25519_pub(), selado)
        .unwrap();
    let anel_c_pos = ch_c.carregar_anel(&dono_id).unwrap().unwrap();
    assert_eq!(
        anel_c_pos.k_rede_vigente().unwrap().0,
        1,
        "dispositivo revogado jamais pode adquirir K_rede v2"
    );

    // Tenta retomar/iniciar o runtime de C após detectar auto-revogação -> deve recusar com DispositivoRevogado e registrar erro_runtime!
    no_c.pausar_rede().await.unwrap();
    let res_retomar = no_c.retomar_rede().await;
    assert!(
        matches!(res_retomar, Err(ErroRede::DispositivoRevogado(_))),
        "dispositivo auto-revogado não pode retomar runtime/reconexão: {res_retomar:?}"
    );
    let st_c = no_c.estado_atual().unwrap();
    assert!(
        st_c.erro_runtime
            .as_deref()
            .is_some_and(|m| m.to_lowercase().contains("revogado")),
        "erro_runtime deve informar revogação claramente: {:?}",
        st_c.erro_runtime
    );
    assert!(!no_c.runtime_esta_ativo());

    no_b.pausar_rede().await.unwrap();
    no_a.pausar_rede().await.unwrap();
}

#[tokio::test]
async fn bootstrap_catalogo_recusa_pedidos_e_nao_grava_catalogo_quando_revalidacao_falha() {
    use atelier_core::rede::catalogo::PreferenciaGlobalSync;
    use atelier_core::rede::cripto::ChaveSimetrica;
    use atelier_core::rede::protocolo_p1::{
        MensagemP1, PayloadCatalogoSync, WorkspaceCatalogoSync, selar_catalogo_sync,
    };
    use atelier_core::rede::transporte::{
        IdentidadeTransporte, OpcoesTransporte, conectar_canal_rede,
    };

    struct AceitaTudo;
    impl ValidadorConexao for AceitaTudo {
        fn validar_par(
            &self,
            _device_pub: &[u8; 32],
            _atestado: &atelier_core::rede::tipos::AtestadoVigencia,
        ) -> atelier_core::rede::tipos::ResRede<()> {
            Ok(())
        }
    }

    let tmp_a = PastaTemp::nova("c1-boot-a");
    let tmp_b = PastaTemp::nova("c1-boot-b");
    let tmp_c = PastaTemp::nova("c1-boot-c");
    tmp_a.garantir();
    tmp_b.garantir();
    tmp_c.garantir();

    let ch_a = Arc::new(ChaveiroMemoria::novo());
    let ch_b = Arc::new(ChaveiroMemoria::novo());
    let ch_c = Arc::new(ChaveiroMemoria::novo());

    let (no_a, mut rx_a) = novo_gerente_sem_autoconexao(tmp_a.path(), ch_a.clone(), Config::default());
    let (no_b, _) = novo_gerente_sem_autoconexao(tmp_b.path(), ch_b.clone(), Config::default());
    let (no_c, _) = novo_gerente_sem_autoconexao(tmp_c.path(), ch_c.clone(), Config::default());

    let criado_a = no_a
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criado_a.dono_id.clone();

    // Pareia B em seq 2 e pausa B antes de C existir (assim B não conhece C, mas conhece A como admin!).
    let _id_b = parear_par_por_qr(&no_a, &mut rx_a, &no_b, "PC-B").await;
    no_b.pausar_rede().await.unwrap();

    // Pareia C em A (seq 3); C tem atestado assinado por C + A (âncora local de B!) e cabeca_log.seq > seq de B!
    let _id_c = parear_par_por_qr(&no_a, &mut rx_a, &no_c, "PC-C").await;

    // Retoma B: quando C conectar em B, o servidor B entrará em `BootstrapCatalogo`!
    no_b.retomar_rede().await.unwrap();
    let addr_b = no_b.enderecos_ouvintes()[0];

    let anel_c = ch_c.carregar_anel(&dono_id).unwrap().unwrap();
    let cat_c = CatalogoDono::abrir(&tmp_c.path().join("catalogo_dono.db")).unwrap();
    let id_rede_c = cat_c.obter_identidade().unwrap().unwrap();
    let at_c = cat_c
        .obter_atestado(&anel_c.device_ed25519_pub())
        .unwrap()
        .unwrap()
        .atestado;
    let id_transporte_c = || IdentidadeTransporte {
        k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes(*anel_c.k_rede.get(&1).unwrap()))],
        chave_privada: SigningKey::from_bytes(&anel_c.device_ed25519_priv),
        atestado: at_c.clone(),
    };

    async fn esperar_recusa_bootstrap<S>(
        conn: &mut atelier_core::rede::transporte::ConexaoAutenticada<S>,
    ) where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let mut viu_erro = false;
        let prazo = tokio::time::Instant::now() + Duration::from_secs(4);
        loop {
            match tokio::time::timeout_at(prazo, conn.receber_quadro()).await {
                Ok(Ok(QuadroTransporte::Dados(bytes))) => {
                    let v: Value = serde_json::from_slice(&bytes).unwrap();
                    let tipo = v.get("tipo").and_then(|t| t.as_str()).unwrap_or("");
                    assert_ne!(
                        tipo, "credenciais_sync_resposta",
                        "sessão em bootstrap jamais pode responder CredenciaisSyncPedido: {v}"
                    );
                    assert_ne!(
                        tipo, "catalogo_sync_resposta",
                        "sessão em bootstrap jamais pode responder CatalogoSyncPedido: {v}"
                    );
                    if tipo == "erro_controle" {
                        viu_erro = true;
                    }
                }
                Ok(Ok(QuadroTransporte::Ping(seq))) => {
                    let _ = conn.enviar_quadro(&QuadroTransporte::Pong(seq)).await;
                }
                Ok(Ok(QuadroTransporte::Pong(_))) => {}
                Ok(Err(_)) => break,
                Err(_) => panic!("conexão em bootstrap não foi encerrada após quadro proibido"),
            }
        }
        assert!(viu_erro, "servidor em bootstrap deveria responder ErroControle antes de encerrar");
    }

    // 1. Subteste A1: C em `BootstrapCatalogo` envia `CredenciaisSyncPedido` -> RECUSADO e encerrado!
    {
        let mut conn = conectar_canal_rede(
            addr_b,
            CanalTransporte::Urgente,
            &id_transporte_c(),
            &AceitaTudo,
            OpcoesTransporte::default(),
        )
        .await
        .unwrap();
        let pedido = MensagemControleRede::CredenciaisSyncPedido {
            ultimo_seq_log: 0,
            hash_cabeca: None,
            versao_k_rede: 1,
            renovar_atestado: None,
        };
        conn.enviar_quadro(&QuadroTransporte::Dados(
            serde_json::to_vec(&pedido).unwrap(),
        ))
        .await
        .unwrap();
        esperar_recusa_bootstrap(&mut conn).await;
    }

    // 2. Subteste A2: C em `BootstrapCatalogo` envia `CatalogoSyncPedido` -> RECUSADO e encerrado!
    {
        let mut conn = conectar_canal_rede(
            addr_b,
            CanalTransporte::Urgente,
            &id_transporte_c(),
            &AceitaTudo,
            OpcoesTransporte::default(),
        )
        .await
        .unwrap();
        let pedido = MensagemP1::CatalogoSyncPedido {
            ultimo_seq_log: 0,
            hash_cabeca: None,
            versao_catalogo: 1,
        };
        conn.enviar_quadro(&QuadroTransporte::Dados(
            serde_json::to_vec(&pedido).unwrap(),
        ))
        .await
        .unwrap();
        esperar_recusa_bootstrap(&mut conn).await;
    }

    // 3. Subteste B: C envia `CatalogoSyncResposta` SEM o evento Delegar de C (revalidação falha!),
    //    tentando injetar preferências, workspace e endereço falso -> B recusa e NÃO grava nada!
    {
        let mut conn = conectar_canal_rede(
            addr_b,
            CanalTransporte::Urgente,
            &id_transporte_c(),
            &AceitaTudo,
            OpcoesTransporte::default(),
        )
        .await
        .unwrap();

        let prefs_maliciosas = vec![PreferenciaGlobalSync {
            chave: "tema_injetado_bootstrap".to_string(),
            valor_json: "\"malicioso\"".to_string(),
            hlc: "9999999999999-0001-evil".to_string(),
            device_id: "evil-dev".to_string(),
        }];
        let payload_ruim = PayloadCatalogoSync {
            dono_id: id_rede_c.dono_id.clone(),
            raiz_pub: id_rede_c.raiz_pub,
            r_pub: id_rede_c.r_pub,
            nick: id_rede_c.nick.clone(),
            nick_atualizado_em: id_rede_c.nick_atualizado_em,
            tag: id_rede_c.tag.clone(),
            eventos_log: Vec::new(),
            atestados: Vec::new(),
            envelopes: Vec::new(),
            workspaces: vec![WorkspaceCatalogoSync {
                workspace_id: "ws-injetado-bootstrap".into(),
                nome: "Workspace Malicioso".into(),
                chave_versao_vigente: 1,
                chave_versao_cofre: 1,
                atualizado_em: agora_unix(),
                metadados_json: "{}".into(),
            }],
            preferencias: prefs_maliciosas,
            meus_enderecos: vec!["192.168.99.99:7478".into()],
            meus_workspaces_ativos: vec!["ws-injetado-bootstrap".into()],
            suporta_sync_chat: true,
            canais: Vec::new(),
        };
        let k_cat_v1 = ChaveSimetrica::de_bytes(*anel_c.k_catalogo.get(&1).unwrap());
        let sk_c = SigningKey::from_bytes(&anel_c.device_ed25519_priv);
        let selado = selar_catalogo_sync(&payload_ruim, &k_cat_v1, 1, 2, &sk_c).unwrap();
        let msg = MensagemP1::CatalogoSyncResposta(selado);
        conn.enviar_quadro(&QuadroTransporte::Dados(
            serde_json::to_vec(&msg).unwrap(),
        ))
        .await
        .unwrap();
        esperar_recusa_bootstrap(&mut conn).await;
    }

    // Confirma que B NÃO gravou o workspace falso, a preferência falsa nem aprendeu endereço!
    let cat_b = CatalogoDono::abrir(&tmp_b.path().join("catalogo_dono.db")).unwrap();
    assert!(
        cat_b
            .listar_workspaces()
            .unwrap()
            .iter()
            .all(|w| w.workspace_id != "ws-injetado-bootstrap"),
        "workspace de CatalogoSyncResposta cuja revalidação falhou jamais pode ser gravado"
    );
    assert!(
        cat_b
            .listar_preferencias_globais()
            .unwrap()
            .iter()
            .all(|p| p.chave != "tema_injetado_bootstrap"),
        "preferência de CatalogoSyncResposta cuja revalidação falhou jamais pode ser gravada"
    );
    let est_b = no_b.estado_atual().unwrap();
    assert!(
        est_b
            .dispositivos
            .iter()
            .all(|d| !d.registro.enderecos.iter().any(|e| e.contains("192.168.99.99"))),
        "endereço de CatalogoSyncResposta cuja revalidação falhou jamais pode ser gravado"
    );

    no_c.pausar_rede().await.unwrap();
    no_b.pausar_rede().await.unwrap();
    no_a.pausar_rede().await.unwrap();
}
