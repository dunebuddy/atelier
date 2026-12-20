//! Servidor do Librarian: escuta mTLS (ALPN `atelier-sync/1`) e restore do zero
//! (ALPN `atelier-restore/1`), aplica o escalonamento *Ingestão > Servir* e despacha o
//! protocolo de [`crate::protocolo`] sobre o namespace do dono.
//!
//! Cada `Locatario` (um dono) tem endpoint próprio: o transporte mTLS apresenta uma identidade
//! (atestado + `K_rede`) por listener.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atelier_core::rede::log_dispositivos::EstadoConfianca;
use atelier_core::rede::semente::verificar_assinatura_ed25519;
use atelier_core::rede::transporte::{
    IdentidadeTransporte, LIMITE_FRAME_CONTROLE, OpcoesTransporte, ValidadorConexao, autenticar_servidor_rede,
    configurar_servidor_tls_com_alpns, escrever_frame, extrair_exporter_servidor, gerar_certificado_anonimo, ler_frame,
    ler_json, escrever_json,
};
use atelier_core::rede::vigencia::verificar_atestado;
use atelier_core::rede::{
    ALPN_REDE, AtestadoVigencia, EstadoDispositivo, ErroRede, PapelDispositivo, ResRede,
};
use ed25519_dalek::Signer;
use rustls::ServerConfig;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::LazyConfigAcceptor;

use crate::armazenamento::{ArmazenamentoLibrarian, ArmazenoDono, ResultadoIngestao};
use crate::escalonador::EscalonadorIo;
use crate::identidade::{IdentidadeLibrarian, Membro};
use crate::protocolo::{
    ALPN_RESTORE, LIMITE_FRAME, Mensagem, RestoreAuth, RestoreAuthServidor, mensagem_restore_cliente,
    mensagem_restore_servidor,
};
use crate::testemunha::testemunhar_renovacao;

/// Conexões simultâneas por listener (proteção de descritores).
const MAX_CONEXOES: usize = 256;
/// Sessão ociosa por mais que isso é encerrada.
const OCIOSIDADE: Duration = Duration::from_secs(300);
/// Prazo do handshake do restore (igual ao da rede: `TIMEOUT_AUTH_SEGS`).
const PRAZO_AUTH: Duration = Duration::from_secs(2);

fn agora_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Quem está do outro lado da sessão.
#[derive(Clone, Copy, Debug)]
enum Quem {
    /// Dispositivo autenticado por mTLS (`K_rede` + atestado).
    Rede { par_pub: [u8; 32] },
    /// Dono autenticado pela raiz da Chave de Recuperação.
    Restore,
}

/// Um dono servido por este Librarian.
pub struct Locatario {
    pub dono_id: String,
    pub store: Arc<ArmazenoDono>,
    pub identidade: Arc<IdentidadeLibrarian>,
    pub membro: Membro,
    transporte: IdentidadeTransporte,
    escalonador: Arc<EscalonadorIo>,
    cfg_tls: Arc<ServerConfig>,
}

/// Validador de pares do lado servidor: confere o atestado contra o log guardado do dono.
pub struct ValidadorLibrarian {
    pub store: Arc<ArmazenoDono>,
    pub dono_id: String,
}

impl ValidadorConexao for ValidadorLibrarian {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()> {
        if atestado.dono_id != self.dono_id {
            return Err(ErroRede::NaoAutorizado("dono_id fora deste namespace (ACL)".into()));
        }
        if atestado.device_pub != *device_pub {
            return Err(ErroRede::NaoAutorizado("device_pub diverge do atestado".into()));
        }
        let estado = self.store.estado_confianca()?;
        if estado.cabeca_log.seq == 0 {
            // Log ainda vazio: só dá para conferir a autoassinatura. A sessão fica restrita a
            // `LogAnexar`, que exige gênese assinada pela raiz do dono.
            let propria = atestado
                .assinaturas
                .iter()
                .find(|s| s.assinante_pub == *device_pub)
                .ok_or_else(|| ErroRede::AssinaturaInvalida("atestado sem a assinatura do próprio dispositivo".into()))?;
            let sig: [u8; 64] = propria
                .assinatura
                .as_slice()
                .try_into()
                .map_err(|_| ErroRede::AssinaturaInvalida("assinatura com tamanho inválido".into()))?;
            return verificar_assinatura_ed25519(device_pub, &atestado.bytes_para_assinar(), &sig);
        }
        verificar_atestado(atestado, &estado, &self.dono_id, &estado.raiz_pub, agora_unix())
    }
}

