//! Vetores dourados (KATs) do formato da v0.7.5 — issue #138, Fundação F0 da v0.8.0.
//!
//! A v0.8.0 renomeia "bancada" para "workspace" nos identificadores do código. Estes testes
//! garantem que nada do que já está no fio, no disco ou nas assinaturas muda com o rename.
//!
//! **Os literais abaixo foram gerados pelo código da tag v0.7.5 (commit 30e553c)**, rodando um
//! gerador temporário contra aquele checkout. Eles nunca devem ser regenerados a partir do código
//! atual: se um teste daqui falhar, o código mudou o formato, e o conserto é no código.
//!
//! As partes de fio (JSON da Rede, AAD, assinaturas) exigem a feature `rede`:
//! `cargo test -p atelier-core --features rede --test kat_compat_v075`.

use atelier_core::workspace::{self, Config, ConfigRede, Workspace};
use atelier_core::contratos_v1 as c;
use atelier_core::sync::tradutor::{caminho_para_relativo, relativo_para_local};
use std::path::Path;

const BID: &str = "7d2f6a5e-3b1c-4e8a-9f00-112233445566";
const ITEM: &str = "0b9c8d7e-6f5a-4b3c-8d2e-1f0a9b8c7d6e";
const CHAVE: [u8; 32] = [0x42; 32];

