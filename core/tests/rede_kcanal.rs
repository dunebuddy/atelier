//! Onda 1B / Fatia 2 — ciclo de vida completo de `K_canal_vN` (escopos `"canal:<uuid>"`) e
//! retrocompatibilidade com pares v0.5.3:
//!
//! 1. Gênese de `K_canal_v1` (`geral`, `diretorio`) + canal customizado no log assinado;
//! 2. Pareamento de `Par` recebendo versões vigentes e históricas; `Companion` sem canais;
//! 3. Revogação de `Par` rotacionando todos os canais para `v2` (CRÍTICO 6);
//! 4. Criação offline concorrente de `K_canal_v1` do mesmo canal sem suspensão (CRÍTICO 1.1);
//! 5. Retrocompat de `PayloadCatalogoSync` e `par_suporta_sync_chat` (ALTO 1.3).

#![cfg(feature = "rede")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use atelier_core::workspace::Config;
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{AnelChavesRede, ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::cripto::abrir_envelope_chave;
use atelier_core::rede::gerente::{
    CANAL_DIRETORIO_ID, CANAL_GERAL_UUID, RedeGerente, ReqEntrarRede, ResultadoEntrarRede,
};
use atelier_core::rede::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, PayloadDelegar, PayloadRevogar, PayloadRotacionar,
    ResultadoMescla, TipoEventoLog, escopos_canal_sem_rotacao, mesclar_cadeias,
    reconstruir_estado,
};
use atelier_core::rede::protocolo_p1::{
    WorkspaceCatalogoSync, CanalCatalogoSync, MensagemP1, PayloadCatalogoSync, selar_catalogo_sync,
};
use atelier_core::rede::semente::SementeOffline;
use atelier_core::rede::sync_catalogo::montar_payload_catalogo_sync;
use atelier_core::rede::tipos::{
    AtestadoVigencia, EnvelopeChave, ErroRede, EstadoWorker, PapelDispositivo, TipoChave,
};
use atelier_core::rede::catalogo::PreferenciaGlobalSync;
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;
use uuid::Uuid;

// ---------- Infra de teste ----------

struct PastaTemp(PathBuf);

impl PastaTemp {
    fn nova(nome: &str) -> Self {
        let p = std::env::temp_dir().join(format!("atelier-kcanal-{nome}-{}", Uuid::new_v4()));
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
    _tmp: PastaTemp,
    g: Arc<RedeGerente>,
    rx: broadcast::Receiver<Value>,
    chaveiro: Arc<ChaveiroMemoria>,
}

fn novo_no(nome: &str) -> No {
    let tmp = PastaTemp::nova(nome);
    let chaveiro = Arc::new(ChaveiroMemoria::novo());
    let cfg = Arc::new(RwLock::new(Config::default()));
    let (tx, rx) = broadcast::channel(256);
    let g = Arc::new(
        RedeGerente::novo(tmp.path().to_path_buf(), chaveiro.clone(), cfg.clone(), tx)
            .com_loopback_teste(true),
    );
    g.configurar_estado_cfg(cfg, tmp.path().join("config.toml"));
    No {
        _tmp: tmp,
        g,
        rx,
        chaveiro,
    }
}

fn catalogo(no: &No) -> CatalogoDono {
    CatalogoDono::abrir(&no.g.caminho_catalogo()).unwrap()
}

fn estado(no: &No) -> EstadoConfianca {
    catalogo(no).reconstruir_estado_atual().unwrap()
}

fn anel(no: &No, dono_id: &str) -> AnelChavesRede {
    no.chaveiro.carregar_anel(dono_id).unwrap().unwrap()
}

fn escopo(cid: &str) -> String {
    format!("canal:{cid}")
}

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
                Err(e) => panic!("canal da tela fechou antes da aprovação: {e}"),
            }
        }
    })
    .await
    .expect("timeout aguardando pedido de aprovação no servidor")
}

/// Pareia `cliente` em `servidor` via QR com aprovação humana no servidor; devolve `device_pub`.
async fn parear(servidor: &mut No, cliente: &No, papel: PapelDispositivo, nome: &str) -> [u8; 32] {
    let dados = servidor
        .g
        .iniciar_pareamento(papel, Vec::new())
        .await
        .unwrap();
    let cli = Arc::clone(&cliente.g);
    let nome_c = nome.to_string();
    let h = tokio::spawn(async move {
        cli.entrar_na_rede(ReqEntrarRede {
            qr_payload: Some(dados.qr_payload),
            papel: Some(papel),
            nome_dispositivo: Some(nome_c),
            ..Default::default()
        })
        .await
    });
    let sessao = esperar_aprovacao_servidor(&mut servidor.rx).await;
    servidor.g.confirmar_sas(&sessao, true).unwrap();
    match h.await.unwrap().unwrap() {
        ResultadoEntrarRede::Concluido { device_id, .. } => {
            let st = estado(servidor);
            st.dispositivos
                .values()
                .find(|d| d.device_id == device_id)
                .map(|d| d.device_pub)
                .expect("dispositivo pareado no log do servidor")
        }
        outro => panic!("pareamento por QR deveria concluir direto, veio {outro:?}"),
    }
}

fn x25519_de(st: &EstadoConfianca, device_pub: &[u8; 32]) -> [u8; 32] {
    st.dispositivos.get(device_pub).unwrap().x25519_pub
}

/// Envelopes de `(escopo, versao)` vigentes no log assinado.
fn envelopes_vigentes(
    cat: &CatalogoDono,
    st: &EstadoConfianca,
    escopo_id: &str,
    versao: u32,
) -> Vec<EnvelopeChave> {
    cat.listar_envelopes(None, Some(escopo_id), Some(versao))
        .unwrap()
        .into_iter()
        .filter(|e| st.hashes_envelopes_vigentes.contains(&e.hash_blake3))
        .collect()
}

