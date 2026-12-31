//! Servidor do Librarian: escuta mTLS (ALPN `atelier-sync/1`) e restore do zero
//! (ALPN `atelier-restore/1`), aplica o escalonamento *Ingestão > Servir* e despacha o
//! protocolo de [`crate::protocolo`] sobre o namespace do dono.
//!
//! Cada `Locatario` (um dono) tem endpoint próprio: o transporte mTLS apresenta uma identidade
//! (atestado + `K_rede`) por listener.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atelier_core::rede::log_dispositivos::EstadoConfianca;
use atelier_core::rede::semente::verificar_assinatura_ed25519;
use atelier_core::rede::transporte::{
    IdentidadeTransporte, LIMITE_FRAME_CONTROLE, ModoValidacaoPar, OpcoesTransporte,
    ValidadorConexao, autenticar_servidor_rede, configurar_servidor_tls_com_alpns, escrever_frame,
    escrever_json, extrair_exporter_servidor, gerar_certificado_anonimo, ler_json,
};
use atelier_core::rede::vigencia::verificar_atestado;
use atelier_core::rede::{
    ALPN_REDE, AtestadoVigencia, CanalTransporte, EnvelopeChave, ErroRede, EstadoDispositivo,
    PapelDispositivo, ResRede, TipoChave,
};
use ed25519_dalek::Signer;
use rustls::ServerConfig;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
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

/// Conexões simultâneas em pré-autenticação por listener (TLS + handshake mTLS/restore).
pub const MAX_PRE_AUTH: usize = 64;
/// Conexões simultâneas em pré-autenticação por IP de origem.
pub const MAX_PRE_AUTH_POR_IP: usize = 8;
/// Sessões autenticadas simultâneas por listener (proteção de descritores).
pub const MAX_CONEXOES: usize = 256;
/// Sessões simultâneas autenticadas por `device_pub`.
pub const MAX_SESSOES_POR_DISPOSITIVO: usize = 4;
/// Teto global de bytes de frames em processamento simultâneo no servidor (64 MiB).
pub const MAX_BYTES_EM_PROCESSAMENTO: usize = 64 * 1024 * 1024;
const BLOCO_BYTES_SEM: usize = 1024;
/// Sessão ociosa por mais que isso é encerrada.
const OCIOSIDADE: Duration = Duration::from_secs(300);
/// Prazo total unificado do handshake TLS + autenticação (mTLS ou restore).
const PRAZO_AUTH: Duration = Duration::from_secs(2);

fn agora_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Controlador de concorrência por chave (IP em pré-auth ou `device_pub` autenticado).
struct ContadorChaves<K: Eq + Hash + Clone> {
    mapa: Mutex<HashMap<K, usize>>,
}

impl<K: Eq + Hash + Clone> ContadorChaves<K> {
    fn novo() -> Self {
        Self {
            mapa: Mutex::new(HashMap::new()),
        }
    }

    fn tentar_adquirir(self: &Arc<Self>, chave: K, limite: usize) -> Option<GuardaChave<K>> {
        let mut m = self.mapa.lock().unwrap_or_else(|e| e.into_inner());
        let atual = m.get(&chave).copied().unwrap_or(0);
        if atual >= limite {
            return None;
        }
        m.insert(chave.clone(), atual + 1);
        Some(GuardaChave {
            contador: Arc::clone(self),
            chave,
        })
    }
}

struct GuardaChave<K: Eq + Hash + Clone> {
    contador: Arc<ContadorChaves<K>>,
    chave: K,
}

impl<K: Eq + Hash + Clone> Drop for GuardaChave<K> {
    fn drop(&mut self) {
        let mut m = self.contador.mapa.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = m.get_mut(&self.chave) {
            if *v <= 1 {
                m.remove(&self.chave);
            } else {
                *v -= 1;
            }
        }
    }
}

struct GuardaPreAuth {
    _sem_global: OwnedSemaphorePermit,
    _por_ip: GuardaChave<IpAddr>,
}

struct GuardaSessao {
    _sem_sessoes: OwnedSemaphorePermit,
    _por_dispositivo: Option<GuardaChave<[u8; 32]>>,
}

/// Quem está do outro lado da sessão.
#[derive(Clone, Copy, Debug)]
enum Quem {
    /// Dispositivo autenticado por mTLS (`K_rede` + atestado com vigência limitada).
    Rede { par_pub: [u8; 32], expira_em: i64 },
    /// Dono autenticado pela raiz da Chave de Recuperação.
    Restore,
}

