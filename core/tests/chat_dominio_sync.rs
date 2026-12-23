//! O domínio do chat entre computadores: licença de chamado remoto, bancada privada, agente de outra máquina, endereço ambíguo,
//! o Bastão e a fila. Um binário só, com a API de verdade numa pasta de teste; os testes andam um de cada vez porque
//! dividem a "rede" (o provedor de estado é um só por processo).

mod apoio;

use apoio::*;
use atelier_core::conversa::chat::rotas::dominio::*;
use atelier_core::conversa::chat::{banco, sync};
use atelier_core::sync::DeviceLocal;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, Once};

// ---------- o cenário: a rede de mentira e a trava ----------

static TRAVA: Mutex<()> = Mutex::new(());
static REDE: LazyLock<Mutex<EstadoRedeChatSnapshot>> = LazyLock::new(|| Mutex::new(EstadoRedeChatSnapshot::default()));
static PEDIDOS: Mutex<Vec<PedidoChamadoRemoto>> = Mutex::new(Vec::new());
static REGISTRO: Once = Once::new();

/// Acordar um agente daqui (`chamar`) cria o ator no tokio: o teste que chama o domínio direto precisa estar dentro de um.
static TOKIO: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap());

struct Cenario(#[allow(dead_code)] tokio::runtime::EnterGuard<'static>, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Drop for Cenario {
    fn drop(&mut self) {
        *REDE.lock().unwrap_or_else(|e| e.into_inner()) = EstadoRedeChatSnapshot::default();
    }
}

fn cenario() -> Cenario {
    let g = TRAVA.lock().unwrap_or_else(|e| e.into_inner());
    LazyLock::force(&CASA);
    REGISTRO.call_once(|| {
        registrar_provedor_estado_rede(|| REDE.lock().unwrap_or_else(|e| e.into_inner()).clone());
        registrar_despachante_chamado_remoto(|p| {
            PEDIDOS.lock().unwrap_or_else(|e| e.into_inner()).push(p);
            Ok(())
        });
    });
    *REDE.lock().unwrap_or_else(|e| e.into_inner()) = EstadoRedeChatSnapshot::default();
    PEDIDOS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    Cenario(TOKIO.enter(), g)
}

