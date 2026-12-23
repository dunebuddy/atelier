//! Suíte E2E dedicada da Fatia 5 da v0.5.0:
//! manifesto de arquivos P1 (`sync_arquivos`), transferência cifrada em chunks no `canal_carga`
//! (P0/P2, retomada real de staging, CRLF byte-a-byte, bit `executavel`), proteção
//! `MOVE/DELETE/OVERWRITE vs. EDIT` (`.atelier-versoes/`), sanitização cross-OS + anti-zip-bomb
//! + colisão de caixa + blindagem Companion, Lazy Load não-bloqueante HTTP (`202 Accepted`,
//! `miniatura::VAGAS`, `restaurar-pasta`) e `WatcherBancadas` real (`NonRecursive`, `.atelierignore`,
//! `MapaSupressaoEco`, `POST /api/sync/hidratar`).
//!
//! Usa exclusivamente `ChaveiroMemoria`, pastas temporárias isoladas em `std::env::temp_dir()`,
//! `DeviceLocal::carregar_ou_criar_em` e portas efêmeras em `127.0.0.1:0`
//! (`com_loopback_teste(true)`), sem jamais tocar `~/atelier` ou criar `ATELIER_HOME`.
#![cfg(feature = "rede")]

use std::collections::HashSet;
use std::fs::File;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use atelier_core::api::{Estado, rotas};
use atelier_core::aposentar;
use atelier_core::workspace::{self, Workspace, Config};
use atelier_core::conversa::banco as conv_banco;
use atelier_core::db;
use atelier_core::explorador;
use atelier_core::miniatura;
use atelier_core::pastas;
use atelier_core::rede::VERSAO_FORMATO;
use atelier_core::rede::carga::{
    FilaCarga, MetaStaging, finalizar_arquivo_staging_com_modo, gravar_chunk_staging,
    pasta_staging_arquivo,
};
use atelier_core::rede::catalogo::CatalogoDono;
use atelier_core::rede::chaveiro::{ChaveiroMemoria, CofreChavesRede};
use atelier_core::rede::cripto::{
    ChaveSimetrica, calcular_objeto_tag, cifrar_objeto, derivar_chave_dedup,
};
use atelier_core::rede::gerente::{
    EstadoHidratacao, RedeGerente, ReqEntrarRede, ResultadoEntrarRede,
};
use atelier_core::rede::protocolo_carga::{
    LIMITE_DESCOMPRESSAO_CHUNK, MensagemCarga, TAMANHO_CHUNK_CARGA, abrir_e_validar_chunk_carga,
    ler_chunk_local_para_envio,
};
use atelier_core::rede::protocolo_p1::{
    SyncOpsLote, abrir_e_validar_op_p1, selar_op_p1,
};
use atelier_core::rede::sync_p1::aplicar_lote_remoto;
use atelier_core::rede::tipos::{
    AadObjeto, CabecalhoObjeto, CanalTransporte, Compressao, ErroRede, PapelDispositivo,
};
use atelier_core::sync::aplicador::{
    OpcoesAplicacao, PREFIXO_NAO_AUTORIZADO, aplicar_op_remota_com_opcoes,
};
use atelier_core::sync::arquivos::{
    self, ChunkInfo, PASTA_VERSOES_CONFLITO, SyncArquivo, calcular_manifesto_disco,
    resolver_colisoes_caixa, validar_caminho_relativo_arquivo,
};
use atelier_core::sync::identidade::{Autor, DeviceLocal, Hlc, agora_ms};
use atelier_core::sync::log::SyncOp;
use ed25519_dalek::SigningKey;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use uuid::Uuid;

// ---------- Helpers de infraestrutura isolada ----------

struct PastaTemp(PathBuf);

impl PastaTemp {
    fn nova(nome: &str) -> Self {
        let p = std::env::temp_dir().join(format!("atelier-f5e6-{nome}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PastaTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct NoTeste {
    tmp: PastaTemp,
    chaveiro: Arc<ChaveiroMemoria>,
    cfg: Arc<RwLock<Config>>,
    gerente: Arc<RedeGerente>,
    rx_tela: broadcast::Receiver<Value>,
    tx_tela_texto: broadcast::Sender<String>,
}

impl NoTeste {
    fn novo(nome: &str, workspaces: Vec<Workspace>, watcher_debounce: Option<Duration>) -> Self {
        let tmp = PastaTemp::nova(nome);
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let mut cfg = Config::default();
        if let Some(primeira) = workspaces.first() {
            cfg.ativa = Some(primeira.caminho.clone());
        }
        cfg.workspaces = workspaces;
        let cfg = Arc::new(RwLock::new(cfg));
        let (tx_tela, rx_tela) = broadcast::channel(512);
        let (tx_tela_texto, _) = broadcast::channel(512);

        let mut gerente_builder = RedeGerente::novo(
            tmp.path().to_path_buf(),
            chaveiro.clone(),
            cfg.clone(),
            tx_tela,
        )
        .com_tela_texto(tx_tela_texto.clone())
        .com_loopback_teste(true);

        match watcher_debounce {
            Some(debounce) => {
                gerente_builder = gerente_builder
                    .com_watcher_habilitado_teste(true)
                    .com_watcher_debounce_teste(debounce);
            }
            None => {
                gerente_builder = gerente_builder.com_watcher_habilitado_teste(false);
            }
        }

        let gerente = Arc::new(gerente_builder);
        Self {
            tmp,
            chaveiro,
            cfg,
            gerente,
            rx_tela,
            tx_tela_texto,
        }
    }

    fn device(&self) -> DeviceLocal {
        DeviceLocal::carregar_ou_criar_em(self.tmp.path()).unwrap()
    }

    fn signing_key(&self, dono_id: &str) -> SigningKey {
        let anel = self.chaveiro.carregar_anel(dono_id).unwrap().unwrap();
        SigningKey::from_bytes(&anel.device_ed25519_priv)
    }

    fn addr(&self) -> SocketAddr {
        self.gerente.enderecos_ouvintes()[0]
    }

    fn caminho_workspace(&self, nome: &str) -> Option<String> {
        self.cfg
            .read()
            .unwrap()
            .workspaces
            .iter()
            .find(|b| b.nome == nome)
            .map(|b| b.caminho.clone())
    }

    fn abrir_banco(&self, caminho_workspace: &str) -> Connection {
        let dev = self.device();
        db::abrir_com_device(&workspace::banco_da(caminho_workspace), &dev).unwrap()
    }
}

fn criar_workspace_com_item(
    pasta_atelier: &Path,
    nome: &str,
    slug: &str,
    titulo_inicial: &str,
) -> (Workspace, String) {
    let dir = pasta_atelier.join("bancadas").join(slug);
    std::fs::create_dir_all(dir.join("itens")).unwrap();
    let caminho = dir.to_string_lossy().to_string();
    let dev = DeviceLocal::carregar_ou_criar_em(pasta_atelier).unwrap();
    let conn = db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap();
    let tipo_id = db::criar_tipo(&conn, &json!({ "nome": "Nota", "icone": "📝" })).unwrap();
    db::criar_item(
        &conn,
        &json!({
            "titulo": titulo_inicial,
            "tipo_id": tipo_id,
            "corpo": format!("Corpo inicial de {nome}"),
        }),
    )
    .unwrap();
    let workspace_id: String = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    (
        Workspace {
            nome: nome.to_string(),
            caminho,
        },
        workspace_id,
    )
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
        assert!(
            inicio.elapsed() < prazo,
            "timeout ({prazo:?}) aguardando condição: {descricao}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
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
                Err(e) => panic!("canal tela fechou aguardando aprovação no servidor: {e}"),
            }
        }
    })
    .await
    .expect("timeout aguardando pedido de aprovação no servidor")
}

async fn parear_por_qr_com_aprovacao(
    servidor: &mut NoTeste,
    cliente: &NoTeste,
    papel: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
    nome_dispositivo: &str,
) -> ResultadoEntrarRede {
    let dados_qr = servidor
        .gerente
        .iniciar_pareamento(papel, workspaces_autorizados)
        .await
        .unwrap();
    let cli_g = Arc::clone(&cliente.gerente);
    let nome = nome_dispositivo.to_string();
    let qr_payload = dados_qr.qr_payload.clone();
    let h = tokio::spawn(async move {
        cli_g
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(qr_payload),
                papel: Some(papel),
                nome_dispositivo: Some(nome),
                ..Default::default()
            })
            .await
    });

    let sessao_id = esperar_aprovacao_servidor(&mut servidor.rx_tela).await;
    servidor.gerente.confirmar_sas(&sessao_id, true).unwrap();

    h.await.unwrap().unwrap()
}

/// Monta um par (A, B) pareado e conectado em mTLS loopback real com a bancada `"Principal"`
/// conciliada e P1 em dia em ambos os lados.
async fn montar_par_conectado(
    prefixo: &str,
    watcher_debounce: Option<Duration>,
) -> (NoTeste, NoTeste, Workspace, String, String, String) {
    let mut no_a = NoTeste::novo(&format!("{prefixo}-a"), Vec::new(), watcher_debounce);
    let (banc_a, workspace_id) = criar_workspace_com_item(
        no_a.tmp.path(),
        "Principal",
        "principal",
        &format!("Item Base {prefixo}"),
    );
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    let no_b = NoTeste::novo(&format!("{prefixo}-b"), Vec::new(), watcher_debounce);

    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criada.dono_id.clone();

    let res_b = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_b,
        PapelDispositivo::Par,
        Vec::new(),
        "Par B",
    )
    .await;
    assert!(matches!(res_b, ResultadoEntrarRede::Concluido { .. }));

    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || no_b.caminho_workspace("Principal").is_some(),
        "bancada Principal conciliada em B",
    )
    .await;
    let caminho_b = no_b.caminho_workspace("Principal").unwrap();

    {
        let mut cfg_b = no_b.cfg.write().unwrap();
        cfg_b.ativa = Some(caminho_b.clone());
    }
    {
        let _conn_b = no_b.abrir_banco(&caminho_b);
    }

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let st_a = no_a.gerente.estado_atual().unwrap();
            let st_b = no_b.gerente.estado_atual().unwrap();
            st_a.p1_em_dia
                && st_b.p1_em_dia
                && st_a.pendencias_sync == 0
                && st_b.pendencias_sync == 0
        },
        "convergência P1 inicial entre A e B",
    )
    .await;

    (no_a, no_b, banc_a, caminho_b, workspace_id, dono_id)
}

fn hex_minusculo(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sync_arq_de_bytes(
    uuid: &str,
    rel: &str,
    dados: &[u8],
    executavel: bool,
    hlc: &str,
    device_id: &str,
) -> SyncArquivo {
    let mut sha = Sha256::new();
    sha.update(dados);
    let sha_hex = format!("{:x}", sha.finalize());
    let mut chunks = Vec::new();
    for (i, fatia) in dados.chunks(TAMANHO_CHUNK_CARGA).enumerate() {
        chunks.push(ChunkInfo {
            indice: i as u32,
            blake3: blake3::hash(fatia).to_hex().to_string(),
            tamanho: fatia.len() as u32,
        });
    }
    SyncArquivo {
        arquivo_uuid: uuid.to_string(),
        caminho_relativo: rel.to_string(),
        tamanho_bytes: dados.len() as u64,
        sha256_total: sha_hex,
        chunks,
        executavel,
        hlc: hlc.to_string(),
        device_id: device_id.to_string(),
        modificado_em: None,
        apagado_em: None,
        ultimo_sha256_sincronizado: None,
        estado_local: "remoto".into(),
        staging_baixados: 0,
        caminho_local_efetivo: None,
        conflito_local_pendente: false,
        origem_dono_id: None,
        em_quarentena: false,
    }
}

fn construir_zip_em_memoria(nome_interno: &str, conteudo: &[u8]) -> Vec<u8> {
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut cur);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        z.start_file(nome_interno, opts).unwrap();
        z.write_all(conteudo).unwrap();
        z.finish().unwrap();
    }
    cur.into_inner()
}

fn url_encode_query(valor: &str) -> String {
    let mut out = String::with_capacity(valor.len() * 2);
    for b in valor.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decodificar_chunked(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = raw.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let tam_str = std::str::from_utf8(&raw[..pos])
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .trim();
        let tam = usize::from_str_radix(tam_str, 16).unwrap_or(0);
        raw = &raw[pos + 2..];
        if tam == 0 {
            break;
        }
        let fim = tam.min(raw.len());
        out.extend_from_slice(&raw[..fim]);
        raw = &raw[fim..];
        if raw.starts_with(b"\r\n") {
            raw = &raw[2..];
        }
    }
    out
}

