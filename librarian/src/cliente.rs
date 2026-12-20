//! Cliente do protocolo do Librarian: usado pelos `par`es (ingestão e testemunha, por mTLS) e
//! pelo PC virgem no restore do zero (autenticado pela raiz da Chave de Recuperação).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use atelier_core::rede::log_dispositivos::{EstadoConfianca, EventoLogDispositivos};
use atelier_core::rede::semente::{MaterialRaiz, verificar_assinatura_ed25519};
use atelier_core::rede::transporte::{
    IdentidadeTransporte, LIMITE_FRAME_CONTROLE, OpcoesTransporte, ValidadorConexao, configurar_cliente_tls,
    conectar_canal_rede, escrever_json, extrair_exporter_cliente, ler_frame, ler_json,
};
use atelier_core::rede::vigencia::verificar_atestado;
use atelier_core::rede::{
    AtestadoVigencia, CabecaLog, CanalTransporte, EnvelopeChave, ErroRede, PapelDispositivo, ResRede,
};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream as ClientTlsStream;

use crate::protocolo::{
    ALPN_RESTORE, AposentadoInfo, EscopoInfo, LIMITE_FRAME, MAX_PARTE_APOSENTADO, Mensagem, ObjetoIngestao,
    ObjetoServido, RestoreAuth, RestoreAuthServidor, mensagem_restore_cliente, mensagem_restore_servidor,
};

const PAGINA: u32 = 200;
/// Teto defensivo de páginas por laço de paginação (evita laço infinito contra servidor malicioso).
const MAX_PAGINAS: usize = 10_000;
/// Teto defensivo de fatias por aposentado (8 GiB / 1 MiB + folga).
const MAX_FATIAS_APOSENTADO: usize = 16_384;

/// Validador do lado cliente: confere o atestado do Librarian contra o estado de confiança
/// que o próprio `par` já conhece (log assinado).
pub struct ValidadorPorEstado {
    pub estado: Arc<EstadoConfianca>,
    pub dono_id: String,
}

impl ValidadorConexao for ValidadorPorEstado {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()> {
        if atestado.device_pub != *device_pub {
            return Err(ErroRede::NaoAutorizado("device_pub diverge do atestado".into()));
        }
        let agora = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        verificar_atestado(atestado, &self.estado, &self.dono_id, &self.estado.raiz_pub, agora)
    }
}

/// Sessão sobre um stream já autenticado (mTLS da rede ou restore).
pub struct SessaoLibrarian<S> {
    stream: S,
}