const TIPO_CHAVE: &str = r#""bancada""#;
const BANCADA_CATALOGO: &str = r#"{"bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","nome":"Trabalho","chave_versao_vigente":3,"chave_versao_cofre":2,"atualizado_em":1700000000,"metadados_json":"{}"}"#;
const PAYLOAD_CATALOGO: &str = r#"{"dono_id":"d","raiz_pub":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"r_pub":[2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2],"nick":"n","nick_atualizado_em":1,"tag":"t","eventos_log":[],"atestados":[],"envelopes":[],"bancadas":[{"bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","nome":"Trabalho","chave_versao_vigente":3,"chave_versao_cofre":2,"atualizado_em":1700000000,"metadados_json":"{}"}],"preferencias":[],"meus_enderecos":[],"minhas_bancadas_ativas":["7d2f6a5e-3b1c-4e8a-9f00-112233445566"],"suporta_sync_chat":true,"canais":[]}"#;
const P1_WATERMARKS_PEDIDO: &str = r#"{"tipo":"watermarks_pedido","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","meu_max_seq_local":10,"meu_ultimo_hlc":"h","poda_epoca":1,"poda_cutoff_hlc":"c","encarnacao_id":"e"}"#;
const P1_WATERMARKS_RESPOSTA: &str = r#"{"tipo":"watermarks_resposta","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","seq_alvo_congelado":9,"ultimo_seq_que_tenho_de_ti":8,"poda_epoca":1,"poda_cutoff_hlc":"c","precisa_rebase":false,"bancada_ausente":true,"encarnacao_id":"e"}"#;
const P1_SYNC_ACK: &str = r#"{"tipo":"sync_ack","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","ate_seq":5,"ultimo_hlc":"h","aplicadas":1,"enfileiradas_inbox":2,"conflitos_salvos":3}"#;
const P1_FRONTEIRA: &str = r#"{"tipo":"fronteira_p1","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","seq_alvo_congelado":4,"aplicado_ate_seq":4,"inbox_pendentes":0,"sem_lacunas":true,"em_dia":true}"#;
const P1_SYNC_OPS_LOTE: &str = r#"{"tipo":"sync_ops_lote","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","chave_versao":3,"seq_inicio":1,"seq_fim":2,"mais_disponiveis":false,"ops":[]}"#;
const P1_COFRE_ACK: &str = r#"{"tipo":"cofre_ack","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","ate_seq":5,"ultimo_hlc":"h","aplicadas":1}"#;
const CARGA_CHUNK_PEDIDO: &str = r#"{"tipo":"chunk_pedido","pedido_id":1,"bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","arquivo_uuid":"0b9c8d7e-6f5a-4b3c-8d2e-1f0a9b8c7d6e","caminho_relativo":"itens/a.md","sha256_total":"ab","indice_chunk":0,"chave_versao":3}"#;
const RPC_COMPANION_HELLO: &str = r#"{"tipo":"companion_hello","protocolo_versao":1,"app_versao":"0.7.5","device_id":"dev","bancadas_solicitadas":["7d2f6a5e-3b1c-4e8a-9f00-112233445566"]}"#;
const RPC_COMPANION_HELLO_RESP: &str = r#"{"tipo":"companion_hello_resp","ok":true,"mandatario_device_id":"m","mandatario_nome":"Mesa","rota":"lan","vigencia_ate":2,"bancadas_autorizadas":["7d2f6a5e-3b1c-4e8a-9f00-112233445566"],"servidor_unix":3,"versao":1,"capacidades":["x"]}"#;
const RPC_CONVERSA_ASSINAR: &str = r#"{"tipo":"conversa_assinar","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","conversa_uuid":"0b9c8d7e-6f5a-4b3c-8d2e-1f0a9b8c7d6e"}"#;
const COMPANION_CONVERSA_RESUMO: &str = r#"{"conversa_uuid":"0b9c8d7e-6f5a-4b3c-8d2e-1f0a9b8c7d6e","titulo":"T","aberta":true,"mandatario_device_id":"m","mandatario_geracao":1,"capacidades":{"assinar":true,"responder":true,"parar":true,"enviar":false,"permissao":false,"acompanhar":true,"responder_opcoes":false,"responder_texto":false,"ler_anexos":true,"listar_workspace":true,"exportar_arquivo":false},"em_andamento":false,"tem_workspace":true,"tem_plano":false,"pendencias":0}"#;
const EVENTO_SINAL_ATENCAO: &str = r#"{"tipo":"pedido_permissao","bancada_id":"7d2f6a5e-3b1c-4e8a-9f00-112233445566","entidade_uuid":"0b9c8d7e-6f5a-4b3c-8d2e-1f0a9b8c7d6e","resumo":"r","criado_em":"2026-01-01T00:00:00Z"}"#;
const AAD_OBJETO_HEX: &str = r#"6174656c6965722d6161642d7631000000002c62616e636164613a37643266366135652d336231632d346538612d396630302d31313232333334343535363600000003000000026f700000002430623963386437652d366635612d346233632d386432652d316630613962386337643665"#;
const AAD_ENVELOPE_HEX: &str = r#"6174656c6965722d656e762d63686176652d7631000000002c62616e636164613a37643266366135652d336231632d346538612d396630302d313132323333343435353636000000030000000762616e63616461"#;
const ASSINAR_OP_P1_HEX: &str = r#"6174656c6965722d73796e632d6f702d76310037643266366135652d336231632d346538612d396630302d313132323333343435353636006f702d3100303030303030303030303030312d303030302d6465762d3100776f726b7370616365730030623963386437652d366635612d346233632d386432652d316630613962386337643665000707070707070707070707070707070707070707070707070707070707070707c496aa4e359dd28cffaf3bfdea1b1c0127d6ccee1b532f8c81a3a5b710202d86"#;
const ASSINAR_OP_COFRE_HEX: &str = r#"6174656c6965722d636f6672652d6f702d76310037643266366135652d336231632d346538612d396630302d313132323333343435353636006f702d6300303030303030303030303030312d303030302d6465762d310030623963386437652d366635612d346233632d386432652d316630613962386337643665000707070707070707070707070707070707070707070707070707070707070707ac247b2a427e42d0bf88846713fd7546090772cc17a3b6cfb79657dec6268d97"#;
const OBJETO_TAG_CHAT_BANCADAS_HEX: &str = r#"071acd9a2d68cf451410a11650346588c65f9ed02511cd86a40a26dc932e81e5"#;
const ASSINAR_OP_CHAT_HEX: &str = r#"6174656c6965722d636861742d6f702d76310064697265746f72696f006f702d31000000000000000005071acd9a2d68cf451410a11650346588c65f9ed02511cd86a40a26dc932e81e50000000000000003656e76"#;
const UUID_SEMENTE_GERAL: &str = r#"5f1c7327-a289-57e7-aa45-0c174be6e1b6"#;
const UUID_SEMENTE_ITEM: &str = r#"b7e1c1c5-4292-593f-9413-f3aaa32f1abb"#;
const UUID_WORKSPACE_GERAL: &str = r#"5f1c7327-a289-57e7-aa45-0c174be6e1b6"#;
const UUID_WORKSPACE_ITEM: &str = r#"b7e1c1c5-4292-593f-9413-f3aaa32f1abb"#;
const OBJETO_TAG_LOG_HEX: &str = r#"034210b99d4124f1982b74e99ce2f0aed848e4b000c898adfef3da0332923d38"#;
const OBJETO_TAG_CRIPTO_HEX: &str = r#"034210b99d4124f1982b74e99ce2f0aed848e4b000c898adfef3da0332923d38"#;
const CHAVE_TAG_LOCAL_HEX: &str = r#"7a60f959a58214f6479cc6668c2721c7a99f9d3765cb5d8e6cdbc9d8da89e396"#;
const TRAD_ABS: &str = r#"@bancada/itens/a.md"#;
const TRAD_WIN: &str = r#"@bancada/itens/a.md"#;
const TRAD_RAIZ: &str = r#"@bancada"#;
const TRAD_EXTERNO: &str = r#""#;
const TRAD_LOCAL: &str = r#"/home/p/atelier/bancadas/x/itens/a.md"#;
const TRAD_LOCAL_NONE: &str = r#"@bancada/itens/a.md"#;
const TRAD_TRAVERSAL_ERR: &str = r#"true"#;
const TOML_REDE_NONE: &str = r#"estado = "desligada"
porta = 7478
interfaces = []
descoberta_lan = true
controle_remoto_bloqueado = false
bancadas_ocultas = []