// ---------- 1. Gênese + canal customizado ----------

#[tokio::test]
async fn kcanal_1_genese_e_canal_customizado_no_log_assinado_com_hashes() {
    let a = novo_no("genese-a");
    let criado = a
        .g
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let semente = SementeOffline::de_codigo(criado.codigo_recuperacao.as_str()).unwrap();
    let raiz = semente.derivar_raiz();

    let cat = catalogo(&a);
    let st = estado(&a);
    let ka = anel(&a, &criado.dono_id);
    let eu_pub = ka.device_ed25519_pub();
    let eu_x = ka.device_x25519_pub();
    let ident = cat.obter_identidade().unwrap().unwrap();

    // Gênese: `geral` e `diretorio` nascem em `v = 1` dentro do próprio `Delegar` seq=1.
    let log = cat.listar_log_dispositivos().unwrap();
    assert_eq!(log.len(), 1, "gênese não pode gerar eventos extras");
    let genese: PayloadDelegar = serde_json::from_str(&log[0].payload_json).unwrap();
    for cid in [CANAL_GERAL_UUID, CANAL_DIRETORIO_ID] {
        let esc = escopo(cid);
        assert_eq!(genese.chaves_versao.get(&esc), Some(&1));
        assert_eq!(st.chave_versao_vigente.get(&esc), Some(&1));
        let k_anel = *ka.k_canal_versao(cid, 1).expect("K_canal_v1 no anel");

        let envs = envelopes_vigentes(&cat, &st, &esc, 1);
        let dests: BTreeSet<[u8; 32]> = envs.iter().map(|e| e.destinatario_pub).collect();
        assert_eq!(dests, BTreeSet::from([ident.r_pub, eu_x]));
        for env in &envs {
            assert_eq!(env.tipo_chave, TipoChave::Canal);
            assert_eq!(*blake3::hash(&env.ciphertext).as_bytes(), env.hash_blake3);
            assert!(genese.envelopes_hashes.contains(&env.hash_blake3));
            let aberta = if env.destinatario_pub == eu_x {
                abrir_envelope_chave(&ka.device_x25519_priv, env).unwrap()
            } else {
                raiz.abrir_envelope_recuperacao(env).unwrap()
            };
            assert_eq!(aberta.as_bytes(), &k_anel);
        }
        let linha = cat.obter_canal_catalogo(cid).unwrap().expect("catalogo_canais");
        assert_eq!(linha.chave_versao_vigente, 1);
    }
    assert_ne!(
        ka.k_canal_versao(CANAL_GERAL_UUID, 1),
        ka.k_canal_versao(CANAL_DIRETORIO_ID, 1),
        "chaves de canal independentes"
    );
    drop(cat);

    // Idempotência: canal já existente no anel e no log devolve a versão sem novo evento.
    assert_eq!(a.g.garantir_chave_canal(CANAL_GERAL_UUID).unwrap(), 1);
    assert_eq!(catalogo(&a).listar_log_dispositivos().unwrap().len(), 1);

    // Canal customizado: `Rotacionar` assinado pelo admin com versão e hashes dos envelopes.
    let custom = Uuid::new_v4().to_string();
    assert_eq!(a.g.garantir_chave_canal(&custom).unwrap(), 1);
    assert_eq!(a.g.garantir_chave_canal(&custom).unwrap(), 1, "idempotente");
    let cat = catalogo(&a);
    let log = cat.listar_log_dispositivos().unwrap();
    assert_eq!(log.len(), 2);
    let ev = &log[1];
    assert_eq!(ev.tipo, TipoEventoLog::Rotacionar);
    assert_eq!(ev.ator_pub, eu_pub);
    let rot: PayloadRotacionar = serde_json::from_str(&ev.payload_json).unwrap();
    assert_eq!(rot.nova_chave_versao, BTreeMap::from([(escopo(&custom), 1)]));
    assert!(!rot.substituir_envelopes);
    let st = cat.reconstruir_estado_atual().unwrap();
    let envs = envelopes_vigentes(&cat, &st, &escopo(&custom), 1);
    let hashes: BTreeSet<[u8; 32]> = envs.iter().map(|e| e.hash_blake3).collect();
    assert_eq!(hashes, rot.envelopes_hashes.iter().copied().collect());
    assert_eq!(hashes.len(), 2, "R_pub + único Par ativo");
    let ka = anel(&a, &criado.dono_id);
    for env in &envs {
        if env.destinatario_pub == eu_x {
            let k = abrir_envelope_chave(&ka.device_x25519_priv, env).unwrap();
            assert_eq!(Some(k.as_bytes()), ka.k_canal_versao(&custom, 1));
        }
    }
    assert_eq!(
        cat.obter_canal_catalogo(&custom).unwrap().unwrap().chave_versao_vigente,
        1
    );

    // Identificadores que forjariam outro escopo são rejeitados.
    for ruim in ["", "bancada:x", "a b", "canal:x:y"] {
        assert!(
            matches!(a.g.garantir_chave_canal(ruim), Err(ErroRede::Invalido(_))),
            "id de canal '{ruim}' deveria ser rejeitado"
        );
    }

    a.g.pausar_rede().await.unwrap();
}

// ---------- 2. Pareamento: Par recebe vigentes + históricas; Companion nada ----------

