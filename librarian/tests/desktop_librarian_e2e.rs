//! Testes E2E reais desktop (`RedeGerente`) ↔ Librarian (`ServidorLibrarian`) em loopback mTLS:
//!
//! 1. **Cenário 1 — Pareamento real + Assíncrono offline + fallback `par > librarian`:**
//!    PC-A pareia com `atelier-librarian` real (M5: `log_eventos` + somente `K_rede`) e com PC-B;
//!    PC-A grava itens, arquivos (incluindo 100 B, 9.000 B e multi-chunk > 512 KiB) e segredo no
//!    cofre, faz push Zero-Knowledge ao Librarian e **desliga completamente**;
//!    PC-B sobe/sincroniza depois via fallback automático `par > librarian` (com PC-A offline)
//!    e converge 100% dos documentos, do cofre e dos arquivos em disco byte a byte.
//! 2. **Cenário 2 — Testemunha de vigência via Librarian:**
//!    Com PC-A offline, PC-B renova seu atestado de 180 dias junto à testemunha do Librarian,
//!    validado por `verificar_atestado_com_testemunhas` e persistido no `catalogo_dono.db`.
//! 3. **Cenário 3 — Restore do zero (`atelier-restore/1`):**
//!    PC-virgem (pasta vazia, sem `atelier.db`, sem `catalogo_dono.db`, chaveiro vazio) executa
//!    `restaurar_do_librarian` com PC-A e PC-B totalmente desligados, recupera log, catálogo,
//!    envelopes de `R_pub`, workspace, documentos, cofre e arquivos sem nenhum outro PC online.
//! 4. **Cenário 4 — Zero-Knowledge + achado M1 fechado:**
//!    Varredura completa em todos os arquivos do diretório de dados do Librarian prova zero
//!    plaintext, zero chaves de workspace/cofre/catálogo/canal no disco, e prova que os dois
//!    arquivos de tamanhos distintos na mesma faixa (100 B vs 9.000 B) ocupam exatamente
//!    `16 KiB` (`16_384` bytes) tanto no disco quanto em `chunks_cifrados.tamanho` no SQLite,
//!    sem prefixo de comprimento real em claro fora do AEAD.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atelier_core::workspace::{self, Config, Workspace};
use atelier_core::cofre;
use atelier_core::db;
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::cripto::{eh_tamanho_faixa_aead, tamanho_faixa_aead};
use atelier_core::rede::gerente::{RedeGerente, ReqEntrarRede, ResultadoEntrarRede};
use atelier_core::rede::pareamento::{PayloadQrPareamento, parear_cliente_por_qr_com_confirmacao};
use atelier_core::rede::protocolo_carga::derivar_chunk_hash_librarian;
use atelier_core::rede::vigencia::verificar_atestado_com_testemunhas;
use atelier_core::rede::{PapelDispositivo, TTL_VIGENCIA_PAR_SEGS};
use atelier_core::sync::arquivos as sync_arquivos;
use atelier_core::sync::identidade::DeviceLocal;
use atelier_librarian::armazenamento::ArmazenamentoLibrarian;
use atelier_librarian::escalonador::EscalonadorIo;
use atelier_librarian::identidade::{IdentidadeLibrarian, Membro};
use atelier_librarian::servidor::{ListenerAtivo, ServidorLibrarian};
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

const SEGREDO_VALOR_COFRE: &str = "sk_live_segredo_super_confidencial_m1_99887766";
const TITULO_ITEM_OFFLINE: &str = "Relatorio-Assincrono-ZeroKnowledge-XYZ";
const CORPO_ITEM_OFFLINE: &str = "Conteudo-exclusivo-do-documento-offline-jamais-em-claro-no-NAS";

fn agora_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn arquivos_recursivos(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            out.extend(arquivos_recursivos(&p));
        } else if p.is_file() {
            out.push(p);
        }
    }
    out
}

fn contem_subslice(haystack: &[u8], agulha: &[u8]) -> bool {
    !agulha.is_empty() && haystack.windows(agulha.len()).any(|w| w == agulha)
}

struct NoDesktop {
    _tmp: tempfile::TempDir,
    pasta_atelier: PathBuf,
    chaveiro: Arc<ChaveiroMemoria>,
    cfg: Arc<RwLock<Config>>,
    gerente: Arc<RedeGerente>,
    rx_tela: broadcast::Receiver<Value>,
}