/// Servidor: reúne armazenamento, escalonador e identidade.
pub struct ServidorLibrarian {
    pub armazenamento: Arc<ArmazenamentoLibrarian>,
    pub escalonador: Arc<EscalonadorIo>,
    pub identidade: Arc<IdentidadeLibrarian>,
}

/// Listener em execução para um dono.
pub struct ListenerAtivo {
    pub dono_id: String,
    pub endereco: SocketAddr,
    tarefa: JoinHandle<()>,
}

impl ListenerAtivo {
    /// Espera o listener encerrar (após o sinal de desligamento).
    pub async fn aguardar(self) {
        let _ = self.tarefa.await;
    }

    pub fn terminou(&self) -> bool {
        self.tarefa.is_finished()
    }
}

impl ServidorLibrarian {
    pub fn novo(
        armazenamento: Arc<ArmazenamentoLibrarian>,
        escalonador: Arc<EscalonadorIo>,
        identidade: Arc<IdentidadeLibrarian>,
    ) -> Self {
        Self {
            armazenamento,
            escalonador,
            identidade,
        }
    }

    /// Abre o listener de um dono em `bind` (porta 0 escolhe uma livre) e atende até `desligar`.
    pub async fn iniciar_locatario(
        &self,
        membro: Membro,
        bind: SocketAddr,
        desligar: watch::Receiver<bool>,
    ) -> ResRede<ListenerAtivo> {
        let store = self.armazenamento.dono(&membro.dono_id)?;
        let transporte = membro.para_transporte(&self.identidade)?;
        let cert = gerar_certificado_anonimo()?;
        let cfg_tls = configurar_servidor_tls_com_alpns(&cert, vec![ALPN_REDE.to_vec(), ALPN_RESTORE.to_vec()])?;
        let loc = Arc::new(Locatario {
            dono_id: membro.dono_id.clone(),
            store,
            identidade: Arc::clone(&self.identidade),
            membro,
            transporte,
            escalonador: Arc::clone(&self.escalonador),
            cfg_tls,
        });
        let listener = TcpListener::bind(bind)
            .await
            .map_err(|e| ErroRede::Transporte(format!("não foi possível escutar em {bind}: {e}")))?;
        let endereco = listener.local_addr()?;
        let dono_id = loc.dono_id.clone();
        let tarefa = tokio::spawn(laco_de_aceite(loc, listener, desligar));
        Ok(ListenerAtivo { dono_id, endereco, tarefa })
    }
}

async fn laco_de_aceite(loc: Arc<Locatario>, listener: TcpListener, mut desligar: watch::Receiver<bool>) {
    let limite = Arc::new(Semaphore::new(MAX_CONEXOES));
    let mut sessoes: JoinSet<()> = JoinSet::new();
    let ativas = Arc::new(AtomicUsize::new(0));
    loop {
        tokio::select! {
            _ = desligar.changed() => {
                if *desligar.borrow() { break; }
            }
            Some(_) = sessoes.join_next(), if !sessoes.is_empty() => {}
            aceito = listener.accept() => {
                let Ok((tcp, _peer)) = aceito else { continue };
                let Ok(permissao) = Arc::clone(&limite).try_acquire_owned() else { continue };
                let loc = Arc::clone(&loc);
                let ativas = Arc::clone(&ativas);
                let parar = desligar.clone();
                sessoes.spawn(async move {
                    ativas.fetch_add(1, Ordering::SeqCst);
                    let _ = atender_conexao(loc, tcp, parar).await;
                    ativas.fetch_sub(1, Ordering::SeqCst);
                    drop(permissao);
                });
            }
        }
    }
    drop(listener);
    // Dá um tempo para as sessões em andamento terminarem a resposta atual.
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        while sessoes.join_next().await.is_some() {}
    })
    .await;
    sessoes.abort_all();
}