/// Um dono servido por este Librarian.
pub struct Locatario {
    pub dono_id: String,
    pub store: Arc<ArmazenoDono>,
    pub identidade: Arc<IdentidadeLibrarian>,
    dados_dir: PathBuf,
    membro: Arc<RwLock<Membro>>,
    escalonador: Arc<EscalonadorIo>,
    cfg_tls: Arc<ServerConfig>,
    sem_sessoes: Arc<Semaphore>,
    sessoes_por_dispositivo: Arc<ContadorChaves<[u8; 32]>>,
    bytes_em_processamento: Arc<Semaphore>,
}

impl Locatario {
    fn transporte_atual(&self) -> ResRede<IdentidadeTransporte> {
        let m = self.membro.read().unwrap_or_else(|e| e.into_inner());
        m.para_transporte(&self.identidade)
    }

    fn atestado_proprio(&self) -> AtestadoVigencia {
        let m = self.membro.read().unwrap_or_else(|e| e.into_inner());
        m.atestado.clone()
    }

    /// Se o envelope for `TipoChave::Rede` (`escopo_id == "rede"`) endereçado à chave X25519
    /// deste Librarian, entregue por um `Par` admin ativo, com hash comprometido no log assinado
    /// e versão superior à atual (e compatível com a versão vigente no log), abre o envelope e
    /// atualiza `K_rede` em memória e em `membro.json`.
    fn tentar_rotacionar_k_rede(
        &self,
        par_pub: &[u8; 32],
        estado: &EstadoConfianca,
        env: &EnvelopeChave,
    ) -> ResRede<bool> {
        if env.tipo_chave != TipoChave::Rede
            || env.escopo_id != "rede"
            || env.destinatario_pub != self.identidade.x25519_pub()
        {
            return Ok(false);
        }
        if !estado.eh_admin_ativo(par_pub) {
            return Ok(false);
        }
        if !estado.hashes_envelopes_vigentes.contains(&env.hash_blake3) {
            return Ok(false);
        }
        if let Some(&versao_log) = estado.chave_versao_vigente.get("rede")
            && env.chave_versao < versao_log
        {
            return Ok(false);
        }
        let mut m = self.membro.write().unwrap_or_else(|e| e.into_inner());
        let versao_atual = m.versao_k_rede_atual();
        if env.chave_versao <= versao_atual {
            return Ok(false);
        }
        let nova_chave = self.identidade.abrir_envelope_k_rede(env)?;
        if m.rotacionar_k_rede(env.chave_versao, *nova_chave.as_bytes(), None)? {
            m.salvar(&self.dados_dir)?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Validador de pares do lado servidor: confere o atestado contra o log guardado do dono
/// e aplica o piso anti-downgrade de `K_rede` por dispositivo.
pub struct ValidadorLibrarian {
    pub store: Arc<ArmazenoDono>,
    pub dono_id: String,
    pub membro: Option<Arc<RwLock<Membro>>>,
    pub dados_dir: Option<PathBuf>,
}

impl ValidadorConexao for ValidadorLibrarian {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()> {
        if atestado.dono_id != self.dono_id {
            return Err(ErroRede::DonoDivergente("dono_id fora deste namespace (ACL)".into()));
        }
        if atestado.device_pub != *device_pub {
            return Err(ErroRede::NaoAutorizado("device_pub diverge do atestado".into()));
        }
        let agora = agora_unix();
        let estado = self.store.estado_confianca()?;
        if estado.cabeca_log.seq == 0 {
            // Log ainda vazio: confere vigência, piso anti-rollback e autoassinatura.
            // A sessão fica restrita a `LogAnexar`, que exige gênese assinada pela raiz do dono.
            if agora >= atestado.expira_em {
                return Err(ErroRede::VigenciaInvalida("atestado expirado".into()));
            }
            let piso = self.store.piso_seq_log()?;
            if piso > 0 && atestado.cabeca_log.seq < piso {
                return Err(ErroRede::ConflitoLog(format!(
                    "atestado apresenta cabeça de log {} abaixo do piso conhecido {}",
                    atestado.cabeca_log.seq, piso
                )));
            }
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
        verificar_atestado(atestado, &estado, &self.dono_id, &estado.raiz_pub, agora)
    }

    fn validar_par_com_versao_rede(
        &self,
        device_pub: &[u8; 32],
        atestado: &AtestadoVigencia,
        _canal: CanalTransporte,
        k_rede_versao: u32,
    ) -> ResRede<ModoValidacaoPar> {
        self.validar_par(device_pub, atestado)?;
        if k_rede_versao > 0 {
            let estado = self.store.estado_confianca()?;
            let piso_log = if estado.cabeca_log.seq > 0 {
                estado
                    .piso_k_rede_dispositivo
                    .get(device_pub)
                    .copied()
                    .unwrap_or(1)
            } else {
                1
            };
            let piso_membro = self
                .membro
                .as_ref()
                .map(|m| {
                    m.read()
                        .unwrap_or_else(|e| e.into_inner())
                        .obter_min_k_rede(device_pub)
                })
                .unwrap_or(0);
            let piso = piso_log.max(piso_membro);
            if k_rede_versao < piso {
                return Err(ErroRede::NaoAutorizado(format!(
                    "downgrade de K_rede recusado no Librarian: v{k_rede_versao} < piso v{piso}"
                )));
            }
            if let Some(membro_lock) = &self.membro {
                let mut m = membro_lock.write().unwrap_or_else(|e| e.into_inner());
                if m.registrar_min_k_rede(device_pub, k_rede_versao)
                    && let Some(dir) = &self.dados_dir
                {
                    let _ = m.salvar(dir);
                }
            }
        }
        Ok(ModoValidacaoPar::Completo)
    }
}

/// Servidor: reúne armazenamento, escalonador, identidade e orçamento global de memória.
pub struct ServidorLibrarian {
    pub armazenamento: Arc<ArmazenamentoLibrarian>,
    pub escalonador: Arc<EscalonadorIo>,
    pub identidade: Arc<IdentidadeLibrarian>,
    bytes_em_processamento: Arc<Semaphore>,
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
            bytes_em_processamento: Arc::new(Semaphore::new(MAX_BYTES_EM_PROCESSAMENTO / BLOCO_BYTES_SEM)),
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
        // Registra o piso mínimo do log conhecido no pareamento (anti-rollback).
        store.definir_piso_seq_log(membro.piso_seq_log())?;
        // Valida que o membro consegue montar a identidade de transporte.
        let _ = membro.para_transporte(&self.identidade)?;
        let cert = gerar_certificado_anonimo()?;
        let cfg_tls = configurar_servidor_tls_com_alpns(&cert, vec![ALPN_REDE.to_vec(), ALPN_RESTORE.to_vec()])?;
        let loc = Arc::new(Locatario {
            dono_id: membro.dono_id.clone(),
            store,
            identidade: Arc::clone(&self.identidade),
            dados_dir: self.armazenamento.raiz().to_path_buf(),
            membro: Arc::new(RwLock::new(membro)),
            escalonador: Arc::clone(&self.escalonador),
            cfg_tls,
            sem_sessoes: Arc::new(Semaphore::new(MAX_CONEXOES)),
            sessoes_por_dispositivo: Arc::new(ContadorChaves::novo()),
            bytes_em_processamento: Arc::clone(&self.bytes_em_processamento),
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
    let sem_pre_auth = Arc::new(Semaphore::new(MAX_PRE_AUTH));
    let pre_auth_por_ip = Arc::new(ContadorChaves::<IpAddr>::novo());
    let mut sessoes: JoinSet<()> = JoinSet::new();
    let ativas = Arc::new(AtomicUsize::new(0));
    loop {
        tokio::select! {
            _ = desligar.changed() => {
                if *desligar.borrow() { break; }
            }
            Some(_) = sessoes.join_next(), if !sessoes.is_empty() => {}
            aceito = listener.accept() => {
                let Ok((tcp, peer)) = aceito else { continue };
                // Pré-auth tem semáforo próprio e limite por IP: nunca consome vagas autenticadas.
                let Ok(perm_pre_auth) = Arc::clone(&sem_pre_auth).try_acquire_owned() else { continue };
                let Some(guarda_ip) = pre_auth_por_ip.tentar_adquirir(peer.ip(), MAX_PRE_AUTH_POR_IP) else {
                    drop(perm_pre_auth);
                    continue;
                };
                let guarda_pre_auth = GuardaPreAuth {
                    _sem_global: perm_pre_auth,
                    _por_ip: guarda_ip,
                };
                let loc = Arc::clone(&loc);
                let ativas = Arc::clone(&ativas);
                let parar = desligar.clone();
                sessoes.spawn(async move {
                    ativas.fetch_add(1, Ordering::SeqCst);
                    let _ = atender_conexao(loc, tcp, guarda_pre_auth, parar).await;
                    ativas.fetch_sub(1, Ordering::SeqCst);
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

async fn atender_conexao(
    loc: Arc<Locatario>,
    tcp: TcpStream,
    guarda_pre_auth: GuardaPreAuth,
    desligar: watch::Receiver<bool>,
) -> ResRede<()> {
    let _ = tcp.set_nodelay(true);
    // Prazo único cobrindo TLS + autenticação (mTLS ou restore), sem reiniciar o relógio.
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
                membro: Some(Arc::clone(&loc.membro)),
                dados_dir: Some(loc.dados_dir.clone()),
            };
            let transporte = loc.transporte_atual()?;
            let restante = prazo.saturating_duration_since(tokio::time::Instant::now());
            if restante.is_zero() {
                return Err(ErroRede::Timeout("prazo de autenticação esgotado".into()));
            }
            let opcoes = OpcoesTransporte {
                timeout_auth: restante,
                ..OpcoesTransporte::default()
            };
            let conn = tokio::time::timeout_at(
                prazo,
                autenticar_servidor_rede(tls, &transporte, &validador, opcoes),
            )
            .await
            .map_err(|_| ErroRede::Timeout("autenticação mTLS".into()))??;
            let par_pub = conn.par_pub;
            let expira_em = conn.par_atestado.expira_em;
            // Autenticação concluída: libera vaga pré-auth e reserva vaga de sessão autenticada.
            drop(guarda_pre_auth);
            let perm_sessao = Arc::clone(&loc.sem_sessoes)
                .try_acquire_owned()
                .map_err(|_| ErroRede::Transporte("limite de sessões autenticadas atingido".into()))?;
            let por_disp = loc
                .sessoes_por_dispositivo
                .tentar_adquirir(par_pub, MAX_SESSOES_POR_DISPOSITIVO)
                .ok_or_else(|| ErroRede::Transporte("limite de sessões simultâneas por dispositivo atingido".into()))?;
            let _guarda_sessao = GuardaSessao {
                _sem_sessoes: perm_sessao,
                _por_dispositivo: Some(por_disp),
            };
            sessao(loc, conn.stream, Quem::Rede { par_pub, expira_em }, desligar).await
        }
        Some(p) if p == ALPN_RESTORE => {
            let mut tls = tls;
            let exporter = extrair_exporter_servidor(tls.get_ref().1)?;
            let auth: RestoreAuth = tokio::time::timeout_at(prazo, ler_json(&mut tls, LIMITE_FRAME_CONTROLE))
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
                atestado: loc.atestado_proprio(),
            };
            tokio::time::timeout_at(prazo, escrever_json(&mut tls, &resposta, LIMITE_FRAME_CONTROLE))
                .await
                .map_err(|_| ErroRede::Timeout("RestoreAuthServidor".into()))??;
            // Autenticação concluída: libera vaga pré-auth e reserva vaga de sessão autenticada.
            drop(guarda_pre_auth);
            let perm_sessao = Arc::clone(&loc.sem_sessoes)
                .try_acquire_owned()
                .map_err(|_| ErroRede::Transporte("limite de sessões autenticadas atingido".into()))?;
            let _guarda_sessao = GuardaSessao {
                _sem_sessoes: perm_sessao,
                _por_dispositivo: None,
            };
            sessao(loc, tls, Quem::Restore, desligar).await
        }
        _ => Err(ErroRede::NaoAutorizado("ALPN não suportado".into())),
    }
}

/// Teto máximo de frame permitido para esta sessão conforme o papel atual no log.
/// `Companion`, `Librarian` e sessões sem papel (bootstrap) nunca excedem `LIMITE_FRAME_CONTROLE` (64 KiB).
fn limite_frame_sessao(loc: &Locatario, quem: Quem) -> ResRede<usize> {
    Ok(match quem {
        Quem::Restore => LIMITE_FRAME,
        Quem::Rede { par_pub, .. } => {
            let estado = loc.store.estado_confianca()?;
            match papel_ativo(&estado, &par_pub) {
                Some(PapelDispositivo::Par) => LIMITE_FRAME,
                Some(PapelDispositivo::Companion) | Some(PapelDispositivo::Librarian) | None => {
                    LIMITE_FRAME_CONTROLE
                }
            }
        }
    })
}

/// Lê um frame delimitado por tamanho (`u32` BE) conferindo `limite_maximo` e reservando o
/// orçamento no semáforo global de bytes **antes** de alocar o buffer do corpo.
async fn ler_frame_com_orcamento<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    limite_maximo: usize,
    sem_bytes: &Arc<Semaphore>,
) -> ResRede<(Vec<u8>, OwnedSemaphorePermit)> {
    let mut cabecalho = [0u8; 4];
    reader
        .read_exact(&mut cabecalho)
        .await
        .map_err(|e| ErroRede::Transporte(format!("falha ao ler cabeçalho do frame: {e}")))?;
    let len = u32::from_be_bytes(cabecalho) as usize;
    if len > limite_maximo {
        return Err(ErroRede::FormatoInvalido(format!(
            "frame recebido excede teto permitido para esta sessão ({len} > {limite_maximo} bytes)"
        )));
    }
    let blocos = u32::try_from(len.div_ceil(BLOCO_BYTES_SEM).max(1))
        .map_err(|_| ErroRede::FormatoInvalido("tamanho de frame fora de faixa".into()))?;
    let permit = Arc::clone(sem_bytes)
        .acquire_many_owned(blocos)
        .await
        .map_err(|_| ErroRede::Transporte("semáforo de bytes encerrado".into()))?;
    let mut buf = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|e| ErroRede::Transporte(format!("falha ao ler corpo do frame: {e}")))?;
    }
    Ok((buf, permit))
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
        let limite_frame = limite_frame_sessao(&loc, quem).unwrap_or(LIMITE_FRAME_CONTROLE);
        // Só a espera pelo próximo pedido é interrompida pelo desligamento: o pedido em
        // andamento sempre termina e recebe a resposta antes de a sessão fechar.
        let (bytes, _orcamento_bytes) = tokio::select! {
            lido = tokio::time::timeout(
                OCIOSIDADE,
                ler_frame_com_orcamento(&mut stream, limite_frame, &loc.bytes_em_processamento),
            ) => match lido {
                Ok(Ok(par)) => par,
                Ok(Err(e)) => return Err(e),
                Err(_) => return Ok(()),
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

/// Verifica vigência da sessão viva (`expira_em`) e permissão da operação.
fn verificar_autorizacao(loc: &Locatario, quem: Quem, msg: &Mensagem) -> ResRede<()> {
    if let Quem::Rede { expira_em, .. } = quem
        && agora_unix() >= expira_em
    {
        return Err(ErroRede::VigenciaInvalida(
            "atestado da sessão expirou; reconecte com atestado renovado".into(),
        ));
    }
    if !permitido(loc, quem, msg)? {
        return Err(ErroRede::NaoAutorizado(
            "operação não permitida para este dispositivo/sessão".into(),
        ));
    }
    Ok(())
}

async fn despachar(loc: &Arc<Locatario>, quem: Quem, r_pub: Option<[u8; 32]>, msg: Mensagem) -> Mensagem {
    // Checa vigência (`expira_em`) e autorização ANTES de adquirir vaga no EscalonadorIo.
    if let Err(e) = verificar_autorizacao(loc, quem, &msg) {
        return Mensagem::erro(codigo_do_erro(&e), e.to_string());
    }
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
        ErroRede::NaoAutorizado(_)
        | ErroRede::DispositivoRevogado(_)
        | ErroRede::DonoDivergente(_)
        | ErroRede::AutenticacaoRecusada(_) => "nao_autorizado",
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
        Quem::Rede { par_pub, .. } => {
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
    // Reconfere vigência e permissão após adquirir o slot do escalonador (defesa em profundidade).
    verificar_autorizacao(loc, quem, &msg)?;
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
            let meu_x25519 = loc.identidade.x25519_pub();
            for env in &envelopes {
                if store.guardar_envelope(env)? {
                    novos += 1;
                } else {
                    duplicados += 1;
                }
                if let Quem::Rede { par_pub, .. } = quem
                    && env.tipo_chave == TipoChave::Rede
                    && env.destinatario_pub == meu_x25519
                {
                    let estado = store.estado_confianca()?;
                    let _ = loc.tentar_rotacionar_k_rede(&par_pub, &estado, env)?;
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
            let Quem::Rede { par_pub, .. } = quem else {
                return Err(ErroRede::NaoAutorizado("testemunha requer sessão mTLS autenticada".into()));
            };
            if atestado.device_pub != par_pub {
                return Err(ErroRede::NaoAutorizado(
                    "sessão só pode testemunhar o próprio dispositivo conectado".into(),
                ));
            }
            let estado = store.estado_confianca()?;
            let atestado_proprio = loc.atestado_proprio();
            let renovado = testemunhar_renovacao(
                &estado,
                &loc.dono_id,
                &atestado_proprio,
                loc.identidade.chave_assinatura(),
                &par_pub,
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