impl NoDesktop {
    fn novo(nome_bancada_inicial: Option<&str>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let pasta_atelier = tmp.path().to_path_buf();
        cofre::registrar_pasta_isolada(&pasta_atelier);

        let mut cfg = Config::default();
        cfg.preferencias.rede.descoberta_lan = false;
        if let Some(nome_banc) = nome_bancada_inicial {
            let pasta_banc = pasta_atelier.join("bancadas").join(nome_banc);
            std::fs::create_dir_all(&pasta_banc).unwrap();
            let dev = DeviceLocal::carregar_ou_criar_em(&pasta_atelier).unwrap();
            let _conn = db::abrir_conexao_sync(
                &workspace::banco_da(&pasta_banc.to_string_lossy()),
                &dev,
            )
            .unwrap();
            let cam_str = pasta_banc.to_string_lossy().to_string();
            cfg.workspaces.push(Workspace {
                nome: nome_banc.to_string(),
                caminho: cam_str.clone(),
            });
            cfg.ativa = Some(cam_str);
        }
        let caminho_cfg = pasta_atelier.join("config.toml");
        workspace::salvar_em(&caminho_cfg, &cfg).unwrap();

        let cfg_arc = Arc::new(RwLock::new(cfg));
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let (tx_tela, rx_tela) = broadcast::channel(256);
        let gerente = Arc::new(
            RedeGerente::novo(
                pasta_atelier.clone(),
                chaveiro.clone(),
                cfg_arc.clone(),
                tx_tela,
            )
            .com_loopback_teste(true)
            .com_watcher_habilitado_teste(false)
            .com_reconexao_automatica_teste(false),
        );
        gerente.configurar_estado_cfg(cfg_arc.clone(), caminho_cfg);

        Self {
            _tmp: tmp,
            pasta_atelier,
            chaveiro,
            cfg: cfg_arc,
            gerente,
            rx_tela,
        }
    }

    fn caminho_bancada(&self, nome: &str) -> String {
        self.cfg
            .read()
            .unwrap()
            .workspaces
            .iter()
            .find(|b| b.nome.eq_ignore_ascii_case(nome))
            .map(|b| b.caminho.clone())
            .expect("bancada esperada na config")
    }
}

impl Drop for NoDesktop {
    fn drop(&mut self) {
        cofre::desregistrar_pasta_isolada(&self.pasta_atelier);
    }
}

async fn esperar_aprovacao_servidor(rx: &mut broadcast::Receiver<Value>) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if ev.get("acao").and_then(Value::as_str) == Some("rede")
                        && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                        && ev.get("lado").and_then(Value::as_str) == Some("servidor")
                    {
                        return ev["sessao_id"].as_str().unwrap().to_string();
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("canal de tela fechou aguardando aprovação: {e}"),
            }
        }
    })
    .await
    .expect("timeout aguardando aprovação de pareamento no servidor")
}

async fn parear_par_por_qr(servidor: &mut NoDesktop, cliente: &NoDesktop, nome_dispositivo: &str) {
    let dados_qr = servidor
        .gerente
        .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
        .await
        .unwrap();
    let cli_g = Arc::clone(&cliente.gerente);
    let nome = nome_dispositivo.to_string();
    let qr = dados_qr.qr_payload.clone();
    let h = tokio::spawn(async move {
        cli_g
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(qr),
                papel: Some(PapelDispositivo::Par),
                nome_dispositivo: Some(nome),
                interfaces: Some(vec!["127.0.0.1".into()]),
                porta: Some(0),
                ..Default::default()
            })
            .await
    });
    let sessao_id = esperar_aprovacao_servidor(&mut servidor.rx_tela).await;
    servidor.gerente.confirmar_sas(&sessao_id, true).unwrap();
    let res = h.await.unwrap().unwrap();
    assert!(matches!(res, ResultadoEntrarRede::Concluido { .. }));
}