/// Faz uma requisição HTTP/1.1 real contra `127.0.0.1:<porta>` enviando `Host: 127.0.0.1`
/// sem `Origin` e sem `x-atelier-rede-token` (exatamente como `atelier-mcp` chama).
async fn http_req_bytes(
    porta: u16,
    metodo: &str,
    caminho: &str,
    corpo: Option<&Value>,
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", porta)).await.unwrap();
    let req = match corpo {
        Some(v) => {
            let b = v.to_string();
            format!(
                "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                b.len()
            )
        }
        None => format!(
            "{metodo} {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        ),
    };
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();

    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let sep = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("resposta HTTP sem separador CRLFCRLF");
    let cab = std::str::from_utf8(&resp[..sep]).unwrap();
    let body_raw = &resp[sep + 4..];

    let status: u16 = cab
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let eh_chunked = cab.lines().any(|l| {
        let low = l.to_ascii_lowercase();
        low.starts_with("transfer-encoding:") && low.contains("chunked")
    });
    let body = if eh_chunked {
        decodificar_chunked(body_raw)
    } else {
        body_raw.to_vec()
    };
    (status, body)
}

async fn http_req_json(
    porta: u16,
    metodo: &str,
    caminho: &str,
    corpo: Option<&Value>,
) -> (u16, Value) {
    let (status, bytes) = http_req_bytes(porta, metodo, caminho, corpo).await;
    let texto = String::from_utf8(bytes).expect("corpo HTTP não é UTF-8 válido");
    let parsed: Value = serde_json::from_str(texto.trim())
        .unwrap_or_else(|e| panic!("corpo JSON inválido ({e}) [status {status}]: {texto}"));
    (status, parsed)
}

async fn subir_servidor_http(no: &NoTeste, caminho_workspace: &str) -> (u16, tokio::task::JoinHandle<()>) {
    let conn = no.abrir_banco(caminho_workspace);
    let banco = Estado::com_rede_para_teste(
        conn,
        no.cfg.clone(),
        no.tx_tela_texto.clone(),
        Arc::clone(&no.gerente),
    );
    let app = rotas(banco);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let porta = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (porta, handle)
}

fn validar_payload_202_padrao(
    body: &Value,
    workspace_id_esperado: &str,
    uuid_esperado: &str,
    rel_esperado: &str,
    tamanho_esperado: u64,
    par_online_esperado: bool,
) {
    let status = body["status"].as_str().unwrap_or("");
    assert!(
        matches!(status, "baixando" | "par_offline" | "rede_inativa"),
        "status 202 inesperado: {body}"
    );
    assert_eq!(body["bancada_id"], json!(workspace_id_esperado), "{body}");
    assert_eq!(body["arquivo_uuid"], json!(uuid_esperado), "{body}");
    assert_eq!(body["caminho_relativo"], json!(rel_esperado), "{body}");
    assert_eq!(body["tamanho_bytes"], json!(tamanho_esperado), "{body}");
    assert!(body.get("bytes_baixados").and_then(Value::as_u64).is_some(), "{body}");
    assert!(body.get("progresso_pct").and_then(Value::as_u64).is_some(), "{body}");
    assert_eq!(body["par_online"], json!(par_online_esperado), "{body}");
}

// ---------- Cenário 1 ----------

#[tokio::test]
async fn e2e_1_manifesto_p1_executavel_e_aposentados_fora_de_p2() {
    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e1", None).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // Em A, cria `itens/doc1/notas.md`, script executável `itens/doc1/run.sh` (0o755 em Unix)
    // e um `.zip` válido em `aposentados/antigo.zip`.
    let dados_notas = b"# Notas do Doc 1\nLinha 2 com acentuacao: caf\xc3\xa9.\n";
    let dados_run = b"#!/usr/bin/env sh\necho \"atelier executavel ok\"\n";
    let dados_zip = construir_zip_em_memoria("arquivo_antigo.txt", b"conteudo arquivado no zip");

    let path_notas_a = pasta_a.join("itens/doc1/notas.md");
    let path_run_a = pasta_a.join("itens/doc1/run.sh");
    let path_zip_a = pasta_a.join("aposentados/antigo.zip");
    std::fs::create_dir_all(path_notas_a.parent().unwrap()).unwrap();
    std::fs::create_dir_all(path_zip_a.parent().unwrap()).unwrap();
    std::fs::write(&path_notas_a, dados_notas).unwrap();
    std::fs::write(&path_run_a, dados_run).unwrap();
    std::fs::write(&path_zip_a, &dados_zip).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path_notas_a, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&path_run_a, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let (uuid_notas, uuid_run, uuid_zip) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let a_notas =
            arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "itens/doc1/notas.md").unwrap();
        let a_run =
            arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "itens/doc1/run.sh").unwrap();
        let a_zip =
            arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "aposentados/antigo.zip").unwrap();
        #[cfg(unix)]
        {
            assert!(!a_notas.executavel);
            assert!(a_run.executavel);
        }
        (a_notas.arquivo_uuid, a_run.arquivo_uuid, a_zip.arquivo_uuid)
    };

    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    // 1. Confirma chegada do manifesto P1 em B para os 3 arquivos.
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            arquivos::buscar_por_uuid(&conn_b, &uuid_notas)
                .unwrap()
                .is_some()
                && arquivos::buscar_por_uuid(&conn_b, &uuid_run)
                    .unwrap()
                    .is_some()
                && arquivos::buscar_por_uuid(&conn_b, &uuid_zip)
                    .unwrap()
                    .is_some()
        },
        "manifesto P1 dos 3 arquivos chegar em B",
    )
    .await;

    // 2. Confirma que `explorar_com_manifesto` exibe entradas virtuais/remotas antes da hidratação
    //    (inclusive a pasta virtual `aposentados/` e o arquivo virtual `antigo.zip`, que ainda
    //    não existem no disco de B).
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let exp_raiz = explorador::explorar_com_manifesto(&pasta_b, "", Some(&conn_b)).unwrap();
        let entradas_raiz = exp_raiz["entradas"].as_array().unwrap();
        let pasta_apos_virt = entradas_raiz
            .iter()
            .find(|e| e["nome"] == "aposentados")
            .expect("pasta virtual 'aposentados' deve aparecer em explorar_com_manifesto");
        assert_eq!(pasta_apos_virt["pasta"], json!(true));
        assert_eq!(pasta_apos_virt["remoto"], json!(true));

        let exp_apos =
            explorador::explorar_com_manifesto(&pasta_b, "aposentados", Some(&conn_b)).unwrap();
        let entradas_apos = exp_apos["entradas"].as_array().unwrap();
        let ent_zip = entradas_apos
            .iter()
            .find(|e| e["nome"] == "antigo.zip")
            .expect("entrada virtual 'antigo.zip' deve aparecer antes da hidratação");
        assert_eq!(ent_zip["remoto"], json!(true));
        assert_eq!(ent_zip["baixando"], json!(false));
        assert_eq!(ent_zip["tamanho"], json!(dados_zip.len() as u64));
        assert_eq!(ent_zip["arquivo_uuid"], json!(uuid_zip));
    }

    // 3. Confirma hidratação automática via P2 de `itens/doc1/notas.md` e `itens/doc1/run.sh`,
    //    preservando conteúdo byte-a-byte e bit `executavel`.
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let st_notas = arquivos::buscar_por_uuid(&conn_b, &uuid_notas)
                .unwrap()
                .map(|a| a.estado_local);
            let st_run = arquivos::buscar_por_uuid(&conn_b, &uuid_run)
                .unwrap()
                .map(|a| a.estado_local);
            st_notas.as_deref() == Some("local")
                && st_run.as_deref() == Some("local")
                && pasta_b.join("itens/doc1/notas.md").is_file()
                && pasta_b.join("itens/doc1/run.sh").is_file()
        },
        "hidratação automática P2 de itens/doc1/*",
    )
    .await;

    assert_eq!(
        std::fs::read(pasta_b.join("itens/doc1/notas.md")).unwrap(),
        dados_notas
    );
    assert_eq!(
        std::fs::read(pasta_b.join("itens/doc1/run.sh")).unwrap(),
        dados_run
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode_run = std::fs::metadata(pasta_b.join("itens/doc1/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        let mode_notas = std::fs::metadata(pasta_b.join("itens/doc1/notas.md"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(
            mode_run & 0o111,
            0,
            "bit executavel de run.sh deve ser preservado em B (mode={mode_run:#o})"
        );
        assert_eq!(
            mode_notas & 0o111,
            0,
            "notas.md não deve ganhar bit executavel (mode={mode_notas:#o})"
        );
    }

    // 4. Quiescência: confirma que `aposentados/antigo.zip` NUNCA baixa em P2!
    aguardar_ate(
        Duration::from_secs(5),
        || {
            let st = no_b.gerente.estado_atual().unwrap();
            st.p0_pendentes == 0 && st.p2_pendentes == 0
        },
        "quiescência da fila P0/P2 em B",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(
        !pasta_b.join("aposentados/antigo.zip").exists(),
        "aposentados/antigo.zip JAMAIS pode baixar em P2"
    );
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let reg_zip = arquivos::buscar_por_uuid(&conn_b, &uuid_zip)
            .unwrap()
            .unwrap();
        assert_eq!(reg_zip.estado_local, "remoto");
    }

    // 5. Hidratação explícita em P0 traz `aposentados/antigo.zip` byte-a-byte.
    let hid = no_b
        .gerente
        .enfileirar_hidratacao_p0(&workspace_id, "aposentados/antigo.zip")
        .unwrap();
    assert!(matches!(
        hid,
        EstadoHidratacao::EmAndamento { ref arquivo_uuid, par_online: true, .. }
        if arquivo_uuid == &uuid_zip
    ));

    let hidratou = no_b
        .gerente
        .aguardar_hidratacao_p0(&workspace_id, &uuid_zip, Duration::from_secs(10))
        .await
        .unwrap();
    assert!(hidratou, "aposentados/antigo.zip deveria hidratar em P0");
    assert_eq!(
        std::fs::read(pasta_b.join("aposentados/antigo.zip")).unwrap(),
        dados_zip
    );

    // Após hidratação, `explorar_com_manifesto` exibe `remoto: false`.
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let exp_apos =
            explorador::explorar_com_manifesto(&pasta_b, "aposentados", Some(&conn_b)).unwrap();
        let ent_zip = exp_apos["entradas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["nome"] == "antigo.zip")
            .unwrap();
        assert_eq!(ent_zip["remoto"], json!(false));
    }

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 2 ----------

#[tokio::test]
async fn e2e_2_retomada_chunk_2_5mb_apos_desconexao_e_crlf_byte_a_byte() {
    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e2", None).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // Desconecta B temporariamente para simular queda após 2 chunks já persistidos no staging.
    no_b.gerente.pausar_rede().await.unwrap();

    // Gera arquivo de exatamente 2.5 MiB (5 chunks de 512 KiB) com mistura intencional
    // de `\r\n` e `\n` em todos os 5 chunks.
    let tamanho_total = 5 * TAMANHO_CHUNK_CARGA;
    let mut dados_originais = Vec::with_capacity(tamanho_total);
    let mut linha_idx: u64 = 0;
    while dados_originais.len() < tamanho_total {
        let linha = if linha_idx % 2 == 0 {
            format!("L{linha_idx:07}-win-crlf-payload\r\n")
        } else {
            format!("L{linha_idx:07}-unix-lf-payload\n")
        };
        let restante = tamanho_total - dados_originais.len();
        let fatia = linha.as_bytes();
        if fatia.len() <= restante {
            dados_originais.extend_from_slice(fatia);
        } else {
            dados_originais.extend_from_slice(&fatia[..restante]);
        }
        linha_idx += 1;
    }
    assert_eq!(dados_originais.len(), tamanho_total);
    let qtd_crlf_orig = dados_originais.windows(2).filter(|w| w == b"\r\n").count();
    let qtd_lf_puro_orig = dados_originais
        .iter()
        .enumerate()
        .filter(|&(i, &b)| b == b'\n' && (i == 0 || dados_originais[i - 1] != b'\r'))
        .count();
    assert!(qtd_crlf_orig > 10_000, "deve haver muitos CRLF");
    assert!(qtd_lf_puro_orig > 10_000, "deve haver muitos LF puros");

    let rel = "itens/doc2/mistura_2_5mb.txt";
    let path_a = pasta_a.join(rel);
    std::fs::create_dir_all(path_a.parent().unwrap()).unwrap();
    std::fs::write(&path_a, &dados_originais).unwrap();

    let arq_a = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel).unwrap()
    };
    assert_eq!(arq_a.chunks.len(), 5);
    assert_eq!(arq_a.tamanho_bytes, tamanho_total as u64);

    // Pré-popula staging persistido em B com os chunks 0 e 1 já concluídos (simulando
    // interrupção de rede após 1 MiB baixado).
    for idx in 0..2u32 {
        let inicio = (idx as usize) * TAMANHO_CHUNK_CARGA;
        let fim = inicio + TAMANHO_CHUNK_CARGA;
        let (ok_count, completo) = gravar_chunk_staging(
            no_b.tmp.path(),
            &workspace_id,
            &arq_a.arquivo_uuid,
            rel,
            &arq_a.sha256_total,
            arq_a.tamanho_bytes,
            5,
            idx,
            &dados_originais[inicio..fim],
        )
        .unwrap();
        assert_eq!(ok_count, idx + 1);
        assert!(!completo);
    }

    let pasta_stg = pasta_staging_arquivo(
        no_b.tmp.path(),
        &workspace_id,
        &arq_a.arquivo_uuid,
        &arq_a.sha256_total,
    )
    .unwrap();
    assert!(pasta_stg.join("dados.part").is_file());
    let meta_antes: MetaStaging =
        serde_json::from_slice(&std::fs::read(pasta_stg.join("meta.json")).unwrap()).unwrap();
    assert_eq!(meta_antes.chunks_ok, vec![true, true, false, false, false]);

    // Retoma a rede em B e reconecta a A via mTLS loopback real.
    no_b.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    // Aguarda conclusão da transferência retomada e finalização atômica em B.
    aguardar_ate(
        Duration::from_secs(12),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            arquivos::buscar_por_uuid(&conn_b, &arq_a.arquivo_uuid)
                .unwrap()
                .is_some_and(|a| a.estado_local == "local")
                && pasta_b.join(rel).is_file()
        },
        "retomada e finalização do arquivo 2.5 MiB em B",
    )
    .await;

    // 1. Prova real de NÃO-rebaixamento dos chunks 0 e 1 já `true` em `meta.json`:
    //    no servidor A, `transferencias_ativas` (`direcao == "up"`) registra EXATAMENTE
    //    3 * 512 KiB (chunks 2, 3 e 4) enviados para este `arquivo_uuid` — nunca 5 chunks!
    let est_a = no_a.gerente.estado_atual().unwrap();
    let up_a = est_a
        .transferencias_ativas
        .iter()
        .find(|t| t.direcao == "up" && t.arquivo_uuid == arq_a.arquivo_uuid)
        .expect("upload recente de A deve constar em transferencias_ativas");
    let bytes_esperados_retomada = (3 * TAMANHO_CHUNK_CARGA) as u64;
    assert_eq!(
        up_a.bytes_baixados, bytes_esperados_retomada,
        "A deveria ter enviado exatamente 3 chunks (1.5 MiB) na retomada, não rebaixando os 2 do staging"
    );

    // 2. Diretório de staging completamente removido após finalização.
    assert!(
        !pasta_stg.exists(),
        "diretório de staging {} deveria ter sido limpo após finalização",
        pasta_stg.display()
    );

    // 3. Integridade BLAKE3 por chunk + SHA-256 total + igualdade byte-a-byte (CRLF e LF intactos).
    let path_b = pasta_b.join(rel);
    let dados_b = std::fs::read(&path_b).unwrap();
    assert_eq!(dados_b.len(), dados_originais.len());
    assert_eq!(dados_b, dados_originais, "bytes em B devem ser idênticos byte-a-byte");

    let qtd_crlf_b = dados_b.windows(2).filter(|w| w == b"\r\n").count();
    let qtd_lf_puro_b = dados_b
        .iter()
        .enumerate()
        .filter(|&(i, &b)| b == b'\n' && (i == 0 || dados_b[i - 1] != b'\r'))
        .count();
    assert_eq!(qtd_crlf_b, qtd_crlf_orig);
    assert_eq!(qtd_lf_puro_b, qtd_lf_puro_orig);

    let manifesto_b = calcular_manifesto_disco(&path_b).unwrap();
    assert_eq!(manifesto_b.sha256_total, arq_a.sha256_total);
    assert_eq!(manifesto_b.chunks, arq_a.chunks);

    let reg_b = {
        let conn_b = no_b.abrir_banco(&caminho_b);
        arquivos::buscar_por_uuid(&conn_b, &arq_a.arquivo_uuid)
            .unwrap()
            .unwrap()
    };
    assert_eq!(reg_b.estado_local, "local");
    assert_eq!(reg_b.staging_baixados, 5);
    assert_eq!(
        reg_b.ultimo_sha256_sincronizado.as_deref(),
        Some(arq_a.sha256_total.as_str())
    );

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 3 ----------

#[tokio::test]
async fn e2e_3_preempcao_p0_menores_primeiro_sobre_p2_pesado() {
    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e3", None).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // Dados reais: pesado (>= 2.5 MiB), médio P0 (120 KiB) e pequeno P0 (8 KiB).
    let dados_pesado: Vec<u8> = (0..(5 * TAMANHO_CHUNK_CARGA))
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 7)) & 0xFF) as u8)
        .collect();
    let dados_120k = vec![0xA2u8; 120 * 1024];
    let dados_8k = vec![0x5Bu8; 8 * 1024];

    // --- Parte 1: Verificação determinística da fila real `FilaCarga` ---
    // Preempção estrita P0 > P2, ordenação "menores primeiro" dentro de P0 (8 KiB antes de 120 KiB)
    // e promoção P2 -> P0 sem duplicar staging nem rebaixar chunk já concluído.
    {
        let stg_dir = PastaTemp::nova("e2e3-fila");
        let mut fila = FilaCarga::nova();
        let par = [0x11u8; 32];
        let aut_banc: HashSet<String> = [workspace_id.clone()].into_iter().collect();

        let arq_pesado = sync_arq_de_bytes(
            "u-pesado-p2",
            "itens/doc3/pesado.bin",
            &dados_pesado,
            false,
            "0000000000001-0000-dev-a",
            "dev-a",
        );
        let arq_120k = sync_arq_de_bytes(
            "u-p0-120k",
            "itens/doc3/med_120k.bin",
            &dados_120k,
            false,
            "0000000000002-0000-dev-a",
            "dev-a",
        );
        let arq_8k = sync_arq_de_bytes(
            "u-p0-8k",
            "itens/doc3/peq_8k.bin",
            &dados_8k,
            false,
            "0000000000003-0000-dev-a",
            "dev-a",
        );

        // Enfileira pesado em P2 primeiro, depois 120 KiB em P0, depois 8 KiB em P0.
        assert!(
            fila.enfileirar_p2(stg_dir.path(), &workspace_id, "Principal", &arq_pesado)
                .unwrap()
        );
        assert!(
            fila.enfileirar_p0(stg_dir.path(), &workspace_id, "Principal", &arq_120k)
                .unwrap()
        );
        assert!(
            fila.enfileirar_p0(stg_dir.path(), &workspace_id, "Principal", &arq_8k)
                .unwrap()
        );

        // 1º: P0 menor (8 KiB) fura a fila sobre 120 KiB e sobre P2 pesado!
        let sel1 = fila.proximo_chunk_a_pedir(par, &aut_banc).unwrap();
        assert_eq!(sel1.arquivo_uuid, "u-p0-8k");
        assert_eq!(sel1.indice_chunk, 0);

        // 2º: P0 maior (120 KiB) antes do P2 pesado!
        let sel2 = fila.proximo_chunk_a_pedir(par, &aut_banc).unwrap();
        assert_eq!(sel2.arquivo_uuid, "u-p0-120k");
        assert_eq!(sel2.indice_chunk, 0);

        // 3º: Só depois de despachar todo P0 entra o P2 pesado (chunk 0)!
        let sel3 = fila.proximo_chunk_a_pedir(par, &aut_banc).unwrap();
        assert_eq!(sel3.arquivo_uuid, "u-pesado-p2");
        assert_eq!(sel3.indice_chunk, 0);

        // Simula conclusão de chunk 0 do pesado no staging.
        gravar_chunk_staging(
            stg_dir.path(),
            &workspace_id,
            &arq_pesado.arquivo_uuid,
            &arq_pesado.caminho_relativo,
            &arq_pesado.sha256_total,
            arq_pesado.tamanho_bytes,
            5,
            0,
            &dados_pesado[..TAMANHO_CHUNK_CARGA],
        )
        .unwrap();
        fila.marcar_chunk_concluido(sel3.pedido_id, TAMANHO_CHUNK_CARGA as u64);

        // Promove pesado de P2 → P0 sem duplicar staging nem tarefa!
        assert!(
            fila.enfileirar_p0(stg_dir.path(), &workspace_id, "Principal", &arq_pesado)
                .unwrap()
        );
        let snap = fila.snapshot_ui();
        assert_eq!(snap.p0_pendentes, 3, "pesado promovido + 2 P0 = 3 em P0");
        assert_eq!(snap.p2_pendentes, 0, "nenhuma tarefa duplicada em P2");
        let prog_pesado = fila.progresso_tarefa(&workspace_id, "u-pesado-p2").unwrap();
        assert_eq!(
            prog_pesado.0, TAMANHO_CHUNK_CARGA as u64,
            "promoção P2 -> P0 deve preservar chunk 0 já baixado no staging"
        );
        // Próximo chunk pedido do pesado deve ser o índice 1 (não 0).
        let sel4 = fila.proximo_chunk_a_pedir(par, &aut_banc).unwrap();
        assert_eq!(sel4.arquivo_uuid, "u-pesado-p2");
        assert_eq!(sel4.indice_chunk, 1);
    }

    // --- Parte 2: Rede real A ↔ B, promoção P2 → P0 no `RedeGerente`, `EstadoRedeUi` e
    //     `PreChecagemAssumirUi.arquivos_baixando` ---
    // Cria uma conversa em A e sincroniza P1 com B; cria o pesado em `itens/doc3/` e os dois
    // arquivos menores em `conversas/<conv_uuid>/anexos/` para testar `arquivos_baixando`.
    let conv_uuid = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let cid = conv_banco::criar(
            &conn_a,
            None,
            "claude",
            Some(&banc_a.caminho),
            "Conversa Fila Carga E2E3",
            &json!({}),
        )
        .unwrap();
        conv_banco::uuid_da_conversa(&conn_a, cid).unwrap()
    };
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            conv_banco::conversa_id_por_uuid(&conn_b, &conv_uuid)
                .unwrap()
                .is_some()
        },
        "conversa sincronizada em B",
    )
    .await;
    let conv_id_b = {
        let conn_b = no_b.abrir_banco(&caminho_b);
        conv_banco::conversa_id_por_uuid(&conn_b, &conv_uuid)
            .unwrap()
            .unwrap()
    };

    // Cria os 3 arquivos reais em A:
    let rel_pesado = "itens/doc3/pesado.bin";
    let rel_8k = format!("conversas/{conv_uuid}/anexos/peq_8k.bin");
    let rel_120k = format!("conversas/{conv_uuid}/anexos/med_120k.bin");
    for (rel, bytes) in [
        (rel_pesado, dados_pesado.as_slice()),
        (rel_8k.as_str(), dados_8k.as_slice()),
        (rel_120k.as_str(), dados_120k.as_slice()),
    ] {
        let p = pasta_a.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
    }
    let (arq_pesado_a, arq_8k_a, arq_120k_a) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let a1 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel_pesado).unwrap();
        let a2 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, &rel_8k).unwrap();
        let a3 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, &rel_120k).unwrap();
        (a1, a2, a3)
    };

    // Pausa A temporariamente para verificar `EstadoRedeUi` (P0/P2 pendentes, promoção sem duplicar)
    // e `PreChecagemAssumirUi.arquivos_baixando` em B de forma 100% determinística antes do download!
    no_a.gerente.pausar_rede().await.unwrap();

    // Insere os manifestos remotos no banco de B (mesmo UUID/SHA de A) para simular a fila antes da reconexão.
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        for a in [&arq_pesado_a, &arq_8k_a, &arq_120k_a] {
            conn_b
                .execute(
                    "INSERT INTO sync_arquivos \
                     (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
                      hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, NULL, NULL, NULL, 'remoto', 0)",
                    params![
                        a.arquivo_uuid,
                        a.caminho_relativo,
                        a.tamanho_bytes as i64,
                        a.sha256_total,
                        serde_json::to_string(&a.chunks).unwrap(),
                        a.hlc,
                        a.device_id,
                    ],
                )
                .unwrap();
        }
    }

    // 1. Enfileira P2 na bancada em B, depois promove os dois anexos da conversa em P0.
    let n_p2 = no_b
        .gerente
        .enfileirar_p2_pendentes_workspace(&workspace_id)
        .unwrap();
    assert_eq!(n_p2, 3);

    let est_so_p2 = no_b.gerente.estado_atual().unwrap();
    assert_eq!(est_so_p2.p2_pendentes, 3);
    assert_eq!(est_so_p2.p0_pendentes, 0);

    let n_promo = no_b
        .gerente
        .enfileirar_pasta_p0(&workspace_id, &format!("conversas/{conv_uuid}"))
        .unwrap();
    assert_eq!(n_promo, 2);

    // Confirma `EstadoRedeUi` refletindo 2 em P0 (128 KiB) + 1 pesado em P2 (2.5 MiB) sem duplicar!
    let est_misto = no_b.gerente.estado_atual().unwrap();
    assert_eq!(est_misto.p0_pendentes, 2);
    assert_eq!(est_misto.p2_pendentes, 1);
    assert_eq!(
        est_misto.bytes_pendentes_p0,
        (dados_8k.len() + dados_120k.len()) as u64
    );
    assert_eq!(est_misto.bytes_pendentes_p2, dados_pesado.len() as u64);

    // Confirma `PreChecagemAssumirUi.arquivos_baixando` reportando os 2 anexos remotos da conversa!
    let pre_antes = no_b
        .gerente
        .pre_checar_assumir_com_override(&caminho_b, conv_id_b, Some(true))
        .unwrap();
    assert_eq!(pre_antes.arquivos_baixando.qtd, 2);
    assert_eq!(
        pre_antes.arquivos_baixando.bytes,
        (dados_8k.len() + dados_120k.len()) as u64
    );

    // Agora retoma A e reconecta B -> A em mTLS loopback real: todos os 3 baixam e zeram a fila!
    no_a.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(12),
        || {
            pasta_b.join(rel_pesado).is_file()
                && pasta_b.join(&rel_8k).is_file()
                && pasta_b.join(&rel_120k).is_file()
                && {
                    let st = no_b.gerente.estado_atual().unwrap();
                    st.p0_pendentes == 0 && st.p2_pendentes == 0
                }
        },
        "download completo dos 3 arquivos em B via rede real",
    )
    .await;

    assert_eq!(std::fs::read(pasta_b.join(rel_pesado)).unwrap(), dados_pesado);
    assert_eq!(std::fs::read(pasta_b.join(&rel_8k)).unwrap(), dados_8k);
    assert_eq!(std::fs::read(pasta_b.join(&rel_120k)).unwrap(), dados_120k);

    let est_fim_b = no_b.gerente.estado_atual().unwrap();
    assert_eq!(est_fim_b.p0_pendentes, 0);
    assert_eq!(est_fim_b.p2_pendentes, 0);
    assert!(est_fim_b.taxa_down_bps > 0);

    let pre_depois = no_b
        .gerente
        .pre_checar_assumir_com_override(&caminho_b, conv_id_b, Some(true))
        .unwrap();
    assert_eq!(pre_depois.arquivos_baixando.qtd, 0);
    assert_eq!(pre_depois.arquivos_baixando.bytes, 0);

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 4 ----------