#[tokio::test]
async fn kcanal_2_pareamento_par_recebe_vigentes_e_historicas_companion_nao_recebe_canais() {
    let mut a = novo_no("par-a");
    let c = novo_no("par-c");
    let b = novo_no("par-b");
    let comp = novo_no("par-comp");
    let criado = a
        .g
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono = criado.dono_id.clone();
    let custom = Uuid::new_v4().to_string();
    assert_eq!(a.g.garantir_chave_canal(&custom).unwrap(), 1);

    // Gera histórico: pareia C e o revoga (todos os canais vão para v2).
    let c_pub = parear(&mut a, &c, PapelDispositivo::Par, "C").await;
    a.g.revogar_dispositivo(&hex(&c_pub), Some("teste".into()))
        .await
        .unwrap();
    let canais = [CANAL_GERAL_UUID, CANAL_DIRETORIO_ID, custom.as_str()];
    for cid in canais {
        assert_eq!(estado(&a).chave_versao_vigente.get(&escopo(cid)), Some(&2));
    }

    // Pareia B (Par): Delegar com `chaves_versao = 2` e envelopes v1 + v2 de cada canal.
    let b_pub = parear(&mut a, &b, PapelDispositivo::Par, "B").await;
    let log = catalogo(&a).listar_log_dispositivos().unwrap();
    let del_b = log
        .iter()
        .rev()
        .find(|e| e.tipo == TipoEventoLog::Delegar && e.alvo_pub == Some(b_pub))
        .unwrap();
    let pd: PayloadDelegar = serde_json::from_str(&del_b.payload_json).unwrap();
    let ka = anel(&a, &dono);
    let kb = anel(&b, &dono);
    for cid in canais {
        assert_eq!(pd.chaves_versao.get(&escopo(cid)), Some(&2), "{cid}");
        for v in [1, 2] {
            assert_eq!(
                kb.k_canal_versao(cid, v),
                ka.k_canal_versao(cid, v),
                "B deve abrir K_canal v{v} de '{cid}' idêntica à de A"
            );
            assert!(kb.k_canal_versao(cid, v).is_some());
        }
    }
    // B já registra os canais em `catalogo_canais` desde a entrada.
    for cid in canais {
        assert_eq!(
            catalogo(&b)
                .obter_canal_catalogo(cid)
                .unwrap()
                .map(|c| c.chave_versao_vigente),
            Some(2)
        );
    }

    // Companion: nenhum envelope `Canal` no Delegar, anel sem `k_canal`.
    let comp_pub = parear(&mut a, &comp, PapelDispositivo::Companion, "Celular").await;
    let log = catalogo(&a).listar_log_dispositivos().unwrap();
    let del_comp = log
        .iter()
        .rev()
        .find(|e| e.tipo == TipoEventoLog::Delegar && e.alvo_pub == Some(comp_pub))
        .unwrap();
    let pdc: PayloadDelegar = serde_json::from_str(&del_comp.payload_json).unwrap();
    assert!(pdc.chaves_versao.keys().all(|k| !k.starts_with("canal:")));
    assert!(anel(&comp, &dono).k_canal.is_empty());
    let st = estado(&a);
    let comp_x = x25519_de(&st, &comp_pub);
    assert!(
        catalogo(&a)
            .listar_envelopes_para_destinatario(&comp_x)
            .unwrap()
            .iter()
            .all(|e| e.tipo_chave != TipoChave::Canal)
    );

    // `PayloadCatalogoSync`: Companion recebe `canais = []` e zero envelopes `Canal`;
    // Par recebe todos os canais com a versão do log e `suporta_sync_chat = true`.
    let (p_comp, _) = montar_payload_catalogo_sync(
        &catalogo(&a),
        0,
        None,
        PapelDispositivo::Companion,
        &comp_x,
        &[],
    )
    .unwrap();
    assert!(p_comp.canais.is_empty());
    assert!(p_comp.envelopes.iter().all(|e| e.tipo_chave != TipoChave::Canal));
    let b_x = x25519_de(&st, &b_pub);
    let (p_par, _) =
        montar_payload_catalogo_sync(&catalogo(&a), 0, None, PapelDispositivo::Par, &b_x, &[])
            .unwrap();
    assert!(p_par.suporta_sync_chat);
    let canais_par: BTreeMap<String, u32> = p_par
        .canais
        .iter()
        .map(|c| (c.canal_uuid.clone(), c.chave_versao_vigente))
        .collect();
    for cid in canais {
        assert_eq!(canais_par.get(cid), Some(&2));
    }
    assert!(
        p_par
            .envelopes
            .iter()
            .filter(|e| e.tipo_chave == TipoChave::Canal)
            .count()
            >= 6,
        "Par recebe v1 + v2 dos 3 canais"
    );

    for no in [&b, &comp, &c, &a] {
        let _ = no.g.pausar_rede().await;
    }
}

// ---------- 3. Revogação de Par rotaciona todos os canais ----------