async fn atender_conexao(loc: Arc<Locatario>, tcp: TcpStream, desligar: watch::Receiver<bool>) -> ResRede<()> {
    let _ = tcp.set_nodelay(true);
    let prazo = tokio::time::Instant::now() + PRAZO_AUTH;
    let start = tokio::time::timeout_at(
        prazo,
        LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp),
    )
    .await
    .map_err(|_| ErroRede::Timeout("ClientHello TLS".into()))?
    .map_err(|e| ErroRede::Transporte(format!("ClientHello TLS: {e}")))?;
    let oferece = |alpn: &[u8]| {
        start
            .client_hello()
            .alpn()
            .is_some_and(|mut it| it.any(|p| p == alpn))
    };
    if !oferece(ALPN_REDE) && !oferece(ALPN_RESTORE) {
        return Err(ErroRede::NaoAutorizado("ALPN não suportado".into()));
    }
    let tls = tokio::time::timeout_at(prazo, start.into_stream(Arc::clone(&loc.cfg_tls)))
        .await
        .map_err(|_| ErroRede::Timeout("handshake TLS".into()))?
        .map_err(|e| ErroRede::Transporte(format!("handshake TLS: {e}")))?;
    let alpn = tls.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);

    match alpn.as_deref() {
        Some(p) if p == ALPN_REDE => {
            let validador = ValidadorLibrarian {
                store: Arc::clone(&loc.store),
                dono_id: loc.dono_id.clone(),
            };
            let conn = autenticar_servidor_rede(tls, &loc.transporte, &validador, OpcoesTransporte::default()).await?;
            let par_pub = conn.par_pub;
            sessao(loc, conn.stream, Quem::Rede { par_pub }, desligar).await
        }
        Some(p) if p == ALPN_RESTORE => {
            let mut tls = tls;
            let exporter = extrair_exporter_servidor(tls.get_ref().1)?;
            let auth: RestoreAuth = tokio::time::timeout(PRAZO_AUTH, ler_json(&mut tls, LIMITE_FRAME_CONTROLE))
                .await
                .map_err(|_| ErroRede::Timeout("RestoreAuth".into()))??;
            if auth.dono_id != loc.dono_id {
                return Err(ErroRede::NaoAutorizado("dono_id fora deste namespace (ACL)".into()));
            }
            let sig: [u8; 64] = auth
                .assinatura_raiz
                .as_slice()
                .try_into()
                .map_err(|_| ErroRede::AssinaturaInvalida("assinatura da raiz com tamanho inválido".into()))?;
            verificar_assinatura_ed25519(
                &loc.store.raiz_pub(),
                &mensagem_restore_cliente(&exporter, &loc.dono_id),
                &sig,
            )?;
            // Só depois de validar a raiz o Librarian se identifica.
            let resposta = RestoreAuthServidor {
                device_pub: loc.identidade.device_pub(),
                assinatura_exporter: loc
                    .identidade
                    .chave_assinatura()
                    .sign(&mensagem_restore_servidor(&exporter))
                    .to_bytes()
                    .to_vec(),
                atestado: loc.membro.atestado.clone(),
            };
            escrever_json(&mut tls, &resposta, LIMITE_FRAME_CONTROLE).await?;
            sessao(loc, tls, Quem::Restore, desligar).await
        }
        _ => Err(ErroRede::NaoAutorizado("ALPN não suportado".into())),
    }
}

async fn sessao<S>(
    loc: Arc<Locatario>,
    mut stream: S,
    quem: Quem,
    mut desligar: watch::Receiver<bool>,
) -> ResRede<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    let mut r_pub_sessao: Option<[u8; 32]> = None;
    loop {
        // Só a espera pelo próximo pedido é interrompida pelo desligamento: o pedido em
        // andamento sempre termina e recebe a resposta antes de a sessão fechar.
        let bytes = tokio::select! {
            lido = tokio::time::timeout(OCIOSIDADE, ler_frame(&mut stream, LIMITE_FRAME)) => match lido {
                Ok(Ok(b)) => b,
                _ => return Ok(()),
            },
            _ = desligar.wait_for(|parar| *parar) => return Ok(()),
        };
        let resposta = match serde_json::from_slice::<Mensagem>(&bytes) {
            Ok(msg) => {
                if let (Quem::Restore, Mensagem::RestorePedido { r_pub }) = (&quem, &msg) {
                    r_pub_sessao = Some(*r_pub);
                }
                despachar(&loc, quem, r_pub_sessao, msg).await
            }
            Err(e) => Mensagem::erro("formato_invalido", format!("mensagem inválida: {e}")),
        };
        let mut saida = serde_json::to_vec(&resposta)
            .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando resposta: {e}")))?;
        if saida.len() > LIMITE_FRAME {
            saida = serde_json::to_vec(&Mensagem::erro("resposta_grande", "resposta excede o frame; peça página menor"))
                .unwrap_or_default();
        }
        escrever_frame(&mut stream, &saida, LIMITE_FRAME).await?;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClasseIo {
    Nenhuma,
    Ingestao,
    Servir,
}

fn classe_da_mensagem(m: &Mensagem) -> ClasseIo {
    match m {
        Mensagem::LogAnexar { .. }
        | Mensagem::EnvelopePut { .. }
        | Mensagem::ObjetoPut { .. }
        | Mensagem::ChunkPut { .. }
        | Mensagem::AposentadoParte { .. } => ClasseIo::Ingestao,
        Mensagem::Ping => ClasseIo::Nenhuma,
        _ => ClasseIo::Servir,
    }
}

async fn despachar(loc: &Arc<Locatario>, quem: Quem, r_pub: Option<[u8; 32]>, msg: Mensagem) -> Mensagem {
    let _permissao = match classe_da_mensagem(&msg) {
        ClasseIo::Ingestao => Some(loc.escalonador.adquirir_ingestao().await),
        ClasseIo::Servir => Some(loc.escalonador.adquirir_servir().await),
        ClasseIo::Nenhuma => None,
    };
    let loc2 = Arc::clone(loc);
    match tokio::task::spawn_blocking(move || executar(&loc2, quem, r_pub, msg)).await {
        Ok(resposta) => resposta,
        Err(_) => Mensagem::erro("interno", "falha interna ao processar o pedido"),
    }
}

fn codigo_do_erro(e: &ErroRede) -> &'static str {
    match e {
        ErroRede::NaoAutorizado(_) | ErroRede::DispositivoRevogado(_) => "nao_autorizado",
        ErroRede::AssinaturaInvalida(_) => "assinatura_invalida",
        ErroRede::VigenciaInvalida(_) => "vigencia_invalida",
        ErroRede::ConflitoLog(_) => "conflito_log",
        ErroRede::FormatoInvalido(_) => "formato_invalido",
        ErroRede::Cripto(_) => "cripto",
        ErroRede::Invalido(m) if m.starts_with("offset_incorreto") => "offset_incorreto",
        ErroRede::Invalido(_) => "invalido",
        _ => "interno",
    }
}