#[tokio::test]
async fn e2e_4_move_delete_overwrite_vs_edit_preserva_atelier_versoes() {
    let (no_a, no_b, banc_a, caminho_b, _workspace_id, _dono_id) =
        montar_par_conectado("e2e4", None).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // 1. Cria 2 arquivos em A e sincroniza completamente para B (`ultimo_sha256_sincronizado` preenchido).
    let rel1 = "itens/doc4/sobrescrito.md";
    let rel2 = "itens/doc4/apagado.md";
    std::fs::create_dir_all(pasta_a.join("itens/doc4")).unwrap();
    std::fs::write(pasta_a.join(rel1), b"versao base arquivo 1").unwrap();
    std::fs::write(pasta_a.join(rel2), b"versao base arquivo 2").unwrap();

    let (uuid1, uuid2) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let a1 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel1).unwrap();
        let a2 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel2).unwrap();
        (a1.arquivo_uuid, a2.arquivo_uuid)
    };
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let ok1 = arquivos::buscar_por_uuid(&conn_b, &uuid1)
                .unwrap()
                .is_some_and(|a| a.estado_local == "local" && a.ultimo_sha256_sincronizado.is_some());
            let ok2 = arquivos::buscar_por_uuid(&conn_b, &uuid2)
                .unwrap()
                .is_some_and(|a| a.estado_local == "local" && a.ultimo_sha256_sincronizado.is_some());
            ok1 && ok2 && pasta_b.join(rel1).is_file() && pasta_b.join(rel2).is_file()
        },
        "ambos os arquivos sincronizados e locais em B com ultimo_sha256_sincronizado",
    )
    .await;

    // 2. Pausa a rede em B (modo offline).
    no_b.gerente.pausar_rede().await.unwrap();

    // B edita ambos os arquivos localmente enquanto offline (sem sobrescrever `ultimo_sha256_sincronizado`).
    let edicao_b_1 = b"edicao local preciosa de B no arquivo 1";
    let edicao_b_2 = b"edicao local preciosa de B no arquivo 2";
    std::fs::write(pasta_b.join(rel1), edicao_b_1).unwrap();
    std::fs::write(pasta_b.join(rel2), edicao_b_2).unwrap();

    // Pequeno avanço de relógio para garantir HLC estritamente maior em A.
    tokio::time::sleep(Duration::from_millis(20)).await;

    // A sobrescreve o 1º (HLC maior) e apaga o 2º (tombstone HLC maior).
    let versao_a_1 = b"nova versao autoritativa de A para o arquivo 1";
    std::fs::write(pasta_a.join(rel1), versao_a_1).unwrap();
    std::fs::remove_file(pasta_a.join(rel2)).unwrap();
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel1).unwrap();
        let rem = arquivos::registrar_remocao_local(&conn_a, rel2).unwrap();
        assert_eq!(rem.as_deref(), Some(uuid2.as_str()));
    }

    // 3. B retoma a rede e reconecta em A.
    no_b.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    // Aguarda convergência em B:
    // - arquivo 1 hidratado com a nova versão de A;
    // - arquivo 2 removido do caminho original (tombstone);
    // - conflitos_arquivo >= 2.
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let st_b = no_b.gerente.estado_atual().unwrap();
            let arq1_ok = std::fs::read(pasta_b.join(rel1)).ok().as_deref() == Some(versao_a_1);
            let arq2_sumiu = !pasta_b.join(rel2).exists();
            st_b.conflitos_arquivo >= 2 && arq1_ok && arq2_sumiu
        },
        "reconciliação de overwrite + delete preservando backups em .atelier-versoes/",
    )
    .await;

    let st_b = no_b.gerente.estado_atual().unwrap();
    assert!(
        st_b.conflitos_arquivo >= 2,
        "esperava conflitos_arquivo >= 2, veio {}",
        st_b.conflitos_arquivo
    );

    // 4. Confirma que ambos os backups existem em `.atelier-versoes/itens/doc4/` no padrão
    //    `<base>.<YYYYMMDD-HHMMSS>-<dev8><ext>` e preservam intactas as edições locais de B.
    let dir_versoes = pasta_b.join(PASTA_VERSOES_CONFLITO).join("itens/doc4");
    assert!(
        dir_versoes.is_dir(),
        "pasta de backups {} deve existir",
        dir_versoes.display()
    );
    let backups: Vec<(String, PathBuf)> = std::fs::read_dir(&dir_versoes)
        .unwrap()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .collect();
    assert_eq!(
        backups.len(),
        2,
        "deveriam existir exatamente 2 backups em .atelier-versoes/itens/doc4: {backups:?}"
    );

    let conferir_padrao_backup = |nome: &str, base: &str, ext: &str| {
        let pref = format!("{base}.");
        let sem_pref = nome
            .strip_prefix(&pref)
            .unwrap_or_else(|| panic!("backup '{nome}' não começa com '{pref}'"));
        let miolo = sem_pref
            .strip_suffix(ext)
            .unwrap_or_else(|| panic!("backup '{nome}' não termina com '{ext}'"));
        // Esperado: YYYYMMDD-HHMMSS-<dev8>
        let partes: Vec<&str> = miolo.split('-').collect();
        assert!(
            partes.len() >= 3,
            "backup '{nome}' não segue <YYYYMMDD>-<HHMMSS>-<dev8>"
        );
        assert_eq!(partes[0].len(), 8);
        assert!(partes[0].bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(partes[1].len(), 6);
        assert!(partes[1].bytes().all(|b| b.is_ascii_digit()));
        assert!(!partes[2].is_empty() && partes[2].len() <= 8);
        assert!(partes[2].bytes().all(|b| b.is_ascii_alphanumeric()));
    };

    let (nome_bk1, path_bk1) = backups
        .iter()
        .find(|(n, _)| n.starts_with("sobrescrito."))
        .expect("backup de sobrescrito.md deve existir");
    conferir_padrao_backup(nome_bk1, "sobrescrito", ".md");
    assert_eq!(std::fs::read(path_bk1).unwrap(), edicao_b_1);

    let (nome_bk2, path_bk2) = backups
        .iter()
        .find(|(n, _)| n.starts_with("apagado."))
        .expect("backup de apagado.md deve existir");
    conferir_padrao_backup(nome_bk2, "apagado", ".md");
    assert_eq!(std::fs::read(path_bk2).unwrap(), edicao_b_2);

    // 5. Confirma que `explorador::explorar_com_manifesto` filtra `.atelier-versoes/`.
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let exp_raiz = explorador::explorar_com_manifesto(&pasta_b, "", Some(&conn_b)).unwrap();
        let nomes_raiz: Vec<&str> = exp_raiz["entradas"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["nome"].as_str())
            .collect();
        assert!(
            !nomes_raiz.contains(&PASTA_VERSOES_CONFLITO),
            "explorar_com_manifesto jamais pode listar .atelier-versoes/: {nomes_raiz:?}"
        );

        // 6. Confirma que `aposentar` (via `aposentar::arquivos` interno, exercitado por
        //    `analisar` e `aposentar`) também filtra `.atelier-versoes/`.
        let item_id = db::criar_item(
            &conn_b,
            &json!({ "titulo": "Projeto Filtro Versoes" }),
        )
        .unwrap();
        let pasta_item = PathBuf::from(
            pastas::criar(&conn_b, &pasta_b, "Principal", item_id, "Paulo").unwrap(),
        );
        std::fs::write(pasta_item.join("artefatos/ok.md"), b"conteudo valido").unwrap();
        std::fs::create_dir_all(pasta_item.join(PASTA_VERSOES_CONFLITO)).unwrap();
        std::fs::write(
            pasta_item.join(PASTA_VERSOES_CONFLITO).join("vazamento.bin"),
            vec![0xFFu8; 6 * 1024 * 1024],
        )
        .unwrap();

        let analise = aposentar::analisar(&conn_b, &pasta_b, item_id).unwrap();
        assert_eq!(
            analise["grandes"].as_array().unwrap().len(),
            0,
            "aposentar::analisar (aposentar::arquivos) deve ignorar .atelier-versoes/: {analise}"
        );
        let res_apos = aposentar::aposentar(&conn_b, &pasta_b, item_id, &[], "Paulo").unwrap();
        assert_eq!(res_apos["aposentada"], json!(true));
        let zip_path = aposentar::zip_de(&pasta_b, &pasta_item);
        let z = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        for i in 0..z.len() {
            let nome = z.name_for_index(i).unwrap_or("");
            assert!(
                !nome.contains(PASTA_VERSOES_CONFLITO),
                "zip aposentado vazou entrada de .atelier-versoes/: {nome}"
            );
        }
    }

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 5 ----------