#[tokio::test]
async fn kcanal_3_revogacao_par_rotaciona_todos_os_canais_para_v2_sem_entregar_ao_revogado() {
    let mut a = novo_no("rev-a");
    let b = novo_no("rev-b");
    let c = novo_no("rev-c");
    let criado = a
        .g
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono = criado.dono_id.clone();
    let raiz = SementeOffline::de_codigo(criado.codigo_recuperacao.as_str())
        .unwrap()
        .derivar_raiz();
    let b_pub = parear(&mut a, &b, PapelDispositivo::Par, "B").await;
    let c_pub = parear(&mut a, &c, PapelDispositivo::Par, "C").await;
    let custom = Uuid::new_v4().to_string();
    assert_eq!(a.g.garantir_chave_canal(&custom).unwrap(), 1);
    let canais = [CANAL_GERAL_UUID, CANAL_DIRETORIO_ID, custom.as_str()];

    // C (ainda par) recebe o canal customizado v1 pelo catálogo.
    aguardar_ate(
        Duration::from_secs(10),
        || anel(&c, &dono).k_canal_versao(&custom, 1).is_some(),
        "C receber K_canal v1 do canal customizado",
    )
    .await;
    let v1_antes: BTreeMap<String, [u8; 32]> = canais
        .iter()
        .map(|cid| (cid.to_string(), *anel(&a, &dono).k_canal_versao(cid, 1).unwrap()))
        .collect();

    let res = a
        .g
        .revogar_dispositivo(&hex(&c_pub), Some("notebook perdido".into()))
        .await
        .unwrap();
    for cid in canais {
        assert_eq!(res.novas_versoes.get(&escopo(cid)), Some(&2), "{cid}");
    }

    let cat = catalogo(&a);
    let st = cat.reconstruir_estado_atual().unwrap();
    let ka = anel(&a, &dono);
    let a_x = ka.device_x25519_pub();
    let b_x = x25519_de(&st, &b_pub);
    let c_x = x25519_de(&st, &c_pub);
    let r_pub = cat.obter_identidade().unwrap().unwrap().r_pub;
    let rev = cat.listar_log_dispositivos().unwrap().pop().unwrap();
    assert_eq!(rev.tipo, TipoEventoLog::Revogar);
    let pr: PayloadRevogar = serde_json::from_str(&rev.payload_json).unwrap();
    assert!(pr.substituir_envelopes);
    assert!(escopos_canal_sem_rotacao(&BTreeMap::from([(escopo(CANAL_GERAL_UUID), 1)]), &pr.nova_chave_versao).is_empty());

    for cid in canais {
        let esc = escopo(cid);
        assert_eq!(st.chave_versao_vigente.get(&esc), Some(&2));
        assert_eq!(ka.k_canal_versao(cid, 1), v1_antes.get(cid), "v1 histórica preservada");
        let k2 = *ka.k_canal_versao(cid, 2).unwrap();
        assert_ne!(Some(&k2), v1_antes.get(cid), "v2 é chave nova (CSPRNG)");
        for v in [1u32, 2] {
            let envs = envelopes_vigentes(&cat, &st, &esc, v);
            let dests: BTreeSet<[u8; 32]> = envs.iter().map(|e| e.destinatario_pub).collect();
            assert_eq!(
                dests,
                BTreeSet::from([r_pub, a_x, b_x]),
                "{cid} v{v}: só R_pub + Pares sobreviventes"
            );
            assert!(!dests.contains(&c_x), "revogado nunca recebe {cid} v{v}");
            let env_r = envs.iter().find(|e| e.destinatario_pub == r_pub).unwrap();
            let aberta = raiz.abrir_envelope_recuperacao(env_r).unwrap();
            assert_eq!(Some(aberta.as_bytes()), ka.k_canal_versao(cid, v), "R_pub abre v{v}");
        }
        assert_eq!(
            cat.obter_canal_catalogo(cid).unwrap().unwrap().chave_versao_vigente,
            2
        );
    }
    drop(cat);

    // B (sobrevivente) abre v2 e mantém v1.
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let kb = anel(&b, &dono);
            canais.iter().all(|cid| {
                kb.k_canal_versao(cid, 2) == ka.k_canal_versao(cid, 2)
                    && kb.k_canal_versao(cid, 1) == ka.k_canal_versao(cid, 1)
            })
        },
        "B abrir K_canal v2 e manter v1 de todos os canais",
    )
    .await;
    // C (revogado) nunca recebe v2.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let kc = anel(&c, &dono);
    for cid in canais {
        assert!(kc.k_canal_versao(cid, 2).is_none(), "revogado não pode ter v2 de {cid}");
    }

    for no in [&b, &c, &a] {
        let _ = no.g.pausar_rede().await;
    }
}

// ---------- 4. CRÍTICO 1.1: criação concorrente offline de K_canal_v1 ----------