fn papel_ativo(estado: &EstadoConfianca, dispositivo: &[u8; 32]) -> Option<PapelDispositivo> {
    if estado.revogados.contains(dispositivo) {
        return None;
    }
    estado
        .dispositivos
        .get(dispositivo)
        .filter(|r| r.status == EstadoDispositivo::Ativo)
        .map(|r| r.papel)
}

/// Matriz de permissões por tipo de sessão e papel.
fn permitido(loc: &Locatario, quem: Quem, msg: &Mensagem) -> ResRede<bool> {
    if matches!(msg, Mensagem::Ping) {
        return Ok(true);
    }
    Ok(match quem {
        Quem::Restore => matches!(
            msg,
            Mensagem::RestorePedido { .. }
                | Mensagem::LogPagina { .. }
                | Mensagem::LogAnexar { .. }
                | Mensagem::EnvelopesPagina { .. }
                | Mensagem::ObjetosPagina { .. }
                | Mensagem::EscoposLista
                | Mensagem::ChunkLer { .. }
                | Mensagem::ChunksPagina { .. }
                | Mensagem::AposentadosLista
                | Mensagem::AposentadoLer { .. }
        ),
        Quem::Rede { par_pub } => {
            let estado = loc.store.estado_confianca()?;
            match papel_ativo(&estado, &par_pub) {
                Some(PapelDispositivo::Par) => !matches!(msg, Mensagem::RestorePedido { .. }),
                Some(PapelDispositivo::Companion) => matches!(msg, Mensagem::TestemunhaPedido { .. }),
                Some(PapelDispositivo::Librarian) => false,
                // Log vazio: só a gênese (assinada pela raiz) pode ser anexada.
                None => estado.cabeca_log.seq == 0 && matches!(msg, Mensagem::LogAnexar { .. }),
            }
        }
    })
}

fn executar(loc: &Locatario, quem: Quem, r_pub: Option<[u8; 32]>, msg: Mensagem) -> Mensagem {
    match executar_fallible(loc, quem, r_pub, msg) {
        Ok(m) => m,
        Err(e) => Mensagem::erro(codigo_do_erro(&e), e.to_string()),
    }
}