[enderecos_pares]
"#;
const TOML_REDE_VAZIA: &str = r#"estado = "desligada"
porta = 7478
interfaces = []
descoberta_lan = true
controle_remoto_bloqueado = false
bancadas_sincronizadas = []
bancadas_ocultas = []

[enderecos_pares]
"#;
const TOML_REDE_CHEIA: &str = r#"estado = "desligada"
porta = 7478
interfaces = []
descoberta_lan = true
controle_remoto_bloqueado = false
bancadas_sincronizadas = ["banc-a", "banc-b"]
bancadas_ocultas = ["banc-privada"]

[enderecos_pares]
"#;
const TOML_CONFIG_BANCADAS: &str = r#"[[bancadas]]
nome = "Trabalho"
caminho = "/home/p/atelier/bancadas/trabalho"
"#;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn conn_com_bancada_id() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE sync_meta (chave TEXT PRIMARY KEY, valor TEXT NOT NULL);
         INSERT INTO sync_meta VALUES ('bancada_id', '{BID}');"
    ))
    .unwrap();
    conn
}

// ---------- constantes congeladas ----------

#[test]
fn constantes_congeladas_guardam_os_literais_da_v075() {
    assert_eq!(c::ESCOPO_PREFIXO_WORKSPACE_WIRE, "bancada:");
    assert_eq!(c::ESCOPO_PREFIXO_COFRE_WIRE, "cofre:");
    assert_eq!(c::ESCOPO_PREFIXO_CANAL_WIRE, "canal:");
    assert_eq!(c::TIPO_CHAVE_WORKSPACE_WIRE, "bancada");
    assert_eq!(c::CHAVEIRO_COFRE_SERVICO, "atelier-cofre");
    assert_eq!(c::CHAVEIRO_COFRE_PREFIXO_CONTA, "bancada:");
    assert_eq!(c::CHAVEIRO_REDE_SERVICO, "atelier-rede");
    assert_eq!(c::CHAVEIRO_REDE_TIPO_WORKSPACE, "b");
    assert_eq!(c::TABELA_SYNC_BANCADAS_WIRE, "workspaces");
    assert_eq!(c::META_CHAVE_WORKSPACE_ID_SQL, "bancada_id");
    assert_eq!(c::PREFIXO_CAMINHO_PORTATIL_WORKSPACE, "@bancada");
    assert_eq!(c::TABELA_CHAT_WORKSPACES_WIRE, "bancadas");
    assert_eq!(c::SENTINELAS_BANCADA_GERAL, &["Bancada", "Workspace", "Geral"]);
    assert_eq!(c::ROTULO_PADRAO_BANCADA_GERAL, "Geral");
}