#[tokio::test]
async fn e2e_5_sanitizacao_traversal_reservados_zip_bomb_e_case_collision() {
    // 1. Sanitização cross-OS: traversal, barra invertida, nomes reservados Windows e ADS.
    for invalido in [
        "itens/../../etc/passwd",
        r"..\segredo",
        "itens/doc/CON.txt",
        "itens/doc/NUL",
        "itens/doc/a.txt:stream",
    ] {
        assert!(
            validar_caminho_relativo_arquivo(invalido).is_err(),
            "deveria rejeitar caminho inválido '{invalido}'"
        );
    }

    // 2. Rejeição de caminho inválido e symlink no envio de chunk (`ler_chunk_local_para_envio`).
    {
        let dir = PastaTemp::nova("e2e5-chunk-srv");
        let dev = DeviceLocal::para_teste("dev-e2e5-srv", "linux");
        let conn = db::abrir_com_device(&workspace::banco_da(&dir.path().to_string_lossy()), &dev).unwrap();
        let k = ChaveSimetrica::de_bytes([0x42; 32]);

        for invalido in [
            "itens/../../etc/passwd",
            r"..\segredo",
            "itens/doc/CON.txt",
            "itens/doc/NUL",
            "itens/doc/a.txt:stream",
        ] {
            let ped = MensagemCarga::ChunkPedido {
                pedido_id: 1,
                workspace_id: "b-sanit".into(),
                arquivo_uuid: "u-inv".into(),
                caminho_relativo: invalido.into(),
                sha256_total: "a".repeat(64),
                indice_chunk: 0,
                chave_versao: 1,
            };
            let resp = ler_chunk_local_para_envio(dir.path(), &conn, &ped, &k).unwrap();
            let MensagemCarga::ChunkResposta { erro, .. } = resp else {
                panic!("esperado ChunkResposta");
            };
            assert_eq!(
                erro.as_deref(),
                Some("caminho_invalido"),
                "caminho '{invalido}' deveria retornar caminho_invalido"
            );
        }

        // Symlink substituindo arquivo no disco antes do envio de chunk → rejeitado com `caminho_invalido`.
        #[cfg(unix)]
        {
            let alvo_fora = PastaTemp::nova("e2e5-fora");
            let segredo_fora = alvo_fora.path().join("segredo.txt");
            std::fs::write(&segredo_fora, b"segredo fora da bancada").unwrap();

            let rel = "itens/doc/normal.txt";
            let arq_path = dir.path().join(rel);
            std::fs::create_dir_all(arq_path.parent().unwrap()).unwrap();
            std::fs::write(&arq_path, b"segredo fora da bancada").unwrap();
            let reg = arquivos::registrar_arquivo_local(&conn, dir.path(), rel).unwrap();

            // Substitui o arquivo regular por symlink apontando para fora da bancada.
            std::fs::remove_file(&arq_path).unwrap();
            std::os::unix::fs::symlink(&segredo_fora, &arq_path).unwrap();

            let ped_sym = MensagemCarga::ChunkPedido {
                pedido_id: 2,
                workspace_id: "b-sanit".into(),
                arquivo_uuid: reg.arquivo_uuid,
                caminho_relativo: rel.into(),
                sha256_total: reg.sha256_total,
                indice_chunk: 0,
                chave_versao: 1,
            };
            let resp = ler_chunk_local_para_envio(dir.path(), &conn, &ped_sym, &k).unwrap();
            let MensagemCarga::ChunkResposta {
                erro,
                dados_cifrados,
                ..
            } = resp
            else {
                panic!("esperado ChunkResposta");
            };
            assert_eq!(erro.as_deref(), Some("caminho_invalido"));
            assert!(dados_cifrados.is_empty());
        }
    }

    // 3. Rejeição de zip-bomb (> 512 KiB descomprimido) em `abrir_e_validar_chunk_carga`.
    {
        let k = ChaveSimetrica::de_bytes([0x66; 32]);
        let bomba = vec![b'B'; LIMITE_DESCOMPRESSAO_CHUNK + 128 * 1024]; // 640 KiB > 512 KiB
        let hash_bomba = *blake3::hash(&bomba).as_bytes();
        let hash_bomba_hex = hex_minusculo(&hash_bomba);
        let k_dedup = derivar_chave_dedup(k.as_bytes());
        let cab = CabecalhoObjeto {
            versao_formato: VERSAO_FORMATO,
            chave_versao: 1,
            key_id: k.key_id(),
            compressao: Compressao::Deflate,
            sinal_atencao: false,
            objeto_tag: calcular_objeto_tag(&k_dedup, "chunk_arquivo", &hash_bomba_hex),
        };
        let aad = AadObjeto {
            escopo_id: "bancada:b-bomb".into(),
            chave_versao: 1,
            tipo_objeto: "chunk_arquivo".into(),
            id_objeto: "arq-bomb:0".into(),
        };
        let dados_cifrados = cifrar_objeto(k.as_bytes(), &cab, &aad, &bomba).unwrap();
        assert!(
            dados_cifrados.len() < 4096,
            "zip-bomb deflate deve ser bem pequena cifrada"
        );

        let err = abrir_e_validar_chunk_carga(
            "b-bomb",
            "arq-bomb",
            0,
            LIMITE_DESCOMPRESSAO_CHUNK as u32,
            &hash_bomba,
            &dados_cifrados,
            |v| (v == 1).then_some(&k),
            &hash_bomba_hex,
        )
        .unwrap_err();
        assert!(
            matches!(err, ErroRede::FormatoInvalido(_)),
            "zip-bomb > 512 KiB deve falhar com FormatoInvalido, veio: {err:?}"
        );
    }

    // 4. Colisão de caixa (`itens/doc/Nota.md` vs `itens/doc/nota.md`):
    //    vencedor determinístico por `(hlc DESC, device_id DESC, arquivo_uuid DESC)` preserva nome
    //    original e perdedor recebe sufixo determinístico `.<uuid_8chars>.md`, inclusive em disco
    //    via `finalizar_arquivo_staging`.
    {
        let dir = PastaTemp::nova("e2e5-caixa");
        let pasta_atelier = dir.path().join("atelier");
        let pasta_workspace = dir.path().join("bancada");
        std::fs::create_dir_all(&pasta_atelier).unwrap();
        std::fs::create_dir_all(pasta_workspace.join("itens/doc")).unwrap();

        let dev = DeviceLocal::carregar_ou_criar_em(&pasta_atelier).unwrap();
        let conn = db::abrir_com_device(
            &workspace::banco_da(&pasta_workspace.to_string_lossy()),
            &dev,
        )
        .unwrap();

        let dados_vencedor = b"conteudo Nota.md vencedor";
        let dados_perdedor = b"conteudo nota.md perdedor";
        let uuid_v = "ffffffff-1111-4111-8111-111111111111";
        let uuid_p = "1234abcd-2222-4222-8222-222222222222";

        // Desempate por HLC (vencedor tem HLC maior)
        let a_v = sync_arq_de_bytes(
            uuid_v,
            "itens/doc/Nota.md",
            dados_vencedor,
            false,
            "0000000000100-0000-dev-a",
            "dev-a",
        );
        let a_p = sync_arq_de_bytes(
            uuid_p,
            "itens/doc/nota.md",
            dados_perdedor,
            false,
            "0000000000099-0000-dev-z",
            "dev-z",
        );
        let mapa_hlc = resolver_colisoes_caixa(&[a_p.clone(), a_v.clone()]);
        assert_eq!(mapa_hlc[uuid_v], "itens/doc/Nota.md");
        assert_eq!(mapa_hlc[uuid_p], "itens/doc/nota.1234abcd.md");

        // Desempate por `device_id DESC` quando HLC empata
        let mut b1 = a_v.clone();
        let mut b2 = a_p.clone();
        b1.hlc = "0000000000100-0000-dev-a".into();
        b1.device_id = "dev-a".into();
        b2.hlc = "0000000000100-0000-dev-a".into();
        b2.device_id = "dev-z".into();
        let mapa_dev = resolver_colisoes_caixa(&[b1, b2]);
        assert_eq!(mapa_dev[uuid_p], "itens/doc/nota.md");
        assert_eq!(mapa_dev[uuid_v], "itens/doc/Nota.ffffffff.md");

        // Desempate por `arquivo_uuid DESC` quando HLC e `device_id` empatam
        let mut c1 = a_v.clone();
        let mut c2 = a_p.clone();
        c1.hlc = "0000000000100-0000-dev-x".into();
        c1.device_id = "dev-x".into();
        c2.hlc = "0000000000100-0000-dev-x".into();
        c2.device_id = "dev-x".into();
        let mapa_uuid = resolver_colisoes_caixa(&[c1, c2]);
        assert_eq!(mapa_uuid[uuid_v], "itens/doc/Nota.md");
        assert_eq!(mapa_uuid[uuid_p], "itens/doc/nota.1234abcd.md");

        // Finalização real no disco via `finalizar_arquivo_staging` preserva ambos sem colidir!
        for a in [&a_v, &a_p] {
            conn.execute(
                "INSERT INTO sync_arquivos \
                 (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
                  hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, NULL, NULL, NULL, 'baixando', 1)",
                params![
                    a.arquivo_uuid,
                    a.caminho_relativo,
                    a.tamanho_bytes as i64,
                    a.sha256_total,
                    serde_json::to_string(&a.chunks).unwrap(),
                    a.hlc,
                    a.device_id,
                ],
            )
            .unwrap();
        }
        gravar_chunk_staging(
            &pasta_atelier,
            "b-caixa",
            uuid_v,
            "itens/doc/Nota.md",
            &a_v.sha256_total,
            a_v.tamanho_bytes,
            1,
            0,
            dados_vencedor,
        )
        .unwrap();
        gravar_chunk_staging(
            &pasta_atelier,
            "b-caixa",
            uuid_p,
            "itens/doc/nota.md",
            &a_p.sha256_total,
            a_p.tamanho_bytes,
            1,
            0,
            dados_perdedor,
        )
        .unwrap();

        let fin_v = finalizar_arquivo_staging_com_modo(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b-caixa",
            uuid_v,
            &dev.device_id,
            true,
        )
        .unwrap();
        let fin_p = finalizar_arquivo_staging_com_modo(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            "b-caixa",
            uuid_p,
            &dev.device_id,
            true,
        )
        .unwrap();
        assert_eq!(fin_v.caminho_final_rel, "itens/doc/Nota.md");
        assert_eq!(fin_p.caminho_final_rel, "itens/doc/nota.1234abcd.md");
        assert_eq!(
            std::fs::read(pasta_workspace.join("itens/doc/Nota.md")).unwrap(),
            dados_vencedor
        );
        assert_eq!(
            std::fs::read(pasta_workspace.join("itens/doc/nota.1234abcd.md")).unwrap(),
            dados_perdedor
        );
        // M1: `caminho_local_efetivo` salvo no banco e watcher reconhece `nota.1234abcd.md`
        // sem criar UUID duplicado nem emitir tombstone para `nota.md`!
        let reg_p_db = arquivos::buscar_por_uuid(&conn, uuid_p).unwrap().unwrap();
        assert_eq!(
            reg_p_db.caminho_local_efetivo.as_deref(),
            Some("itens/doc/nota.1234abcd.md")
        );
        let sup_m1 = atelier_core::rede::watcher::MapaSupressaoEco::default();
        let res_rec = atelier_core::rede::watcher::reconciliar_workspace_inicial(
            &pasta_workspace,
            "b-caixa",
            &dev,
            &sup_m1,
        )
        .unwrap();
        assert_eq!(
            res_rec.registrados, 0,
            "watcher não pode duplicar UUID para nota.1234abcd.md"
        );
        assert_eq!(
            res_rec.removidos, 0,
            "watcher não pode emitir tombstone falso para nota.md"
        );
        assert_eq!(
            arquivos::listar_ativos_sob_prefixo(&conn, "itens/doc")
                .unwrap()
                .len(),
            2
        );
    }

    // 5. A2: Blindagem real de `Companion` em `sync_arquivos` (nos dois sentidos!):
    //    - Upserts fora de `itens/` (`conversas/`, `CONVERSAS/`, `aposentados/`) → NaoAutorizado;
    //    - Upsert de Companion tentando mover UUID de `conversas/` para `itens/` → NaoAutorizado;
    //    - Tombstone de Companion tentando apagar UUID de `conversas/` ou `aposentados/` (mesmo
    //      forjando `caminho_relativo: "itens/x"` ou sem `caminho_relativo`) → NaoAutorizado sem
    //      apagar a linha nem envenenar `sync_tombstones`;
    //    - Tombstone de Companion sobre UUID desconhecido → ignorado sem envenenar `sync_tombstones`;
    //    - Tombstone REAL de Companion sobre arquivo em `itens/` (gerado por `registrar_remocao_local`,
    //      sem `caminho_relativo` no payload!) → funciona ponta-a-ponta!
    {
        let mut no_a = NoTeste::novo("e2e5-comp-a", Vec::new(), None);
        let (banc_a, workspace_id) =
            criar_workspace_com_item(no_a.tmp.path(), "Principal", "principal", "Base Comp");
        {
            let mut cfg = no_a.cfg.write().unwrap();
            cfg.workspaces.push(banc_a.clone());
            cfg.ativa = Some(banc_a.caminho.clone());
        }
        let no_comp = NoTeste::novo("e2e5-comp-c", Vec::new(), None);

        let criada = no_a
            .gerente
            .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        let dono_id = criada.dono_id;

        let res_c = parear_por_qr_com_aprovacao(
            &mut no_a,
            &no_comp,
            PapelDispositivo::Companion,
            vec![workspace_id.clone()],
            "Android Companion E2E5",
        )
        .await;
        assert!(matches!(res_c, ResultadoEntrarRede::Concluido { .. }));

        let cat_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo()).unwrap();
        let estado_conf = cat_a.reconstruir_estado_atual().unwrap();
        let anel_a = no_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
        let (chave_ver, k_workspace) = anel_a
            .k_workspace
            .get(&workspace_id)
            .unwrap()
            .iter()
            .max_by_key(|(v, _)| **v)
            .map(|(v, b)| (*v, ChaveSimetrica::de_bytes(*b)))
            .unwrap();
        let comp_dev = no_comp.device();
        let comp_sk = no_comp.signing_key(&dono_id);
        let agora = agora_ms();
        let autor = Autor {
            tipo: "humano".into(),
            id: dono_id.clone(),
            handle: "@paulo".into(),
            tag: "0001".into(),
        };

        let sha_vazio = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

        // 5a. Upsert fora de `itens/` (`conversas/`, `CONVERSAS/`, `aposentados/`) → NaoAutorizado
        for cam_proibido in [
            "conversas/conv-1/anexos/invasao.txt",
            "CONVERSAS/conv-1/anexos/invasao.txt",
            "aposentados/proj.zip",
        ] {
            let u = Uuid::new_v4().to_string();
            let op_conv = SyncOp {
                seq: 1,
                op_id: format!("op-comp-conv-{cam_proibido}"),
                device_id: comp_dev.device_id.clone(),
                hlc: Hlc {
                    wall_ms: agora,
                    logical: 0,
                    device_id: comp_dev.device_id.clone(),
                }
                .to_string(),
                tabela: "sync_arquivos".into(),
                entidade_uuid: u.clone(),
                objeto_tag: vec![],
                tipo_op: "upsert".into(),
                contexto_causal: json!({}),
                payload: json!({
                    "arquivo_uuid": u,
                    "caminho_relativo": cam_proibido,
                    "tamanho_bytes": 0,
                    "sha256_total": sha_vazio,
                    "chunks": [],
                    "executavel": false,
                }),
                autor: autor.clone(),
                assinatura: None,
                origem: "local".into(),
                criado_em: db::agora(),
            };
            let sel = selar_op_p1(&workspace_id, &op_conv, &k_workspace, chave_ver, &comp_sk).unwrap();
            let err = abrir_e_validar_op_p1(
                &workspace_id,
                &sel,
                |v| (v == chave_ver).then_some(&k_workspace),
                &estado_conf,
                &dono_id,
                agora as i64,
            )
            .unwrap_err();
            assert!(
                matches!(err, ErroRede::NaoAutorizado(_)),
                "Companion em '{cam_proibido}' deveria falhar com NaoAutorizado, veio: {err:?}"
            );
        }

        // Prepara arquivos reais em A: um sob `conversas/`, um sob `aposentados/` e um sob `itens/`
        let pasta_a = PathBuf::from(&banc_a.caminho);
        std::fs::create_dir_all(pasta_a.join("conversas/conv-protegida/anexos")).unwrap();
        std::fs::create_dir_all(pasta_a.join("aposentados")).unwrap();
        std::fs::create_dir_all(pasta_a.join("itens/comp")).unwrap();
        std::fs::write(
            pasta_a.join("conversas/conv-protegida/anexos/segredo.txt"),
            b"anexo privado da conversa",
        )
        .unwrap();
        std::fs::write(
            pasta_a.join("aposentados/pacote.zip"),
            b"PK\x03\x04pacote",
        )
        .unwrap();
        std::fs::write(
            pasta_a.join("itens/comp/apagavel.md"),
            b"arquivo legivel e apagavel pelo companion",
        )
        .unwrap();

        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let dev_a = no_a.device();
        let arq_conv = arquivos::registrar_arquivo_local(
            &conn_a,
            &pasta_a,
            "conversas/conv-protegida/anexos/segredo.txt",
        )
        .unwrap();
        let arq_apos = arquivos::registrar_arquivo_local(
            &conn_a,
            &pasta_a,
            "aposentados/pacote.zip",
        )
        .unwrap();
        let arq_item = arquivos::registrar_arquivo_local(
            &conn_a,
            &pasta_a,
            "itens/comp/apagavel.md",
        )
        .unwrap();

        // 5b. Companion tentando "mover" UUID de `conversas/` para `itens/` via upsert:
        //     - `aplicar_op_remota_com_opcoes` continua rejeitando com PREFIXO_NAO_AUTORIZADO;
        //     - `aplicar_lote_remoto` (A2 Rodada 3) descarta isoladamente sem travar o lote P1!
        let op_move_conv = SyncOp {
            seq: 10,
            op_id: "op-comp-move-conv".into(),
            device_id: comp_dev.device_id.clone(),
            hlc: Hlc {
                wall_ms: agora + 50,
                logical: 0,
                device_id: comp_dev.device_id.clone(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: arq_conv.arquivo_uuid.clone(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "arquivo_uuid": arq_conv.arquivo_uuid,
                "caminho_relativo": "itens/comp/roubado.txt",
                "tamanho_bytes": 0,
                "sha256_total": sha_vazio,
                "chunks": [],
                "executavel": false,
            }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let err_dir_move = aplicar_op_remota_com_opcoes(
            &conn_a,
            &op_move_conv,
            &dev_a,
            agora + 60,
            Some(&pasta_a),
            &OpcoesAplicacao {
                restringir_arquivos_somente_itens: true,
                adiar_efeitos_disco_arquivos: true,
            },
            None,
        )
        .unwrap_err();
        assert!(
            err_dir_move.to_string().contains(PREFIXO_NAO_AUTORIZADO),
            "aplicador direto deve continuar rejeitando com PREFIXO_NAO_AUTORIZADO, veio: {err_dir_move:?}"
        );
        let sel_move = selar_op_p1(&workspace_id, &op_move_conv, &k_workspace, chave_ver, &comp_sk).unwrap();
        let res_move = aplicar_lote_remoto(
            &conn_a,
            Some(&pasta_a),
            &workspace_id,
            &comp_dev.device_id,
            &dev_a,
            &SyncOpsLote {
                workspace_id: workspace_id.clone(),
                chave_versao: chave_ver,
                seq_inicio: 10,
                seq_fim: 10,
                mais_disponiveis: false,
                ops: vec![sel_move],
            },
            |v| (v == chave_ver).then_some(&k_workspace),
            &estado_conf,
            &dono_id,
            (agora + 60) as i64,
        )
        .unwrap();
        assert_eq!(res_move.aplicadas, 0);
        assert_eq!(res_move.ate_seq, 10);
        assert_eq!(
            arquivos::buscar_por_uuid(&conn_a, &arq_conv.arquivo_uuid)
                .unwrap()
                .unwrap()
                .caminho_relativo,
            "conversas/conv-protegida/anexos/segredo.txt"
        );

        // 5c. Companion tentando apagar UUID de `conversas/` (forjando `caminho_relativo: "itens/x"`)
        //     e UUID de `aposentados/` (sem `caminho_relativo`) → aplicador direto rejeita com
        //     PREFIXO_NAO_AUTORIZADO e `aplicar_lote_remoto` descarta sem travar, mantendo linha
        //     intacta e ZERO tombstone!
        for (seq_n, alvo_uuid, payload_tomb) in [
            (
                11,
                arq_conv.arquivo_uuid.as_str(),
                json!({ "apagado_em": db::agora(), "caminho_relativo": "itens/forjado.txt" }),
            ),
            (
                12,
                arq_apos.arquivo_uuid.as_str(),
                json!({ "apagado_em": db::agora(), "epoca": 1 }),
            ),
        ] {
            let op_tomb_mal = SyncOp {
                seq: seq_n,
                op_id: format!("op-comp-tomb-mal-{seq_n}"),
                device_id: comp_dev.device_id.clone(),
                hlc: Hlc {
                    wall_ms: agora + 70 + seq_n as u64,
                    logical: 0,
                    device_id: comp_dev.device_id.clone(),
                }
                .to_string(),
                tabela: "sync_arquivos".into(),
                entidade_uuid: alvo_uuid.to_string(),
                objeto_tag: vec![],
                tipo_op: "tombstone".into(),
                contexto_causal: json!({}),
                payload: payload_tomb,
                autor: autor.clone(),
                assinatura: None,
                origem: "local".into(),
                criado_em: db::agora(),
            };
            let err_dir_tomb = aplicar_op_remota_com_opcoes(
                &conn_a,
                &op_tomb_mal,
                &dev_a,
                agora + 100,
                Some(&pasta_a),
                &OpcoesAplicacao {
                    restringir_arquivos_somente_itens: true,
                    adiar_efeitos_disco_arquivos: true,
                },
                None,
            )
            .unwrap_err();
            assert!(
                err_dir_tomb.to_string().contains(PREFIXO_NAO_AUTORIZADO),
                "aplicador direto deve rejeitar tombstone proibido com PREFIXO_NAO_AUTORIZADO: {err_dir_tomb:?}"
            );
            let sel = selar_op_p1(&workspace_id, &op_tomb_mal, &k_workspace, chave_ver, &comp_sk).unwrap();
            let res_lote = aplicar_lote_remoto(
                &conn_a,
                Some(&pasta_a),
                &workspace_id,
                &comp_dev.device_id,
                &dev_a,
                &SyncOpsLote {
                    workspace_id: workspace_id.clone(),
                    chave_versao: chave_ver,
                    seq_inicio: seq_n,
                    seq_fim: seq_n,
                    mais_disponiveis: false,
                    ops: vec![sel],
                },
                |v| (v == chave_ver).then_some(&k_workspace),
                &estado_conf,
                &dono_id,
                (agora + 100) as i64,
            )
            .unwrap();
            assert_eq!(res_lote.aplicadas, 0);
            assert_eq!(res_lote.ate_seq, seq_n);
            // Linha permanece ativa e ZERO registro em `sync_tombstones`!
            assert!(
                arquivos::buscar_por_uuid(&conn_a, alvo_uuid)
                    .unwrap()
                    .unwrap()
                    .apagado_em
                    .is_none()
            );
            let tem_tomb: bool = conn_a
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_tombstones WHERE tabela = 'sync_arquivos' AND entidade_uuid = ?1)",
                    [alvo_uuid],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!tem_tomb, "tombstone rejeitado de Companion não pode gravar em sync_tombstones");
        }

        // 5d. Companion enviando tombstone para UUID inexistente localmente → ignorado sem gravar em `sync_tombstones`
        let uuid_desc = Uuid::new_v4().to_string();
        let op_tomb_desc = SyncOp {
            seq: 13,
            op_id: "op-comp-tomb-desconhecido".into(),
            device_id: comp_dev.device_id.clone(),
            hlc: Hlc {
                wall_ms: agora + 110,
                logical: 0,
                device_id: comp_dev.device_id.clone(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: uuid_desc.clone(),
            objeto_tag: vec![],
            tipo_op: "tombstone".into(),
            contexto_causal: json!({}),
            payload: json!({ "apagado_em": db::agora(), "epoca": 1 }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let sel_desc = selar_op_p1(&workspace_id, &op_tomb_desc, &k_workspace, chave_ver, &comp_sk).unwrap();
        let res_desc = aplicar_lote_remoto(
            &conn_a,
            Some(&pasta_a),
            &workspace_id,
            &comp_dev.device_id,
            &dev_a,
            &SyncOpsLote {
                workspace_id: workspace_id.clone(),
                chave_versao: chave_ver,
                seq_inicio: 13,
                seq_fim: 13,
                mais_disponiveis: false,
                ops: vec![sel_desc],
            },
            |v| (v == chave_ver).then_some(&k_workspace),
            &estado_conf,
            &dono_id,
            (agora + 120) as i64,
        )
        .unwrap();
        assert_eq!(res_desc.aplicadas, 0);
        let tem_tomb_desc: bool = conn_a
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_tombstones WHERE tabela = 'sync_arquivos' AND entidade_uuid = ?1)",
                [&uuid_desc],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!tem_tomb_desc, "UUID desconhecido de Companion não pode envenenar sync_tombstones");

        // 5e. Tombstone REAL de Companion (formato `registrar_tombstone`: SEM `caminho_relativo`!)
        //     sobre arquivo legítimo de `itens/` → aplica perfeitamente ponta-a-ponta!
        let op_tomb_legitimo = SyncOp {
            seq: 14,
            op_id: "op-comp-tomb-itens-legitimo".into(),
            device_id: comp_dev.device_id.clone(),
            hlc: Hlc {
                wall_ms: agora + 130,
                logical: 0,
                device_id: comp_dev.device_id.clone(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: arq_item.arquivo_uuid.clone(),
            objeto_tag: vec![],
            tipo_op: "tombstone".into(),
            contexto_causal: json!({
                "hlc_anterior": arq_item.hlc,
                "device_anterior": arq_item.device_id,
            }),
            payload: json!({ "apagado_em": db::agora(), "epoca": 1 }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let sel_leg = selar_op_p1(&workspace_id, &op_tomb_legitimo, &k_workspace, chave_ver, &comp_sk).unwrap();
        let res_leg = aplicar_lote_remoto(
            &conn_a,
            Some(&pasta_a),
            &workspace_id,
            &comp_dev.device_id,
            &dev_a,
            &SyncOpsLote {
                workspace_id: workspace_id.clone(),
                chave_versao: chave_ver,
                seq_inicio: 14,
                seq_fim: 14,
                mais_disponiveis: false,
                ops: vec![sel_leg],
            },
            |v| (v == chave_ver).then_some(&k_workspace),
            &estado_conf,
            &dono_id,
            (agora + 140) as i64,
        )
        .unwrap();
        assert_eq!(res_leg.aplicadas, 1);
        assert!(
            arquivos::buscar_por_uuid(&conn_a, &arq_item.arquivo_uuid)
                .unwrap()
                .unwrap()
                .apagado_em
                .is_some()
        );
        // Deleção descende causalmente de arq_item → apaga limpo sem falso positivo em .atelier-versoes!
        assert!(!pasta_a.join("itens/comp/apagavel.md").exists());
        assert_eq!(res_leg.arquivos_conflito_salvos, 0);

        // 5f. A2 (Rodada 3): lote misto contendo ops proibidas de Companion (em protocolo e no
        //     aplicador) + 1 op legítima (`itens/ok.txt`) → proibidas descartadas sem envenenar
        //     nem travar o P1, e `itens/ok.txt` aplicada com sucesso!
        let uuid_proib_conv = Uuid::new_v4().to_string();
        let uuid_ok_itens = Uuid::new_v4().to_string();
        let op_proib_conv = SyncOp {
            seq: 15,
            op_id: "op-comp-lote-proib-conv".into(),
            device_id: comp_dev.device_id.clone(),
            hlc: Hlc {
                wall_ms: agora + 150,
                logical: 0,
                device_id: comp_dev.device_id.clone(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: uuid_proib_conv.clone(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "arquivo_uuid": uuid_proib_conv,
                "caminho_relativo": "conversas/x.txt",
                "tamanho_bytes": 0,
                "sha256_total": sha_vazio,
                "chunks": [],
                "executavel": false,
            }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let op_proib_tomb_apos = SyncOp {
            seq: 16,
            op_id: "op-comp-lote-proib-tomb-apos".into(),
            device_id: comp_dev.device_id.clone(),
            hlc: Hlc {
                wall_ms: agora + 151,
                logical: 0,
                device_id: comp_dev.device_id.clone(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: arq_apos.arquivo_uuid.clone(),
            objeto_tag: vec![],
            tipo_op: "tombstone".into(),
            contexto_causal: json!({}),
            payload: json!({ "apagado_em": db::agora(), "epoca": 1 }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let op_ok_itens = SyncOp {
            seq: 17,
            op_id: "op-comp-lote-ok-itens".into(),
            device_id: comp_dev.device_id.clone(),
            hlc: Hlc {
                wall_ms: agora + 152,
                logical: 0,
                device_id: comp_dev.device_id.clone(),
            }
            .to_string(),
            tabela: "sync_arquivos".into(),
            entidade_uuid: uuid_ok_itens.clone(),
            objeto_tag: vec![],
            tipo_op: "upsert".into(),
            contexto_causal: json!({}),
            payload: json!({
                "arquivo_uuid": uuid_ok_itens,
                "caminho_relativo": "itens/ok.txt",
                "tamanho_bytes": 0,
                "sha256_total": sha_vazio,
                "chunks": [],
                "executavel": false,
            }),
            autor: autor.clone(),
            assinatura: None,
            origem: "local".into(),
            criado_em: db::agora(),
        };
        let sel_p1 = selar_op_p1(&workspace_id, &op_proib_conv, &k_workspace, chave_ver, &comp_sk).unwrap();
        let sel_p2 =
            selar_op_p1(&workspace_id, &op_proib_tomb_apos, &k_workspace, chave_ver, &comp_sk).unwrap();
        let sel_ok = selar_op_p1(&workspace_id, &op_ok_itens, &k_workspace, chave_ver, &comp_sk).unwrap();

        let res_misto = aplicar_lote_remoto(
            &conn_a,
            Some(&pasta_a),
            &workspace_id,
            &comp_dev.device_id,
            &dev_a,
            &SyncOpsLote {
                workspace_id: workspace_id.clone(),
                chave_versao: chave_ver,
                seq_inicio: 15,
                seq_fim: 17,
                mais_disponiveis: false,
                ops: vec![sel_p1, sel_p2, sel_ok],
            },
            |v| (v == chave_ver).then_some(&k_workspace),
            &estado_conf,
            &dono_id,
            (agora + 160) as i64,
        )
        .unwrap();
        assert_eq!(res_misto.aplicadas, 1, "apenas itens/ok.txt deve ser aplicada");
        assert_eq!(res_misto.ate_seq, 17, "SyncAck deve avançar além das ops descartadas");
        assert!(
            arquivos::buscar_por_uuid(&conn_a, &uuid_proib_conv)
                .unwrap()
                .is_none(),
            "conversas/x.txt não pode ser aplicada"
        );
        assert!(
            arquivos::buscar_por_uuid(&conn_a, &arq_apos.arquivo_uuid)
                .unwrap()
                .unwrap()
                .apagado_em
                .is_none(),
            "aposentados/pacote.zip deve continuar intacto"
        );
        assert_eq!(
            arquivos::buscar_por_uuid(&conn_a, &uuid_ok_itens)
                .unwrap()
                .expect("itens/ok.txt deve estar presente")
                .caminho_relativo,
            "itens/ok.txt"
        );

        // 5g. A2 segurança criptográfica: op proibida por papel mas com assinatura Ed25519
        //     corrompida CONTINUA abortando o lote inteiro com `Err` (jamais descartada como A2!).
        let uuid_nao_aplicar = Uuid::new_v4().to_string();
        let mut op_forjada = op_proib_conv.clone();
        op_forjada.seq = 18;
        op_forjada.op_id = "op-comp-lote-proib-sig-forjada".into();
        let mut sel_forjada =
            selar_op_p1(&workspace_id, &op_forjada, &k_workspace, chave_ver, &comp_sk).unwrap();
        sel_forjada.assinatura_ed25519[0] ^= 0xFF;
        let mut op_nao_aplicar = op_ok_itens.clone();
        op_nao_aplicar.seq = 19;
        op_nao_aplicar.op_id = "op-comp-nao-aplicar-pos-fraude".into();
        op_nao_aplicar.entidade_uuid = uuid_nao_aplicar.clone();
        op_nao_aplicar.payload["arquivo_uuid"] = json!(uuid_nao_aplicar);
        op_nao_aplicar.payload["caminho_relativo"] = json!("itens/nao_pode_aplicar.txt");
        let sel_nao_aplicar =
            selar_op_p1(&workspace_id, &op_nao_aplicar, &k_workspace, chave_ver, &comp_sk).unwrap();
        let err_fraude = aplicar_lote_remoto(
            &conn_a,
            Some(&pasta_a),
            &workspace_id,
            &comp_dev.device_id,
            &dev_a,
            &SyncOpsLote {
                workspace_id: workspace_id.clone(),
                chave_versao: chave_ver,
                seq_inicio: 18,
                seq_fim: 19,
                mais_disponiveis: false,
                ops: vec![sel_forjada, sel_nao_aplicar],
            },
            |v| (v == chave_ver).then_some(&k_workspace),
            &estado_conf,
            &dono_id,
            (agora + 170) as i64,
        )
        .unwrap_err();
        assert!(
            matches!(err_fraude, ErroRede::AssinaturaInvalida(_) | ErroRede::Cripto(_)),
            "assinatura Ed25519 corrompida em op de Companion deve abortar lote com AssinaturaInvalida/Cripto, veio: {err_fraude:?}"
        );
        assert!(
            arquivos::buscar_por_uuid(&conn_a, &uuid_nao_aplicar)
                .unwrap()
                .is_none(),
            "lote com fraude criptográfica não pode aplicar nenhuma op"
        );

        no_comp.gerente.pausar_rede().await.unwrap();
        no_a.gerente.pausar_rede().await.unwrap();
    }
}

// ---------- Cenário 6 ----------

#[tokio::test]
async fn e2e_6_lazy_load_nao_bloqueante_202_miniatura_vagas_e_restaurar_pasta() {
    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e6", None).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // 1. Prepara em A:
    //    (a) Um arquivo remoto <= 5 MiB (~64 KiB) em `aposentados/peq_64k.zip` (não baixa em P2,
    //        garantindo que GET /api/arquivo exercite a hidratação real P0 dentro de 5s -> 200 OK).
    //    (b) Um item com pasta aposentada real (`<= 5 MiB`) em A, cujo `.zip` sincroniza o manifesto
    //        P1 para B (permanecendo remoto até POST /api/itens/{id}/restaurar-pasta -> 200 OK).
    let dados_64k: Vec<u8> = (0..(64 * 1024))
        .map(|i| ((i * 17 + 3) & 0xFF) as u8)
        .collect();
    std::fs::create_dir_all(pasta_a.join("aposentados")).unwrap();
    std::fs::write(pasta_a.join("aposentados/peq_64k.zip"), &dados_64k).unwrap();

    let (item_peq_uuid, zip_peq_rel, pasta_peq_nome) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "aposentados/peq_64k.zip").unwrap();

        let id_peq = db::criar_item(
            &conn_a,
            &json!({ "titulo": "Projeto Restaurar Pequeno E2E6" }),
        )
        .unwrap();
        let pasta_item = PathBuf::from(
            pastas::criar(&conn_a, &pasta_a, "Principal", id_peq, "Paulo").unwrap(),
        );
        std::fs::write(
            pasta_item.join("artefatos/entregavel.md"),
            b"conteudo restaurado via P0 e2e6",
        )
        .unwrap();
        let res_ap = aposentar::aposentar(&conn_a, &pasta_a, id_peq, &[], "Paulo").unwrap();
        assert_eq!(res_ap["aposentada"], json!(true));

        let zip_abs = aposentar::zip_de(&pasta_a, &pasta_item);
        let zip_nome = zip_abs.file_name().unwrap().to_string_lossy().to_string();
        let zip_rel = format!("aposentados/{zip_nome}");
        arquivos::registrar_arquivo_local(&conn_a, &pasta_a, &zip_rel).unwrap();

        let item_uuid: String = conn_a
            .query_row("SELECT uuid FROM itens WHERE id = ?1", [id_peq], |r| r.get(0))
            .unwrap();
        let pasta_nome = pasta_item
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        (item_uuid, zip_rel, pasta_nome)
    };
    no_a.gerente.notificar_workspace_sujo(&banc_a.caminho);

    // Aguarda item e manifestos P1 chegarem em B (ambos .zip permanecem remotos pois não entram em P2).
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let tem_64k =
                arquivos::buscar_ativo_por_caminho(&conn_b, "aposentados/peq_64k.zip")
                    .unwrap()
                    .is_some();
            let tem_zip_peq = arquivos::buscar_ativo_por_caminho(&conn_b, &zip_peq_rel)
                .unwrap()
                .is_some();
            let tem_item: bool = conn_b
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM itens WHERE uuid = ?1)",
                    [&item_peq_uuid],
                    |r| r.get(0),
                )
                .unwrap();
            tem_64k && tem_zip_peq && tem_item
        },
        "manifestos dos .zip pequenos e item convergirem em B",
    )
    .await;

    assert!(!pasta_b.join("aposentados/peq_64k.zip").exists());
    assert!(!pasta_b.join(&zip_peq_rel).exists());

    // 2. Em B, registra também:
    //    (a) Um arquivo grande remoto > 5 MiB (`6 MiB`) em `itens/doc6/foto_6mb.png` no manifesto;
    //    (b) Um segundo item aposentado cujo `.zip` remoto tem `6 MiB` (`> 5 MiB`).
    let tam_6mb: u64 = 6 * 1024 * 1024;
    let chunks_6mb_json = {
        let b3 = "b".repeat(64);
        let lista: Vec<Value> = (0..12)
            .map(|i| json!({ "indice": i, "blake3": b3, "tamanho": 524288 }))
            .collect();
        serde_json::to_string(&lista).unwrap()
    };
    let uuid_foto_6mb = "uuid-e2e6-foto-6mb";
    let uuid_zip_6mb = "uuid-e2e6-zip-6mb";

    let (item_peq_id_b, item_grande_id_b, zip_grande_rel) = {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let id_peq_b: i64 = conn_b
            .query_row(
                "SELECT id FROM itens WHERE uuid = ?1",
                [&item_peq_uuid],
                |r| r.get(0),
            )
            .unwrap();

        let id_grande_b = db::criar_item(
            &conn_b,
            &json!({ "titulo": "Projeto Restaurar Grande 6MB E2E6" }),
        )
        .unwrap();
        let pasta_grande = PathBuf::from(
            pastas::criar(&conn_b, &pasta_b, "Principal", id_grande_b, "Paulo").unwrap(),
        );
        let zip_grande_abs = aposentar::zip_de(&pasta_b, &pasta_grande);
        let zip_grande_nome = zip_grande_abs
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let zip_grande_rel = format!("aposentados/{zip_grande_nome}");
        // Remove a pasta para simular workspace aposentado com zip apenas remoto.
        std::fs::remove_dir_all(&pasta_grande).unwrap();

        let sha_fake = "a".repeat(64);
        conn_b
            .execute(
                "INSERT INTO sync_arquivos \
                 (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
                  hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
                 VALUES \
                   (?1, 'itens/doc6/foto_6mb.png', ?2, ?3, ?4, 0, 'h1', 'dev-rem', NULL, NULL, NULL, 'remoto', 0), \
                   (?5, ?6, ?2, ?3, ?4, 0, 'h2', 'dev-rem', NULL, NULL, NULL, 'remoto', 0)",
                params![
                    uuid_foto_6mb,
                    tam_6mb as i64,
                    sha_fake,
                    chunks_6mb_json,
                    uuid_zip_6mb,
                    zip_grande_rel,
                ],
            )
            .unwrap();

        (id_peq_b, id_grande_b, zip_grande_rel)
    };

    // Sobe router Axum real (`api::rotas`) ligado ao `RedeGerente` de B!
    let (porta_b, srv_handle) = subir_servidor_http(&no_b, &caminho_b).await;

    // --- Teste A: Arquivo remoto <= 5 MiB (~64 KiB) hidrata em P0 e responde 200 OK com bytes exatos ---
    let cam_64k_q = url_encode_query(&pasta_b.join("aposentados/peq_64k.zip").to_string_lossy());
    let (st_64k, bytes_64k) =
        http_req_bytes(porta_b, "GET", &format!("/api/arquivo?caminho={cam_64k_q}"), None).await;
    assert_eq!(st_64k, 200, "GET /api/arquivo <= 5 MiB deveria hidratar P0 e devolver 200 OK");
    assert_eq!(bytes_64k, dados_64k);

    // --- Teste B: Arquivo remoto > 5 MiB (6 MiB) retorna 202 Accepted < 1s mesmo com `miniatura::VAGAS`
    //     100% ocupado e sem bloquear requisições paralelas (`GET /api/explorar` -> 200 OK imediato) ---
    let cam_6mb_q = url_encode_query(&pasta_b.join("itens/doc6/foto_6mb.png").to_string_lossy());
    let cam_raiz_q = url_encode_query(&caminho_b);
    let url_arq_6mb = format!("/api/arquivo?caminho={cam_6mb_q}");
    let url_mini_6mb = format!("/api/arquivo/miniatura?caminho={cam_6mb_q}&lado=120");
    let url_exp_raiz = format!("/api/explorar?caminho={cam_raiz_q}");
    {
        let _vaga1 = miniatura::VAGAS.acquire().await.unwrap();
        let _vaga2 = miniatura::VAGAS.acquire().await.unwrap();
        assert_eq!(miniatura::VAGAS.available_permits(), 0);

        let inicio = Instant::now();
        let ((st_arq, body_arq), (st_mini, body_mini), (st_exp, body_exp)) = tokio::join!(
            http_req_json(porta_b, "GET", &url_arq_6mb, None),
            http_req_json(porta_b, "GET", &url_mini_6mb, None),
            http_req_json(porta_b, "GET", &url_exp_raiz, None),
        );
        let duracao = inicio.elapsed();
        assert!(
            duracao < Duration::from_secs(1),
            "rotas 202 e explorar paralelo devem responder em < 1s (levou {duracao:?})"
        );
        assert_eq!(st_arq, 202);
        validar_payload_202_padrao(
            &body_arq,
            &workspace_id,
            uuid_foto_6mb,
            "itens/doc6/foto_6mb.png",
            tam_6mb,
            true,
        );
        assert_eq!(st_mini, 202);
        validar_payload_202_padrao(
            &body_mini,
            &workspace_id,
            uuid_foto_6mb,
            "itens/doc6/foto_6mb.png",
            tam_6mb,
            true,
        );
        assert_eq!(st_exp, 200, "GET /api/explorar paralelo não pode ser bloqueado: {body_exp}");
        assert!(body_exp["entradas"].is_array());
        assert_eq!(miniatura::VAGAS.available_permits(), 0);
    }
    assert_eq!(miniatura::VAGAS.available_permits(), 2);

    // --- Teste C: `POST /api/itens/{id}/restaurar-pasta` com `.zip` remoto > 5 MiB → 202 Accepted ---
    let inicio_rest_big = Instant::now();
    let (st_rest_big, body_rest_big) = http_req_json(
        porta_b,
        "POST",
        &format!("/api/itens/{item_grande_id_b}/restaurar-pasta"),
        Some(&json!({})),
    )
    .await;
    assert!(inicio_rest_big.elapsed() < Duration::from_secs(1));
    assert_eq!(st_rest_big, 202);
    validar_payload_202_padrao(
        &body_rest_big,
        &workspace_id,
        uuid_zip_6mb,
        &zip_grande_rel,
        tam_6mb,
        true,
    );

    // --- Teste D: `POST /api/itens/{id}/restaurar-pasta` com `.zip` remoto pequeno (<= 5 MiB)
    //     e par online → hidrata em P0 e restaura 200 OK! ---
    let (st_rest_peq, body_rest_peq) = http_req_json(
        porta_b,
        "POST",
        &format!("/api/itens/{item_peq_id_b}/restaurar-pasta"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(
        st_rest_peq, 200,
        "restaurar-pasta pequeno com par online deve hidratar em P0 e retornar 200 OK: {body_rest_peq}"
    );
    assert_eq!(body_rest_peq["restaurada"], json!(true));
    assert_eq!(
        std::fs::read(
            pasta_b
                .join("itens")
                .join(&pasta_peq_nome)
                .join("artefatos/entregavel.md")
        )
        .unwrap(),
        b"conteudo restaurado via P0 e2e6"
    );

    // --- Teste E: Com par offline (A pausado), `GET /api/arquivo` retorna 202 com `par_online: false` ---
    no_a.gerente.pausar_rede().await.unwrap();
    aguardar_ate(
        Duration::from_secs(5),
        || {
            no_b.gerente
                .estado_atual()
                .unwrap()
                .dispositivos
                .iter()
                .all(|d| !d.online)
        },
        "B detectar que A ficou offline",
    )
    .await;
    let (st_off, body_off) = http_req_json(
        porta_b,
        "GET",
        &format!("/api/arquivo?caminho={cam_6mb_q}"),
        None,
    )
    .await;
    assert_eq!(st_off, 202);
    validar_payload_202_padrao(
        &body_off,
        &workspace_id,
        uuid_foto_6mb,
        "itens/doc6/foto_6mb.png",
        tam_6mb,
        false,
    );

    srv_handle.abort();
    no_b.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 7 ----------

#[tokio::test]
async fn e2e_7_watcher_notify_atelierignore_sem_eco_e_mcp_hidratar() {
    // Liga `WatcherBancadas` REAL com debounce curto de teste em A e B conectados.
    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e7", Some(Duration::from_millis(70))).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // 1. Cria `.atelierignore` em A e aguarda a recarga dinâmica pelo watcher.
    std::fs::write(pasta_a.join(".atelierignore"), "*.ign\nsegredos/\n").unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    // 2. Grava os 4 arquivos diretamente no disco de A (sem chamar `registrar_arquivo_local`):
    //    apenas `itens/w/ok.txt` deve ser aceito; `.ign`, `segredos/` e `.git/` devem ser ignorados.
    std::fs::create_dir_all(pasta_a.join("itens/w/segredos")).unwrap();
    std::fs::create_dir_all(pasta_a.join("itens/w/.git")).unwrap();
    let dados_ok = b"detectado pelo watcher NonRecursive e sincronizado sem eco";
    std::fs::write(pasta_a.join("itens/w/pula.ign"), b"ignorado por extensao").unwrap();
    std::fs::write(pasta_a.join("itens/w/segredos/nao.txt"), b"ignorado por pasta").unwrap();
    std::fs::write(pasta_a.join("itens/w/.git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    std::fs::write(pasta_a.join("itens/w/ok.txt"), dados_ok).unwrap();

    // Aguarda `itens/w/ok.txt` chegar e hidratar no disco de B!
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let alvo = pasta_b.join("itens/w/ok.txt");
            alvo.is_file() && std::fs::read(&alvo).ok().as_deref() == Some(dados_ok)
        },
        "itens/w/ok.txt detectado pelo watcher em A e hidratado em B",
    )
    .await;

    // Aguarda mais que a janela de debounce em ambos os nós para garantir que nenhum
    // arquivo ignorado entre atrasado nem eco seja emitido por B.
    tokio::time::sleep(Duration::from_millis(350)).await;

    // Confirma em A e B que SOMENTE `itens/w/ok.txt` entrou em `sync_arquivos` (zero ops dos ignorados).
    for (rotulo, conn) in [
        ("A", no_a.abrir_banco(&banc_a.caminho)),
        ("B", no_b.abrir_banco(&caminho_b)),
    ] {
        let ativos = arquivos::listar_ativos_sob_prefixo(&conn, "itens/w").unwrap();
        let caminhos: Vec<&str> = ativos.iter().map(|a| a.caminho_relativo.as_str()).collect();
        assert_eq!(
            caminhos,
            vec!["itens/w/ok.txt"],
            "em {rotulo}, somente itens/w/ok.txt deve existir em sync_arquivos: {caminhos:?}"
        );
    }
    assert!(!pasta_b.join("itens/w/pula.ign").exists());
    assert!(!pasta_b.join("itens/w/segredos/nao.txt").exists());
    assert!(!pasta_b.join("itens/w/.git/HEAD").exists());

    // Confirma que `MapaSupressaoEco` em B suprimiu 100% do eco: ZERO `sync_ops` locais em B!
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let ops_eco_b: i64 = conn_b
            .query_row(
                "SELECT COUNT(*) FROM sync_ops WHERE tabela = 'sync_arquivos' AND origem = 'local'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            ops_eco_b, 0,
            "MapaSupressaoEco deve impedir qualquer sync_op local de eco em B (veio {ops_eco_b})"
        );
    }

    // 3. Cria um arquivo pequeno em `aposentados/mcp_peq.zip` em A via watcher (não baixa em P2)
    //    para exercitar `POST /api/sync/hidratar` hidratando em P0 via HTTP loopback!
    let dados_mcp_zip = construir_zip_em_memoria("mcp.txt", b"hidratado sob demanda pelo MCP");
    std::fs::create_dir_all(pasta_a.join("aposentados")).unwrap();
    std::fs::write(pasta_a.join("aposentados/mcp_peq.zip"), &dados_mcp_zip).unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            arquivos::buscar_ativo_por_caminho(&conn_b, "aposentados/mcp_peq.zip")
                .unwrap()
                .is_some()
        },
        "manifesto de aposentados/mcp_peq.zip detectado pelo watcher de A chegar em B",
    )
    .await;
    assert!(!pasta_b.join("aposentados/mcp_peq.zip").exists());

    // Insere também um arquivo grande remoto (> 5 MiB) no manifesto de B para validar 202.
    let tam_6mb: u64 = 6 * 1024 * 1024;
    let uuid_big_mcp = "uuid-e2e7-big-6mb";
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let b3 = "c".repeat(64);
        let chunks_json = serde_json::to_string(
            &(0..12)
                .map(|i| json!({ "indice": i, "blake3": b3, "tamanho": 524288 }))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        conn_b
            .execute(
                "INSERT INTO sync_arquivos \
                 (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
                  hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
                 VALUES (?1, 'itens/w/grande_6mb.bin', ?2, ?3, ?4, 0, 'h9', 'dev-rem', NULL, NULL, NULL, 'remoto', 0)",
                params![uuid_big_mcp, tam_6mb as i64, "d".repeat(64), chunks_json],
            )
            .unwrap();
    }

    // Sobe router Axum real em B e chama `POST /api/sync/hidratar` sem `x-atelier-rede-token`
    // (exatamente como `atelier-mcp` chama em loopback).
    let (porta_b, srv_handle) = subir_servidor_http(&no_b, &caminho_b).await;

    // 3a. Arquivo já local → 200 OK `{ "status": "local" }`
    let (st_loc, body_loc) = http_req_json(
        porta_b,
        "POST",
        "/api/sync/hidratar",
        Some(&json!({ "caminho_relativo": "itens/w/ok.txt" })),
    )
    .await;
    assert_eq!(st_loc, 200, "{body_loc}");
    assert_eq!(body_loc["status"], json!("local"));
    assert_eq!(body_loc["caminho_relativo"], json!("itens/w/ok.txt"));

    // 3b. Arquivo remoto pequeno (`<= 5 MiB`) → hidrata em P0 e retorna 200 OK `{ "status": "local" }`
    let (st_hid, body_hid) = http_req_json(
        porta_b,
        "POST",
        "/api/sync/hidratar",
        Some(&json!({ "caminho_relativo": "aposentados/mcp_peq.zip" })),
    )
    .await;
    assert_eq!(st_hid, 200, "{body_hid}");
    assert_eq!(body_hid["status"], json!("local"));
    assert_eq!(
        std::fs::read(pasta_b.join("aposentados/mcp_peq.zip")).unwrap(),
        dados_mcp_zip
    );

    // 3c. Arquivo remoto grande (`> 5 MiB`) → 202 Accepted com payload padronizado
    let (st_big, body_big) = http_req_json(
        porta_b,
        "POST",
        "/api/sync/hidratar",
        Some(&json!({ "caminho_relativo": "itens/w/grande_6mb.bin" })),
    )
    .await;
    assert_eq!(st_big, 202, "{body_big}");
    validar_payload_202_padrao(
        &body_big,
        &workspace_id,
        uuid_big_mcp,
        "itens/w/grande_6mb.bin",
        tam_6mb,
        true,
    );

    // 3d. Path traversal (`../x`) → 400 Bad Request
    let (st_trav, _) = http_req_json(
        porta_b,
        "POST",
        "/api/sync/hidratar",
        Some(&json!({ "caminho_relativo": "../x" })),
    )
    .await;
    assert_eq!(st_trav, 400);

    // Confirma que mesmo após a hidratação P0 de `aposentados/mcp_peq.zip`, o watcher de B não emitiu eco!
    tokio::time::sleep(Duration::from_millis(250)).await;
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let ops_eco_b_fim: i64 = conn_b
            .query_row(
                "SELECT COUNT(*) FROM sync_ops WHERE tabela = 'sync_arquivos' AND origem = 'local'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            ops_eco_b_fim, 0,
            "watcher em B não deve emitir eco nem após hidratação P0 (veio {ops_eco_b_fim})"
        );
    }

    srv_handle.abort();
    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 8 (Rodada 1 — C1 com watcher ativo nos dois lados) ----------

#[tokio::test]
async fn e2e_8_c1_conflito_concorrente_com_watcher_ativo_e_edicao_sequencial_limpa() {
    let (no_a, mut no_b, banc_a, caminho_b, _workspace_id, _dono_id) =
        montar_par_conectado("e2e8", Some(Duration::from_millis(60))).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // 1. A cria 3 arquivos (watcher detecta em A e replica para B):
    //    - `seq.md` (testa edição sequencial limpa sem falso positivo em `.atelier-versoes/`)
    //    - `concorrente.md` (testa OVERWRITE vs EDIT com watcher ativo nos DOIS lados)
    //    - `apagado.md` (testa DELETE/tombstone vs EDIT com watcher ativo nos DOIS lados)
    std::fs::create_dir_all(pasta_a.join("itens/c1")).unwrap();
    std::fs::write(pasta_a.join("itens/c1/seq.md"), b"seq v1 de A").unwrap();
    std::fs::write(pasta_a.join("itens/c1/concorrente.md"), b"base concorrente").unwrap();
    std::fs::write(pasta_a.join("itens/c1/apagado.md"), b"base apagado").unwrap();

    aguardar_ate(
        Duration::from_secs(10),
        || {
            std::fs::read(pasta_b.join("itens/c1/seq.md")).ok().as_deref() == Some(b"seq v1 de A")
                && std::fs::read(pasta_b.join("itens/c1/concorrente.md")).ok().as_deref()
                    == Some(b"base concorrente")
                && std::fs::read(pasta_b.join("itens/c1/apagado.md")).ok().as_deref()
                    == Some(b"base apagado")
        },
        "3 arquivos iniciais sincronizados de A para B com watcher ativo",
    )
    .await;

    // 2. Edição SEQUENCIAL em B (watcher de B registra com hlc_anterior = A.v1) → replica para A.
    //    A deve receber e substituir limpo SEM criar falso positivo em `.atelier-versoes/`!
    std::fs::write(pasta_b.join("itens/c1/seq.md"), b"seq v2 editado por B").unwrap();
    aguardar_ate(
        Duration::from_secs(10),
        || {
            std::fs::read(pasta_a.join("itens/c1/seq.md")).ok().as_deref()
                == Some(b"seq v2 editado por B")
        },
        "edição sequencial de B chegar e hidratar em A",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !pasta_a.join(PASTA_VERSOES_CONFLITO).exists(),
        "edição sequencial descendente NÃO pode gerar falso positivo em .atelier-versoes/ de A"
    );
    assert_eq!(no_a.gerente.estado_atual().unwrap().conflitos_arquivo, 0);

    // 3. Partição de rede mantendo o WATCHER ATIVO NOS DOIS LADOS:
    //    B pausa para derrubar as conexões mTLS com A, desliga descoberta LAN e retoma (religando
    //    o WatcherBancadas real em B, porém sem conectar a A ainda).
    no_b.gerente.pausar_rede().await.unwrap();
    {
        let mut cfg_b = no_b.cfg.write().unwrap();
        cfg_b.preferencias.rede.descoberta_lan = false;
    }
    no_b.gerente.retomar_rede().await.unwrap();

    let edicao_b_conc = b"edicao local registrada pelo watcher ativo de B (concorrente)";
    let edicao_b_apag = b"edicao local registrada pelo watcher ativo de B (apagado)";
    std::fs::write(pasta_b.join("itens/c1/concorrente.md"), edicao_b_conc).unwrap();
    std::fs::write(pasta_b.join("itens/c1/apagado.md"), edicao_b_apag).unwrap();

    // Aguarda o WATCHER REAL de B detectar e registrar ambas as edições (sem chamada manual!)
    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let ok_c = arquivos::buscar_ativo_por_caminho(&conn_b, "itens/c1/concorrente.md")
                .unwrap()
                .is_some_and(|a| {
                    a.tamanho_bytes == edicao_b_conc.len() as u64
                        && a.ultimo_sha256_sincronizado.as_deref() != Some(a.sha256_total.as_str())
                });
            let ok_a = arquivos::buscar_ativo_por_caminho(&conn_b, "itens/c1/apagado.md")
                .unwrap()
                .is_some_and(|a| {
                    a.tamanho_bytes == edicao_b_apag.len() as u64
                        && a.ultimo_sha256_sincronizado.as_deref() != Some(a.sha256_total.as_str())
                });
            ok_c && ok_a
        },
        "watcher real de B registrar ambas as edições locais mantendo ultimo_sha256_sincronizado",
    )
    .await;

    // Garante HLC estritamente maior em A para que A vença LWW tanto no OVERWRITE quanto no DELETE.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let versao_a_conc = b"versao vencedora de A (concorrente)";
    std::fs::write(pasta_a.join("itens/c1/concorrente.md"), versao_a_conc).unwrap();
    std::fs::remove_file(pasta_a.join("itens/c1/apagado.md")).unwrap();

    aguardar_ate(
        Duration::from_secs(6),
        || {
            let conn_a = no_a.abrir_banco(&banc_a.caminho);
            let a_conc_ok = arquivos::buscar_ativo_por_caminho(&conn_a, "itens/c1/concorrente.md")
                .unwrap()
                .is_some_and(|a| a.tamanho_bytes == versao_a_conc.len() as u64);
            let a_apag_ok = arquivos::buscar_ativo_por_caminho(&conn_a, "itens/c1/apagado.md")
                .unwrap()
                .is_none();
            a_conc_ok && a_apag_ok
        },
        "watcher real de A registrar overwrite concorrente e tombstone",
    )
    .await;

    // Limpa fila antiga de eventos WS de B antes da reconexão para capturar os `conflito_salvo` (M9).
    while no_b.rx_tela.try_recv().is_ok() {}

    // 4. Reconecta B a A: ambas as edições locais de B DEVEM ser preservadas em `.atelier-versoes/`!
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(12),
        || {
            let st_b = no_b.gerente.estado_atual().unwrap();
            let conc_ok = std::fs::read(pasta_b.join("itens/c1/concorrente.md"))
                .ok()
                .as_deref()
                == Some(versao_a_conc);
            let apag_sumiu = !pasta_b.join("itens/c1/apagado.md").exists();
            conc_ok && apag_sumiu && st_b.conflitos_arquivo >= 2
        },
        "convergência de conflito concorrente C1 preservando ambos os backups em B",
    )
    .await;

    // M9: Valida que os eventos WS `conflito_salvo` incluíram `caminho_backup` real em `.atelier-versoes/`!
    let mut backups_ws = Vec::new();
    while let Ok(ev) = no_b.rx_tela.try_recv() {
        if ev.get("acao").and_then(Value::as_str) == Some("rede")
            && ev.get("evento").and_then(Value::as_str) == Some("conflito_salvo")
            && let Some(bk) = ev.get("caminho_backup").and_then(Value::as_str)
        {
            backups_ws.push(bk.to_string());
        }
    }
    assert!(
        backups_ws
            .iter()
            .any(|b| b.starts_with(".atelier-versoes/itens/c1/concorrente.")),
        "M9: esperado evento WS conflito_salvo com caminho_backup para concorrente.md; recebidos={backups_ws:?}"
    );
    assert!(
        backups_ws
            .iter()
            .any(|b| b.starts_with(".atelier-versoes/itens/c1/apagado.")),
        "M9: esperado evento WS conflito_salvo com caminho_backup para apagado.md; recebidos={backups_ws:?}"
    );

    let dir_v_b = pasta_b.join(PASTA_VERSOES_CONFLITO).join("itens/c1");
    let backups_b: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir_v_b)
        .unwrap()
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().to_string(),
                std::fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    assert!(
        backups_b
            .iter()
            .any(|(n, c)| n.starts_with("concorrente.") && c.as_slice() == edicao_b_conc),
        "edição concorrente de B em concorrente.md foi perdida! backups={backups_b:?}"
    );
    assert!(
        backups_b
            .iter()
            .any(|(n, c)| n.starts_with("apagado.") && c.as_slice() == edicao_b_apag),
        "edição concorrente de B em apagado.md foi perdida! backups={backups_b:?}"
    );

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 9 (Lacuna A1 — Finalização concorrente: 1 única finalização, 0 backup espúrio, 0 tombstone) ----------

#[tokio::test]
async fn e2e_9_a1_finalizacao_concorrente_sem_backup_espurio_nem_tombstone() {
    // Parte 1: Concorrência direta sob 8 tasks tentando reservar e finalizar simultaneamente o mesmo staging.
    {
        let tmp = PastaTemp::nova("a1-conc");
        let pasta_atelier = tmp.path().join("atelier");
        let pasta_workspace = tmp.path().join("bancada");
        std::fs::create_dir_all(&pasta_atelier).unwrap();
        std::fs::create_dir_all(pasta_workspace.join("itens/a1")).unwrap();
        let dev = DeviceLocal::carregar_ou_criar_em(&pasta_atelier).unwrap();
        let arq_db = workspace::banco_da(&pasta_workspace.to_string_lossy());

        let dados: Vec<u8> = (0..(TAMANHO_CHUNK_CARGA + 9000))
            .map(|i| ((i * 29 + 7) % 251) as u8)
            .collect();
        let arq = sync_arq_de_bytes(
            "aaaaaaaa-1111-4a11-8111-111111111111",
            "itens/a1/unico.bin",
            &dados,
            false,
            "0000000000010-0000-dev-a",
            "dev-a",
        );

        {
            let conn = db::abrir_com_device(&arq_db, &dev).unwrap();
            conn.execute(
                "INSERT INTO sync_arquivos \
                 (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
                  hlc, device_id, modificado_em, apagado_em, ultimo_sha256_sincronizado, estado_local, staging_baixados) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, NULL, NULL, NULL, 'baixando', 2)",
                params![
                    arq.arquivo_uuid,
                    arq.caminho_relativo,
                    arq.tamanho_bytes as i64,
                    arq.sha256_total,
                    serde_json::to_string(&arq.chunks).unwrap(),
                    arq.hlc,
                    arq.device_id,
                ],
            )
            .unwrap();
        }

        // Grava todos os 2 chunks no staging
        for (idx, fatia) in dados.chunks(TAMANHO_CHUNK_CARGA).enumerate() {
            gravar_chunk_staging(
                &pasta_atelier,
                "banc-a1",
                &arq.arquivo_uuid,
                &arq.caminho_relativo,
                &arq.sha256_total,
                arq.tamanho_bytes,
                2,
                idx as u32,
                fatia,
            )
            .unwrap();
        }

        let fila = Arc::new(std::sync::Mutex::new(FilaCarga::nova()));
        fila.lock()
            .unwrap()
            .enfileirar_p0(&pasta_atelier, "banc-a1", "A1", &arq)
            .unwrap();

        let barreira = Arc::new(tokio::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for i in 0..8 {
            let f = Arc::clone(&fila);
            let b = Arc::clone(&barreira);
            let pa = pasta_atelier.clone();
            let pb = pasta_workspace.clone();
            let dbp = arq_db.clone();
            let dev_c = dev.clone();
            let auuid = arq.arquivo_uuid.clone();
            let sha_c = arq.sha256_total.clone();
            handles.push(tokio::spawn(async move {
                b.wait().await;
                let item_opt = {
                    let mut g = f.lock().unwrap();
                    if i % 2 == 0 {
                        g.reservar_finalizacao("banc-a1", &auuid)
                    } else {
                        g.listar_prontas_para_finalizar().into_iter().next()
                    }
                };
                if let Some(item) = item_opt {
                    let fin = tokio::task::spawn_blocking(move || {
                        let conn = db::abrir_com_device(&dbp, &dev_c).unwrap();
                        finalizar_arquivo_staging_com_modo(
                            &pa,
                            &pb,
                            &conn,
                            &item.workspace_id,
                            &item.arquivo_uuid,
                            &dev_c.device_id,
                            false,
                        )
                        .unwrap()
                    })
                    .await
                    .unwrap();
                    f.lock().unwrap().concluir_finalizacao("banc-a1", &auuid, &sha_c);
                    Some(fin)
                } else {
                    None
                }
            }));
        }

        let mut finalizacoes = Vec::new();
        for h in handles {
            if let Some(fin) = h.await.unwrap() {
                finalizacoes.push(fin);
            }
        }
        assert_eq!(
            finalizacoes.len(),
            1,
            "A1: exatamente 1 task deve vencer a reserva e finalizar o staging"
        );
        assert!(
            !finalizacoes[0].conflito_salvo,
            "A1: finalização única não pode gerar backup espúrio"
        );
        assert!(
            !pasta_workspace.join(PASTA_VERSOES_CONFLITO).exists(),
            "A1: .atelier-versoes/ não pode existir após finalização limpa"
        );
        assert_eq!(
            std::fs::read(pasta_workspace.join("itens/a1/unico.bin")).unwrap(),
            dados
        );
        let conn = db::abrir_com_device(&arq_db, &dev).unwrap();
        let qtd_tomb: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_tombstones", [], |r| r.get(0))
            .unwrap();
        assert_eq!(qtd_tomb, 0, "A1: zero tombstone global após finalização");
    }

    // Parte 2: Par real A↔B com watcher ativo em B e múltiplas hidratações P0 simultâneas.
    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e9a1", Some(Duration::from_millis(60))).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    let dados: Vec<u8> = (0..(TAMANHO_CHUNK_CARGA * 2 + 12345))
        .map(|i| ((i * 17 + 3) % 251) as u8)
        .collect();
    std::fs::create_dir_all(pasta_a.join("itens/a1")).unwrap();
    std::fs::write(pasta_a.join("itens/a1/grande.bin"), &dados).unwrap();

    // Aguarda manifesto chegar em B e dispara 4 pedidos P0 simultâneos para o mesmo arquivo!
    aguardar_ate(
        Duration::from_secs(8),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            arquivos::buscar_ativo_por_caminho(&conn_b, "itens/a1/grande.bin")
                .unwrap()
                .is_some()
        },
        "manifesto de grande.bin chegar em B",
    )
    .await;

    let mut espera_handles = Vec::new();
    for _ in 0..4 {
        let g = Arc::clone(&no_b.gerente);
        let bid = workspace_id.clone();
        espera_handles.push(tokio::spawn(async move {
            let est = tokio::task::spawn_blocking(move || {
                g.enfileirar_hidratacao_p0(&bid, "itens/a1/grande.bin")
            })
            .await
            .unwrap()
            .unwrap();
            est
        }));
    }
    for h in espera_handles {
        let _ = h.await.unwrap();
    }

    aguardar_ate(
        Duration::from_secs(15),
        || {
            std::fs::read(pasta_b.join("itens/a1/grande.bin"))
                .ok()
                .is_some_and(|b| b == dados)
        },
        "grande.bin hidratar íntegro em B sob múltiplas solicitações P0 concorrentes",
    )
    .await;

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !pasta_b.join(PASTA_VERSOES_CONFLITO).exists(),
        "A1: zero backup espúrio em .atelier-versoes/ em B"
    );
    for (nome, conn) in [
        ("A", no_a.abrir_banco(&banc_a.caminho)),
        ("B", no_b.abrir_banco(&caminho_b)),
    ] {
        let tombs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sync_tombstones WHERE tabela = 'sync_arquivos'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tombs, 0, "A1: zero tombstone global em {nome}");
    }

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 10 (Lacuna A2 — Companion: tombstone legítimo em itens/ + rejeição maliciosa em conversas/ e aposentados/) ----------