fn executar_fallible(loc: &Locatario, quem: Quem, r_pub: Option<[u8; 32]>, msg: Mensagem) -> ResRede<Mensagem> {
    if !permitido(loc, quem, &msg)? {
        return Err(ErroRede::NaoAutorizado("operação não permitida para este dispositivo/sessão".into()));
    }
    let store = &loc.store;
    Ok(match msg {
        Mensagem::Ping => Mensagem::Pong,
        Mensagem::LogAnexar { eventos } => {
            let (novos, duplicados) = store.anexar_eventos_log(&eventos)?;
            Mensagem::LogAnexado {
                novos,
                duplicados,
                cabeca: store.cabeca_log()?,
            }
        }
        Mensagem::LogPagina { apos_seq, limite } => {
            let (eventos, mais) = store.ler_log_pagina(apos_seq, limite)?;
            Mensagem::LogPaginaResposta { eventos, mais }
        }
        Mensagem::EnvelopePut { envelopes } => {
            let (mut novos, mut duplicados) = (0, 0);
            for env in &envelopes {
                if store.guardar_envelope(env)? {
                    novos += 1;
                } else {
                    duplicados += 1;
                }
            }
            Mensagem::EnvelopesGravados { novos, duplicados }
        }
        Mensagem::EnvelopesPagina { destinatario_pub, apos_id, limite } => {
            let destino = match quem {
                // Na sessão de restore só se servem os envelopes de R_pub.
                Quem::Restore => Some(r_pub.ok_or_else(|| {
                    ErroRede::Invalido("envie RestorePedido antes de pedir envelopes".into())
                })?),
                Quem::Rede { .. } => destinatario_pub,
            };
            let (envelopes, proximo_id, mais) = store.ler_envelopes_pagina(destino, apos_id, limite)?;
            Mensagem::EnvelopesPaginaResposta { envelopes, proximo_id, mais }
        }
        Mensagem::ObjetoPut { objetos } => {
            let (mut gravados, mut duplicados, mut obsoletos, mut compactados) = (0, 0, 0, 0);
            for obj in &objetos {
                match store.ingerir_objeto(obj)? {
                    ResultadoIngestao::Gravado => gravados += 1,
                    ResultadoIngestao::GravadoCompactando => {
                        gravados += 1;
                        compactados += 1;
                    }
                    ResultadoIngestao::Duplicado => duplicados += 1,
                    ResultadoIngestao::Obsoleto => obsoletos += 1,
                }
            }
            Mensagem::ObjetosGravados { gravados, duplicados, obsoletos, compactados }
        }
        Mensagem::ObjetosPagina { escopo_id, apos_id, limite } => {
            let (objetos, proximo_id, mais) = store.ler_objetos_pagina(&escopo_id, apos_id, limite)?;
            Mensagem::ObjetosPaginaResposta { objetos, proximo_id, mais }
        }
        Mensagem::EscoposLista => Mensagem::EscoposListaResposta { escopos: store.listar_escopos()? },
        Mensagem::ChunkPut { chunk_hash, blob } => Mensagem::ChunkGravado {
            novo: store.guardar_chunk(&chunk_hash, &blob)?,
        },
        Mensagem::ChunkLer { chunk_hash } => Mensagem::ChunkResposta { blob: store.ler_chunk(&chunk_hash)? },
        Mensagem::ChunksPagina { apos_id, limite } => {
            let (hashes, proximo_id, mais) = store.listar_chunks_pagina(apos_id, limite)?;
            Mensagem::ChunksPaginaResposta { hashes, proximo_id, mais }
        }
        Mensagem::AposentadoParte { id, offset, dados, final_hash } => {
            let p = store.receber_parte_aposentado(&id, offset, &dados, final_hash)?;
            Mensagem::AposentadoProgresso { id, recebido: p.recebido, concluido: p.concluido }
        }
        Mensagem::AposentadosLista => Mensagem::AposentadosListaResposta { itens: store.listar_aposentados()? },
        Mensagem::AposentadoLer { id, offset, max } => match store.ler_aposentado(&id, offset, max)? {
            Some((dados, total)) => {
                let fim = offset.saturating_add(dados.len() as u64) >= total;
                Mensagem::AposentadoLeitura { dados, total, fim }
            }
            None => Mensagem::erro("nao_encontrado", format!("aposentado '{id}' não existe")),
        },
        Mensagem::TestemunhaPedido { atestado } => {
            let estado = store.estado_confianca()?;
            let renovado = testemunhar_renovacao(
                &estado,
                &loc.dono_id,
                &loc.membro.atestado,
                loc.identidade.chave_assinatura(),
                &atestado,
                agora_unix(),
            )?;
            Mensagem::TestemunhaResposta { atestado: renovado }
        }
        Mensagem::RestorePedido { r_pub } => Mensagem::RestoreResposta {
            dono_id: loc.dono_id.clone(),
            cabeca_log: store.cabeca_log()?,
            envelopes_r_pub: store.contar_envelopes_para(&r_pub)?,
            escopos: store.listar_escopos()?,
            chunks_total: store.contar_chunks()?,
            aposentados: store.listar_aposentados()?,
        },
        // Respostas não são pedidos válidos.
        outra => {
            return Err(ErroRede::FormatoInvalido(format!(
                "mensagem inesperada como pedido: {}",
                serde_json::to_value(&outra)
                    .ok()
                    .and_then(|v| v.get("tipo").and_then(|t| t.as_str().map(str::to_string)))
                    .unwrap_or_default()
            )));
        }
    })
}