#[test]
fn conta_do_chaveiro_do_cofre_por_bancada_id() {
    assert_eq!(c::conta_chaveiro_cofre(BID), format!("bancada:{BID}"));
    assert_eq!(c::escopo_workspace(BID), format!("bancada:{BID}"));
    assert_eq!(c::escopo_cofre(BID), format!("cofre:{BID}"));
    assert_eq!(c::escopo_canal(ITEM), format!("canal:{ITEM}"));
}

// ---------- UUIDs determinísticos e objeto_tag ----------

#[test]
fn uuid_semente_e_uuid_workspace_da_v075() {
    use atelier_core::sync::migracao::uuid_semente;
    assert_eq!(uuid_semente(BID, c::TABELA_SYNC_BANCADAS_WIRE, "geral"), UUID_SEMENTE_GERAL);
    assert_eq!(uuid_semente(BID, c::TABELA_SYNC_BANCADAS_WIRE, ITEM), UUID_SEMENTE_ITEM);
    let conn = conn_com_bancada_id();
    assert_eq!(atelier_core::db::uuid_bancada(&conn, "geral").unwrap(), UUID_WORKSPACE_GERAL);
    assert_eq!(atelier_core::db::uuid_bancada(&conn, ITEM).unwrap(), UUID_WORKSPACE_ITEM);
}

#[test]
fn objeto_tag_blake3_da_tabela_workspaces() {
    use atelier_core::sync::log::{calcular_objeto_tag, chave_tag_local};
    assert_eq!(hex(&calcular_objeto_tag(&CHAVE, c::TABELA_SYNC_BANCADAS_WIRE, ITEM)), OBJETO_TAG_LOG_HEX);
    let conn = conn_com_bancada_id();
    assert_eq!(hex(&chave_tag_local(&conn).unwrap()), CHAVE_TAG_LOCAL_HEX);
}

// ---------- caminhos portáteis @bancada ----------

#[test]
fn traducao_de_caminhos_portateis_da_v075() {
    let dir = Path::new("/home/p/atelier/bancadas/x");
    assert_eq!(caminho_para_relativo("/home/p/atelier/bancadas/x/itens/a.md", Some(dir)), TRAD_ABS);
    assert_eq!(caminho_para_relativo("@bancada\\itens\\a.md", None), TRAD_WIN);
    assert_eq!(caminho_para_relativo("/home/p/atelier/bancadas/x", Some(dir)), TRAD_RAIZ);
    assert_eq!(caminho_para_relativo("/etc/passwd", Some(dir)), TRAD_EXTERNO);
    // `relativo_para_local` monta com o separador do sistema: compara o resultado normalizado
    assert_eq!(
        relativo_para_local("@bancada/itens/a.md", Some(dir)).unwrap().replace('\\', "/"),
        TRAD_LOCAL
    );
    assert_eq!(relativo_para_local("@bancada/itens//./a.md", None).unwrap(), TRAD_LOCAL_NONE);
    assert_eq!(relativo_para_local("@bancada/../x", None).is_err().to_string(), TRAD_TRAVERSAL_ERR);
}

// ---------- config.toml ----------

#[test]
fn config_rede_none_vazia_e_cheia_gravam_os_bytes_da_v075() {
    let mut r = ConfigRede::default();
    assert_eq!(toml::to_string(&r).unwrap(), TOML_REDE_NONE);
    r.workspaces_sincronizados = Some(vec![]);
    assert_eq!(toml::to_string(&r).unwrap(), TOML_REDE_VAZIA);
    r.workspaces_sincronizados = Some(vec!["banc-a".into(), "banc-b".into()]);
    r.workspaces_ocultos = vec!["banc-privada".into()];
    assert_eq!(toml::to_string(&r).unwrap(), TOML_REDE_CHEIA);
}