fn sk(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn delegar_admin(seq: i64, ant: [u8; 32], alvo: &SigningKey, por: &SigningKey) -> EventoLogDispositivos {
    let alvo_pub = alvo.verifying_key().to_bytes();
    let p = PayloadDelegar {
        device_id: format!("dev-{}", alvo_pub[0]),
        x25519_pub: [alvo_pub[0]; 32],
        nome: "par".into(),
        papel: PapelDispositivo::Par,
        capacidades: vec!["admin".into()],
        os: String::new(),
        agentes_disponiveis: Vec::new(),
        aceita_worker: false,
        max_slots: 0,
        estado_worker: EstadoWorker::Desligado,
        envelopes_hashes: vec![[seq as u8; 32]],
        chaves_versao: if seq == 1 {
            BTreeMap::from([("rede".to_string(), 1)])
        } else {
            BTreeMap::new()
        },
    };
    EventoLogDispositivos::criar_delegar(seq, ant, alvo_pub, &p, format!("2026-12-20T10:00:0{seq}Z"), por)
        .unwrap()
}

fn rotacionar(seq: i64, ant: [u8; 32], versoes: &[(&str, u32)], tag: u8, por: &SigningKey) -> EventoLogDispositivos {
    let p = PayloadRotacionar {
        motivo: Some("teste".into()),
        nova_chave_versao: versoes.iter().map(|(e, v)| (e.to_string(), *v)).collect(),
        envelopes_hashes: vec![[tag; 32]],
        envelopes_removidos: Vec::new(),
        substituir_envelopes: false,
    };
    EventoLogDispositivos::criar_rotacionar(seq, ant, &p, format!("2026-12-20T11:00:{tag:02}Z"), por).unwrap()
}

#[test]
fn kcanal_4a_log_criacao_concorrente_v1_do_geral_faz_rebase_sem_conflito() {
    let raiz = sk(1);
    let raiz_pub = raiz.verifying_key().to_bytes();
    let (a, b) = (sk(2), sk(3));
    let g1 = delegar_admin(1, [0; 32], &a, &raiz);
    let g2 = delegar_admin(2, g1.hash, &b, &raiz);
    let prefixo = vec![g1, g2];
    let geral = escopo(CANAL_GERAL_UUID);
    let dir = escopo(CANAL_DIRETORIO_ID);

    // Ambos (já pareados) criam offline `canal:geral` v1 (A também cria `diretorio`).
    let mut ramo_a = prefixo.clone();
    ramo_a.push(rotacionar(3, prefixo[1].hash, &[(&geral, 1)], 0xA1, &a));
    ramo_a.push(rotacionar(4, ramo_a[2].hash, &[(&dir, 1)], 0xA2, &a));
    let mut ramo_b = prefixo.clone();
    ramo_b.push(rotacionar(3, prefixo[1].hash, &[(&geral, 1)], 0xB1, &b));

    let em_a = mesclar_cadeias(&raiz_pub, &ramo_a, &ramo_b).unwrap();
    let em_b = mesclar_cadeias(&raiz_pub, &ramo_b, &ramo_a).unwrap();
    let vencedora = |r: &ResultadoMescla| match r {
        ResultadoMescla::RebaseDisjunto { cadeia_vencedora, .. } => cadeia_vencedora.clone(),
        outro => panic!("esperava RebaseDisjunto (sem suspensão), veio {outro:?}"),
    };
    // Simetria: os dois nós elegem a MESMA cadeia vencedora (a mais longa: A).
    assert_eq!(vencedora(&em_a), ramo_a);
    assert_eq!(vencedora(&em_b), ramo_a);
    match &em_b {
        ResultadoMescla::RebaseDisjunto { eventos_reaplicar_locais, .. } => {
            assert_eq!(eventos_reaplicar_locais.len(), 1, "B reassina seu ramo no topo");
        }
        _ => unreachable!(),
    }
    // B adota a v1 vencedora: reaplicar no topo SEM o escopo já criado converge sem fork.
    let st = reconstruir_estado(&raiz_pub, &ramo_a).unwrap();
    assert_eq!(st.chave_versao_vigente.get(&geral), Some(&1));
    assert!(!st.sinal_atencao);
    assert!(st.dispositivos.values().all(|d| d.status == atelier_core::rede::tipos::EstadoDispositivo::Ativo));

    // Já existente no prefixo + nova `v1` concorrente nos dois ramos => conflito real.
    let mut pre_com_geral = prefixo.clone();
    pre_com_geral.push(rotacionar(3, prefixo[1].hash, &[(&geral, 1)], 0x01, &a));
    let mut x = pre_com_geral.clone();
    x.push(rotacionar(4, pre_com_geral[2].hash, &[(&geral, 1)], 0x02, &a));
    let mut y = pre_com_geral.clone();
    y.push(rotacionar(4, pre_com_geral[2].hash, &[(&geral, 1)], 0x03, &b));
    assert!(matches!(
        mesclar_cadeias(&raiz_pub, &x, &y).unwrap(),
        ResultadoMescla::Conflito { .. }
    ));
    // Rotação concorrente `v > 1` do mesmo canal continua conflito (nunca sobrescreve).
    let mut x2 = pre_com_geral.clone();
    x2.push(rotacionar(4, pre_com_geral[2].hash, &[(&geral, 2)], 0x04, &a));
    let mut y2 = pre_com_geral.clone();
    y2.push(rotacionar(4, pre_com_geral[2].hash, &[(&geral, 2)], 0x05, &b));
    assert!(matches!(
        mesclar_cadeias(&raiz_pub, &x2, &y2).unwrap(),
        ResultadoMescla::Conflito { .. }
    ));
    // Escopo não-canal (`bancada:`) com interseção continua conflito.
    let mut x3 = prefixo.clone();
    x3.push(rotacionar(3, prefixo[1].hash, &[("bancada:z", 1)], 0x06, &a));
    let mut y3 = prefixo.clone();
    y3.push(rotacionar(3, prefixo[1].hash, &[("bancada:z", 1)], 0x07, &b));
    assert!(matches!(
        mesclar_cadeias(&raiz_pub, &x3, &y3).unwrap(),
        ResultadoMescla::Conflito { .. }
    ));
}

#[test]
fn kcanal_4b_log_revogar_par_exige_rotacao_de_todos_os_canais_se_autor_ciente() {
    let raiz = sk(1);
    let raiz_pub = raiz.verifying_key().to_bytes();
    let (a, b) = (sk(2), sk(3));
    let g1 = delegar_admin(1, [0; 32], &a, &raiz);
    let g2 = delegar_admin(2, g1.hash, &b, &raiz);
    let r3 = rotacionar(
        3,
        g2.hash,
        &[(&escopo(CANAL_GERAL_UUID), 1), (&escopo(CANAL_DIRETORIO_ID), 1)],
        0x10,
        &a,
    );
    let base = vec![g1, g2, r3];
    let revogar = |versoes: &[(&str, u32)]| {
        let p = PayloadRevogar {
            motivo: None,
            nova_chave_versao: versoes.iter().map(|(e, v)| (e.to_string(), *v)).collect(),
            envelopes_hashes: vec![[0x20; 32]],
            envelopes_removidos: Vec::new(),
            substituir_envelopes: true,
        };
        EventoLogDispositivos::criar_revogar(
            4,
            base[2].hash,
            b.verifying_key().to_bytes(),
            &p,
            "2026-12-20T12:00:00Z",
            &a,
        )
        .unwrap()
    };
    // Autor ciente de canais rotacionando só parte deles: rejeitado (CRÍTICO 6).
    let mut parcial = base.clone();
    parcial.push(revogar(&[("rede", 2), (&escopo(CANAL_GERAL_UUID), 2)]));
    assert!(reconstruir_estado(&raiz_pub, &parcial).is_err());
    // Todos rotacionados: aceito.
    let mut total = base.clone();
    total.push(revogar(&[
        ("rede", 2),
        (&escopo(CANAL_GERAL_UUID), 2),
        (&escopo(CANAL_DIRETORIO_ID), 2),
    ]));
    let st = reconstruir_estado(&raiz_pub, &total).unwrap();
    assert_eq!(st.chave_versao_vigente.get(&escopo(CANAL_DIRETORIO_ID)), Some(&2));
    // Par v0.5.3 (não conhece canais) continua aceito por retrocompat; o líder repara depois.
    let mut legado = base.clone();
    legado.push(revogar(&[("rede", 2)]));
    assert!(reconstruir_estado(&raiz_pub, &legado).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kcanal_4c_dois_pares_criam_offline_mesma_k_canal_v1_e_convergem_sem_suspensao() {
    let mut a = novo_no("conc-a");
    let b = novo_no("conc-b");
    let criado = a
        .g
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono = criado.dono_id.clone();
    let b_pub = parear(&mut a, &b, PapelDispositivo::Par, "B").await;
    let a_pub = anel(&a, &dono).device_ed25519_pub();

    aguardar_ate(
        Duration::from_secs(10),
        || a.g.par_suporta_sync_chat(&b_pub) && b.g.par_suporta_sync_chat(&a_pub),
        "A e B conectarem e trocarem CatalogoSync",
    )
    .await;

    // Ambos offline criam a MESMA `canal:<uuid>` v1 com chaves diferentes.
    b.g.pausar_rede().await.unwrap();
    let canal = Uuid::new_v4().to_string();
    assert_eq!(a.g.garantir_chave_canal(&canal).unwrap(), 1);
    assert_eq!(b.g.garantir_chave_canal(&canal).unwrap(), 1);
    assert_ne!(
        anel(&a, &dono).k_canal_versao(&canal, 1),
        anel(&b, &dono).k_canal_versao(&canal, 1),
        "chaves v1 concorrentes distintas antes da fusão"
    );

    b.g.retomar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(15),
        || {
            let (la, lb) = (
                catalogo(&a).listar_log_dispositivos().unwrap(),
                catalogo(&b).listar_log_dispositivos().unwrap(),
            );
            let (ka, kb) = (anel(&a, &dono), anel(&b, &dono));
            la.last().map(|e| e.hash) == lb.last().map(|e| e.hash)
                && ka.k_canal_versao(&canal, 1).is_some()
                && ka.k_canal_versao(&canal, 1) == kb.k_canal_versao(&canal, 1)
        },
        "A e B convergirem para a mesma cadeia e a mesma K_canal_v1",
    )
    .await;

    for no in [&a, &b] {
        let cat = catalogo(no);
        assert!(cat.listar_suspensoes().unwrap().is_empty(), "sem suspensão mútua");
        let st = cat.reconstruir_estado_atual().unwrap();
        assert!(!st.sinal_atencao);
        assert!(st.eh_admin_ativo(&a_pub) && st.eh_admin_ativo(&b_pub));
        assert_eq!(st.chave_versao_vigente.get(&escopo(&canal)), Some(&1));
        // Exatamente um `Rotacionar` cria o canal na cadeia convergida.
        let criadores = cat
            .listar_log_dispositivos()
            .unwrap()
            .iter()
            .filter(|e| {
                e.tipo == TipoEventoLog::Rotacionar
                    && serde_json::from_str::<PayloadRotacionar>(&e.payload_json)
                        .unwrap()
                        .nova_chave_versao
                        .contains_key(&escopo(&canal))
            })
            .count();
        assert_eq!(criadores, 1);
    }

    b.g.pausar_rede().await.unwrap();
    a.g.pausar_rede().await.unwrap();
}

// ---------- 5. Retrocompat v0.5.3 ----------

/// `PayloadCatalogoSync` exatamente como a v0.5.3 o conhecia (sem `suporta_sync_chat`/`canais`).
#[derive(Serialize, Deserialize, Clone, Debug)]
struct PayloadCatalogoSyncV053 {
    dono_id: String,
    raiz_pub: [u8; 32],
    r_pub: [u8; 32],
    nick: String,
    nick_atualizado_em: i64,
    tag: String,
    #[serde(default)]
    eventos_log: Vec<EventoLogDispositivos>,
    #[serde(default)]
    atestados: Vec<AtestadoVigencia>,
    #[serde(default)]
    envelopes: Vec<EnvelopeChave>,
    #[serde(default)]
    #[serde(rename = "bancadas")]
    workspaces: Vec<WorkspaceCatalogoSync>,
    #[serde(default)]
    preferencias: Vec<PreferenciaGlobalSync>,
    #[serde(default)]
    meus_enderecos: Vec<String>,
    #[serde(default)]
    #[serde(rename = "minhas_bancadas_ativas")]
    meus_workspaces_ativos: Vec<String>,
}

fn como_v053(p: &PayloadCatalogoSync) -> PayloadCatalogoSync {
    let v053: PayloadCatalogoSyncV053 =
        serde_json::from_value(serde_json::to_value(p).unwrap()).unwrap();
    serde_json::from_value(serde_json::to_value(v053).unwrap()).unwrap()
}

#[test]
fn kcanal_5a_payload_catalogo_sync_retrocompat_v053_nos_dois_sentidos() {
    let p054 = PayloadCatalogoSync {
        dono_id: "dono".into(),
        raiz_pub: [1; 32],
        r_pub: [2; 32],
        nick: "paulo".into(),
        nick_atualizado_em: 7,
        tag: "ab12".into(),
        eventos_log: Vec::new(),
        atestados: Vec::new(),
        envelopes: Vec::new(),
        workspaces: Vec::new(),
        preferencias: Vec::new(),
        meus_enderecos: vec!["10.0.0.2:7478".into()],
        meus_workspaces_ativos: vec!["b1".into()],
        suporta_sync_chat: true,
        canais: vec![CanalCatalogoSync {
            canal_uuid: CANAL_GERAL_UUID.into(),
            chave_versao_vigente: 3,
            atualizado_em: 99,
        }],
    };
    // v0.5.4 → v0.5.3: campos novos são ignorados, nada mais muda.
    let lido_053: PayloadCatalogoSyncV053 =
        serde_json::from_str(&serde_json::to_string(&p054).unwrap()).unwrap();
    assert_eq!(lido_053.nick, "paulo");
    assert_eq!(lido_053.meus_workspaces_ativos, vec!["b1".to_string()]);
    // v0.5.3 → v0.5.4: `suporta_sync_chat == false`, `canais == []`.
    let json_053 = serde_json::to_string(&lido_053).unwrap();
    assert!(!json_053.contains("suporta_sync_chat") && !json_053.contains("canais"));
    let lido_054: PayloadCatalogoSync = serde_json::from_str(&json_053).unwrap();
    assert!(!lido_054.suporta_sync_chat);
    assert!(lido_054.canais.is_empty());
    assert_eq!(lido_054.meus_enderecos, p054.meus_enderecos);
    // Ida e volta v0.5.4 preserva tudo.
    let rt: PayloadCatalogoSync =
        serde_json::from_str(&serde_json::to_string(&p054).unwrap()).unwrap();
    assert_eq!(rt, p054);

    // Novas mensagens `Chat*` fazem ida e volta, com campos `#[serde(default)]` opcionais.
    let msg: MensagemP1 = serde_json::from_value(serde_json::json!({
        "tipo": "chat_watermarks_resposta",
        "canal_uuid": CANAL_GERAL_UUID,
        "seq_alvo_congelado": 5,
        "ultimo_seq_que_tenho_de_ti": 4,
        "poda_epoca": 0,
        "poda_cutoff_hlc": "",
        "precisa_rebase": false
    }))
    .unwrap();
    match &msg {
        MensagemP1::ChatWatermarksResposta { canal_ausente, encarnacao_id, .. } => {
            assert!(!canal_ausente);
            assert!(encarnacao_id.is_empty());
        }
        outro => panic!("variante inesperada: {outro:?}"),
    }
    for m in [
        msg,
        MensagemP1::ChatWatermarksPedido {
            canal_uuid: "c".into(),
            meu_max_seq_local: 1,
            meu_ultimo_hlc: "h".into(),
            poda_epoca: 0,
            poda_cutoff_hlc: String::new(),
            encarnacao_id: "e".into(),
        },
        MensagemP1::ChatOpsLote {
            canal_uuid: "c".into(),
            chave_versao: 2,
            seq_inicio: 1,
            seq_fim: 1,
            mais_disponiveis: false,
            ops: Vec::new(),
        },
        MensagemP1::ChatAck {
            canal_uuid: "c".into(),
            ate_seq: 1,
            ultimo_hlc: "h".into(),
            aplicadas: 1,
            enfileiradas_inbox: 0,
        },
    ] {
        let rt: MensagemP1 = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
        assert_eq!(rt, m);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kcanal_5b_par_suporta_sync_chat_v053_false_v054_true_inclusive_rebase_vencedor_local() {
    let mut a = novo_no("compat-a");
    let b = novo_no("compat-b");
    let criado = a
        .g
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono = criado.dono_id.clone();
    let b_pub = parear(&mut a, &b, PapelDispositivo::Par, "B").await;

    // Par v0.5.4 real conectado: marcado como capaz de sync de chat.
    aguardar_ate(
        Duration::from_secs(10),
        || a.g.par_suporta_sync_chat(&b_pub),
        "A marcar B (v0.5.4) com suporte a sync de chat",
    )
    .await;
    // Desconexão limpa a marca.
    b.g.pausar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(10),
        || !a.g.par_suporta_sync_chat(&b_pub),
        "A limpar a marca de B na desconexão",
    )
    .await;

    let kb = anel(&b, &dono);
    let sk_b = SigningKey::from_bytes(&kb.device_ed25519_priv);
    let (v_cat, k_cat) = kb.k_catalogo_vigente().map(|(v, k)| (v, *k)).unwrap();
    let k_cat = atelier_core::rede::cripto::ChaveSimetrica::de_bytes(k_cat);
    let a_x = anel(&a, &dono).device_x25519_pub();
    let (base, seq_max) =
        montar_payload_catalogo_sync(&catalogo(&b), 0, None, PapelDispositivo::Par, &a_x, &[])
            .unwrap();

    // Par v0.5.3 (payload sem os campos novos): `false`.
    let p053 = como_v053(&base);
    assert!(!p053.suporta_sync_chat && p053.canais.is_empty());
    let selado = selar_catalogo_sync(&p053, &k_cat, v_cat, seq_max, &sk_b).unwrap();
    let g = Arc::clone(&a.g);
    let venceu = tokio::task::spawn_blocking(move || g.processar_catalogo_sync_resposta(b_pub, selado))
        .await
        .unwrap()
        .unwrap();
    assert!(!venceu);
    assert!(!a.g.par_suporta_sync_chat(&b_pub), "par v0.5.3 nunca é marcado");

    // Par v0.5.4 com ramo divergente perdedor: A vence o `RebaseDisjunto` (cadeia mais longa)
    // e retorna antecipadamente — a marca TEM de estar registrada mesmo assim.
    let log_b = catalogo(&b).listar_log_dispositivos().unwrap();
    let cabeca = log_b.last().unwrap();
    let ev_b = rotacionar(
        cabeca.seq + 1,
        cabeca.hash,
        &[(&escopo("canal-offline-de-b"), 1)],
        0x5B,
        &sk_b,
    );
    assert_eq!(a.g.garantir_chave_canal("canal-a-1").unwrap(), 1);
    assert_eq!(a.g.garantir_chave_canal("canal-a-2").unwrap(), 1);
    let mut p054 = base.clone();
    p054.eventos_log = log_b.clone();
    p054.eventos_log.push(ev_b);
    p054.envelopes.clear();
    assert!(p054.suporta_sync_chat);
    let selado = selar_catalogo_sync(&p054, &k_cat, v_cat, cabeca.seq + 1, &sk_b).unwrap();
    let g = Arc::clone(&a.g);
    let venceu = tokio::task::spawn_blocking(move || g.processar_catalogo_sync_resposta(b_pub, selado))
        .await
        .unwrap()
        .unwrap();
    assert!(venceu, "A deve vencer o RebaseDisjunto (rebase_disjunto_vencedor_local)");
    assert!(
        a.g.par_suporta_sync_chat(&b_pub),
        "par v0.5.4 marcado mesmo no retorno antecipado do rebase vencedor"
    );

    a.g.pausar_rede().await.unwrap();
}

fn hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---------- 6. Opus M4: recusar envio em `canais_sem_envelope_vigente` após revogação v0.5.3 ----------

#[tokio::test]
async fn kcanal_6_recusa_selar_e_enviar_chat_quando_canal_sem_envelope_vigente() {
    use atelier_core::conversa::chat::banco as chat_banco;
    use atelier_core::rede::sync_chat::{
        CtxChat, EstadoSyncChatRuntime, coletar_lotes_push, ler_lote_chat_para_peer,
        tratar_ack, tratar_watermarks_resposta,
    };
    use atelier_core::sync::identidade::DeviceLocal;
    use std::collections::HashSet;
    use std::sync::Mutex;

    let mut a = novo_no("m4-a");
    let b = novo_no("m4-b");
    let criado = a
        .g
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono = criado.dono_id.clone();
    let b_pub = parear(&mut a, &b, PapelDispositivo::Par, "B").await;

    let dev_a = DeviceLocal::carregar_ou_criar_em(a._tmp.path()).unwrap();
    let conn = chat_banco::abrir_com_device(Path::new(":memory:"), &dev_a).unwrap();
    chat_banco::transacao_local(&conn, |c| {
        chat_banco::dizer(c, 1, "fala", None, "mensagem sob canal sem envelope vigente")?;
        Ok(())
    })
    .unwrap();

    let ka = anel(&a, &dono);
    let st = estado(&a);

    // Canal geral marcado em `canais_sem_envelope_vigente` (estado pós-revogação legada v0.5.3 sem rotação ainda)
    let ctx_bloqueado = CtxChat::novo(
        dono.clone(),
        ka.clone(),
        st.clone(),
        dev_a.device_id.clone(),
        b_pub,
        HashSet::from([CANAL_GERAL_UUID.to_string()]),
    )
    .unwrap();
    let err = ler_lote_chat_para_peer(&conn, &ctx_bloqueado, CANAL_GERAL_UUID, 0).unwrap_err();
    assert!(
        matches!(err, ErroRede::Cripto(_)),
        "ler_lote_chat_para_peer deve recusar selar canal sem envelope vigente: {err:?}"
    );

    let rt = Mutex::new(EstadoSyncChatRuntime::novo());
    rt.lock().unwrap().usar_conexao_isolada(conn);
    assert!(
        tratar_watermarks_resposta(&rt, &ctx_bloqueado, CANAL_GERAL_UUID, 0, false, "")
            .unwrap()
            .is_none(),
        "tratar_watermarks_resposta não deve emitir lote em canal sem envelope vigente"
    );
    assert!(
        tratar_ack(&rt, &ctx_bloqueado, CANAL_GERAL_UUID, 0)
            .unwrap()
            .is_none(),
        "tratar_ack não deve emitir lote em canal sem envelope vigente"
    );
    let push = coletar_lotes_push(&rt, &ctx_bloqueado, Some(CANAL_GERAL_UUID)).unwrap();
    assert!(
        push.lotes.is_empty() && push.pedidos.is_empty(),
        "coletar_lotes_push não deve emitir lote nem pedido para canal sem envelope vigente"
    );

    // Depois da rotação/reparo (fora de `canais_sem_envelope_vigente`), o envio volta a fluir normalmente.
    let ctx_liberado = CtxChat::novo(
        dono,
        ka,
        st,
        dev_a.device_id,
        b_pub,
        HashSet::new(),
    )
    .unwrap();
    let lote = tratar_watermarks_resposta(&rt, &ctx_liberado, CANAL_GERAL_UUID, 0, false, "")
        .unwrap();
    assert!(lote.is_some(), "após reparo/rotação o canal volta a enviar ops normalmente");

    let _ = b.g.pausar_rede().await;
    let _ = a.g.pausar_rede().await;
}