#[tokio::test]
async fn e2e_10_a2_companion_tombstone_legitimo_e_rejeicao_maliciosa_sem_envenenar() {
    let mut no_a = NoTeste::novo("e2e10-a", Vec::new(), None);
    let (banc_a, workspace_id) =
        criar_workspace_com_item(no_a.tmp.path(), "Principal", "principal", "Base A2");
    {
        let mut cfg = no_a.cfg.write().unwrap();
        cfg.workspaces.push(banc_a.clone());
        cfg.ativa = Some(banc_a.caminho.clone());
    }
    let no_c = NoTeste::novo("e2e10-c", Vec::new(), None);

    let criada = no_a
        .gerente
        .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
        .await
        .unwrap();
    let dono_id = criada.dono_id.clone();

    let res_c = parear_por_qr_com_aprovacao(
        &mut no_a,
        &no_c,
        PapelDispositivo::Companion,
        vec![workspace_id.clone()],
        "Companion C",
    )
    .await;
    assert!(matches!(res_c, ResultadoEntrarRede::Concluido { .. }));

    no_c.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(8),
        || no_c.caminho_workspace("Principal").is_some(),
        "bancada Principal conciliada no Companion C",
    )
    .await;
    let caminho_c = no_c.caminho_workspace("Principal").unwrap();
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_c = PathBuf::from(&caminho_c);

    // 1. A cria 3 arquivos: um em itens/, um em conversas/ e um em aposentados/.
    let conv_uuid = Uuid::new_v4().to_string();
    let rel_item = "itens/comp/permitido.md";
    let rel_conv = format!("conversas/{conv_uuid}/anexos/privado.txt");
    let rel_apos = "aposentados/arquivo-a2.zip";

    std::fs::create_dir_all(pasta_a.join("itens/comp")).unwrap();
    std::fs::create_dir_all(pasta_a.join(format!("conversas/{conv_uuid}/anexos"))).unwrap();
    std::fs::create_dir_all(pasta_a.join("aposentados")).unwrap();

    std::fs::write(pasta_a.join(rel_item), b"conteudo permitido ao companion").unwrap();
    std::fs::write(pasta_a.join(&rel_conv), b"anexo privado de conversa").unwrap();
    std::fs::write(
        pasta_a.join(rel_apos),
        construir_zip_em_memoria("doc.txt", b"zip aposentado protegido"),
    )
    .unwrap();

    let (arq_item, arq_conv, arq_apos) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let a1 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel_item).unwrap();
        let a2 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, &rel_conv).unwrap();
        let a3 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, rel_apos).unwrap();
        (a1, a2, a3)
    };
    no_a.gerente.notificar_workspace_sujo(&workspace_id);

    // Companion v0.6.0: o servidor NÃO empurra P1 de dados nem serve `chunk_pedido` genérico ao Companion;
    // o arquivo permitido NÃO chega ao Companion C (o app só lê por RPCs/P0 restrito).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    {
        let conn_c = no_c.abrir_banco(&caminho_c);
        assert!(
            arquivos::buscar_por_uuid(&conn_c, &arq_item.arquivo_uuid).unwrap().is_none(),
            "Companion não recebe o registro do arquivo por P1"
        );
        assert!(
            !pasta_c.join(rel_item).exists(),
            "Companion não baixa arquivos por carga genérica"
        );
    }

    // 2. Um tombstone local do Companion C (feito sobre arquivo que ele mesmo tinha) NÃO é aceito em A:
    //    A recusa todo P1 de dados vindo do Companion, então o arquivo segue ativo e sem tombstone em A.
    std::fs::create_dir_all(pasta_c.join("itens/comp")).unwrap();
    std::fs::write(pasta_c.join(rel_item), b"conteudo local do companion").unwrap();
    {
        let conn_c = no_c.abrir_banco(&caminho_c);
        arquivos::registrar_arquivo_local(&conn_c, &pasta_c, rel_item).unwrap();
    }
    std::fs::remove_file(pasta_c.join(rel_item)).unwrap();
    {
        let conn_c = no_c.abrir_banco(&caminho_c);
        arquivos::registrar_remocao_local(&conn_c, rel_item)
            .unwrap()
            .expect("deveria emitir tombstone real localmente no Companion");
    }
    no_c.gerente.notificar_workspace_sujo(&workspace_id);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let row = arquivos::buscar_por_uuid(&conn_a, &arq_item.arquivo_uuid).unwrap().unwrap();
        assert!(row.apagado_em.is_none(), "tombstone do Companion não pode apagar o arquivo em A");
        assert!(pasta_a.join(rel_item).is_file());
    }

    // 3. Tombstones e upserts MALICIOSOS assinados pelo Companion C mirando `conversas/` e `aposentados/`
    //    DEVEM ser rejeitados com `ErroRede::NaoAutorizado` sem envenenar `sync_tombstones`!
    let dev_c = no_c.device();
    let dev_a = no_a.device();
    let sk_c = no_c.signing_key(&dono_id);
    let anel_a = no_a.chaveiro.carregar_anel(&dono_id).unwrap().unwrap();
    let (&v_banc, &k_banc_bytes) = anel_a
        .k_workspace
        .get(&workspace_id)
        .unwrap()
        .iter()
        .next_back()
        .unwrap();
    let k_banc = ChaveSimetrica::de_bytes(k_banc_bytes);
    let estado_conf_a = CatalogoDono::abrir(&no_a.gerente.caminho_catalogo())
        .unwrap()
        .reconstruir_estado_atual()
        .unwrap();
    let autor_c = Autor {
        tipo: "humano".into(),
        id: dono_id.clone(),
        handle: "@paulo".into(),
        tag: "0000".into(),
    };
    let agora = agora_ms();
    let hlc_em = |offset_ms: u64| {
        Hlc {
            wall_ms: agora + offset_ms,
            logical: 0,
            device_id: dev_c.device_id.clone(),
        }
        .to_string()
    };

    let montar_e_aplicar = |seq: i64, op: SyncOp| {
        let selada = selar_op_p1(&workspace_id, &op, &k_banc, v_banc, &sk_c).unwrap();
        let lote = SyncOpsLote {
            workspace_id: workspace_id.clone(),
            chave_versao: v_banc,
            seq_inicio: seq,
            seq_fim: seq,
            mais_disponiveis: false,
            ops: vec![selada],
        };
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        aplicar_lote_remoto(
            &conn_a,
            Some(&pasta_a),
            &workspace_id,
            &dev_c.device_id,
            &dev_a,
            &lote,
            |v| (v == v_banc).then_some(&k_banc),
            &estado_conf_a,
            &dono_id,
            agora as i64,
        )
    };

    // 3a. Tombstone malicioso mirando UUID de `conversas/`:
    //     aplicador direto rejeita com PREFIXO_NAO_AUTORIZADO; lote P1 descarta isoladamente sem travar!
    let op_tomb_conv = SyncOp {
        seq: 9001,
        op_id: Uuid::new_v4().to_string(),
        device_id: dev_c.device_id.clone(),
        hlc: hlc_em(1000),
        tabela: "sync_arquivos".into(),
        entidade_uuid: arq_conv.arquivo_uuid.clone(),
        objeto_tag: vec![],
        tipo_op: "tombstone".into(),
        contexto_causal: json!({
            "hlc_anterior": arq_conv.hlc,
            "device_anterior": arq_conv.device_id,
        }),
        payload: json!({ "apagado_em": db::agora() }),
        autor: autor_c.clone(),
        assinatura: None,
        origem: "local".into(),
        criado_em: db::agora(),
    };
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let err_dir = aplicar_op_remota_com_opcoes(
            &conn_a,
            &op_tomb_conv,
            &dev_a,
            agora,
            Some(&pasta_a),
            &OpcoesAplicacao {
                restringir_arquivos_somente_itens: true,
                adiar_efeitos_disco_arquivos: true,
            },
            None,
        )
        .unwrap_err();
        assert!(
            err_dir.to_string().contains(PREFIXO_NAO_AUTORIZADO),
            "A2: aplicador direto deveria rejeitar tombstone em conversas/, veio: {err_dir:?}"
        );
    }
    let res_tc = montar_e_aplicar(9001, op_tomb_conv).unwrap();
    assert_eq!(res_tc.aplicadas, 0);
    assert_eq!(res_tc.ate_seq, 9001);

    // 3b. Tombstone malicioso mirando UUID de `aposentados/`
    let op_tomb_apos = SyncOp {
        seq: 9002,
        op_id: Uuid::new_v4().to_string(),
        device_id: dev_c.device_id.clone(),
        hlc: hlc_em(1001),
        tabela: "sync_arquivos".into(),
        entidade_uuid: arq_apos.arquivo_uuid.clone(),
        objeto_tag: vec![],
        tipo_op: "tombstone".into(),
        contexto_causal: json!({
            "hlc_anterior": arq_apos.hlc,
            "device_anterior": arq_apos.device_id,
        }),
        payload: json!({ "apagado_em": db::agora() }),
        autor: autor_c.clone(),
        assinatura: None,
        origem: "local".into(),
        criado_em: db::agora(),
    };
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let err_dir = aplicar_op_remota_com_opcoes(
            &conn_a,
            &op_tomb_apos,
            &dev_a,
            agora,
            Some(&pasta_a),
            &OpcoesAplicacao {
                restringir_arquivos_somente_itens: true,
                adiar_efeitos_disco_arquivos: true,
            },
            None,
        )
        .unwrap_err();
        assert!(
            err_dir.to_string().contains(PREFIXO_NAO_AUTORIZADO),
            "A2: aplicador direto deveria rejeitar tombstone em aposentados/, veio: {err_dir:?}"
        );
    }
    let res_ta = montar_e_aplicar(9002, op_tomb_apos).unwrap();
    assert_eq!(res_ta.aplicadas, 0);
    assert_eq!(res_ta.ate_seq, 9002);

    // 3c. Upsert malicioso mirando `conversas/`:
    //     `abrir_e_validar_op_p1` direto retorna NaoAutorizado; lote P1 descarta isoladamente sem travar!
    let dados_inj = b"injetado";
    let inj_conv = sync_arq_de_bytes(
        &Uuid::new_v4().to_string(),
        &format!("conversas/{conv_uuid}/anexos/injetado.txt"),
        dados_inj,
        false,
        &hlc_em(1002),
        &dev_c.device_id,
    );
    let op_up_conv = SyncOp {
        seq: 9003,
        op_id: Uuid::new_v4().to_string(),
        device_id: dev_c.device_id.clone(),
        hlc: inj_conv.hlc.clone(),
        tabela: "sync_arquivos".into(),
        entidade_uuid: inj_conv.arquivo_uuid.clone(),
        objeto_tag: vec![],
        tipo_op: "upsert".into(),
        contexto_causal: json!({}),
        payload: json!({
            "arquivo_uuid": inj_conv.arquivo_uuid,
            "caminho_relativo": inj_conv.caminho_relativo,
            "tamanho_bytes": inj_conv.tamanho_bytes,
            "sha256_total": inj_conv.sha256_total,
            "chunks": inj_conv.chunks,
            "executavel": false,
        }),
        autor: autor_c.clone(),
        assinatura: None,
        origem: "local".into(),
        criado_em: db::agora(),
    };
    let sel_uc = selar_op_p1(&workspace_id, &op_up_conv, &k_banc, v_banc, &sk_c).unwrap();
    let err_uc = abrir_e_validar_op_p1(
        &workspace_id,
        &sel_uc,
        |v| (v == v_banc).then_some(&k_banc),
        &estado_conf_a,
        &dono_id,
        agora as i64,
    )
    .unwrap_err();
    assert!(
        matches!(err_uc, ErroRede::NaoAutorizado(_)),
        "A2: abrir_e_validar_op_p1 direto para upsert em conversas/ deve retornar NaoAutorizado, veio: {err_uc:?}"
    );
    let res_uc = montar_e_aplicar(9003, op_up_conv).unwrap();
    assert_eq!(res_uc.aplicadas, 0);
    assert_eq!(res_uc.ate_seq, 9003);

    // 3d. Upsert malicioso mirando `aposentados/`
    let inj_apos = sync_arq_de_bytes(
        &Uuid::new_v4().to_string(),
        "aposentados/injetado.zip",
        dados_inj,
        false,
        &hlc_em(1003),
        &dev_c.device_id,
    );
    let op_up_apos = SyncOp {
        seq: 9004,
        op_id: Uuid::new_v4().to_string(),
        device_id: dev_c.device_id.clone(),
        hlc: inj_apos.hlc.clone(),
        tabela: "sync_arquivos".into(),
        entidade_uuid: inj_apos.arquivo_uuid.clone(),
        objeto_tag: vec![],
        tipo_op: "upsert".into(),
        contexto_causal: json!({}),
        payload: json!({
            "arquivo_uuid": inj_apos.arquivo_uuid,
            "caminho_relativo": inj_apos.caminho_relativo,
            "tamanho_bytes": inj_apos.tamanho_bytes,
            "sha256_total": inj_apos.sha256_total,
            "chunks": inj_apos.chunks,
            "executavel": false,
        }),
        autor: autor_c,
        assinatura: None,
        origem: "local".into(),
        criado_em: db::agora(),
    };
    let sel_ua = selar_op_p1(&workspace_id, &op_up_apos, &k_banc, v_banc, &sk_c).unwrap();
    let err_ua = abrir_e_validar_op_p1(
        &workspace_id,
        &sel_ua,
        |v| (v == v_banc).then_some(&k_banc),
        &estado_conf_a,
        &dono_id,
        agora as i64,
    )
    .unwrap_err();
    assert!(
        matches!(err_ua, ErroRede::NaoAutorizado(_)),
        "A2: abrir_e_validar_op_p1 direto para upsert em aposentados/ deve retornar NaoAutorizado, veio: {err_ua:?}"
    );
    let res_ua = montar_e_aplicar(9004, op_up_apos).unwrap();
    assert_eq!(res_ua.aplicadas, 0);
    assert_eq!(res_ua.ate_seq, 9004);

    // Verifica que `sync_tombstones` NÃO foi envenenada, ops injetadas não foram aplicadas
    // e ambos os arquivos seguem ativos e intactos em A!
    let conn_a = no_a.abrir_banco(&banc_a.caminho);
    assert!(arquivos::buscar_por_uuid(&conn_a, &inj_conv.arquivo_uuid).unwrap().is_none());
    assert!(arquivos::buscar_por_uuid(&conn_a, &inj_apos.arquivo_uuid).unwrap().is_none());
    for (rotulo, uuid, rel) in [
        ("conversas/", &arq_conv.arquivo_uuid, rel_conv.as_str()),
        ("aposentados/", &arq_apos.arquivo_uuid, rel_apos),
    ] {
        let tem_tomb: i64 = conn_a
            .query_row(
                "SELECT COUNT(*) FROM sync_tombstones WHERE tabela = 'sync_arquivos' AND entidade_uuid = ?1",
                [uuid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tem_tomb, 0, "A2: sync_tombstones não pode ser envenenada para {rotulo}");
        let row = arquivos::buscar_por_uuid(&conn_a, uuid).unwrap().unwrap();
        assert!(row.apagado_em.is_none(), "A2: arquivo em {rotulo} deve permanecer ativo");
        assert!(pasta_a.join(rel).is_file(), "A2: arquivo em disco de {rotulo} deve permanecer intacto");
    }

    no_c.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 11 (Lacuna A3 — Diretório intermediário symlink rejeitado sem tocar arquivo externo) ----------

#[cfg(unix)]
#[tokio::test]
async fn e2e_11_a3_symlink_intermediario_rejeitado_sem_tocar_externo() {
    use std::os::unix::fs::symlink;

    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e11a3", None).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // Cria pasta externa fora da bancada B com arquivo sensível intocável
    let pasta_externa = PastaTemp::nova("a3-externa");
    let arquivo_externo = pasta_externa.path().join("segredo.txt");
    let conteudo_externo = b"CONTEUDO_EXTERNO_INTOCAVEL_A3";
    std::fs::write(&arquivo_externo, conteudo_externo).unwrap();

    // Em B, cria diretório intermediário symlink: `itens/dados -> <pasta_externa>`
    std::fs::create_dir_all(pasta_b.join("itens")).unwrap();
    symlink(pasta_externa.path(), pasta_b.join("itens/dados")).unwrap();

    // 1. A cria `itens/dados/segredo.txt` (arquivo regular em A) e sincroniza upsert + carga para B
    std::fs::create_dir_all(pasta_a.join("itens/dados")).unwrap();
    let conteudo_remoto = b"TENTATIVA_SOBRESCRITA_VIA_SYMLINK";
    std::fs::write(pasta_a.join("itens/dados/segredo.txt"), conteudo_remoto).unwrap();
    let arq_a = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "itens/dados/segredo.txt").unwrap()
    };
    no_a.gerente.notificar_workspace_sujo(&workspace_id);

    // Aguarda o manifesto P1 chegar em B
    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            arquivos::buscar_por_uuid(&conn_b, &arq_a.arquivo_uuid)
                .unwrap()
                .is_some()
        },
        "manifesto de itens/dados/segredo.txt chegar em B",
    )
    .await;

    // Aguarda tentativa de download/finalização no canal_carga e valida também chamada direta
    tokio::time::sleep(Duration::from_millis(500)).await;
    gravar_chunk_staging(
        no_b.tmp.path(),
        &workspace_id,
        &arq_a.arquivo_uuid,
        "itens/dados/segredo.txt",
        &arq_a.sha256_total,
        arq_a.tamanho_bytes,
        1,
        0,
        conteudo_remoto,
    )
    .unwrap();
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        let err_fin = finalizar_arquivo_staging_com_modo(
            no_b.tmp.path(),
            &pasta_b,
            &conn_b,
            &workspace_id,
            &arq_a.arquivo_uuid,
            &no_b.device().device_id,
            false,
        )
        .unwrap_err();
        assert!(
            matches!(err_fin, ErroRede::NaoAutorizado(_)),
            "A3: finalização através de diretório intermediário symlink deveria falhar com NaoAutorizado, veio: {err_fin:?}"
        );
    }
    assert_eq!(
        std::fs::read(&arquivo_externo).unwrap(),
        conteudo_externo,
        "A3: upsert/download remoto NÃO pode sobrescrever arquivo externo via diretório symlink!"
    );

    // 2. Servidor com diretório intermediário symlink NÃO pode vazar o arquivo externo via `ler_chunk_local_para_envio`
    {
        let conn_b = no_b.abrir_banco(&caminho_b);
        conn_b
            .execute(
                "UPDATE sync_arquivos SET estado_local = 'local' WHERE arquivo_uuid = ?1",
                [&arq_a.arquivo_uuid],
            )
            .unwrap();
        let k = ChaveSimetrica::de_bytes([0x44; 32]);
        let ped = MensagemCarga::ChunkPedido {
            pedido_id: 777,
            workspace_id: workspace_id.clone(),
            arquivo_uuid: arq_a.arquivo_uuid.clone(),
            caminho_relativo: "itens/dados/segredo.txt".into(),
            sha256_total: arq_a.sha256_total.clone(),
            indice_chunk: 0,
            chave_versao: 1,
        };
        let resp = ler_chunk_local_para_envio(&pasta_b, &conn_b, &ped, &k).unwrap();
        match resp {
            MensagemCarga::ChunkResposta {
                erro,
                dados_cifrados,
                ..
            } => {
                assert_eq!(erro.as_deref(), Some("caminho_invalido"));
                assert!(dados_cifrados.is_empty());
            }
            _ => panic!("esperado ChunkResposta"),
        }
    }

    // 3. A emite tombstone remoto para `itens/dados/segredo.txt` e sincroniza para B:
    //    B NÃO pode apagar nem mover o arquivo externo via symlink intermediário!
    std::fs::remove_file(pasta_a.join("itens/dados/segredo.txt")).unwrap();
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        arquivos::registrar_remocao_local(&conn_a, "itens/dados/segredo.txt").unwrap();
    }
    no_a.gerente.notificar_workspace_sujo(&workspace_id);

    aguardar_ate(
        Duration::from_secs(10),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            arquivos::buscar_por_uuid(&conn_b, &arq_a.arquivo_uuid)
                .unwrap()
                .is_some_and(|a| a.apagado_em.is_some())
        },
        "tombstone de itens/dados/segredo.txt chegar em B",
    )
    .await;

    assert!(
        arquivo_externo.is_file(),
        "A3: tombstone remoto NÃO pode apagar arquivo externo apontado por diretório symlink!"
    );
    assert_eq!(
        std::fs::read(&arquivo_externo).unwrap(),
        conteudo_externo,
        "A3: conteúdo externo deve permanecer intocado após upsert e tombstone remotos"
    );
    assert!(
        !pasta_b.join(PASTA_VERSOES_CONFLITO).exists(),
        "A3: nenhum backup deve ser movido de fora da bancada para .atelier-versoes/"
    );

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}