#[test]
fn config_rede_le_os_bytes_da_v075_preservando_none_vazio_e_lista() {
    let none: ConfigRede = toml::from_str(TOML_REDE_NONE).unwrap();
    assert_eq!(none.workspaces_sincronizados, None);
    assert!(none.workspaces_ocultos.is_empty());
    let vazia: ConfigRede = toml::from_str(TOML_REDE_VAZIA).unwrap();
    assert_eq!(vazia.workspaces_sincronizados, Some(vec![]));
    let cheia: ConfigRede = toml::from_str(TOML_REDE_CHEIA).unwrap();
    assert_eq!(cheia.workspaces_sincronizados, Some(vec!["banc-a".to_string(), "banc-b".to_string()]));
    assert_eq!(cheia.workspaces_ocultos, vec!["banc-privada".to_string()]);
}

#[test]
fn config_rede_aceita_alias_workspaces_e_grava_de_volta_com_chaves_legadas() {
    let novo = "estado = \"desligada\"\nworkspaces_sincronizados = [\"banc-a\", \"banc-b\"]\nworkspaces_ocultos = [\"banc-privada\"]\n";
    let r: ConfigRede = toml::from_str(novo).unwrap();
    assert_eq!(r.workspaces_sincronizados, Some(vec!["banc-a".to_string(), "banc-b".to_string()]));
    assert_eq!(r.workspaces_ocultos, vec!["banc-privada".to_string()]);
    assert_eq!(toml::to_string(&r).unwrap(), TOML_REDE_CHEIA);
    let vazio: ConfigRede = toml::from_str("workspaces_sincronizados = []\n").unwrap();
    assert_eq!(vazio.workspaces_sincronizados, Some(vec![]));
}

#[test]
fn config_grava_bancadas_como_na_v075_e_le_alias_workspaces() {
    let mut cfg = Config::default();
    cfg.workspaces.push(Workspace { nome: "Trabalho".into(), caminho: "/home/p/atelier/bancadas/trabalho".into() });
    let t = toml::to_string(&cfg).unwrap();
    let ini = t.find("[[bancadas]]").expect("config.toml grava [[bancadas]]");
    assert_eq!(&t[ini..], TOML_CONFIG_BANCADAS);
    assert!(!t.contains("workspaces"), "config.toml nunca grava as chaves novas: {t}");

    // leitura da v0.7.5 (texto literal) e por alias `[[workspaces]]`
    let lido: Config = toml::from_str(TOML_CONFIG_BANCADAS).unwrap();
    assert_eq!(lido.workspaces, cfg.workspaces);
    let alias = TOML_CONFIG_BANCADAS.replace("[[bancadas]]", "[[workspaces]]");
    let lido_alias: Config = toml::from_str(&alias).unwrap();
    assert_eq!(lido_alias.workspaces, cfg.workspaces);
    let regravado = toml::to_string(&lido_alias).unwrap();
    assert!(regravado.ends_with(TOML_CONFIG_BANCADAS), "{regravado}");
    assert!(!regravado.contains("[[workspaces]]"));
}