fn rede(s: EstadoRedeChatSnapshot) {
    *REDE.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

fn local() -> String {
    DeviceLocal::carregar_ou_criar().unwrap().device_id
}

fn chat<T>(f: impl FnOnce(&Connection) -> T) -> T {
    banco::com_sem_sync(|c| Ok(f(c))).unwrap()
}

fn texto_de(sql: &str, chave: &str) -> String {
    chat(|c| c.query_row(sql, [chave], |r| r.get::<_, String>(0)).unwrap())
}

fn id_do_agente(endereco: &str) -> i64 {
    chat(|c| c.query_row("SELECT id FROM agentes WHERE endereco = ?", [endereco], |r| r.get(0)).unwrap())
}

fn uuid_do_agente(endereco: &str) -> String {
    texto_de("SELECT uuid FROM agentes WHERE endereco = ?", endereco)
}

fn uuid_do_canal(k: &Canal) -> String {
    chat(|c| c.query_row("SELECT uuid FROM canais WHERE id = ?", [k.0], |r| r.get(0)).unwrap())
}

fn mensagem_do_paulo(k: &Canal, texto: &str) -> (i64, String) {
    k.fala(texto, &[]);
    chat(|c| c.query_row("SELECT id, uuid FROM mensagens WHERE canal = ? AND texto = ? ORDER BY id DESC LIMIT 1", params![k.0, texto], |r| Ok((r.get(0)?, r.get(1)?))).unwrap())
}

fn agente_no_chat(endereco: &str) -> Value {
    let l = pedir("GET", "/api/chat", Value::Null)["agentes"].clone();
    l.as_array().unwrap().iter().find(|a| a["id"] == endereco).cloned().unwrap_or_else(|| panic!("{endereco} não está na lista"))
}

fn estado_do_chamado(mensagem: i64, endereco: &str) -> String {
    chat(|c| c.query_row("SELECT h.estado FROM chamados h JOIN agentes a ON a.id = h.agente WHERE h.mensagem = ? AND a.endereco = ?", params![mensagem, endereco], |r| r.get(0)).unwrap())
}

// ---------- uma réplica de outro computador ----------

struct Replica {
    c: Connection,
}

impl Replica {
    fn nova(nome: &str) -> Self {
        Self { c: banco::abrir_com_device(Path::new(":memory:"), &DeviceLocal::para_teste(nome, "windows")).unwrap() }
    }

    /// Uma conversa dela, com papel, no geral. Devolve o id e o uuid.
    fn agente(&self, caminho: &str, numero: i64, papel: &str) -> (i64, String) {
        banco::transacao_local(&self.c, |c| {
            let a = banco::conhecer(c, caminho, numero, "ontem", "Revisão", "claude")?;
            banco::entrar(c, 1, a.id)?;
            banco::definir_papel(c, &a, papel, |_| false)?;
            Ok((a.id, c.query_row("SELECT uuid FROM agentes WHERE id = ?", [a.id], |r| r.get(0))?))
        })
        .unwrap()
    }

    fn ops(&self, escopo: &str, depois: i64) -> Vec<sync::ChatSyncOp> {
        sync::listar_ops_canal_desde(&self.c, escopo, depois, 1000).unwrap()
    }

    fn chegam_aqui(&self, nome: &str, ops: Vec<sync::ChatSyncOp>) {
        banco::com_sem_sync(|c| sync::aplicar_lote_remoto(c, &local(), nome, &ops)).unwrap();
    }
}

// ---------- 1 e 2: a licença de quem chama de longe ----------

#[test]
fn licenca_remota_so_aceita_planeja_e_pede() {
    assert_eq!(LicencaRemota::parse("planeja"), Some(LicencaRemota::Planeja));
    assert_eq!(LicencaRemota::parse("pede"), Some(LicencaRemota::Pede));
    for nao in ["yolo", "", "admin", "Pede", " pede", "PLANEJA", "pede\n"] {
        assert_eq!(LicencaRemota::parse(nao), None, "{nao:?}");
    }
    assert_eq!((LicencaRemota::Planeja.as_str(), LicencaRemota::Pede.as_str()), ("planeja", "pede"));
    // no fio também: o enum é fechado
    assert_eq!(serde_json::from_str::<LicencaRemota>("\"pede\"").unwrap(), LicencaRemota::Pede);
    assert!(serde_json::from_str::<LicencaRemota>("\"yolo\"").is_err());
    assert!(serde_json::from_str::<LicencaRemota>("\"\"").is_err());
    assert_eq!(serde_json::to_string(&LicencaRemota::Planeja).unwrap(), "\"planeja\"");
}

#[test]
fn o_teto_nunca_vira_yolo() {
    // a conversa daqui é YOLO, e o chamado veio de outro computador
    assert_eq!(licenca_efetiva(Licenca::Yolo, Some(Licenca::Pede), true), Licenca::Pede);
    assert_eq!(licenca_efetiva(Licenca::Yolo, Some(Licenca::Planeja), true), Licenca::Planeja);
    assert_eq!(licenca_efetiva(Licenca::Yolo, None, true), Licenca::Pede, "sem teto gravado, de longe, vale `pede`");
    assert_eq!(licenca_efetiva(Licenca::Pede, Some(Licenca::Yolo), true), Licenca::Pede, "nem o que o chamado diz que podia");
    assert_eq!(licenca_efetiva(Licenca::Planeja, Some(Licenca::Pede), true), Licenca::Planeja, "a menor das duas");
    // o que é daqui continua como era
    assert_eq!(licenca_efetiva(Licenca::Yolo, None, false), Licenca::Yolo);
    assert_eq!(licenca_efetiva(Licenca::Yolo, Some(Licenca::Pede), false), Licenca::Pede);

    // o que vem gravado no banco: só `planeja` e `pede` valem; o resto, inclusive `yolo` injetado no diário, é `pede`
    assert_eq!(licenca_do_chamado("planeja", true), Some(Licenca::Planeja));
    assert_eq!(licenca_do_chamado("pede", true), Some(Licenca::Pede));
    for estranho in ["yolo", "", "admin"] {
        assert_eq!(licenca_do_chamado(estranho, true), Some(Licenca::Pede), "{estranho:?}");
    }
    assert_eq!(licenca_do_chamado("", false), None, "o chamado daqui não tem teto");
    assert_eq!(licenca_do_chamado("yolo", false), Some(Licenca::Pede), "um teto estranho nunca é YOLO");
}

#[test]
fn chamado_remoto_numa_conversa_yolo_pede_permissao() {
    let _c = cenario();
    let (l, ger) = (local(), 1);
    // o controle: o mesmo pedido, feito aqui, passa sozinho na conversa YOLO
    let controle = Conversa::nova();
    controle.mudar(json!({ "yolo": true }));
    let k0 = Canal::novo(&[&controle]);
    k0.fala("daqui {{pede}} {{diz passou sozinho}}", &[&controle]);
    k0.espera("passou sozinho");

    // de outro computador, com teto `pede`: a permissão espera quem manda
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": true }));
    let mut aba = c.aba();
    let k = Canal::novo(&[&c]);
    let (_, mensagem) = mensagem_do_paulo(&k, "de longe {{pede}} {{diz passou de longe}}");
    let id = executar_chamado_remoto_autorizado(&uuid_do_canal(&k), &mensagem, &uuid::Uuid::new_v4().to_string(), &uuid_do_agente(&c.endereco), LicencaRemota::Pede, &l, ger).unwrap();
    aba.espera("a permissão que não passou sozinha", |m| m["ev"]["tipo"] == "permissao");
    c.espera_situacao("esperando");
    folga();
    assert!(k.tem("passou de longe").is_none(), "esperou a permissão: nada foi dito");
    let (origem, teto, executor, geracao): (i64, String, String, i64) =
        chat(|c| c.query_row("SELECT origem_remota, licenca_teto, executor_device_id, executor_geracao FROM chamados WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap());
    assert_eq!((origem, teto.as_str(), executor, geracao), (1, "pede", l, ger as i64));
}

#[test]
fn chamado_remoto_planeja_roda_planejando_e_o_repetido_nao_volta() {
    let _c = cenario();
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": true }));
    let k = Canal::novo(&[&c]);
    let (m, mensagem) = mensagem_do_paulo(&k, "só planeje {{diz planejei}}");
    let chamado = uuid::Uuid::new_v4().to_string();
    let pedir_de_longe = || executar_chamado_remoto_autorizado(&uuid_do_canal(&k), &mensagem, &chamado, &uuid_do_agente(&c.endereco), LicencaRemota::Planeja, &local(), 2).unwrap();
    let id = pedir_de_longe();
    k.espera("planejei");
    assert_eq!(c.recebeu("modo").last().unwrap(), "plan", "rodou no modo Planejar, mesmo sendo YOLO");
    esperar("o chamado acabar", || (estado_do_chamado(m, &c.endereco) == "respondido").then_some(()));
    // o pedido repetido (a rede entrega duas vezes) não põe o que já acabou de volta na fila
    assert_eq!(pedir_de_longe(), id);
    assert_eq!(estado_do_chamado(m, &c.endereco), "respondido");
    // o que não existe aqui não se inventa
    assert!(executar_chamado_remoto_autorizado(&uuid_do_canal(&k), "nao-existe", "x", &uuid_do_agente(&c.endereco), LicencaRemota::Pede, &local(), 1).is_err());
}

// ---------- 3: a bancada privada não sai da máquina ----------

#[test]
fn workspace_privado_nao_entra_em_canal_que_sai_da_maquina() {
    let _c = cenario();
    let (privado, publico, outro_privado) = (Conversa::nova(), Conversa::nova(), Conversa::nova());
    // a segunda é de outra bancada, para a rede: só o `bancada_id` muda
    chat(|c| c.execute("UPDATE agentes SET bancada_id = 'bancada-publica' WHERE endereco = ?", [&publico.endereco]).unwrap());
    let id_privada = texto_de("SELECT bancada_id FROM agentes WHERE endereco = ?", &privado.endereco);
    assert_ne!(id_privada, "bancada-publica");
    let misto = Canal(pedir("POST", "/api/chat/canais", json!({ "nome": "Misto", "assunto": "antes da rede", "membros": [privado.endereco, publico.endereco] }))["id"].as_i64().unwrap());
    let so_privado = Canal(pedir("POST", "/api/chat/canais", json!({ "nome": "Só privado", "assunto": "x", "membros": [privado.endereco] }))["id"].as_i64().unwrap());
    let porque = "Esta conversa pertence a um workspace privado/não publicado na rede.";
    let falar = |k: &Canal, quem: &Conversa| http("POST", &format!("{}/mensagens", k.rota()), Some(TELA), &json!({ "texto": "oi", "para": [quem.endereco] }));
    let convidar = |k: &Canal, quem: &Conversa| http("POST", &k.rota(), Some(TELA), &json!({ "acao": "convidar", "quem": [quem.endereco] }));

    // com a rede desligada, nada muda
    assert_eq!(falar(&Canal(1), &privado).0, 200);

    rede(EstadoRedeChatSnapshot { rede_ativa: true, workspaces_privados: HashSet::from([id_privada.clone()]), ..Default::default() });
    // o geral sai da máquina: o privado não é chamado nele; o público é
    let (s, r) = falar(&Canal(1), &privado);
    assert!(s == 400 && r.contains(porque), "{s} {r}");
    assert_eq!(falar(&Canal(1), &publico).0, 200);
    // o canal que já tinha os dois: chamar o privado nele o faria sair
    let (s, r) = falar(&misto, &privado);
    assert!(s == 400 && r.contains(porque), "{s} {r}");
    assert_eq!(falar(&misto, &publico).0, 200);
    // o canal só de privados fica nesta máquina e funciona
    assert_eq!(falar(&so_privado, &privado).0, 200);
    assert_eq!(so_privado.ver()["privado_local"], true);
    assert_eq!(misto.ver()["privado_local"], false);
    // o público não entra nele, e o convite ao privado num canal público também não
    let (s, r) = convidar(&so_privado, &publico);
    assert!(s == 400 && r.contains(porque), "{s} {r}");
    let (s, r) = convidar(&misto, &outro_privado);
    assert!(s == 400 && r.contains(porque), "{s} {r}");
    assert_eq!(convidar(&so_privado, &outro_privado).0, 200, "outro privado entra no canal que fica aqui");
    // um canal novo
    let (s, r) = http("POST", "/api/chat/canais", Some(TELA), &json!({ "nome": "Cruzado", "assunto": "x", "membros": [privado.endereco, publico.endereco] }));
    assert!(s == 400 && r.contains(porque), "{s} {r}");
    let novo = Canal(pedir("POST", "/api/chat/canais", json!({ "nome": "Local", "assunto": "x", "membros": [privado.endereco] }))["id"].as_i64().unwrap());
    assert_eq!(novo.ver()["privado_local"], true, "só de privados: 100% local");
    // o que fica nesta máquina nunca entra na lista do que o sync de chat leva aos outros computadores
    let (u_so_privado, u_misto, u_novo) = (uuid_do_canal(&so_privado), uuid_do_canal(&misto), uuid_do_canal(&novo));
    let sincronizaveis = chat(|c| sync::listar_canais_sincronizaveis(c).unwrap());
    assert!(!sincronizaveis.contains(&u_so_privado) && !sincronizaveis.contains(&u_novo), "privado_local não sincroniza: {sincronizaveis:?}");
    assert!(sincronizaveis.contains(&u_misto) && sincronizaveis.iter().any(|u| u == "diretorio"), "o público e o diretório sincronizam");
    // nada disso aparece com a rede desligada
    rede(EstadoRedeChatSnapshot::default());
    let sincronizaveis = chat(|c| sync::listar_canais_sincronizaveis(c).unwrap());
    assert!(sincronizaveis.contains(&u_so_privado), "sem rede ativa, nada é privado");
    assert_eq!(so_privado.ver()["privado_local"], false);
    assert_eq!(falar(&misto, &privado).0, 200);
}

#[test]
fn o_workspace_so_local_da_propria_configuracao_tambem_e_privado() {
    let _c = cenario();
    let c = Conversa::nova();
    let caminho = c.no_chat()["bancada"]["caminho"].as_str().unwrap().to_string();
    let banco_do_workspace = Path::new(&caminho).join("atelier.db");
    let bd = Connection::open(&banco_do_workspace).unwrap();
    bd.execute("INSERT INTO sync_meta (chave, valor) VALUES ('rede_somente_local', '1') ON CONFLICT(chave) DO UPDATE SET valor = '1'", []).unwrap();
    let falar = |texto: &str| http("POST", "/api/chat/canais/1/mensagens", Some(TELA), &json!({ "texto": texto, "para": [c.endereco] }));
    assert_eq!(falar("sem rede").0, 200, "rede desligada: a marca não conta");
    rede(EstadoRedeChatSnapshot { rede_ativa: true, ..Default::default() });
    let (s, r) = falar("com rede");
    bd.execute("UPDATE sync_meta SET valor = '0' WHERE chave = 'rede_somente_local'", []).unwrap();
    assert!(s == 400 && r.contains("workspace privado"), "{s} {r}");
    assert_eq!(falar("sem a marca").0, 200);
}

// ---------- 4: a conversa que roda em outro computador não foi apagada ----------

#[test]
fn agente_de_workspace_ausente_e_remota_e_so_a_apagada_e_apagada() {
    let _c = cenario();
    let outra = Replica::nova("dev-remoto");
    let (id, uuid) = outra.agente("/disco/remoto/casa", 7, "Revisor");
    let ops: Vec<_> = [sync::ESCOPO_DIRETORIO, sync::CANAL_GERAL_UUID].iter().flat_map(|e| outra.ops(e, 0)).collect();
    assert!(!ops.is_empty());
    outra.chegam_aqui("dev-remoto", ops);
    let endereco = texto_de("SELECT endereco FROM agentes WHERE uuid = ?", &uuid);
    let workspace_id = texto_de("SELECT bancada_id FROM agentes WHERE uuid = ?", &uuid);

    // o par está no ar: o computador dele tem nome, e a bancada também
    rede(EstadoRedeChatSnapshot {
        rede_ativa: true,
        pares_online: HashMap::from([("dev-remoto".to_string(), ("Notebook da Ana".to_string(), false))]),
        nomes_workspaces: HashMap::from([(workspace_id.clone(), "Casa da Ana".to_string())]),
        ..Default::default()
    });
    let a = agente_no_chat(&endereco);
    assert_eq!(a["situacao"], "remota", "{a}");
    assert_eq!((&a["papel"], &a["titulo"], &a["uuid"]), (&json!("Revisor"), &json!("Revisão"), &json!(uuid)));
    assert_eq!((&a["executor_device_id"], &a["executor_nome"], &a["executor_online"], &a["controle_remoto_bloqueado"]), (&json!("dev-remoto"), &json!("Notebook da Ana"), &json!(true), &json!(false)));
    assert_eq!((&a["bancada"]["nome"], &a["conversa"], &a["conflito_endereco"], &a["apelido_local"]), (&json!("Casa da Ana"), &Value::Null, &json!(false), &Value::Null));

    // o par saiu do ar, ou trancou o controle: continua remota, e o nome vira o que se sabe dele
    rede(EstadoRedeChatSnapshot { rede_ativa: true, ..Default::default() });
    let a = agente_no_chat(&endereco);
    assert_eq!((&a["situacao"], &a["executor_online"], &a["executor_nome"]), (&json!("remota"), &json!(false), &json!("dev-remo")), "{a}");
    assert_eq!(a["bancada"]["nome"], "casa", "sem nome da rede, o curto dos endereços");
    rede(EstadoRedeChatSnapshot { rede_ativa: true, pares_online: HashMap::from([("dev-remoto".to_string(), ("Notebook da Ana".to_string(), true))]), ..Default::default() });
    assert_eq!(agente_no_chat(&endereco)["controle_remoto_bloqueado"], true);

    // apagada de verdade, no computador dela: aí sim
    let ate_aqui = sync::max_seq_canal(&outra.c, sync::ESCOPO_DIRETORIO).unwrap();
    banco::transacao_local(&outra.c, |c| { let a = banco::agente(c, id)?; banco::soltar(c, &a)?; Ok(()) }).unwrap();
    let novas = outra.ops(sync::ESCOPO_DIRETORIO, ate_aqui);
    assert!(!novas.is_empty(), "apagar é uma operação do diário");
    outra.chegam_aqui("dev-remoto", novas);
    let a = agente_no_chat(&endereco);
    assert_eq!((&a["situacao"], &a["uuid"]), (&json!("apagada"), &json!(uuid)), "{a}");
}

// ---------- 5: o endereço que serve a duas máquinas não escolhe ----------

fn dois_agentes_com_o_mesmo_endereco(base: &str) -> (String, String) {
    let nomes = [format!("{base}-ab12"), format!("{base}-cd34")];
    chat(|c| {
        for (i, e) in nomes.iter().enumerate() {
            c.execute(
                "INSERT OR IGNORE INTO agentes (endereco, bancada, nascida, passou, papel, nome, agente, uuid, bancada_id, conversa_uuid, device_id, conflito_endereco)
                 VALUES (?1, ?2, 'ontem', 1, ?3, ?4, 'claude', ?5, ?6, ?7, ?8, 1)",
                params![e, format!("chat-remota:amb-{base}-{i}"), if i == 0 { "Revisor" } else { "" }, format!("Conversa {i}"),
                    format!("uuid-amb-{base}-{i}"), format!("amb-{base}-{i}"), format!("conv-{base}-{i}"), format!("dev-amb-{i}")],
            ).unwrap();
        }
    });
    (nomes[0].clone(), nomes[1].clone())
}

#[test]
fn endereco_ambiguo_devolve_409_com_os_candidatos() {
    let _c = cenario();
    let (um, dois) = dois_agentes_com_o_mesmo_endereco("zamb/9");
    let esperado = "O endereço @zamb/9 é ambíguo entre máquinas. Escolha qual agente chamar.";
    let texto = "oi @zamb/9, tudo bem?";

    let (s, r) = http("POST", "/api/chat/canais/1/mensagens", Some(TELA), &json!({ "texto": texto, "para": [] }));
    assert_eq!(s, 409, "{r}");
    let corpo: Value = serde_json::from_str(&r).unwrap();
    assert_eq!(corpo["erro"], esperado);
    let candidatos = corpo["candidatos"].as_array().unwrap();
    assert_eq!(candidatos.len(), 2, "{corpo}");
    assert_eq!(candidatos.iter().map(|c| c["endereco"].as_str().unwrap()).collect::<Vec<_>>(), [um.as_str(), dois.as_str()]);
    for c in candidatos {
        assert!(c["nome"].as_str().is_some_and(|n| n.starts_with("Conversa")), "{c}");
        assert!(c["bancada"].as_str().is_some_and(|b| !b.is_empty()), "{c}");
        assert!(c.get("papel").is_some(), "{c}");
    }
    assert_eq!((&candidatos[0]["papel"], &candidatos[1]["papel"]), (&json!("Revisor"), &Value::Null));
    assert!(Canal(1).mensagens().iter().all(|m| m["texto"] != texto), "recusada, a mensagem não entra");

    // pelo `para`, e ao criar ou convidar: o mesmo
    let (s, _) = http("POST", "/api/chat/canais/1/mensagens", Some(TELA), &json!({ "texto": "oi", "para": ["zamb/9"] }));
    assert_eq!(s, 409);
    let (s, r) = http("POST", "/api/chat/canais", Some(TELA), &json!({ "nome": "Amb", "assunto": "x", "membros": ["zamb/9"] }));
    assert_eq!(s, 409, "{r}");
    // quem escolheu um dos dois não é ambíguo (a recusa agora é outra: a conversa dele não está aqui)
    let (s, r) = http("POST", "/api/chat/canais/1/mensagens", Some(TELA), &json!({ "texto": format!("oi @{um}"), "para": [] }));
    assert_eq!(s, 200, "{r}");
}

// ---------- 6: o chamado do evento, o Bastão e a fila ----------

fn nascida_e_workspace(endereco: &str) -> (String, String, i64) {
    chat(|c| c.query_row("SELECT nascida, bancada, conversa FROM agentes WHERE endereco = ?", [endereco], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap())
}

#[test]
fn a_fila_so_entrega_o_que_este_computador_executa_e_o_cartao_leva_os_uuids() {
    let _c = cenario();
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    let (mensagem, mensagem_uuid) = mensagem_do_paulo(&k, "olha isto");
    let (nascida, workspace, conversa) = nascida_e_workspace(&c.endereco);
    let agente = id_do_agente(&c.endereco);
    chat(|b| b.execute("INSERT INTO chamados (mensagem, agente, estado, executor_device_id) VALUES (?, ?, 'fila', 'dev-de-outro-pc')", [mensagem, agente]).unwrap());
    let proxima_agora = || banco::com(|b| proxima(b, &workspace, conversa, &nascida, None, false, false)).unwrap();

    assert!(proxima_agora().is_none(), "o chamado de outro computador não é daqui");
    assert_eq!(estado_do_chamado(mensagem, &c.endereco), "fila", "e não foi tocado: nem `lendo`, nem `falhou`");

    chat(|b| b.execute("UPDATE chamados SET executor_device_id = ? WHERE mensagem = ?", params![local(), mensagem]).unwrap());
    let e = proxima_agora().expect("agora é daqui");
    assert_eq!(estado_do_chamado(mensagem, &c.endereco), "lendo");
    assert_eq!((&e.evento["canal_uuid"], &e.evento["mensagem_uuid"]), (&json!(uuid_do_canal(&k)), &json!(mensagem_uuid)));
    assert_eq!((&e.evento["canal"], &e.evento["mensagem"], &e.evento["tipo"]), (&json!(k.0), &json!(mensagem), &json!("chamado")));
    assert!(!e.remota && e.licenca.is_none(), "o chamado do Paulo, feito aqui, continua sem teto");
}

#[test]
fn o_chamado_de_outro_computador_na_fila_leva_o_teto() {
    let _c = cenario();
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": true }));
    let k = Canal::novo(&[&c]);
    let (mensagem, mensagem_uuid) = mensagem_do_paulo(&k, "veio de longe");
    let (nascida, workspace, conversa) = nascida_e_workspace(&c.endereco);
    let agente = id_do_agente(&c.endereco);
    let proxima_agora = || banco::com(|b| proxima(b, &workspace, conversa, &nascida, None, false, false)).unwrap();
    let autorizado = || chat(|b| b.query_row("SELECT autorizado_rpc FROM chamados WHERE mensagem = ?", [mensagem], |r| r.get::<_, i64>(0)).unwrap());
    // como o diário (P1) o deixa: de outro computador, com `yolo` no que veio e sem ter passado pelo RPC `chat.chamar`
    chat(|b| b.execute("INSERT INTO chamados (mensagem, agente, estado, executor_device_id, origem_remota, licenca_teto, licenca) VALUES (?, ?, 'fila', ?, 1, 'yolo', 'yolo')", params![mensagem, agente, local()]).unwrap());
    assert!(proxima_agora().is_none(), "só o diário o trouxe: sem o RPC ele não sai da fila");
    assert_eq!((estado_do_chamado(mensagem, &c.endereco).as_str(), autorizado()), ("fila", 0), "e não foi tocado");

    // o RPC o autoriza, mas o controle remoto está bloqueado: continua na fila, sem virar `lendo`
    rede(EstadoRedeChatSnapshot { controle_remoto_bloqueado: true, ..Default::default() });
    executar_chamado_remoto_autorizado(&uuid_do_canal(&k), &mensagem_uuid, &uuid::Uuid::new_v4().to_string(), &uuid_do_agente(&c.endereco), LicencaRemota::Planeja, &local(), 1).unwrap();
    folga();
    assert_eq!(autorizado(), 1, "só o RPC liga isto");
    assert!(proxima_agora().is_none(), "bloqueado, ele espera");
    assert_eq!(estado_do_chamado(mensagem, &c.endereco), "fila");

    // desbloqueado, sai da fila com o teto do RPC, nunca `yolo`
    rede(EstadoRedeChatSnapshot::default());
    let e = proxima_agora().expect("autorizado e desbloqueado");
    assert!(e.remota);
    assert_eq!(e.licenca, Some(Licenca::Planeja));
    assert_eq!(estado_do_chamado(mensagem, &c.endereco), "lendo");

    // o teto que sobra num chamado já autorizado, se vier `yolo` ou vazio, vale `pede`
    let (outra, _) = mensagem_do_paulo(&k, "veio de longe, de novo");
    chat(|b| b.execute("INSERT INTO chamados (mensagem, agente, estado, executor_device_id, origem_remota, autorizado_rpc, licenca_teto, licenca) VALUES (?, ?, 'fila', ?, 1, 1, 'yolo', 'yolo')", params![outra, agente, local()]).unwrap());
    let e = proxima_agora().expect("é daqui");
    assert!(e.remota);
    assert_eq!(e.licenca, Some(Licenca::Pede), "o `yolo` que o diário trouxe virou `pede`");
}

#[test]
fn o_rpc_confere_a_conversa_daqui_de_verdade() {
    let _c = cenario();
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    let (m, mensagem) = mensagem_do_paulo(&k, "de longe {{diz oi}}");
    let pedir_de_longe = || executar_chamado_remoto_autorizado(&uuid_do_canal(&k), &mensagem, &uuid::Uuid::new_v4().to_string(), &uuid_do_agente(&c.endereco), LicencaRemota::Pede, &local(), 1);
    // o diário diz que a conversa é outra: `agentes.conversa_uuid` pode ter vindo de um par
    chat(|b| b.execute("UPDATE agentes SET conversa_uuid = 'conversa-forjada' WHERE endereco = ?", [&c.endereco]).unwrap());
    assert!(pedir_de_longe().is_err(), "a conversa da bancada daqui não é essa");
    // recusado, nada fica gravado
    let total: i64 = chat(|b| b.query_row("SELECT COUNT(*) FROM chamados WHERE mensagem = ?", [m], |r| r.get(0)).unwrap());
    assert_eq!(total, 0, "nada foi gravado pelo pedido recusado");
}

#[test]
fn o_diretorio_nao_leva_o_workspace_privado() {
    let _c = cenario();
    let ops_de = |tabela: &str, uuid: &str| -> usize {
        chat(|c| sync::listar_ops_canal_desde(c, sync::ESCOPO_DIRETORIO, 0, 100_000).unwrap().iter().filter(|o| o.tabela == tabela && o.entidade_uuid == uuid).count())
    };
    let c = Conversa::nova();
    let _k = Canal::novo(&[&c]);
    let (uuid, workspace_id) = (uuid_do_agente(&c.endereco), texto_de("SELECT bancada_id FROM agentes WHERE endereco = ?", &c.endereco));
    let mexer = || banco::com(|b| {
        b.execute("UPDATE agentes SET nome = ? WHERE uuid = ?", params![format!("Nome {}", uuid::Uuid::new_v4()), uuid])?;
        b.execute("UPDATE bancadas SET curto = ? WHERE bancada_id = ?", params![format!("curto-{}", uuid::Uuid::new_v4()), workspace_id])?;
        Ok(())
    }).unwrap();
    // pública: o que muda sai pelo diretório
    rede(EstadoRedeChatSnapshot { rede_ativa: true, ..Default::default() });
    let (agentes, workspaces) = (ops_de("agentes", &uuid), ops_de("bancadas", &workspace_id));
    mexer();
    assert!(ops_de("agentes", &uuid) > agentes && ops_de("bancadas", &workspace_id) > workspaces, "a pública sai");
    // privada: nada dela vai para o diretório, nem o nome da bancada nem as conversas
    rede(EstadoRedeChatSnapshot { rede_ativa: true, workspaces_privados: HashSet::from([workspace_id.clone()]), ..Default::default() });
    let (agentes, workspaces) = (ops_de("agentes", &uuid), ops_de("bancadas", &workspace_id));
    mexer();
    assert_eq!((ops_de("agentes", &uuid), ops_de("bancadas", &workspace_id)), (agentes, workspaces), "a privada fica");
}

#[test]
fn sob_o_bastao_de_outro_computador_o_chamado_espera_intocado() {
    let _c = cenario();
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    let (nascida, workspace, conversa) = nascida_e_workspace(&c.endereco);
    let bd = Connection::open(Path::new(&workspace).join("atelier.db")).unwrap();
    bd.execute("UPDATE conversas SET mandatario_device_id = 'dev-de-outro-pc', mandatario_geracao = 4 WHERE id = ?", [conversa]).unwrap();

    k.fala("enquanto o Bastão é de lá {{diz respondi aqui}}", &[&c]);
    let mensagem: i64 = chat(|b| b.query_row("SELECT MAX(id) FROM mensagens WHERE canal = ? AND autor IS NULL", [k.0], |r| r.get(0)).unwrap());
    folga();
    assert_eq!(estado_do_chamado(mensagem, &c.endereco), "fila", "nunca `lendo`, nunca `falhou`");
    assert!(c.recebeu("prompt").is_empty(), "o agente daqui não acordou: {:?}", c.recebeu("prompt"));
    assert!(k.tem("não conseguiu responder").is_none());
    assert!(banco::com(|b| proxima(b, &workspace, conversa, &nascida, None, false, false)).unwrap().is_none());
    assert_eq!(estado_do_chamado(mensagem, &c.endereco), "fila");

    // o Bastão volta para cá (`Assumir aqui`): a fila anda
    bd.execute("UPDATE conversas SET mandatario_device_id = ?, mandatario_geracao = 5 WHERE id = ?", params![local(), conversa]).unwrap();
    let workspace_id = texto_de("SELECT bancada_id FROM agentes WHERE endereco = ?", &c.endereco);
    let conversa_uuid = texto_de("SELECT conversa_uuid FROM agentes WHERE endereco = ?", &c.endereco);
    assert_eq!(assumiu_bastao_conversa(&workspace_id, &conversa_uuid, &local(), 5, false).unwrap(), 1);
    k.espera("respondi aqui");
    assert_eq!(estado_do_chamado(mensagem, &c.endereco), "respondido");
}

// ---------- 7: Assumir aqui leva a fila ----------

#[test]
fn assumir_aqui_leva_a_fila_e_o_que_o_dono_sumido_lia() {
    let _c = cenario();
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    let agente = id_do_agente(&c.endereco);
    let workspace_id = texto_de("SELECT bancada_id FROM agentes WHERE endereco = ?", &c.endereco);
    let conversa_uuid = texto_de("SELECT conversa_uuid FROM agentes WHERE endereco = ?", &c.endereco);
    let [na_fila, lendo_velho, lendo_novo] = ["um", "dois", "tres"].map(|t| mensagem_do_paulo(&k, &format!("chamado {t}")).0);
    chat(|b| {
        let p = |m: i64, estado: &str, dono: &str, geracao: i64| b.execute(
            "INSERT INTO chamados (mensagem, agente, estado, executor_device_id, executor_geracao, tentativa, comecou_em) VALUES (?, ?, ?, ?, ?, 1, '2026-12-20T10:00:00-03:00')",
            params![m, agente, estado, dono, geracao]).unwrap();
        p(na_fila, "fila", &local(), 1);
        p(lendo_velho, "lendo", "dev-sumido", 1);
        p(lendo_novo, "lendo", "dev-sumido", 7);
    });
    let ver = |m: i64| -> (String, String, i64, i64) {
        chat(|b| b.query_row("SELECT estado, executor_device_id, executor_geracao, tentativa FROM chamados WHERE mensagem = ?", [m], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap())
    };

    // `Assumir aqui` com o dono antigo no ar: só o que estava na fila muda de dono
    assert_eq!(assumiu_bastao_conversa(&workspace_id, &conversa_uuid, "dev-novo", 3, false).unwrap(), 1);
    assert_eq!(ver(na_fila), ("fila".into(), "dev-novo".into(), 3, 1));
    assert_eq!(ver(lendo_velho), ("lendo".into(), "dev-sumido".into(), 1, 1), "o que ele lê, ele termina");

    // com o dono antigo fora do ar: o que ele lia de geração anterior volta para a fila, uma tentativa a mais
    assert_eq!(assumiu_bastao_conversa(&workspace_id, &conversa_uuid, "dev-novo", 3, true).unwrap(), 2);
    assert_eq!(ver(lendo_velho), ("fila".into(), "dev-novo".into(), 3, 2));
    assert_eq!(ver(lendo_novo), ("lendo".into(), "dev-sumido".into(), 7, 1), "geração igual ou maior que a nova não é tocada");
    // quem não é conhecido não muda nada
    assert_eq!(assumiu_bastao_conversa("nenhuma", "nenhuma", "dev-novo", 9, true).unwrap(), 0);
}

// ---------- 8: o agente que roda em outro computador ----------

#[test]
fn chamar_um_agente_de_outro_computador_grava_passivo_e_despacha_so_se_ele_estiver_no_ar() {
    let _c = cenario();
    let outra = Replica::nova("dev-do-par");
    let (_, uuid) = outra.agente("/disco/par/oficina", 3, "Dados");
    outra.chegam_aqui("dev-do-par", [sync::ESCOPO_DIRETORIO, sync::CANAL_GERAL_UUID].iter().flat_map(|e| outra.ops(e, 0)).collect());
    let endereco = texto_de("SELECT endereco FROM agentes WHERE uuid = ?", &uuid);
    let geral = Canal(1);
    let chamar_a_ele = |texto: &str| {
        let (s, r) = http("POST", "/api/chat/canais/1/mensagens", Some(TELA), &json!({ "texto": texto, "para": [endereco] }));
        assert_eq!(s, 200, "{r}");
        chat(|c| c.query_row("SELECT id, uuid FROM mensagens WHERE texto = ? ORDER BY id DESC LIMIT 1", [texto], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).unwrap())
    };
    let chamado = |m: i64| -> (String, String, String, i64) {
        chat(|c| c.query_row("SELECT estado, executor_device_id, licenca_teto, origem_remota FROM chamados WHERE mensagem = ?", [m], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap())
    };

    // no ar: grava passivo (sem acordar ninguém daqui) e vai ao RPC, com `pede` (o Paulo não dá mais que isso a quem está longe)
    rede(EstadoRedeChatSnapshot { rede_ativa: true, pares_online: HashMap::from([("dev-do-par".to_string(), ("Notebook".to_string(), false))]), ..Default::default() });
    let (m1, m1_uuid) = chamar_a_ele("ao notebook, no ar");
    assert_eq!(chamado(m1), ("fila".into(), "dev-do-par".into(), "pede".into(), 0));
    let p = esperar("o despacho", || PEDIDOS.lock().unwrap().first().cloned());
    assert_eq!(
        (p.canal_uuid.as_str(), p.mensagem_uuid.as_str(), p.agente_uuid.as_str(), p.executor_device_id.as_str(), p.licenca),
        (sync::CANAL_GERAL_UUID, m1_uuid.as_str(), uuid.as_str(), "dev-do-par", LicencaRemota::Pede)
    );
    assert!(!p.chamado_uuid.is_empty() && !p.workspace_id.is_empty(), "{p:?}");
    assert!(geral.ver()["na_fila"].as_array().unwrap().contains(&json!(endereco)), "a tela vê que ele está na fila");

    // fora do ar, ou com o controle trancado: só fica gravado, sem erro e sem despacho
    PEDIDOS.lock().unwrap().clear();
    for (par, texto) in [(HashMap::new(), "ao notebook, fora do ar"), (HashMap::from([("dev-do-par".to_string(), ("Notebook".to_string(), true))]), "ao notebook, trancado")] {
        rede(EstadoRedeChatSnapshot { rede_ativa: true, pares_online: par, ..Default::default() });
        let (m, _) = chamar_a_ele(texto);
        assert_eq!(chamado(m).0, "fila");
    }
    folga();
    assert!(PEDIDOS.lock().unwrap().is_empty(), "{:?}", PEDIDOS.lock().unwrap());
    // `chat.chamar` sem despachante ou com a rede desligada também não quebra
    rede(EstadoRedeChatSnapshot::default());
    let (m, _) = chamar_a_ele("ao notebook, sem rede");
    folga();
    assert_eq!(chamado(m).0, "fila");
    assert!(PEDIDOS.lock().unwrap().is_empty());
}

// ---------- 9: o que a tela recebe ----------

#[test]
fn a_tela_recebe_uuids_autor_citacoes_e_o_aviso_de_mudanca_remota() {
    let _c = cenario();
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    let mut chat_ws = Aba::abrir("/api/chat/ws");
    k.fala(&format!("oi @{} {{{{diz certo}}}}", c.endereco), &[&c]);
    k.espera("certo");

    // o agente
    let a = agente_no_chat(&c.endereco);
    assert_eq!(a["uuid"], uuid_do_agente(&c.endereco));
    assert_eq!((&a["executor_device_id"], &a["executor_nome"], &a["executor_online"]), (&json!(local()), &Value::Null, &json!(false)), "{a}");
    assert_eq!((&a["conflito_endereco"], &a["apelido_local"], &a["controle_remoto_bloqueado"]), (&json!(false), &Value::Null, &json!(false)));
    // o canal
    let v = k.ver();
    assert_eq!((&v["uuid"], &v["privado_local"]), (&json!(uuid_do_canal(&k)), &json!(false)));
    // as mensagens: a do Paulo é daqui e cita o agente; a do agente também é daqui
    let l = k.mensagens();
    let paulo = l.iter().find(|m| m["autor"] == "paulo" && m["tipo"] == "fala").unwrap();
    assert!(!paulo["uuid"].as_str().unwrap().is_empty());
    assert_eq!((&paulo["autor_info"]["tipo"], &paulo["autor_info"]["id"], &paulo["autor_info"]["local"]), (&json!("humano"), &json!(local()), &json!(true)), "{paulo}");
    assert_eq!(paulo["citacoes"], json!([{ "endereco": c.endereco, "agente_uuid": uuid_do_agente(&c.endereco) }]));
    let dele = l.iter().find(|m| m["autor"] == c.endereco.as_str() && m["tipo"] == "fala").unwrap();
    assert_eq!((&dele["autor_info"]["tipo"], &dele["autor_info"]["id"], &dele["autor_info"]["local"]), (&json!("agente"), &json!(uuid_do_agente(&c.endereco)), &json!(true)), "{dele}");
    assert_eq!(dele["citacoes"], json!([]));
    // um humano de outro computador não é "local"
    chat(|b| b.execute("UPDATE mensagens SET autor_json = json_set(autor_json, '$.id', 'dev-da-ana') WHERE id = ?", [paulo["id"].as_i64().unwrap()]).unwrap());
    let outra = k.mensagens().into_iter().find(|m| m["id"] == paulo["id"]).unwrap();
    assert_eq!(outra["autor_info"]["local"], false);

    // o sync trouxe algo neste canal: a tela pede o canal de novo, na hora
    chat_ws.chegou.clear();
    notificar_mudanca_remota(&[format!("canal:{}", uuid_do_canal(&k))]);
    let n = chat_ws.espera("o canal de novo", |m| m["op"] == "canal" && m["canal"]["id"] == k.0);
    assert_eq!(n["canal"]["uuid"], uuid_do_canal(&k));
    // o diretório, ou um canal que não conhecemos: tudo de novo
    notificar_mudanca_remota(&[sync::ESCOPO_DIRETORIO.to_string()]);
    chat_ws.espera("as telas leem de novo", |m| m["op"] == "atrasou");
}