/// Tudo que o restore baixa do Librarian (ainda cifrado).
#[derive(Debug)]
pub struct PacoteRestore {
    pub dono_id: String,
    pub cabeca_log: CabecaLog,
    pub eventos_log: Vec<EventoLogDispositivos>,
    /// Envelopes opacos endereçados a `R_pub`.
    pub envelopes: Vec<EnvelopeChave>,
    pub escopos: Vec<EscopoInfo>,
    pub objetos: BTreeMap<String, Vec<ObjetoServido>>,
    pub chunks: Vec<([u8; 32], Vec<u8>)>,
    pub aposentados: Vec<(AposentadoInfo, Vec<u8>)>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> SessaoLibrarian<S> {
    pub fn nova(stream: S) -> Self {
        Self { stream }
    }

    /// Envia um pedido e devolve a resposta **sem** tratar `Erro` (útil para ver recusas).
    pub async fn requisitar_bruto(&mut self, pedido: &Mensagem) -> ResRede<Mensagem> {
        escrever_json(&mut self.stream, pedido, LIMITE_FRAME).await?;
        let bytes = ler_frame(&mut self.stream, LIMITE_FRAME).await?;
        serde_json::from_slice(&bytes).map_err(|e| ErroRede::FormatoInvalido(format!("resposta inválida: {e}")))
    }

    /// Envia um pedido; `Mensagem::Erro` vira `Err`.
    pub async fn requisitar(&mut self, pedido: &Mensagem) -> ResRede<Mensagem> {
        match self.requisitar_bruto(pedido).await? {
            Mensagem::Erro { codigo, mensagem } => Err(match codigo.as_str() {
                "nao_autorizado" => ErroRede::NaoAutorizado(mensagem),
                "assinatura_invalida" => ErroRede::AssinaturaInvalida(mensagem),
                "vigencia_invalida" => ErroRede::VigenciaInvalida(mensagem),
                "conflito_log" => ErroRede::ConflitoLog(mensagem),
                "formato_invalido" => ErroRede::FormatoInvalido(mensagem),
                "cripto" => ErroRede::Cripto(mensagem),
                _ => ErroRede::Invalido(format!("{codigo}: {mensagem}")),
            }),
            outra => Ok(outra),
        }
    }

    pub async fn ping(&mut self) -> ResRede<()> {
        match self.requisitar(&Mensagem::Ping).await? {
            Mensagem::Pong => Ok(()),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada ao Ping".into())),
        }
    }

    /// Anexa eventos ao log do Librarian. Retorna `(novos, duplicados, cabeça)`.
    pub async fn anexar_log(&mut self, eventos: Vec<EventoLogDispositivos>) -> ResRede<(u32, u32, CabecaLog)> {
        match self.requisitar(&Mensagem::LogAnexar { eventos }).await? {
            Mensagem::LogAnexado { novos, duplicados, cabeca } => Ok((novos, duplicados, cabeca)),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a LogAnexar".into())),
        }
    }

    /// Envia envelopes opacos. Retorna `(novos, duplicados)`.
    pub async fn enviar_envelopes(&mut self, envelopes: Vec<EnvelopeChave>) -> ResRede<(u32, u32)> {
        match self.requisitar(&Mensagem::EnvelopePut { envelopes }).await? {
            Mensagem::EnvelopesGravados { novos, duplicados } => Ok((novos, duplicados)),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a EnvelopePut".into())),
        }
    }

    /// Envia objetos cifrados. Retorna `(gravados, duplicados, obsoletos, compactados)`.
    pub async fn enviar_objetos(&mut self, objetos: Vec<ObjetoIngestao>) -> ResRede<(u32, u32, u32, u32)> {
        match self.requisitar(&Mensagem::ObjetoPut { objetos }).await? {
            Mensagem::ObjetosGravados { gravados, duplicados, obsoletos, compactados } => {
                Ok((gravados, duplicados, obsoletos, compactados))
            }
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a ObjetoPut".into())),
        }
    }

    /// Envia um chunk cifrado; `true` se era novo no namespace.
    pub async fn enviar_chunk(&mut self, chunk_hash: [u8; 32], blob: Vec<u8>) -> ResRede<bool> {
        match self.requisitar(&Mensagem::ChunkPut { chunk_hash, blob }).await? {
            Mensagem::ChunkGravado { novo } => Ok(novo),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a ChunkPut".into())),
        }
    }

    /// Envia um `aposentado.zip` **já cifrado** em fatias de 1 MiB (com `BLAKE3` na última).
    pub async fn enviar_aposentado(&mut self, id: &str, cifrado: &[u8]) -> ResRede<()> {
        let hash = *blake3::hash(cifrado).as_bytes();
        // Idempotência: se o Librarian já tem este aposentado, só confere que é o mesmo conteúdo.
        if let Mensagem::AposentadosListaResposta { itens } = self.requisitar(&Mensagem::AposentadosLista).await? {
            if let Some(existente) = itens.iter().find(|i| i.id == id) {
                return if existente.hash_blake3 == hash {
                    Ok(())
                } else {
                    Err(ErroRede::Invalido(format!("aposentado '{id}' já existe com outro conteúdo")))
                };
            }
        }
        let mut offset = 0usize;
        loop {
            let fim = (offset + MAX_PARTE_APOSENTADO).min(cifrado.len());
            let ultima = fim == cifrado.len();
            let resp = self
                .requisitar(&Mensagem::AposentadoParte {
                    id: id.to_string(),
                    offset: offset as u64,
                    dados: cifrado[offset..fim].to_vec(),
                    final_hash: ultima.then_some(hash),
                })
                .await?;
            match resp {
                Mensagem::AposentadoProgresso { concluido, .. } if concluido == ultima => {}
                _ => return Err(ErroRede::FormatoInvalido("progresso inesperado do aposentado".into())),
            }
            if ultima {
                return Ok(());
            }
            offset = fim;
        }
    }

    /// Pede a um Librarian com vigência ativa que testemunhe a renovação de `atestado`.
    pub async fn pedir_testemunha(&mut self, atestado: AtestadoVigencia) -> ResRede<AtestadoVigencia> {
        match self.requisitar(&Mensagem::TestemunhaPedido { atestado }).await? {
            Mensagem::TestemunhaResposta { atestado } => Ok(atestado),
            _ => Err(ErroRede::FormatoInvalido("resposta inesperada a TestemunhaPedido".into())),
        }
    }

    /// Baixa o log inteiro (paginado), exigindo progresso estrito e teto de páginas.
    pub async fn baixar_log(&mut self) -> ResRede<Vec<EventoLogDispositivos>> {
        let mut todos = Vec::new();
        let mut paginas = 0usize;
        let mut apos = 0i64;
        loop {
            paginas += 1;
            if paginas > MAX_PAGINAS {
                return Err(ErroRede::FormatoInvalido("teto de páginas excedido ao baixar log".into()));
            }
            match self.requisitar(&Mensagem::LogPagina { apos_seq: apos, limite: PAGINA }).await? {
                Mensagem::LogPaginaResposta { eventos, mais } => {
                    let ultimo_seq = eventos.last().map(|e| e.seq);
                    if let Some(seq) = ultimo_seq {
                        if seq <= apos {
                            return Err(ErroRede::FormatoInvalido(
                                "servidor não avançou paginação do log".into(),
                            ));
                        }
                        apos = seq;
                    } else if mais {
                        return Err(ErroRede::FormatoInvalido(
                            "página vazia do log com indicador mais=true".into(),
                        ));
                    }
                    todos.extend(eventos);
                    if !mais {
                        return Ok(todos);
                    }
                }
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a LogPagina".into())),
            }
        }
    }

    /// Baixa o estado cifrado completo (log, envelopes de `R_pub`, objetos, chunks, aposentados).
    /// Só vale numa sessão de restore (que é onde o servidor serve os envelopes de `R_pub`).
    pub async fn baixar_tudo(&mut self, r_pub: [u8; 32]) -> ResRede<PacoteRestore> {
        let Mensagem::RestoreResposta { dono_id, cabeca_log, escopos, aposentados, .. } =
            self.requisitar(&Mensagem::RestorePedido { r_pub }).await?
        else {
            return Err(ErroRede::FormatoInvalido("resposta inesperada a RestorePedido".into()));
        };
        let eventos_log = self.baixar_log().await?;

        let mut envelopes = Vec::new();
        let mut apos_id = 0i64;
        let mut paginas = 0usize;
        loop {
            paginas += 1;
            if paginas > MAX_PAGINAS {
                return Err(ErroRede::FormatoInvalido("teto de páginas excedido em EnvelopesPagina".into()));
            }
            match self
                .requisitar(&Mensagem::EnvelopesPagina { destinatario_pub: Some(r_pub), apos_id, limite: PAGINA })
                .await?
            {
                Mensagem::EnvelopesPaginaResposta { envelopes: lote, proximo_id, mais } => {
                    envelopes.extend(lote);
                    if !mais {
                        break;
                    }
                    if proximo_id <= apos_id {
                        return Err(ErroRede::FormatoInvalido(
                            "servidor não avançou paginação de envelopes".into(),
                        ));
                    }
                    apos_id = proximo_id;
                }
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a EnvelopesPagina".into())),
            }
        }

        let mut objetos: BTreeMap<String, Vec<ObjetoServido>> = BTreeMap::new();
        for escopo in &escopos {
            let mut apos_id = 0i64;
            let mut paginas = 0usize;
            let destino = objetos.entry(escopo.escopo_id.clone()).or_default();
            loop {
                paginas += 1;
                if paginas > MAX_PAGINAS {
                    return Err(ErroRede::FormatoInvalido("teto de páginas excedido em ObjetosPagina".into()));
                }
                match self
                    .requisitar(&Mensagem::ObjetosPagina { escopo_id: escopo.escopo_id.clone(), apos_id, limite: PAGINA })
                    .await?
                {
                    Mensagem::ObjetosPaginaResposta { objetos: lote, proximo_id, mais } => {
                        destino.extend(lote);
                        if !mais {
                            break;
                        }
                        if proximo_id <= apos_id {
                            return Err(ErroRede::FormatoInvalido(
                                "servidor não avançou paginação de objetos".into(),
                            ));
                        }
                        apos_id = proximo_id;
                    }
                    _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a ObjetosPagina".into())),
                }
            }
        }

        let mut chunks = Vec::new();
        let mut apos_id = 0i64;
        let mut paginas = 0usize;
        loop {
            paginas += 1;
            if paginas > MAX_PAGINAS {
                return Err(ErroRede::FormatoInvalido("teto de páginas excedido em ChunksPagina".into()));
            }
            let (hashes, proximo_id, mais) = match self.requisitar(&Mensagem::ChunksPagina { apos_id, limite: PAGINA }).await? {
                Mensagem::ChunksPaginaResposta { hashes, proximo_id, mais } => (hashes, proximo_id, mais),
                _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a ChunksPagina".into())),
            };
            for h in hashes {
                match self.requisitar(&Mensagem::ChunkLer { chunk_hash: h }).await? {
                    Mensagem::ChunkResposta { blob: Some(b) } => chunks.push((h, b)),
                    _ => return Err(ErroRede::FormatoInvalido("chunk listado mas ausente".into())),
                }
            }
            if !mais {
                break;
            }
            if proximo_id <= apos_id {
                return Err(ErroRede::FormatoInvalido(
                    "servidor não avançou paginação de chunks".into(),
                ));
            }
            apos_id = proximo_id;
        }

        let mut baixados = Vec::new();
        for info in aposentados {
            let mut dados = Vec::new();
            let mut fatias = 0usize;
            loop {
                fatias += 1;
                if fatias > MAX_FATIAS_APOSENTADO {
                    return Err(ErroRede::FormatoInvalido(format!(
                        "teto de fatias excedido ao baixar aposentado '{}'",
                        info.id
                    )));
                }
                match self
                    .requisitar(&Mensagem::AposentadoLer {
                        id: info.id.clone(),
                        offset: dados.len() as u64,
                        max: MAX_PARTE_APOSENTADO as u32,
                    })
                    .await?
                {
                    Mensagem::AposentadoLeitura { dados: parte, fim, .. } => {
                        if !fim && parte.is_empty() {
                            return Err(ErroRede::FormatoInvalido(format!(
                                "servidor não avançou leitura do aposentado '{}'",
                                info.id
                            )));
                        }
                        if (dados.len() as u64).saturating_add(parte.len() as u64) > info.tamanho {
                            return Err(ErroRede::FormatoInvalido(format!(
                                "aposentado '{}' excedeu o tamanho anunciado",
                                info.id
                            )));
                        }
                        dados.extend(parte);
                        if fim {
                            break;
                        }
                    }
                    _ => return Err(ErroRede::FormatoInvalido("resposta inesperada a AposentadoLer".into())),
                }
            }
            if *blake3::hash(&dados).as_bytes() != info.hash_blake3 {
                return Err(ErroRede::Cripto(format!("aposentado '{}' veio corrompido", info.id)));
            }
            baixados.push((info, dados));
        }

        Ok(PacoteRestore {
            dono_id,
            cabeca_log,
            eventos_log,
            envelopes,
            escopos,
            objetos,
            chunks,
            aposentados: baixados,
        })
    }
}

/// Conecta por mTLS (`atelier-sync/1`) com prova mútua de `K_rede` + atestados.
pub async fn conectar_rede(
    endereco: SocketAddr,
    identidade: &IdentidadeTransporte,
    validador: &dyn ValidadorConexao,
) -> ResRede<SessaoLibrarian<ClientTlsStream<TcpStream>>> {
    let conn = conectar_canal_rede(endereco, CanalTransporte::Urgente, identidade, validador, OpcoesTransporte::default())
        .await?;
    Ok(SessaoLibrarian::nova(conn.stream))
}

/// Sessão de restore já autenticada (a identidade do servidor ainda precisa ser conferida
/// contra o log com [`SessaoRestore::verificar_servidor`]).
pub struct SessaoRestore {
    pub sessao: SessaoLibrarian<ClientTlsStream<TcpStream>>,
    pub servidor: RestoreAuthServidor,
    exporter: [u8; 32],
}

impl SessaoRestore {
    /// Confere a identidade do Librarian: assinatura sobre o `tls_exporter` + atestado válido
    /// no log (cuja cadeia o cliente já validou a partir da raiz). Só depois disso os
    /// envelopes e o estado baixados merecem confiança.
    pub fn verificar_servidor(&self, estado: &EstadoConfianca, dono_id: &str, agora_secs: i64) -> ResRede<()> {
        let sig: [u8; 64] = self
            .servidor
            .assinatura_exporter
            .as_slice()
            .try_into()
            .map_err(|_| ErroRede::AssinaturaInvalida("assinatura do servidor com tamanho inválido".into()))?;
        verificar_assinatura_ed25519(&self.servidor.device_pub, &mensagem_restore_servidor(&self.exporter), &sig)?;
        let atestado = &self.servidor.atestado;
        if atestado.device_pub != self.servidor.device_pub || atestado.papel != PapelDispositivo::Librarian {
            return Err(ErroRede::NaoAutorizado("o servidor não apresentou um atestado de Librarian".into()));
        }
        verificar_atestado(atestado, estado, dono_id, &estado.raiz_pub, agora_secs)
    }
}

/// Conecta no restore do zero provando posse da raiz derivada da Chave de Recuperação.
pub async fn conectar_restore(endereco: SocketAddr, raiz: &MaterialRaiz) -> ResRede<SessaoRestore> {
    let prazo = Duration::from_secs(5);
    let tcp = tokio::time::timeout(prazo, TcpStream::connect(endereco))
        .await
        .map_err(|_| ErroRede::Timeout(format!("conectar em {endereco}")))?
        .map_err(|e| ErroRede::Transporte(format!("conectar em {endereco}: {e}")))?;
    tcp.set_nodelay(true).ok();
    let cfg = configurar_cliente_tls(ALPN_RESTORE, None)?;
    let mut stream = tokio::time::timeout(
        prazo,
        TlsConnector::from(cfg).connect(ServerName::IpAddress(endereco.ip().into()), tcp),
    )
    .await
    .map_err(|_| ErroRede::Timeout("handshake TLS".into()))?
    .map_err(|e| ErroRede::Transporte(format!("handshake TLS: {e}")))?;
    let exporter = extrair_exporter_cliente(stream.get_ref().1)?;
    let dono_id = raiz.dono_id();
    let auth = RestoreAuth {
        assinatura_raiz: raiz.assinar_com_raiz(&mensagem_restore_cliente(&exporter, &dono_id)).to_vec(),
        dono_id,
    };
    escrever_json(&mut stream, &auth, LIMITE_FRAME_CONTROLE).await?;
    let servidor: RestoreAuthServidor = tokio::time::timeout(prazo, ler_json(&mut stream, LIMITE_FRAME_CONTROLE))
        .await
        .map_err(|_| ErroRede::Timeout("resposta do servidor de restore".into()))??;
    Ok(SessaoRestore {
        sessao: SessaoLibrarian::nova(stream),
        servidor,
        exporter,
    })
}

#[cfg(test)]
mod testes {
    use super::*;
    use atelier_core::rede::transporte::ler_json;

