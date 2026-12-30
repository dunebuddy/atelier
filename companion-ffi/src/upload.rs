//! Upload chunked de fotos e arquivos do Companion para o PC (`conversa_upload_*`), sobre o canal
//! urgente. Cada operação é um RPC por `request_uuid`; as respostas chegam pelo roteamento próprio
//! do canal (`CanalUrgente::pedir_upload`), sem passar pela fila genérica de eventos.

use atelier_rede_protocolo::rede::transporte::LIMITE_FRAME_PADRAO;
use atelier_rede_protocolo::rede::{MAX_BYTES_ARQUIVO_COMPANION, TAMANHO_CHUNK_COMPANION};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::canal_urgente::CanalUrgente;
use crate::{ErroCompanionFfi, UploadAnexoChunkAck, UploadAnexoFinalizado, UploadAnexoIniciado};

/// Identificador de upload do PC: 16 bytes em hexadecimal (32 caracteres).
fn id_upload_valido(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_valido(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

fn sha256_hex(dados: &[u8]) -> String {
    format!("{:x}", Sha256::digest(dados))
}

/// Resposta comum: `ok`, e em caso de recusa o `codigo`/`erro` legíveis do servidor.
#[derive(Deserialize)]
struct Recusa {
    ok: bool,
    #[serde(default)]
    erro: Option<String>,
    #[serde(default)]
    codigo: Option<String>,
}

impl Recusa {
    /// `Ok(())` quando `ok == true`; senão `UploadRecusado("<codigo>: <erro>")`.
    fn exigir_ok(&self) -> Result<(), ErroCompanionFfi> {
        if self.ok {
            return Ok(());
        }
        Err(erro_recusado(self.codigo.as_deref(), self.erro.as_deref()))
    }
}

/// O texto leva o `codigo` do servidor antes de `": "` (ex.: `"sha_chunk_divergente: o chunk não confere"`),
/// para o Kotlin separar o código estável da mensagem legível.
fn erro_recusado(codigo: Option<&str>, erro: Option<&str>) -> ErroCompanionFfi {
    let codigo = codigo
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or("upload_recusado");
    let erro = erro
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or("o PC recusou o upload");
    let erro = erro.strip_prefix(&format!("{codigo}: ")).unwrap_or(erro);
    ErroCompanionFfi::UploadRecusado(format!("{codigo}: {erro}"))
}

fn interpretar<T: for<'de> Deserialize<'de>>(json: &str) -> Result<T, ErroCompanionFfi> {
    serde_json::from_str(json).map_err(|_| ErroCompanionFfi::QuadroInvalido)
}

/// Interpreta `json` primeiro como recusa (`ok: false` vira `UploadRecusado` mesmo que faltem os
/// demais campos), depois como o corpo completo `T`.
fn interpretar_resposta<T: for<'de> Deserialize<'de>>(json: &str) -> Result<T, ErroCompanionFfi> {
    interpretar::<Recusa>(json)?.exigir_ok()?;
    interpretar(json)
}

#[derive(Deserialize)]
struct RespIniciar {
    #[serde(default)]
    upload_id: Option<String>,
    #[serde(default)]
    tamanho_chunk: Option<u64>,
    #[serde(default)]
    total_chunks: Option<u64>,
    #[serde(default)]
    proximo_indice: Option<u64>,
    #[serde(default)]
    expira_em: Option<i64>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn iniciar(
    canal: &CanalUrgente,
    bancada_id: &str,
    conversa_uuid: &str,
    geracao_esperada: u64,
    nome: &str,
    mime: Option<&str>,
    tamanho_bytes: u64,
    sha256: &str,
) -> Result<UploadAnexoIniciado, ErroCompanionFfi> {
    if bancada_id.trim().is_empty()
        || conversa_uuid.trim().is_empty()
        || nome.trim().is_empty()
        || tamanho_bytes == 0
        || tamanho_bytes > MAX_BYTES_ARQUIVO_COMPANION
        || !sha256_valido(sha256)
    {
        return Err(ErroCompanionFfi::UploadInvalido);
    }
    let request_uuid = Uuid::new_v4().to_string();
    let pedido = json!({
        "tipo": "conversa_upload_iniciar",
        "request_uuid": request_uuid,
        "bancada_id": bancada_id,
        "conversa_uuid": conversa_uuid,
        "geracao_esperada": geracao_esperada,
        "nome": nome,
        "mime": mime,
        "tamanho_bytes": tamanho_bytes,
        "sha256": sha256.to_ascii_lowercase(),
        "tamanho_chunk": TAMANHO_CHUNK_COMPANION,
    });
    let json = canal.pedir_upload(request_uuid, pedido.to_string()).await?;
    let resp: RespIniciar = interpretar_resposta(&json)?;
    let (
        Some(upload_id),
        Some(tamanho_chunk),
        Some(total_chunks),
        Some(proximo_indice),
        Some(expira_em),
    ) = (
        resp.upload_id,
        resp.tamanho_chunk,
        resp.total_chunks,
        resp.proximo_indice,
        resp.expira_em,
    )
    else {
        return Err(ErroCompanionFfi::QuadroInvalido);
    };
    if !id_upload_valido(&upload_id)
        || total_chunks == 0
        || tamanho_chunk != TAMANHO_CHUNK_COMPANION
        || total_chunks != tamanho_bytes.div_ceil(TAMANHO_CHUNK_COMPANION)
        || proximo_indice > total_chunks
    {
        return Err(ErroCompanionFfi::QuadroInvalido);
    }
    Ok(UploadAnexoIniciado {
        upload_id,
        tamanho_chunk,
        total_chunks,
        proximo_indice,
        expira_em,
    })
}

#[derive(Deserialize)]
struct RespChunk {
    #[serde(default)]
    upload_id: Option<String>,
    #[serde(default)]
    indice: Option<u64>,
    #[serde(default)]
    proximo_indice: Option<u64>,
    #[serde(default)]
    total_chunks: Option<u64>,
}

pub(crate) async fn enviar_chunk(
    canal: &CanalUrgente,
    upload_id: &str,
    indice: u64,
    dados: &[u8],
) -> Result<UploadAnexoChunkAck, ErroCompanionFfi> {
    if !id_upload_valido(upload_id)
        || dados.is_empty()
        || dados.len() as u64 > TAMANHO_CHUNK_COMPANION
    {
        return Err(ErroCompanionFfi::UploadInvalido);
    }
    let request_uuid = Uuid::new_v4().to_string();
    let pedido = json!({
        "tipo": "conversa_upload_chunk",
        "request_uuid": request_uuid,
        "upload_id": upload_id,
        "indice": indice,
        "sha256_chunk": sha256_hex(dados),
        "dados_b64": STANDARD.encode(dados),
    })
    .to_string();
    // Um byte do limite pertence à tag Dados do transporte.
    if pedido.len() >= LIMITE_FRAME_PADRAO {
        return Err(ErroCompanionFfi::UploadInvalido);
    }
    let json = canal.pedir_upload(request_uuid, pedido).await?;
    let resp: RespChunk = interpretar_resposta(&json)?;
    let (Some(id_resp), Some(indice_resp), Some(proximo_indice), Some(total_chunks)) = (
        resp.upload_id,
        resp.indice,
        resp.proximo_indice,
        resp.total_chunks,
    ) else {
        return Err(ErroCompanionFfi::QuadroInvalido);
    };
    if id_resp != upload_id
        || indice_resp != indice
        || total_chunks == 0
        || total_chunks > MAX_BYTES_ARQUIVO_COMPANION.div_ceil(TAMANHO_CHUNK_COMPANION)
        || proximo_indice > total_chunks
    {
        return Err(ErroCompanionFfi::QuadroInvalido);
    }
    Ok(UploadAnexoChunkAck {
        upload_id: id_resp,
        indice: indice_resp,
        proximo_indice,
        total_chunks,
    })
}

#[derive(Deserialize)]
struct RespFinalizar {
    #[serde(default)]
    upload_id: Option<String>,
    #[serde(default)]
    nome: Option<String>,
    #[serde(default)]
    anexo_tipo: Option<String>,
    #[serde(default)]
    mime: Option<String>,
    #[serde(default)]
    tamanho_bytes: Option<u64>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    expira_em: Option<i64>,
}

pub(crate) async fn finalizar(
    canal: &CanalUrgente,
    upload_id: &str,
    geracao_esperada: u64,
) -> Result<UploadAnexoFinalizado, ErroCompanionFfi> {
    if !id_upload_valido(upload_id) {
        return Err(ErroCompanionFfi::UploadInvalido);
    }
    let request_uuid = Uuid::new_v4().to_string();
    let pedido = json!({
        "tipo": "conversa_upload_finalizar",
        "request_uuid": request_uuid,
        "upload_id": upload_id,
        "geracao_esperada": geracao_esperada,
    });
    let json = canal.pedir_upload(request_uuid, pedido.to_string()).await?;
    let resp: RespFinalizar = interpretar_resposta(&json)?;
    let (
        Some(id_resp),
        Some(nome),
        Some(anexo_tipo),
        Some(tamanho_bytes),
        Some(sha256),
        Some(expira_em),
    ) = (
        resp.upload_id,
        resp.nome,
        resp.anexo_tipo,
        resp.tamanho_bytes,
        resp.sha256,
        resp.expira_em,
    )
    else {
        return Err(ErroCompanionFfi::QuadroInvalido);
    };
    if id_resp != upload_id
        || nome.trim().is_empty()
        || !matches!(anexo_tipo.as_str(), "imagem" | "arquivo")
        || tamanho_bytes == 0
        || tamanho_bytes > MAX_BYTES_ARQUIVO_COMPANION
        || !sha256_valido(&sha256)
    {
        return Err(ErroCompanionFfi::QuadroInvalido);
    }
    Ok(UploadAnexoFinalizado {
        upload_id: id_resp,
        nome,
        anexo_tipo,
        mime: resp.mime,
        tamanho_bytes,
        sha256: sha256.to_ascii_lowercase(),
        expira_em,
    })
}

pub(crate) async fn cancelar(
    canal: &CanalUrgente,
    upload_id: &str,
) -> Result<(), ErroCompanionFfi> {
    if !id_upload_valido(upload_id) {
        return Err(ErroCompanionFfi::UploadInvalido);
    }
    let request_uuid = Uuid::new_v4().to_string();
    let pedido = json!({
        "tipo": "conversa_upload_cancelar",
        "request_uuid": request_uuid,
        "upload_id": upload_id,
    });
    let json = canal.pedir_upload(request_uuid, pedido.to_string()).await?;
    interpretar::<Recusa>(&json)?.exigir_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canal_urgente::apoio_teste::{
        abrir_par_tcp, enviar_json_servidor, ler_json_cliente,
    };
    use serde_json::Value;
    use tokio::net::TcpStream;
    use tokio::task::JoinHandle;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    /// Servidor de mentira: lê um pedido, responde `resposta(&pedido)` com o `request_uuid` do
    /// pedido e devolve o socket (mantido aberto) e o pedido para conferência.
    fn servir(
        mut servidor: TcpStream,
        resposta: impl FnOnce(&Value) -> Value + Send + 'static,
    ) -> JoinHandle<(TcpStream, Value)> {
        tokio::spawn(async move {
            let pedido = ler_json_cliente(&mut servidor).await;
            let mut resp = resposta(&pedido);
            resp["request_uuid"] = pedido["request_uuid"].clone();
            enviar_json_servidor(&mut servidor, &resp).await;
            (servidor, pedido)
        })
    }

    fn resp_iniciar_ok(total: u64, proximo: u64) -> Value {
        json!({
            "tipo": "conversa_upload_iniciar_resp", "ok": true, "upload_id": ID,
            "tamanho_chunk": TAMANHO_CHUNK_COMPANION, "total_chunks": total,
            "proximo_indice": proximo, "expira_em": 1_900_000_000
        })
    }

    async fn iniciar_padrao(
        canal: &CanalUrgente,
        tamanho: u64,
    ) -> Result<UploadAnexoIniciado, ErroCompanionFfi> {
        iniciar(
            canal,
            "ws-1",
            "conv-1",
            7,
            "foto.jpg",
            Some("image/jpeg"),
            tamanho,
            SHA,
        )
        .await
    }

    fn recusado(e: Result<impl std::fmt::Debug, ErroCompanionFfi>) -> String {
        match e {
            Err(ErroCompanionFfi::UploadRecusado(t)) => t,
            outro => panic!("esperava UploadRecusado, veio {outro:?}"),
        }
    }

    #[tokio::test]
    async fn iniciar_monta_quadro_exato_e_interpreta_resposta() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| resp_iniciar_ok(3, 1));
        let tamanho = 2 * TAMANHO_CHUNK_COMPANION + 10;
        let r = iniciar(
            &canal,
            "ws-1",
            "conv-1",
            7,
            "foto.jpg",
            Some("image/jpeg"),
            tamanho,
            &SHA.to_ascii_uppercase(),
        )
        .await
        .unwrap();
        let (_s, pedido) = srv.await.unwrap();
        assert_eq!(pedido["tipo"], "conversa_upload_iniciar");
        assert!(Uuid::parse_str(pedido["request_uuid"].as_str().unwrap()).is_ok());
        assert_eq!(pedido["bancada_id"], "ws-1");
        assert_eq!(pedido["conversa_uuid"], "conv-1");
        assert_eq!(pedido["geracao_esperada"], 7);
        assert_eq!(pedido["nome"], "foto.jpg");
        assert_eq!(pedido["mime"], "image/jpeg");
        assert_eq!(pedido["tamanho_bytes"], tamanho);
        assert_eq!(pedido["sha256"], SHA, "o hash vai em minúsculas");
        assert_eq!(pedido["tamanho_chunk"], 524_288);
        assert_eq!(
            r,
            UploadAnexoIniciado {
                upload_id: ID.into(),
                tamanho_chunk: 524_288,
                total_chunks: 3,
                proximo_indice: 1,
                expira_em: 1_900_000_000
            }
        );
        tarefa.abort();
    }

    #[tokio::test]
    async fn iniciar_sem_mime_envia_null() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| resp_iniciar_ok(1, 0));
        iniciar(&canal, "ws-1", "conv-1", 1, "a.bin", None, 10, SHA)
            .await
            .unwrap();
        let (_s, pedido) = srv.await.unwrap();
        assert!(pedido["mime"].is_null());
        tarefa.abort();
    }

    #[tokio::test]
    async fn iniciar_rejeita_entrada_invalida_sem_tocar_na_rede() {
        let (canal, tarefa, _servidor) = abrir_par_tcp().await;
        let c = &canal;
        let casos = [
            iniciar(c, "ws", "cv", 1, "a", None, 0, SHA).await,
            iniciar(
                c,
                "ws",
                "cv",
                1,
                "a",
                None,
                MAX_BYTES_ARQUIVO_COMPANION + 1,
                SHA,
            )
            .await,
            iniciar(c, "ws", "cv", 1, "a", None, 10, &SHA[..63]).await,
            iniciar(c, "ws", "cv", 1, "a", None, 10, &format!("{}g", &SHA[..63])).await,
            iniciar(c, "ws", "cv", 1, "   ", None, 10, SHA).await,
            iniciar(c, "ws", "cv", 1, "", None, 10, SHA).await,
            iniciar(c, "", "cv", 1, "a", None, 10, SHA).await,
            iniciar(c, "ws", "", 1, "a", None, 10, SHA).await,
        ];
        for caso in casos {
            assert_eq!(caso.unwrap_err(), ErroCompanionFfi::UploadInvalido);
        }
        // Os limites exatos são aceitos (a validação local passa; o PC é quem responde).
        let srv = servir(_servidor, |_| resp_iniciar_ok(128, 0));
        assert!(iniciar_padrao(c, MAX_BYTES_ARQUIVO_COMPANION).await.is_ok());
        srv.await.unwrap();
        tarefa.abort();
    }

    #[tokio::test]
    async fn iniciar_rejeita_respostas_incoerentes() {
        let ruins: Vec<(&str, Value)> = vec![
            ("upload_id curto", json!({"upload_id": "abc"})),
            ("upload_id não hex", json!({"upload_id": "z".repeat(32)})),
            ("total_chunks zero", json!({"total_chunks": 0})),
            ("total_chunks != ceil", json!({"total_chunks": 5})),
            ("tamanho_chunk diferente", json!({"tamanho_chunk": 1024})),
            ("proximo além do total", json!({"proximo_indice": 4})),
            ("sem expira_em", json!({"expira_em": null})),
            ("sem upload_id", json!({"upload_id": null})),
        ];
        for (rotulo, remendo) in ruins {
            let (canal, tarefa, servidor) = abrir_par_tcp().await;
            let srv = servir(servidor, move |_| {
                let mut r = resp_iniciar_ok(3, 0);
                for (k, v) in remendo.as_object().unwrap() {
                    r[k] = v.clone();
                }
                r
            });
            let r = iniciar_padrao(&canal, 2 * TAMANHO_CHUNK_COMPANION + 10).await;
            assert_eq!(r, Err(ErroCompanionFfi::QuadroInvalido), "caso: {rotulo}");
            srv.await.unwrap();
            tarefa.abort();
        }
    }

    #[tokio::test]
    async fn iniciar_propaga_codigo_e_erro_do_servidor() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| {
            json!({"tipo": "conversa_upload_iniciar_resp", "ok": false,
                   "erro": "O arquivo passa do limite de 64 MiB.", "codigo": "arquivo_grande"})
        });
        let t = recusado(iniciar_padrao(&canal, 10).await);
        srv.await.unwrap();
        assert_eq!(t, "arquivo_grande: O arquivo passa do limite de 64 MiB.");
        tarefa.abort();
    }

    #[tokio::test]
    async fn recusa_sem_codigo_nem_erro_usa_padroes_legiveis() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(
            servidor,
            |_| json!({"tipo": "conversa_upload_cancelar_resp", "ok": false}),
        );
        let t = recusado(cancelar(&canal, ID).await);
        srv.await.unwrap();
        assert_eq!(t, "upload_recusado: o PC recusou o upload");
        tarefa.abort();
    }

    #[tokio::test]
    async fn chunk_calcula_sha256_e_base64_e_confere_ack() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |p| {
            json!({"tipo": "conversa_upload_chunk_resp", "ok": true, "upload_id": ID,
                   "indice": p["indice"], "proximo_indice": 3, "total_chunks": 4})
        });
        let dados = b"conteudo do chunk".to_vec();
        let ack = enviar_chunk(&canal, ID, 2, &dados).await.unwrap();
        let (_s, pedido) = srv.await.unwrap();
        assert_eq!(pedido["tipo"], "conversa_upload_chunk");
        assert_eq!(pedido["upload_id"], ID);
        assert_eq!(pedido["indice"], 2);
        // sha256("conteudo do chunk") e base64 conferidos de forma independente.
        assert_eq!(
            pedido["sha256_chunk"],
            format!("{:x}", Sha256::digest(&dados))
        );
        assert_eq!(pedido["sha256_chunk"].as_str().unwrap().len(), 64);
        assert_eq!(
            pedido["sha256_chunk"],
            pedido["sha256_chunk"].as_str().unwrap().to_lowercase()
        );
        assert_eq!(pedido["dados_b64"], "Y29udGV1ZG8gZG8gY2h1bms=");
        assert_eq!(
            ack,
            UploadAnexoChunkAck {
                upload_id: ID.into(),
                indice: 2,
                proximo_indice: 3,
                total_chunks: 4
            }
        );
        tarefa.abort();
    }

    #[tokio::test]
    async fn chunk_cheio_de_512_kib_cabe_no_frame() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |p| {
            json!({"tipo": "conversa_upload_chunk_resp", "ok": true, "upload_id": ID,
                   "indice": p["indice"], "proximo_indice": 1, "total_chunks": 1})
        });
        let dados = vec![0xA5u8; TAMANHO_CHUNK_COMPANION as usize];
        enviar_chunk(&canal, ID, 0, &dados).await.unwrap();
        let (_s, pedido) = srv.await.unwrap();
        let recebido = STANDARD
            .decode(pedido["dados_b64"].as_str().unwrap())
            .unwrap();
        assert_eq!(recebido, dados);
        assert!(pedido.to_string().len() < LIMITE_FRAME_PADRAO);
        tarefa.abort();
    }

    #[tokio::test]
    async fn chunk_rejeita_entrada_invalida() {
        let (canal, tarefa, _servidor) = abrir_par_tcp().await;
        let grande = vec![1u8; TAMANHO_CHUNK_COMPANION as usize + 1];
        for r in [
            enviar_chunk(&canal, ID, 0, &[]).await,
            enviar_chunk(&canal, ID, 0, &grande).await,
            enviar_chunk(&canal, "curto", 0, b"x").await,
            enviar_chunk(&canal, &"g".repeat(32), 0, b"x").await,
        ] {
            assert_eq!(r.unwrap_err(), ErroCompanionFfi::UploadInvalido);
        }
        tarefa.abort();
    }

    #[tokio::test]
    async fn chunk_rejeita_ack_com_indice_ou_upload_trocado() {
        let ruins: Vec<(&str, Value)> = vec![
            ("indice diferente", json!({"indice": 9})),
            ("upload_id diferente", json!({"upload_id": "f".repeat(32)})),
            (
                "proximo além do total",
                json!({"proximo_indice": 5, "total_chunks": 4}),
            ),
            (
                "total zero",
                json!({"total_chunks": 0, "proximo_indice": 0}),
            ),
            ("sem proximo_indice", json!({"proximo_indice": null})),
            ("sem indice", json!({"indice": null})),
        ];
        for (rotulo, remendo) in ruins {
            let (canal, tarefa, servidor) = abrir_par_tcp().await;
            let srv = servir(servidor, move |_| {
                let mut r = json!({"tipo": "conversa_upload_chunk_resp", "ok": true,
                    "upload_id": ID, "indice": 1, "proximo_indice": 2, "total_chunks": 4});
                for (k, v) in remendo.as_object().unwrap() {
                    r[k] = v.clone();
                }
                r
            });
            let r = enviar_chunk(&canal, ID, 1, b"abc").await;
            assert_eq!(r, Err(ErroCompanionFfi::QuadroInvalido), "caso: {rotulo}");
            srv.await.unwrap();
            tarefa.abort();
        }
    }

    #[tokio::test]
    async fn chunk_propaga_codigo_e_erro_do_servidor() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| {
            json!({"tipo": "conversa_upload_chunk_resp", "ok": false,
                   "erro": "sha_chunk_divergente: O hash do chunk não confere.", "codigo": "sha_chunk_divergente"})
        });
        let t = recusado(enviar_chunk(&canal, ID, 0, b"abc").await);
        srv.await.unwrap();
        assert_eq!(t, "sha_chunk_divergente: O hash do chunk não confere.");
        tarefa.abort();
    }

    fn resp_finalizar_ok() -> Value {
        json!({"tipo": "conversa_upload_finalizar_resp", "ok": true, "upload_id": ID,
               "nome": "foto.jpg", "anexo_tipo": "imagem", "mime": "image/jpeg",
               "tamanho_bytes": 1234, "sha256": SHA.to_ascii_uppercase(), "expira_em": 1_900_000_000})
    }

    #[tokio::test]
    async fn finalizar_monta_quadro_e_interpreta_resposta() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| resp_finalizar_ok());
        let r = finalizar(&canal, ID, 7).await.unwrap();
        let (_s, pedido) = srv.await.unwrap();
        assert_eq!(pedido["tipo"], "conversa_upload_finalizar");
        assert_eq!(pedido["upload_id"], ID);
        assert_eq!(pedido["geracao_esperada"], 7);
        assert_eq!(
            r,
            UploadAnexoFinalizado {
                upload_id: ID.into(),
                nome: "foto.jpg".into(),
                anexo_tipo: "imagem".into(),
                mime: Some("image/jpeg".into()),
                tamanho_bytes: 1234,
                sha256: SHA.into(),
                expira_em: 1_900_000_000,
            }
        );
        tarefa.abort();
    }

    #[tokio::test]
    async fn finalizar_aceita_arquivo_sem_mime_e_rejeita_respostas_incompletas() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| {
            let mut r = resp_finalizar_ok();
            r["anexo_tipo"] = json!("arquivo");
            r.as_object_mut().unwrap().remove("mime");
            r
        });
        let r = finalizar(&canal, ID, 1).await.unwrap();
        srv.await.unwrap();
        assert_eq!((r.anexo_tipo.as_str(), r.mime), ("arquivo", None));
        tarefa.abort();

        let ruins: Vec<(&str, Value)> = vec![
            ("sem nome", json!({"nome": null})),
            ("nome vazio", json!({"nome": " "})),
            ("sem anexo_tipo", json!({"anexo_tipo": null})),
            ("anexo_tipo desconhecido", json!({"anexo_tipo": "video"})),
            ("sem sha256", json!({"sha256": null})),
            ("sha256 curto", json!({"sha256": "abc"})),
            ("sem upload_id", json!({"upload_id": null})),
            ("upload_id trocado", json!({"upload_id": "f".repeat(32)})),
            ("tamanho zero", json!({"tamanho_bytes": 0})),
            ("sem expira_em", json!({"expira_em": null})),
        ];
        for (rotulo, remendo) in ruins {
            let (canal, tarefa, servidor) = abrir_par_tcp().await;
            let srv = servir(servidor, move |_| {
                let mut r = resp_finalizar_ok();
                for (k, v) in remendo.as_object().unwrap() {
                    r[k] = v.clone();
                }
                r
            });
            let r = finalizar(&canal, ID, 1).await;
            assert_eq!(r, Err(ErroCompanionFfi::QuadroInvalido), "caso: {rotulo}");
            srv.await.unwrap();
            tarefa.abort();
        }
    }

    #[tokio::test]
    async fn finalizar_propaga_recusa_mesmo_sem_campos_do_sucesso() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| {
            json!({"tipo": "conversa_upload_finalizar_resp", "ok": false,
                   "erro": "A conversa mudou de geração.", "codigo": "geracao_divergente"})
        });
        let t = recusado(finalizar(&canal, ID, 3).await);
        srv.await.unwrap();
        assert_eq!(t, "geracao_divergente: A conversa mudou de geração.");
        tarefa.abort();
    }

    #[tokio::test]
    async fn finalizar_e_cancelar_rejeitam_upload_id_invalido() {
        let (canal, tarefa, _servidor) = abrir_par_tcp().await;
        for id in ["", "abc", &"0".repeat(31), &"0".repeat(33), &"x".repeat(32), &"A".repeat(32)] {
            assert_eq!(
                finalizar(&canal, id, 1).await.unwrap_err(),
                ErroCompanionFfi::UploadInvalido
            );
            assert_eq!(
                cancelar(&canal, id).await.unwrap_err(),
                ErroCompanionFfi::UploadInvalido
            );
        }
        tarefa.abort();
    }

    #[tokio::test]
    async fn cancelar_monta_quadro_e_confere_ok() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(
            servidor,
            |_| json!({"tipo": "conversa_upload_cancelar_resp", "ok": true}),
        );
        cancelar(&canal, ID).await.unwrap();
        let (_s, pedido) = srv.await.unwrap();
        assert_eq!(pedido["tipo"], "conversa_upload_cancelar");
        assert_eq!(pedido["upload_id"], ID);
        assert!(pedido["request_uuid"].is_string());
        tarefa.abort();

        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let srv = servir(servidor, |_| {
            json!({"tipo": "conversa_upload_cancelar_resp", "ok": false,
                   "erro": "Upload inexistente.", "codigo": "upload_invalido"})
        });
        let t = recusado(cancelar(&canal, ID).await);
        srv.await.unwrap();
        assert_eq!(t, "upload_invalido: Upload inexistente.");
        tarefa.abort();
    }

    #[tokio::test]
    async fn fluxo_completo_envia_arquivo_em_chunks_e_remonta_no_servidor() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;
        let arquivo: Vec<u8> = (0..(TAMANHO_CHUNK_COMPANION as usize + 777))
            .map(|i| (i % 251) as u8)
            .collect();
        let sha = sha256_hex(&arquivo);
        let tamanho = arquivo.len() as u64;
        let esperado = arquivo.clone();
        let srv = tokio::spawn(async move {
            let mut montado = Vec::new();
            loop {
                let p = ler_json_cliente(&mut servidor).await;
                let resp = match p["tipo"].as_str().unwrap() {
                    "conversa_upload_iniciar" => resp_iniciar_ok(2, 0),
                    "conversa_upload_chunk" => {
                        let d = STANDARD.decode(p["dados_b64"].as_str().unwrap()).unwrap();
                        assert_eq!(p["sha256_chunk"], sha256_hex(&d));
                        montado.extend_from_slice(&d);
                        let i = p["indice"].as_u64().unwrap();
                        json!({"tipo": "conversa_upload_chunk_resp", "ok": true, "upload_id": ID,
                               "indice": i, "proximo_indice": i + 1, "total_chunks": 2})
                    }
                    "conversa_upload_finalizar" => {
                        let mut r = resp_finalizar_ok();
                        r["tamanho_bytes"] = json!(montado.len());
                        r["sha256"] = json!(sha256_hex(&montado));
                        r
                    }
                    outro => panic!("quadro inesperado {outro}"),
                };
                let fim = resp["tipo"] == "conversa_upload_finalizar_resp";
                let mut resp = resp;
                resp["request_uuid"] = p["request_uuid"].clone();
                enviar_json_servidor(&mut servidor, &resp).await;
                if fim {
                    return montado;
                }
            }
        });
        let ini = iniciar(&canal, "ws", "cv", 1, "x.bin", None, tamanho, &sha)
            .await
            .unwrap();
        for (i, parte) in arquivo.chunks(ini.tamanho_chunk as usize).enumerate() {
            let ack = enviar_chunk(&canal, &ini.upload_id, i as u64, parte)
                .await
                .unwrap();
            assert_eq!(ack.proximo_indice, i as u64 + 1);
        }
        let fin = finalizar(&canal, &ini.upload_id, 1).await.unwrap();
        assert_eq!(fin.sha256, sha);
        assert_eq!(fin.tamanho_bytes, tamanho);
        assert_eq!(srv.await.unwrap(), esperado);
        tarefa.abort();
    }

    #[tokio::test]
    async fn resposta_nao_json_ou_truncada_vira_quadro_invalido() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;
        let srv = tokio::spawn(async move {
            let p = ler_json_cliente(&mut servidor).await;
            // Sem `ok`: o parse da recusa falha.
            let resp =
                json!({"tipo": "conversa_upload_cancelar_resp", "request_uuid": p["request_uuid"]});
            enviar_json_servidor(&mut servidor, &resp).await;
            servidor
        });
        assert_eq!(
            cancelar(&canal, ID).await.unwrap_err(),
            ErroCompanionFfi::QuadroInvalido
        );
        srv.await.unwrap();
        tarefa.abort();
    }
}