async fn parear_librarian_real(
    servidor: &mut NoDesktop,
    dados_librarian: &Path,
    identidade_lib: &Arc<IdentidadeLibrarian>,
    armazenamento: &Arc<ArmazenamentoLibrarian>,
) -> Membro {
    let dados_qr = servidor
        .gerente
        .iniciar_pareamento(PapelDispositivo::Librarian, Vec::new())
        .await
        .unwrap();
    let addr_srv: SocketAddr = dados_qr.enderecos[0].parse().unwrap();
    let qr_payload = PayloadQrPareamento::from_json(&dados_qr.qr_payload).unwrap();
    let solicitacao = identidade_lib.solicitacao_delegacao();
    let id_c = Arc::clone(identidade_lib);
    let arm_c = Arc::clone(armazenamento);
    let dir_c = dados_librarian.to_path_buf();

    let h = tokio::spawn(async move {
        let (membro, _) = parear_cliente_por_qr_com_confirmacao(
            addr_srv,
            &qr_payload,
            solicitacao,
            Duration::from_secs(10),
            move |pacote| {
                let id_inner = Arc::clone(&id_c);
                let arm_inner = Arc::clone(&arm_c);
                let dir_inner = dir_c.clone();
                async move {
                    let m = id_inner.aceitar_boas_vindas(&pacote, Some(&arm_inner))?;
                    m.salvar(&dir_inner)?;
                    Ok(m)
                }
            },
        )
        .await?;
        Ok::<Membro, atelier_core::rede::ErroRede>(membro)
    });

    let sessao_id = esperar_aprovacao_servidor(&mut servidor.rx_tela).await;
    servidor.gerente.confirmar_sas(&sessao_id, true).unwrap();
    h.await.unwrap().unwrap()
}

struct ServidorLibrarianTeste {
    addr: SocketAddr,
    tx_desligar: watch::Sender<bool>,
    listener: ListenerAtivo,
    armazenamento: Arc<ArmazenamentoLibrarian>,
}

impl ServidorLibrarianTeste {
    async fn subir(
        armazenamento: Arc<ArmazenamentoLibrarian>,
        identidade: Arc<IdentidadeLibrarian>,
        membro: Membro,
    ) -> Self {
        let escalonador = EscalonadorIo::novo(10);
        let servidor = ServidorLibrarian::novo(Arc::clone(&armazenamento), escalonador, identidade);
        let (tx_desligar, rx) = watch::channel(false);
        let listener = servidor
            .iniciar_locatario(membro, "127.0.0.1:0".parse().unwrap(), rx)
            .await
            .unwrap();
        let addr = listener.endereco;
        Self {
            addr,
            tx_desligar,
            listener,
            armazenamento,
        }
    }

    async fn encerrar(self) {
        let _ = self.tx_desligar.send(true);
        tokio::time::timeout(Duration::from_secs(15), self.listener.aguardar())
            .await
            .expect("servidor Librarian deve encerrar limpo");
        self.armazenamento.fechar();
    }
}