    #[tokio::test]
    async fn paginacao_recusa_servidor_sem_progresso_estrito() {
        let (cli, mut srv) = tokio::io::duplex(64 * 1024);
        let servidor = tokio::spawn(async move {
            let _req: Mensagem = ler_json(&mut srv, LIMITE_FRAME).await.unwrap();
            let resp = Mensagem::LogPaginaResposta {
                eventos: vec![],
                mais: true,
            };
            escrever_json(&mut srv, &resp, LIMITE_FRAME).await.unwrap();
        });
        let mut sessao = SessaoLibrarian::nova(cli);
        let err = sessao.baixar_log().await.unwrap_err();
        assert!(matches!(err, ErroRede::FormatoInvalido(_)), "erro inesperado: {err:?}");
        servidor.await.unwrap();
    }

    #[tokio::test]
    async fn baixar_tudo_recusa_proximo_id_estagnado() {
        let (cli, mut srv) = tokio::io::duplex(64 * 1024);
        let servidor = tokio::spawn(async move {
            let _req: Mensagem = ler_json(&mut srv, LIMITE_FRAME).await.unwrap();
            escrever_json(
                &mut srv,
                &Mensagem::RestoreResposta {
                    dono_id: "aa".repeat(32),
                    cabeca_log: CabecaLog { seq: 0, hash: [0; 32] },
                    envelopes_r_pub: 0,
                    escopos: vec![],
                    chunks_total: 0,
                    aposentados: vec![],
                },
                LIMITE_FRAME,
            )
            .await
            .unwrap();
            // Log vazio
            let _req: Mensagem = ler_json(&mut srv, LIMITE_FRAME).await.unwrap();
            escrever_json(
                &mut srv,
                &Mensagem::LogPaginaResposta { eventos: vec![], mais: false },
                LIMITE_FRAME,
            )
            .await
            .unwrap();
            // Envelopes com proximo_id estagnado e mais=true
            let _req: Mensagem = ler_json(&mut srv, LIMITE_FRAME).await.unwrap();
            escrever_json(
                &mut srv,
                &Mensagem::EnvelopesPaginaResposta {
                    envelopes: vec![],
                    proximo_id: 0,
                    mais: true,
                },
                LIMITE_FRAME,
            )
            .await
            .unwrap();
        });
        let mut sessao = SessaoLibrarian::nova(cli);
        let err = sessao.baixar_tudo([1u8; 32]).await.unwrap_err();
        assert!(matches!(err, ErroRede::FormatoInvalido(_)), "erro inesperado: {err:?}");
        servidor.await.unwrap();
    }
}