// ---------- Cenário 12 (Lacuna M2 — Mesmo SHA-256 baixando simultaneamente + tombstone isolado) ----------

#[tokio::test]
async fn e2e_12_m2_mesmo_sha256_download_simultaneo_e_tombstone_isolado() {
    let (no_a, no_b, banc_a, caminho_b, workspace_id, _dono_id) =
        montar_par_conectado("e2e12m2", None).await;
    let pasta_a = PathBuf::from(&banc_a.caminho);
    let pasta_b = PathBuf::from(&caminho_b);

    // Conteúdo multi-chunk (~1,2 MiB = 3 chunks) compartilhado entre dois arquivos distintos.
    let conteudo_dup: Vec<u8> = (0..(TAMANHO_CHUNK_CARGA * 2 + 180_000))
        .map(|i| ((i * 37 + 13) % 251) as u8)
        .collect();

    // 1. Download SIMULTÂNEO no canal_carga real de dois arquivos diferentes com SHA-256 idêntico!
    std::fs::create_dir_all(pasta_a.join("itens/dup")).unwrap();
    std::fs::write(pasta_a.join("itens/dup/simul1.bin"), &conteudo_dup).unwrap();
    std::fs::write(pasta_a.join("itens/dup/simul2.bin"), &conteudo_dup).unwrap();

    let (s1, s2) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let a1 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "itens/dup/simul1.bin").unwrap();
        let a2 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "itens/dup/simul2.bin").unwrap();
        (a1, a2)
    };
    assert_eq!(s1.sha256_total, s2.sha256_total, "mesmo SHA-256 esperado");
    assert_ne!(s1.arquivo_uuid, s2.arquivo_uuid, "UUIDs distintos esperados");
    no_a.gerente.notificar_workspace_sujo(&workspace_id);

    aguardar_ate(
        Duration::from_secs(15),
        || {
            std::fs::read(pasta_b.join("itens/dup/simul1.bin"))
                .ok()
                .is_some_and(|b| b == conteudo_dup)
                && std::fs::read(pasta_b.join("itens/dup/simul2.bin"))
                    .ok()
                    .is_some_and(|b| b == conteudo_dup)
        },
        "simul1.bin e simul2.bin (mesmo sha256) baixarem simultaneamente sem colisão de staging",
    )
    .await;

    // 2. Tombstone de um arquivo NÃO pode destruir o staging de outro com mesmo SHA-256!
    no_b.gerente.pausar_rede().await.unwrap();

    let conteudo_iso: Vec<u8> = (0..(TAMANHO_CHUNK_CARGA * 2 + 95_000))
        .map(|i| ((i * 53 + 11) % 251) as u8)
        .collect();
    std::fs::write(pasta_a.join("itens/dup/iso1.bin"), &conteudo_iso).unwrap();
    std::fs::write(pasta_a.join("itens/dup/iso2.bin"), &conteudo_iso).unwrap();
    let (iso1, iso2) = {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        let a1 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "itens/dup/iso1.bin").unwrap();
        let a2 = arquivos::registrar_arquivo_local(&conn_a, &pasta_a, "itens/dup/iso2.bin").unwrap();
        (a1, a2)
    };
    assert_eq!(iso1.sha256_total, iso2.sha256_total);
    assert_ne!(iso1.arquivo_uuid, iso2.arquivo_uuid);

    // Pré-popula chunk 0 no staging isolado de ambos em B (simulando downloads parciais em andamento)
    for arq in [&iso1, &iso2] {
        gravar_chunk_staging(
            no_b.tmp.path(),
            &workspace_id,
            &arq.arquivo_uuid,
            &arq.caminho_relativo,
            &arq.sha256_total,
            arq.tamanho_bytes,
            arq.chunks.len() as u32,
            0,
            &conteudo_iso[..TAMANHO_CHUNK_CARGA],
        )
        .unwrap();
    }
    let stg_iso1 = pasta_staging_arquivo(
        no_b.tmp.path(),
        &workspace_id,
        &iso1.arquivo_uuid,
        &iso1.sha256_total,
    )
    .unwrap();
    let stg_iso2 = pasta_staging_arquivo(
        no_b.tmp.path(),
        &workspace_id,
        &iso2.arquivo_uuid,
        &iso2.sha256_total,
    )
    .unwrap();
    assert_ne!(stg_iso1, stg_iso2);
    assert!(stg_iso1.join("dados.part").is_file());
    assert!(stg_iso2.join("dados.part").is_file());

    // A apaga `iso1.bin` enquanto mantém `iso2.bin`
    std::fs::remove_file(pasta_a.join("itens/dup/iso1.bin")).unwrap();
    {
        let conn_a = no_a.abrir_banco(&banc_a.caminho);
        arquivos::registrar_remocao_local(&conn_a, "itens/dup/iso1.bin").unwrap();
    }

    // Reconecta B: tombstone de `iso1` limpa o staging de `iso1`, enquanto `iso2` retoma seu
    // staging intacto e completa o download com sucesso!
    no_b.gerente.retomar_rede().await.unwrap();
    no_b.gerente
        .conectar_e_registrar_par(no_a.addr(), CanalTransporte::Urgente)
        .await
        .unwrap();

    aguardar_ate(
        Duration::from_secs(15),
        || {
            let conn_b = no_b.abrir_banco(&caminho_b);
            let iso1_apagado = arquivos::buscar_por_uuid(&conn_b, &iso1.arquivo_uuid)
                .unwrap()
                .is_some_and(|a| a.apagado_em.is_some());
            let iso2_ok = std::fs::read(pasta_b.join("itens/dup/iso2.bin"))
                .ok()
                .is_some_and(|b| b == conteudo_iso);
            iso1_apagado && !stg_iso1.exists() && iso2_ok
        },
        "tombstone de iso1 limpar apenas staging de iso1 e iso2 concluir íntegro em B",
    )
    .await;

    assert!(
        !pasta_b.join("itens/dup/iso1.bin").exists(),
        "iso1.bin não deve existir em B após tombstone"
    );

    no_b.gerente.pausar_rede().await.unwrap();
    no_a.gerente.pausar_rede().await.unwrap();
}