fn pseudo_aleatorio(n: usize, semente: u64) -> Vec<u8> {
    let mut x = semente;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as u8
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_desktop_librarian_completo_offline_testemunha_restore_zk_m1() {
    // -------------------------------------------------------------------------
    // Setup: PC-A cria a Rede Pessoal, pareia com o Librarian real (M5) e PC-B
    // -------------------------------------------------------------------------
    let mut pc_a = NoDesktop::novo(Some("trabalho"));
    let criado = pc_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let codigo_recuperacao = criado.codigo_recuperacao.as_str().to_string();
    let dono_id = criado.dono_id.clone();

    let dir_lib = tempfile::tempdir().unwrap();
    let id_lib = Arc::new(IdentidadeLibrarian::carregar_ou_criar(dir_lib.path(), "NAS-Librarian").unwrap());
    let arm_lib = Arc::new(ArmazenamentoLibrarian::abrir(dir_lib.path(), None).unwrap());

    // Pareamento real desktop <-> Librarian (envia log_eventos + somente K_rede, M5).
    let membro_lib = parear_librarian_real(&mut pc_a, dir_lib.path(), &id_lib, &arm_lib).await;
    assert_eq!(membro_lib.dono_id, dono_id);
    // Verifica que M5 semeou o log de dispositivos imediatamente no pareamento!
    let dono_store = arm_lib.dono(&dono_id).unwrap();
    assert!(
        dono_store.cabeca_log().unwrap().seq >= 2,
        "log precisa ter sido semeado no pareamento (M5)"
    );

    // Sobe o servidor real `atelier-librarian` em loopback mTLS.
    let srv = ServidorLibrarianTeste::subir(
        Arc::clone(&arm_lib),
        Arc::clone(&id_lib),
        membro_lib,
    )
    .await;
    let addr_lib = srv.addr;

    // PC-A registra e testa conexão mTLS com o Librarian.
    let info_lib_a = pc_a
        .gerente
        .registrar_e_conectar_librarian(id_lib.device_pub(), addr_lib)
        .await
        .unwrap();
    assert_eq!(info_lib_a.device_pub, id_lib.device_pub());

    // PC-B pareia com PC-A enquanto ambos estão online, depois fica offline antes de PC-A gravar novos dados!
    let pc_b = NoDesktop::novo(None);
    parear_par_por_qr(&mut pc_a, &pc_b, "PC-B").await;
    pc_b.gerente.pausar_rede().await.unwrap();

    // Captura chaves operacionais de PC-A para conferência Zero-Knowledge no Cenário 4.
    let anel_a = pc_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let cam_banc_a = pc_a.caminho_bancada("trabalho");
    let dev_a = DeviceLocal::carregar_ou_criar_em(&pc_a.pasta_atelier).unwrap();
    let conn_a = db::abrir_conexao_sync(&workspace::banco_da(&cam_banc_a), &dev_a).unwrap();
    let bancada_id: String = conn_a
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
        .unwrap();

    // -------------------------------------------------------------------------
    // Cenário 1: PC-A grava itens, arquivos (100 B, 9.000 B e > 512 KiB) e cofre,
    // faz push ao Librarian e DESLIGA COMPLETAMENTE; PC-B sobe depois e baixa via
    // fallback `par > librarian`!
    // -------------------------------------------------------------------------
    let tipo_id: i64 = db::criar_tipo(&conn_a, &json!({ "nome": "Nota" })).unwrap();
    db::criar_item(
        &conn_a,
        &json!({
            "tipo_id": tipo_id,
            "titulo": TITULO_ITEM_OFFLINE,
            "corpo": CORPO_ITEM_OFFLINE,
            "modelo_id": null,
        }),
    )
    .unwrap();

    // Dois arquivos distintos na mesma faixa M1 (100 B vs 9.000 B → ambos 16 KiB no NAS!)
    // + 1 arquivo multi-chunk (600 KiB → 2 chunks).
    // Usando extensão `.png` para desativar compressão e testar exatamente 100 B vs 9.000 B brutos.
    let bytes_100 = pseudo_aleatorio(100, 0x1001);
    let bytes_9000 = pseudo_aleatorio(9_000, 0x9001);
    let bytes_grande = pseudo_aleatorio(600 * 1024, 0x6001);

    let pasta_a = PathBuf::from(&cam_banc_a);
    let rel_100 = "itens/m1/pequeno.png";
    let rel_9000 = "itens/m1/medio.png";
    let rel_grande = "itens/m1/grande.png";
    for (rel, dados) in [
        (rel_100, bytes_100.as_slice()),
        (rel_9000, bytes_9000.as_slice()),
        (rel_grande, bytes_grande.as_slice()),
    ] {
        let p = pasta_a.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, dados).unwrap();
        sync_arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel).unwrap();
    }
    drop(conn_a);

    // Grava segredo no cofre.db do workspace em PC-A.
    cofre::criar_com_device(
        &cam_banc_a,
        "API_PRODUCAO_KEY",
        "token de produção",
        "api_producao_key",
        SEGREDO_VALOR_COFRE,
        None,
        &dev_a,
    )
    .unwrap();

    // Push Zero-Knowledge de PC-A para o Librarian.
    let res_push = pc_a.gerente.sincronizar_push_librarian().await.unwrap();
    assert!(res_push.objetos_gravados > 0, "deve ter enviado objetos ao Librarian");
    assert!(res_push.chunks_novos >= 4, "esperado >= 4 chunks (1 + 1 + 2): {res_push:?}");

    // Guarda o chunk_hash dos dois arquivos (100 B e 9.000 B) para conferir M1 no Cenário 4.
    let (_, k_banc_bytes) = anel_a.k_workspace_vigente(&bancada_id).unwrap();
    let hash_chunk_100 = derivar_chunk_hash_librarian(
        k_banc_bytes,
        &blake3::hash(&bytes_100).to_hex(),
    );
    let hash_chunk_9000 = derivar_chunk_hash_librarian(
        k_banc_bytes,
        &blake3::hash(&bytes_9000).to_hex(),
    );

    // PC-A DESLIGA COMPLETAMENTE!
    pc_a.gerente.pausar_rede().await.unwrap();
    drop(pc_a);

    // PC-B sobe com PC-A totalmente offline, registra o Librarian e dispara `sincronizar_agora`
    // → fallback automático `par > librarian`!
    pc_b.gerente.retomar_rede().await.unwrap();
    let info_lib_b = pc_b
        .gerente
        .registrar_e_conectar_librarian(id_lib.device_pub(), addr_lib)
        .await
        .unwrap();
    assert_eq!(info_lib_b.device_pub, id_lib.device_pub());
    pc_b.gerente.sincronizar_agora().await.unwrap();

    // Verifica que PC-B convergiu 100% dos documentos (itens), do cofre e dos arquivos em disco!
    let cam_banc_b = pc_b.caminho_bancada("trabalho");
    let dev_b = DeviceLocal::carregar_ou_criar_em(&pc_b.pasta_atelier).unwrap();
    let conn_b = db::abrir_conexao_sync(&workspace::banco_da(&cam_banc_b), &dev_b).unwrap();
    let corpo_b: String = conn_b
        .query_row(
            "SELECT corpo FROM itens WHERE titulo = ?1 AND apagado_em IS NULL",
            [TITULO_ITEM_OFFLINE],
            |r| r.get(0),
        )
        .expect("item gravado por PC-A deve ter chegado ao PC-B via fallback Librarian");
    assert_eq!(corpo_b, CORPO_ITEM_OFFLINE);
    drop(conn_b);

    let pasta_b = PathBuf::from(&cam_banc_b);
    assert_eq!(std::fs::read(pasta_b.join(rel_100)).unwrap(), bytes_100);
    assert_eq!(std::fs::read(pasta_b.join(rel_9000)).unwrap(), bytes_9000);
    assert_eq!(std::fs::read(pasta_b.join(rel_grande)).unwrap(), bytes_grande);

    let segs_b = cofre::listar(&cam_banc_b, None, None).unwrap();
    let seg_b = segs_b
        .iter()
        .find(|s| s.nome == "API_PRODUCAO_KEY")
        .expect("segredo do cofre deve ter chegado ao PC-B via fallback Librarian");
    assert_eq!(cofre::valor(&cam_banc_b, seg_b.id).unwrap(), SEGREDO_VALOR_COFRE);

    // -------------------------------------------------------------------------
    // Cenário 2: Testemunha de vigência via Librarian (com PC-A offline!)
    // -------------------------------------------------------------------------
    let agora_renov = agora_unix();
    let renovado = pc_b
        .gerente
        .renovar_vigencia_via_librarian(Some(agora_renov), true)
        .await
        .expect("Librarian deve testemunhar renovação de vigência de PC-B com PC-A offline");
    assert_eq!(renovado.assinaturas.len(), 2, "atestado renovado exige 2 assinaturas (PC-B + Librarian)");
    assert!(
        renovado.assinaturas.iter().any(|s| s.assinante_pub == id_lib.device_pub()),
        "assinatura da testemunha Librarian deve constar no atestado renovado"
    );
    assert_eq!(
        renovado.expira_em - renovado.emitido_em,
        TTL_VIGENCIA_PAR_SEGS,
        "validade renovada deve ser de 180 dias"
    );

    // Confere persistência no `catalogo_dono.db` de PC-B e validação rigorosa (A6).
    {
        let cat_b = CatalogoDono::abrir(&pc_b.gerente.caminho_catalogo()).unwrap();
        let estado_b = cat_b.reconstruir_estado_atual().unwrap();
        let atestados_ativos: HashMap<[u8; 32], _> = cat_b
            .listar_atestados()
            .unwrap()
            .into_iter()
            .filter(|r| r.anulado_em.is_none())
            .map(|r| (r.device_pub, r.atestado))
            .collect();
        verificar_atestado_com_testemunhas(&renovado, &estado_b, &atestados_ativos, agora_renov)
            .expect("atestado testemunhado pelo Librarian deve passar em verificar_atestado_com_testemunhas");
    }

    // Desliga PC-B também! Agora ZERO PCs da rede estão ligados — apenas o Librarian.
    pc_b.gerente.pausar_rede().await.unwrap();
    drop(pc_b);

    // -------------------------------------------------------------------------
    // Cenário 3: Restore do zero (`atelier-restore/1`) num PC virgem
    // -------------------------------------------------------------------------
    let pc_virgem = NoDesktop::novo(None);
    assert!(
        !pc_virgem.gerente.caminho_catalogo().exists(),
        "PC virgem começa sem catalogo_dono.db"
    );

    let res_restore = pc_virgem
        .gerente
        .restaurar_do_librarian(
            &codigo_recuperacao,
            addr_lib,
            "PC-Virgem-Restaurado",
            Some(vec!["127.0.0.1".into()]),
            Some(0),
        )
        .await
        .expect("restore do zero via atelier-restore/1 deve concluir sem nenhum outro PC online");

    assert_eq!(res_restore.dono_id, dono_id);
    assert!(
        res_restore.workspaces_restaurados.iter().any(|n| n.eq_ignore_ascii_case("trabalho")),
        "workspace 'trabalho' deve estar restaurado: {:?}",
        res_restore.workspaces_restaurados
    );
    assert!(res_restore.objetos_restaurados > 0);
    assert!(res_restore.cofres_restaurados > 0);
    assert!(res_restore.chunks_restaurados >= 4);

    // Confere dados restaurados no disco do PC virgem: itens, cofre e arquivos byte a byte!
    let cam_banc_v = pc_virgem.caminho_bancada("trabalho");
    let dev_v = DeviceLocal::carregar_ou_criar_em(&pc_virgem.pasta_atelier).unwrap();
    let conn_v = db::abrir_conexao_sync(&workspace::banco_da(&cam_banc_v), &dev_v).unwrap();
    let corpo_v: String = conn_v
        .query_row(
            "SELECT corpo FROM itens WHERE titulo = ?1 AND apagado_em IS NULL",
            [TITULO_ITEM_OFFLINE],
            |r| r.get(0),
        )
        .expect("item restaurado no PC virgem");
    assert_eq!(corpo_v, CORPO_ITEM_OFFLINE);
    drop(conn_v);

    let pasta_v = PathBuf::from(&cam_banc_v);
    assert_eq!(std::fs::read(pasta_v.join(rel_100)).unwrap(), bytes_100);
    assert_eq!(std::fs::read(pasta_v.join(rel_9000)).unwrap(), bytes_9000);
    assert_eq!(std::fs::read(pasta_v.join(rel_grande)).unwrap(), bytes_grande);

    let segs_v = cofre::listar(&cam_banc_v, None, None).unwrap();
    let seg_v = segs_v
        .iter()
        .find(|s| s.nome == "API_PRODUCAO_KEY")
        .expect("segredo do cofre restaurado no PC virgem");
    assert_eq!(cofre::valor(&cam_banc_v, seg_v.id).unwrap(), SEGREDO_VALOR_COFRE);

    pc_virgem.gerente.pausar_rede().await.unwrap();
    drop(pc_virgem);

    // -------------------------------------------------------------------------
    // Cenário 4: Varredura Zero-Knowledge + Prova do achado M1 fechado no NAS
    // -------------------------------------------------------------------------
    srv.encerrar().await;

    let dir_dono = dir_lib.path().join("donos").join(&dono_id);
    assert!(!dir_dono.join("indice.db-wal").exists(), "WAL do Librarian fechado");

    // 4a. Zero-Knowledge: nenhum plaintext e nenhuma chave de workspace/cofre/catálogo/canal no NAS!
    let plaintexts_proibidos: &[&[u8]] = &[
        TITULO_ITEM_OFFLINE.as_bytes(),
        CORPO_ITEM_OFFLINE.as_bytes(),
        SEGREDO_VALOR_COFRE.as_bytes(),
        b"API_PRODUCAO_KEY",
        &bytes_100,
        &bytes_9000[..64],
        &bytes_grande[..64],
    ];
    let mut chaves_proibidas: Vec<[u8; 32]> = Vec::new();
    for k in anel_a.k_catalogo.values() {
        chaves_proibidas.push(*k);
    }
    for mapa in anel_a.k_workspace.values() {
        chaves_proibidas.extend(mapa.values().copied());
    }
    for mapa in anel_a.k_cofre_sync.values() {
        chaves_proibidas.extend(mapa.values().copied());
    }
    for mapa in anel_a.k_canal.values() {
        chaves_proibidas.extend(mapa.values().copied());
    }
    assert!(!chaves_proibidas.is_empty());

    for arq in arquivos_recursivos(dir_lib.path()) {
        let bytes = std::fs::read(&arq).unwrap();
        for claro in plaintexts_proibidos {
            assert!(
                !contem_subslice(&bytes, claro),
                "vazamento de plaintext no Librarian em '{}'",
                arq.display()
            );
        }
        for chave in &chaves_proibidas {
            let chave_hex = hex(chave);
            assert!(
                !contem_subslice(&bytes, chave) && !contem_subslice(&bytes, chave_hex.as_bytes()),
                "vazamento de chave de leitura no Librarian em '{}'",
                arq.display()
            );
        }
    }

    // 4b. M1 fechado: os dois arquivos de 100 B e 9.000 B (mesma faixa de 16 KiB) ocupam
    // EXATAMENTE 16.384 bytes no disco do NAS e têm `chunks_cifrados.tamanho == 16.384` no SQLite,
    // sem nenhum prefixo de comprimento real em claro!
    let h100 = hex(&hash_chunk_100);
    let h9000 = hex(&hash_chunk_9000);
    let disco_100 = std::fs::read(dir_dono.join("chunks").join(&h100[..2]).join(&h100)).unwrap();
    let disco_9000 = std::fs::read(dir_dono.join("chunks").join(&h9000[..2]).join(&h9000)).unwrap();

    assert_eq!(disco_100.len(), tamanho_faixa_aead(100));
    assert_eq!(disco_9000.len(), tamanho_faixa_aead(9_000));
    assert_eq!(disco_100.len(), 16 * 1024);
    assert_eq!(disco_9000.len(), 16 * 1024);
    assert_eq!(disco_100.len(), disco_9000.len());
    assert_ne!(&disco_100[..8], &(100u64).to_le_bytes());
    assert_ne!(&disco_9000[..8], &(9_000u64).to_le_bytes());

    let conn_idx = Connection::open(dir_dono.join("indice.db")).unwrap();
    let tam_sql_100: i64 = conn_idx
        .query_row(
            "SELECT tamanho FROM chunks_cifrados WHERE chunk_hash = ?1",
            [hash_chunk_100.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    let tam_sql_9000: i64 = conn_idx
        .query_row(
            "SELECT tamanho FROM chunks_cifrados WHERE chunk_hash = ?1",
            [hash_chunk_9000.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tam_sql_100, 16 * 1024);
    assert_eq!(tam_sql_9000, 16 * 1024);
    assert_eq!(tam_sql_100, tam_sql_9000);

    // Todos os objetos compactados e todos os chunks no SQLite do Librarian têm tamanho exato de faixa M1.
    let tamanhos_objs: Vec<usize> = conn_idx
        .prepare("SELECT length(envelope_cifrado) FROM objetos_compactados")
        .unwrap()
        .query_map([], |r| Ok(r.get::<_, i64>(0)? as usize))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!tamanhos_objs.is_empty());
    for t in tamanhos_objs {
        assert!(eh_tamanho_faixa_aead(t), "objeto compactado com tamanho {t} fora de faixa M1");
    }

    let tamanhos_chunks: Vec<usize> = conn_idx
        .prepare("SELECT tamanho FROM chunks_cifrados")
        .unwrap()
        .query_map([], |r| Ok(r.get::<_, i64>(0)? as usize))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!tamanhos_chunks.is_empty());
    for t in tamanhos_chunks {
        assert!(eh_tamanho_faixa_aead(t), "chunk com tamanho {t} fora de faixa M1");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fallback_carga_p0_par_maior_que_librarian_quando_par_offline() {
    let mut pc_a = NoDesktop::novo(Some("projetos"));
    let criado = pc_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criado.dono_id.clone();

    let dir_lib = tempfile::tempdir().unwrap();
    let id_lib = Arc::new(IdentidadeLibrarian::carregar_ou_criar(dir_lib.path(), "NAS-P0").unwrap());
    let arm_lib = Arc::new(ArmazenamentoLibrarian::abrir(dir_lib.path(), None).unwrap());
    let membro_lib = parear_librarian_real(&mut pc_a, dir_lib.path(), &id_lib, &arm_lib).await;
    let srv = ServidorLibrarianTeste::subir(Arc::clone(&arm_lib), Arc::clone(&id_lib), membro_lib).await;

    pc_a.gerente
        .registrar_e_conectar_librarian(id_lib.device_pub(), srv.addr)
        .await
        .unwrap();

    let pc_b = NoDesktop::novo(None);
    parear_par_por_qr(&mut pc_a, &pc_b, "PC-B-P0").await;

    // Cria um arquivo em PC-A, faz push ao Librarian e sincroniza P1 via Librarian.
    let cam_a = pc_a.caminho_bancada("projetos");
    let dev_a = DeviceLocal::carregar_ou_criar_em(&pc_a.pasta_atelier).unwrap();
    let conn_a = db::abrir_conexao_sync(&workspace::banco_da(&cam_a), &dev_a).unwrap();
    let rel_p0 = "itens/p0/manual.bin";
    let conteudo_p0 = pseudo_aleatorio(42_000, 0x4242);
    let caminho_a = PathBuf::from(&cam_a).join(rel_p0);
    std::fs::create_dir_all(caminho_a.parent().unwrap()).unwrap();
    std::fs::write(&caminho_a, &conteudo_p0).unwrap();
    let arq_a = sync_arquivos::registrar_arquivo_local(&conn_a, Path::new(&cam_a), rel_p0).unwrap();
    drop(conn_a);

    // Pausa PC-B antes do push para que o arquivo só exista no Librarian quando PC-A sair.
    pc_b.gerente.pausar_rede().await.unwrap();
    pc_a.gerente.sincronizar_push_librarian().await.unwrap();
    pc_a.gerente.pausar_rede().await.unwrap();
    drop(pc_a);

    // PC-B sobe com PC-A offline, registra Librarian e recebe o manifesto via P1 fallback,
    // depois remove o arquivo local (forçando estado `remoto`) e testa hidratação P0 pura via `bombear_fila_carga`!
    pc_b.gerente.retomar_rede().await.unwrap();
    pc_b.gerente
        .registrar_e_conectar_librarian(id_lib.device_pub(), srv.addr)
        .await
        .unwrap();
    pc_b.gerente.sincronizar_agora().await.unwrap();

    let cam_b = pc_b.caminho_bancada("projetos");
    let caminho_b = PathBuf::from(&cam_b).join(rel_p0);
    assert_eq!(std::fs::read(&caminho_b).unwrap(), conteudo_p0);

    // Simula arquivo ainda remoto (remove do disco e marca estado_local='remoto' no SQLite)
    // e verifica que `enfileirar_hidratacao_p0` + `aguardar_hidratacao_p0` baixa do Librarian via `bombear_fila_carga`!
    std::fs::remove_file(&caminho_b).unwrap();
    let dev_b = DeviceLocal::carregar_ou_criar_em(&pc_b.pasta_atelier).unwrap();
    let conn_b = db::abrir_conexao_sync(&workspace::banco_da(&cam_b), &dev_b).unwrap();
    let bid: String = conn_b
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'bancada_id'", [], |r| r.get(0))
        .unwrap();
    conn_b
        .execute(
            "UPDATE sync_arquivos SET estado_local = 'remoto', staging_baixados = 0 WHERE arquivo_uuid = ?1",
            [&arq_a.arquivo_uuid],
        )
        .unwrap();
    drop(conn_b);

    let _ = pc_b.gerente.enfileirar_hidratacao_p0(&bid, rel_p0).unwrap();
    let hidratou = pc_b
        .gerente
        .aguardar_hidratacao_p0(&bid, &arq_a.arquivo_uuid, Duration::from_secs(10))
        .await
        .unwrap();
    assert!(hidratou, "hidratação P0 deve concluir automaticamente via fallback Librarian");
    assert_eq!(std::fs::read(&caminho_b).unwrap(), conteudo_p0);

    let _ = dono_id;
    pc_b.gerente.pausar_rede().await.unwrap();
    drop(pc_b);
    srv.encerrar().await;
}