#[test]
fn carregar_de_um_config_toml_da_v075_e_salvar_preserva_tudo() {
    let dir = std::env::temp_dir().join(format!("atelier-kat-v075-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let arq = dir.join("config.toml");
    let texto = format!(
        "ativa = \"/home/p/atelier/bancadas/trabalho\"\n\n[preferencias]\ntema = \"nord\"\n\n[preferencias.rede]\n{TOML_REDE_CHEIA}\n{TOML_CONFIG_BANCADAS}"
    );
    std::fs::write(&arq, &texto).unwrap();
    let cfg = workspace::carregar_de(&arq).unwrap();
    assert_eq!(cfg.preferencias.rede.workspaces_sincronizados, Some(vec!["banc-a".to_string(), "banc-b".to_string()]));
    assert_eq!(cfg.preferencias.rede.workspaces_ocultos, vec!["banc-privada".to_string()]);
    assert_eq!(cfg.workspaces.len(), 1);
    workspace::salvar_em(&arq, &cfg).unwrap();
    let regravado = std::fs::read_to_string(&arq).unwrap();
    // `salvar_em` grava no formato "pretty" (lista em várias linhas), como na v0.7.5
    assert!(regravado.contains("bancadas_sincronizadas = [\n    \"banc-a\",\n    \"banc-b\",\n]"), "{regravado}");
    assert!(regravado.contains("bancadas_ocultas = [\"banc-privada\"]"), "{regravado}");
    assert!(regravado.contains("[[bancadas]]"), "{regravado}");
    for nova in ["[[workspaces]]", "workspaces_sincronizados", "workspaces_ocultos"] {
        assert!(!regravado.contains(nova), "config.toml não grava `{nova}`: {regravado}");
    }
    let relido = workspace::carregar_de(&arq).unwrap();
    assert_eq!(relido.preferencias.rede, cfg.preferencias.rede);
    assert_eq!(relido.workspaces, cfg.workspaces);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------- sentinelas da mesa "geral" ----------

#[test]
fn sentinelas_da_mesa_geral() {
    for s in ["Bancada", "Workspace", "Geral"] {
        assert!(c::eh_sentinela_bancada_geral("geral", s), "{s}");
        assert!(!c::eh_sentinela_bancada_geral(ITEM, s), "{s} só é sentinela na mesa geral");
    }
    assert!(!c::eh_sentinela_bancada_geral("geral", "Minha Mesa"));
}

// ---------- fio da Rede Pessoal ----------

#[cfg(feature = "rede")]
mod fio {
    use super::*;
    use atelier_core::cofre::OpCofre;
    use atelier_core::rede::companion_rpc::{CapacidadesConversaWire, ConversaResumoWire};
    use atelier_core::rede::cripto::{self, contexto_aad_envelope_chave};
    use atelier_core::rede::protocolo_carga::MensagemCarga;
    use atelier_core::rede::protocolo_p1::*;
    use atelier_core::rede::rpc::MensagemRpc;
    use atelier_core::rede::sync_chat::bytes_para_assinar_op_chat;
    use atelier_core::rede::sync_cofre::bytes_para_assinar_op_cofre;
    use atelier_core::rede::{AadObjeto, EventoSinalAtencao, TipoChave, TipoSinalAtencao};
    use atelier_core::sync::identidade::Autor;
    use atelier_core::sync::log::SyncOp;
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::json;
    use std::fmt::Debug;

    /// Serializa igual ao literal da v0.7.5 e lê o literal de volta para o mesmo valor.
    fn congelado<T: Serialize + DeserializeOwned + PartialEq + Debug>(valor: &T, literal: &str) {
        assert_eq!(serde_json::to_string(valor).unwrap(), literal);
        let lido: T = serde_json::from_str(literal).unwrap();
        assert_eq!(&lido, valor);
    }

    fn bancada_catalogo() -> WorkspaceCatalogoSync {
        WorkspaceCatalogoSync {
            workspace_id: BID.into(),
            nome: "Trabalho".into(),
            chave_versao_vigente: 3,
            chave_versao_cofre: 2,
            atualizado_em: 1700000000,
            metadados_json: "{}".into(),
        }
    }

    #[test]
    fn tipo_chave_bancada() {
        congelado(&TipoChave::Workspace, TIPO_CHAVE);
        assert_eq!(TIPO_CHAVE, format!("\"{}\"", c::TIPO_CHAVE_WORKSPACE_WIRE));
    }

    #[test]
    fn catalogo_sync() {
        congelado(&bancada_catalogo(), BANCADA_CATALOGO);
        let pc = PayloadCatalogoSync {
            dono_id: "d".into(),
            raiz_pub: [1; 32],
            r_pub: [2; 32],
            nick: "n".into(),
            nick_atualizado_em: 1,
            tag: "t".into(),
            eventos_log: vec![],
            atestados: vec![],
            envelopes: vec![],
            workspaces: vec![bancada_catalogo()],
            preferencias: vec![],
            meus_enderecos: vec![],
            meus_workspaces_ativos: vec![BID.into()],
            suporta_sync_chat: true,
            canais: vec![],
        };
        congelado(&pc, PAYLOAD_CATALOGO);
    }

    #[test]
    fn mensagens_p1() {
        congelado(
            &MensagemP1::WatermarksPedido {
                workspace_id: BID.into(),
                meu_max_seq_local: 10,
                meu_ultimo_hlc: "h".into(),
                poda_epoca: 1,
                poda_cutoff_hlc: "c".into(),
                encarnacao_id: "e".into(),
            },
            P1_WATERMARKS_PEDIDO,
        );
        congelado(
            &MensagemP1::WatermarksResposta {
                workspace_id: BID.into(),
                seq_alvo_congelado: 9,
                ultimo_seq_que_tenho_de_ti: 8,
                poda_epoca: 1,
                poda_cutoff_hlc: "c".into(),
                precisa_rebase: false,
                workspace_ausente: true,
                encarnacao_id: "e".into(),
            },
            P1_WATERMARKS_RESPOSTA,
        );
        congelado(
            &MensagemP1::SyncAck {
                workspace_id: BID.into(),
                ate_seq: 5,
                ultimo_hlc: "h".into(),
                aplicadas: 1,
                enfileiradas_inbox: 2,
                conflitos_salvos: 3,
            },
            P1_SYNC_ACK,
        );
        congelado(
            &MensagemP1::FronteiraP1(FronteiraP1 {
                workspace_id: BID.into(),
                seq_alvo_congelado: 4,
                aplicado_ate_seq: 4,
                inbox_pendentes: 0,
                sem_lacunas: true,
                em_dia: true,
            }),
            P1_FRONTEIRA,
        );
        congelado(
            &MensagemP1::SyncOpsLote(SyncOpsLote {
                workspace_id: BID.into(),
                chave_versao: 3,
                seq_inicio: 1,
                seq_fim: 2,
                mais_disponiveis: false,
                ops: vec![],
            }),
            P1_SYNC_OPS_LOTE,
        );
        congelado(
            &MensagemP1::CofreAck { workspace_id: BID.into(), ate_seq: 5, ultimo_hlc: "h".into(), aplicadas: 1 },
            P1_COFRE_ACK,
        );
    }

    #[test]
    fn mensagem_carga() {
        congelado(
            &MensagemCarga::ChunkPedido {
                pedido_id: 1,
                workspace_id: BID.into(),
                arquivo_uuid: ITEM.into(),
                caminho_relativo: "itens/a.md".into(),
                sha256_total: "ab".into(),
                indice_chunk: 0,
                chave_versao: 3,
            },
            CARGA_CHUNK_PEDIDO,
        );
    }

    #[test]
    fn mensagens_rpc_e_companion() {
        congelado(
            &MensagemRpc::CompanionHello {
                protocolo_versao: 1,
                app_versao: "0.7.5".into(),
                device_id: "dev".into(),
                workspaces_solicitados: vec![BID.into()],
                ultimo_cursor_atencao: None,
            },
            RPC_COMPANION_HELLO,
        );
        congelado(
            &MensagemRpc::CompanionHelloResp {
                ok: true,
                mandatario_device_id: "m".into(),
                mandatario_nome: "Mesa".into(),
                rota: "lan".into(),
                vigencia_ate: 2,
                workspaces_autorizados: vec![BID.into()],
                servidor_unix: 3,
                erro: None,
                versao: 1,
                capacidades: vec!["x".into()],
                tema_ativo: None,
                pares_rede: Vec::new(),
                escopos_detalhe: Vec::new(),
            },
            RPC_COMPANION_HELLO_RESP,
        );
        congelado(
            &MensagemRpc::ConversaAssinar { workspace_id: BID.into(), conversa_uuid: ITEM.into() },
            RPC_CONVERSA_ASSINAR,
        );
        let cap = CapacidadesConversaWire {
            assinar: true,
            responder: true,
            parar: true,
            enviar: false,
            permissao: false,
            acompanhar: true,
            responder_opcoes: false,
            responder_texto: false,
            ler_anexos: true,
            listar_pasta_trabalho: true,
            exportar_arquivo: false,
        };
        let resumo = ConversaResumoWire {
            mesa_chave: None,
            documento_codigo: None,
            documento_titulo: None,
            conversa_uuid: ITEM.into(),
            titulo: "T".into(),
            agente: None,
            aberta: true,
            mandatario_device_id: "m".into(),
            mandatario_geracao: 1,
            capacidades: cap,
            em_andamento: false,
            tem_pasta_trabalho: true,
            tem_plano: false,
            pendencias: 0,
            atualizada_em: None,
            mesa_titulo: None,
            em_aba: false,
            sessao_ligada: false,
        };
        congelado(&resumo, COMPANION_CONVERSA_RESUMO);
    }

    #[test]
    fn evento_sinal_atencao() {
        congelado(
            &EventoSinalAtencao {
                tipo: TipoSinalAtencao::PedidoPermissao,
                workspace_id: Some(BID.into()),
                entidade_uuid: Some(ITEM.into()),
                resumo: "r".into(),
                criado_em: "2026-01-01T00:00:00Z".into(),
            },
            EVENTO_SINAL_ATENCAO,
        );
    }

    #[test]
    fn aad_de_objeto_e_de_envelope_de_chave() {
        let aad = AadObjeto {
            escopo_id: c::escopo_workspace(BID),
            chave_versao: 3,
            tipo_objeto: "op".into(),
            id_objeto: ITEM.into(),
        };
        assert_eq!(hex(&aad.to_bytes()), AAD_OBJETO_HEX);
        assert_eq!(hex(&contexto_aad_envelope_chave(&c::escopo_workspace(BID), 3, TipoChave::Workspace)), AAD_ENVELOPE_HEX);
    }

    #[test]
    fn bytes_assinados_p1_cofre_e_chat() {
        let dev = [7u8; 32];
        let op = SyncOp {
            seq: 1,
            op_id: "op-1".into(),
            device_id: "dev-1".into(),
            hlc: "0000000000001-0000-dev-1".into(),
            tabela: c::TABELA_SYNC_BANCADAS_WIRE.into(),
            entidade_uuid: ITEM.into(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({"uuid": ITEM, "chave": "geral", "nome": null}),
            autor: Autor { tipo: "humano".into(), id: "dev-1".into(), handle: "paulo".into(), tag: "".into() },
            assinatura: None,
            origem: "local".into(),
            criado_em: "2026-01-01T00:00:00Z".into(),
        };
        assert_eq!(hex(&bytes_para_assinar_op(BID, &op, &dev).unwrap()), ASSINAR_OP_P1_HEX);
        let oc = OpCofre {
            seq: 1,
            op_id: "op-c".into(),
            hlc: "0000000000001-0000-dev-1".into(),
            device_id: "dev-1".into(),
            entidade_uuid: ITEM.into(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            payload_json: "{}".into(),
            autor_json: "{}".into(),
            origem: "local".into(),
            assinatura: None,
            criado_em: "2026-01-01T00:00:00Z".into(),
        };
        assert_eq!(hex(&bytes_para_assinar_op_cofre(BID, &oc, &dev).unwrap()), ASSINAR_OP_COFRE_HEX);
        let tag_chat = cripto::calcular_objeto_tag(&CHAVE, c::TABELA_CHAT_WORKSPACES_WIRE, ITEM);
        assert_eq!(hex(&tag_chat), OBJETO_TAG_CHAT_BANCADAS_HEX);
        assert_eq!(hex(&bytes_para_assinar_op_chat("diretorio", "op-1", 5, &tag_chat, b"env")), ASSINAR_OP_CHAT_HEX);
    }

    #[test]
    fn objeto_tag_da_rede_igual_ao_do_log() {
        assert_eq!(hex(&cripto::calcular_objeto_tag(&CHAVE, c::TABELA_SYNC_BANCADAS_WIRE, ITEM)), OBJETO_TAG_CRIPTO_HEX);
        assert_eq!(OBJETO_TAG_CRIPTO_HEX, OBJETO_TAG_LOG_HEX);
    }
}
