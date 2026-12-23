//! Ingresso direto do Companion por Nome ou IP, em `ALPN atelier-ingresso-direto/1`:
//! o celular "bate na porta" do PC e o Paulo aceita no PC conferindo um **SAS de 6 dígitos**.
//! Não exige janela de pareamento aberta nem QR.
//!
//! Fluxo (nenhum segredo — `K_rede`, atestado, log, bancadas — trafega antes da aprovação humana):
//!
//! 1. Cliente → `PedidoIngressoDireto` (nome, SO, papel, `device_id` e um **compromisso** BLAKE3 sobre
//!    `device_pub || x25519_pub || nonce_cliente`);
//! 2. Servidor → `DesafioIngressoDireto` (`sessao_id`, nome/id do PC, fingerprint do certificado TLS,
//!    X25519 efêmero e `nonce_servidor`) ou `RecusaIngressoDireto` (limite de taxa, PC ocupado, PC não
//!    admin, controle remoto bloqueado…), sem nenhum segredo;
//! 3. Cliente → `RevelacaoIngressoDireto` (`device_pub`, `x25519_pub`, `nonce_cliente`); o servidor confere
//!    o compromisso. O compromisso impede que um MITM ajuste o que envia a um lado depois de ver o outro
//!    (sem ele, 2^20 tentativas de `nonce` bastariam para casar os SAS dos dois lados);
//! 4. Os dois lados calculam
//!    `BLAKE3("atelier-ingresso-direto-v1" || cert_fp_sha256 || device_pub_cliente || x25519_pub_cliente ||
//!    x25519_pub_servidor || nonce_cliente || nonce_servidor)` e exibem os 6 dígitos; o cliente confere que
//!    `cert_fp_sha256` é o do certificado que ele realmente viu no TLS;
//! 5. O humano aprova no PC. Só então o servidor persiste o `Delegar` (B3), cifra o `PacoteBoasVindas` com
//!    `HKDF(ECDH(X25519), salt = tls_exporter, info = "atelier-ingresso-direto-boas-vindas-v1" || transcrito)`
//!    e o cliente só envia `ACK` depois de validar e persistir.
//!
//! Salvaguardas do servidor: no máximo [`MAX_PEDIDOS_POR_JANELA_IP`] pedidos por minuto por IP e **um**
//! pedido pendente por vez (TTL [`TTL_PEDIDO_PENDENTE`]).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio::net::TcpStream;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

use super::pareamento::{
    AAD_ACK_BOAS_VINDAS, AAD_BOAS_VINDAS, AAD_COMMIT_SERVIDOR, AprovacaoServidor, EnvelopeCifrado,
    FrameAckBoasVindas, PacoteBoasVindas, PedidoAprovacaoPareamento, ResultadoPareamentoServidor,
    SolicitacaoDelegacao, TIMEOUT_BOAS_VINDAS, TIMEOUT_FRAME_PAREAMENTO, cifrar_json,
    decifrar_json, escrever_json_com_timeout, ler_json_com_timeout, montar_aad_pareamento,
    receber_boas_vindas_validar_e_enviar_ack,
};
use super::tipos::{ErroRede, PapelDispositivo, ResRede};
use super::transporte::{
    LIMITE_FRAME_CONTROLE, LIMITE_FRAME_PADRAO, conectar_tls_ingresso_direto, fingerprint_certificado,
};

/// Versão do fio do ingresso direto.
pub const VERSAO_INGRESSO_DIRETO: u8 = 1;
/// Validade de um pedido direto pendente de aprovação humana.
pub const TTL_PEDIDO_PENDENTE: Duration = Duration::from_secs(120);
/// Pedidos aceitos por IP dentro de [`JANELA_LIMITE_IP`].
pub const MAX_PEDIDOS_POR_JANELA_IP: usize = 3;
/// Janela do limite de taxa por IP.
pub const JANELA_LIMITE_IP: Duration = Duration::from_secs(60);
/// Prazo para o cliente revelar suas chaves após o desafio.
const PRAZO_REVELACAO: Duration = Duration::from_secs(5);
const MAX_IPS_RASTREADOS: usize = 1024;

const DOMINIO_SAS: &[u8] = b"atelier-ingresso-direto-v1";
const DOMINIO_COMPROMISSO: &[u8] = b"atelier-ingresso-direto-compromisso-v1";
const DOMINIO_BOAS_VINDAS: &[u8] = b"atelier-ingresso-direto-boas-vindas-v1";

/// Motivo (código estável, sem segredo) de uma recusa devolvida ao cliente.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MotivoRecusaIngresso {
    RedeInativa,
    NaoAdmin,
    ControleRemotoBloqueado,
    LimiteTaxa,
    Ocupado,
    PedidoInvalido,
    CompromissoInvalido,
    RecusadoPeloUsuario,
    Expirado,
}

impl MotivoRecusaIngresso {
    pub fn codigo(self) -> &'static str {
        match self {
            Self::RedeInativa => "rede_inativa",
            Self::NaoAdmin => "nao_admin",
            Self::ControleRemotoBloqueado => "controle_remoto_bloqueado",
            Self::LimiteTaxa => "limite_taxa",
            Self::Ocupado => "ocupado",
            Self::PedidoInvalido => "pedido_invalido",
            Self::CompromissoInvalido => "compromisso_invalido",
            Self::RecusadoPeloUsuario => "recusado_pelo_usuario",
            Self::Expirado => "expirado",
        }
    }

    pub fn de_codigo(codigo: &str) -> Option<Self> {
        [
            Self::RedeInativa,
            Self::NaoAdmin,
            Self::ControleRemotoBloqueado,
            Self::LimiteTaxa,
            Self::Ocupado,
            Self::PedidoInvalido,
            Self::CompromissoInvalido,
            Self::RecusadoPeloUsuario,
            Self::Expirado,
        ]
        .into_iter()
        .find(|m| m.codigo() == codigo)
    }
}

/// Prefixo das mensagens de `ErroRede::Pareamento` que carregam um [`MotivoRecusaIngresso`].
pub const PREFIXO_ERRO_RECUSA: &str = "ingresso direto recusado: ";

/// Extrai o motivo de um erro devolvido pelo cliente quando o PC recusou.
pub fn motivo_de_erro(erro: &ErroRede) -> Option<MotivoRecusaIngresso> {
    match erro {
        ErroRede::Pareamento(m) => m
            .strip_prefix(PREFIXO_ERRO_RECUSA)
            .and_then(MotivoRecusaIngresso::de_codigo),
        _ => None,
    }
}

fn erro_recusa(motivo: MotivoRecusaIngresso) -> ErroRede {
    ErroRede::Pareamento(format!("{PREFIXO_ERRO_RECUSA}{}", motivo.codigo()))
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PedidoIngressoDireto {
    pub v: u8,
    pub nome_dispositivo: String,
    pub os: String,
    pub papel: PapelDispositivo,
    pub device_id: String,
    /// `BLAKE3(dominio || device_pub || x25519_pub || nonce_cliente)`.
    pub compromisso: [u8; 32],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DesafioIngressoDireto {
    pub sessao_id: String,
    pub nome_servidor: String,
    pub device_id_servidor: String,
    pub cert_fp_sha256: [u8; 32],
    pub x25519_pub_servidor: [u8; 32],
    pub nonce_servidor: [u8; 32],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RevelacaoIngressoDireto {
    pub device_pub: [u8; 32],
    pub x25519_pub: [u8; 32],
    pub nonce_cliente: [u8; 32],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RecusaIngressoDireto {
    pub motivo: MotivoRecusaIngresso,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
enum RespostaPedido {
    Desafio(DesafioIngressoDireto),
    Recusa(RecusaIngressoDireto),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
enum DecisaoIngresso {
    Aprovado,
    Recusa(RecusaIngressoDireto),
}

// ---------- limite de taxa e pedido pendente único ----------

struct EstadoControlador {
    por_ip: HashMap<IpAddr, VecDeque<Instant>>,
    pendente: Option<(u64, Instant)>,
    proximo_id: u64,
}

/// Limite de taxa por IP e fila de **um** pedido direto pendente (compartilhado entre conexões).
#[derive(Clone)]
pub struct ControladorIngressoDireto {
    estado: Arc<Mutex<EstadoControlador>>,
    max_por_janela: usize,
    janela: Duration,
    ttl_pendente: Duration,
}

impl Default for ControladorIngressoDireto {
    fn default() -> Self {
        Self::com_limites(MAX_PEDIDOS_POR_JANELA_IP, JANELA_LIMITE_IP, TTL_PEDIDO_PENDENTE)
    }
}

/// Reserva do único pedido pendente; liberada ao sair de escopo.
pub struct ReservaPendente {
    id: u64,
    estado: Arc<Mutex<EstadoControlador>>,
}

impl Drop for ReservaPendente {
    fn drop(&mut self) {
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if st.pendente.map(|(id, _)| id) == Some(self.id) {
            st.pendente = None;
        }
    }
}

impl ControladorIngressoDireto {
    pub fn com_limites(max_por_janela: usize, janela: Duration, ttl_pendente: Duration) -> Self {
        Self {
            estado: Arc::new(Mutex::new(EstadoControlador {
                por_ip: HashMap::new(),
                pendente: None,
                proximo_id: 0,
            })),
            max_por_janela,
            janela,
            ttl_pendente,
        }
    }

    pub fn ttl_pendente(&self) -> Duration {
        self.ttl_pendente
    }

    /// Conta um pedido do `ip`; recusa quando já houve `max_por_janela` na janela (recusas também contam).
    pub fn registrar_tentativa(&self, ip: IpAddr) -> Result<(), MotivoRecusaIngresso> {
        let agora = Instant::now();
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        let janela = self.janela;
        st.por_ip.retain(|_, v| {
            while v.front().is_some_and(|t| agora.duration_since(*t) >= janela) {
                v.pop_front();
            }
            !v.is_empty()
        });
        if st.por_ip.len() >= MAX_IPS_RASTREADOS && !st.por_ip.contains_key(&ip) {
            return Err(MotivoRecusaIngresso::LimiteTaxa);
        }
        let fila = st.por_ip.entry(ip).or_default();
        if fila.len() >= self.max_por_janela {
            return Err(MotivoRecusaIngresso::LimiteTaxa);
        }
        fila.push_back(agora);
        Ok(())
    }

    /// Reserva o único pedido pendente (expira sozinho depois do TTL).
    pub fn reservar_pendente(&self) -> Result<ReservaPendente, MotivoRecusaIngresso> {
        let agora = Instant::now();
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if st.pendente.is_some_and(|(_, ate)| ate > agora) {
            return Err(MotivoRecusaIngresso::Ocupado);
        }
        let id = st.proximo_id;
        st.proximo_id += 1;
        st.pendente = Some((id, agora + self.ttl_pendente));
        Ok(ReservaPendente {
            id,
            estado: Arc::clone(&self.estado),
        })
    }

    pub fn ha_pendente(&self) -> bool {
        let st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        st.pendente.is_some_and(|(_, ate)| ate > Instant::now())
    }
}

// ---------- criptografia ----------

fn compromisso(device_pub: &[u8; 32], x25519_pub: &[u8; 32], nonce_cliente: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(DOMINIO_COMPROMISSO);
    h.update(device_pub);
    h.update(x25519_pub);
    h.update(nonce_cliente);
    *h.finalize().as_bytes()
}

/// Hash de transcrito do SAS: o conteúdo exato pedido no contrato do fluxo.
pub fn transcrito_sas(
    cert_fp_sha256: &[u8; 32],
    device_pub_cliente: &[u8; 32],
    x25519_pub_cliente: &[u8; 32],
    x25519_pub_servidor: &[u8; 32],
    nonce_cliente: &[u8; 32],
    nonce_servidor: &[u8; 32],
) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(DOMINIO_SAS);
    h.update(cert_fp_sha256);
    h.update(device_pub_cliente);
    h.update(x25519_pub_cliente);
    h.update(x25519_pub_servidor);
    h.update(nonce_cliente);
    h.update(nonce_servidor);
    *h.finalize().as_bytes()
}

/// SAS de 6 dígitos (`000000..999999`) a partir do transcrito.
pub fn sas_de_transcrito(transcrito: &[u8; 32]) -> String {
    let n = u32::from_be_bytes([transcrito[0], transcrito[1], transcrito[2], transcrito[3]]);
    format!("{:06}", n % 1_000_000)
}

fn derivar_chave_boas_vindas(
    segredo_ecdh: &[u8; 32],
    tls_exporter: &[u8; 32],
    transcrito: &[u8; 32],
) -> ResRede<[u8; 32]> {
    let hk = Hkdf::<Sha256>::new(Some(tls_exporter), segredo_ecdh);
    let mut info = Vec::with_capacity(DOMINIO_BOAS_VINDAS.len() + 32);
    info.extend_from_slice(DOMINIO_BOAS_VINDAS);
    info.extend_from_slice(transcrito);
    let mut chave = [0u8; 32];
    hk.expand(&info, &mut chave)
        .map_err(|e| ErroRede::Cripto(format!("falha HKDF no ingresso direto: {e}")))?;
    Ok(chave)
}

fn ecdh(secreto: &StaticSecret, publica: &[u8; 32]) -> ResRede<[u8; 32]> {
    let compartilhado = secreto.diffie_hellman(&PublicKey::from(*publica));
    if !compartilhado.was_contributory() {
        return Err(ErroRede::Cripto(
            "chave X25519 de ordem baixa no ingresso direto".into(),
        ));
    }
    Ok(*compartilhado.as_bytes())
}

fn aleatorio32() -> ResRede<[u8; 32]> {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b)
        .map_err(|e| ErroRede::Cripto(format!("falha no CSPRNG do ingresso direto: {e}")))?;
    Ok(b)
}

fn nome_ok(s: &str, max: usize) -> bool {
    let t = s.trim();
    !t.is_empty() && t.len() <= max && !t.chars().any(char::is_control)
}

fn validar_pedido(p: &PedidoIngressoDireto) -> bool {
    p.v == VERSAO_INGRESSO_DIRETO
        && p.papel == PapelDispositivo::Companion
        && nome_ok(&p.nome_dispositivo, 256)
        && nome_ok(&p.os, 64)
        && nome_ok(&p.device_id, 64)
}

// ---------- servidor ----------

/// Identidade pública do PC que atende o ingresso direto.
#[derive(Clone, Debug)]
pub struct IdentidadeServidorIngresso {
    pub nome: String,
    pub device_id: String,
    /// SHA-256 do certificado TLS apresentado nesta conexão.
    pub cert_fp_sha256: [u8; 32],
}

async fn recusar<S: AsyncWrite + Unpin>(stream: &mut S, motivo: MotivoRecusaIngresso) -> ErroRede {
    let _ = escrever_json_com_timeout(
        stream,
        &RespostaPedido::Recusa(RecusaIngressoDireto { motivo }),
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio de recusa do ingresso direto",
    )
    .await;
    erro_recusa(motivo)
}

/// Atende uma conexão `ALPN atelier-ingresso-direto/1` no PC.
///
/// `elegibilidade` roda depois do limite de taxa e diz se este PC aceita ingresso direto agora
/// (rede ativa, admin, controle remoto liberado). `aprovacao` entrega o pedido (com SAS) à UI do PC e
/// espera o Aceitar/Recusar; `emitir_delegacao` persiste o `Delegar` **antes** de qualquer segredo sair.
#[allow(clippy::too_many_arguments)]
pub async fn atender_ingresso_direto_servidor<S, T, E, F, FutF, G, FutG>(
    mut stream: S,
    tls_exporter: [u8; 32],
    peer_ip: IpAddr,
    sessao_id: String,
    controlador: &ControladorIngressoDireto,
    servidor: &IdentidadeServidorIngresso,
    elegibilidade: E,
    aprovacao: AprovacaoServidor,
    emitir_delegacao: F,
    ao_falhar_ack: G,
) -> ResRede<ResultadoPareamentoServidor>
where
    S: AsyncRead + AsyncWrite + Unpin,
    E: FnOnce() -> Result<(), MotivoRecusaIngresso>,
    F: FnOnce(&SolicitacaoDelegacao) -> FutF,
    FutF: Future<Output = ResRede<(PacoteBoasVindas, T)>>,
    G: FnOnce(T) -> FutG,
    FutG: Future<Output = ()>,
{
    let pedido: PedidoIngressoDireto = ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "leitura PedidoIngressoDireto",
    )
    .await?;

    if let Err(m) = controlador.registrar_tentativa(peer_ip) {
        return Err(recusar(&mut stream, m).await);
    }
    if let Err(m) = elegibilidade() {
        return Err(recusar(&mut stream, m).await);
    }
    if !validar_pedido(&pedido) {
        return Err(recusar(&mut stream, MotivoRecusaIngresso::PedidoInvalido).await);
    }
    let _reserva = match controlador.reservar_pendente() {
        Ok(r) => r,
        Err(m) => return Err(recusar(&mut stream, m).await),
    };
    let inicio = Instant::now();
    let ttl = controlador.ttl_pendente();

    let mut segredo_efemero = aleatorio32()?;
    let secreto = StaticSecret::from(segredo_efemero);
    segredo_efemero.zeroize();
    let x25519_pub_servidor = PublicKey::from(&secreto).to_bytes();
    let nonce_servidor = aleatorio32()?;
    escrever_json_com_timeout(
        &mut stream,
        &RespostaPedido::Desafio(DesafioIngressoDireto {
            sessao_id: sessao_id.clone(),
            nome_servidor: servidor.nome.clone(),
            device_id_servidor: servidor.device_id.clone(),
            cert_fp_sha256: servidor.cert_fp_sha256,
            x25519_pub_servidor,
            nonce_servidor,
        }),
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio DesafioIngressoDireto",
    )
    .await?;

    let rev: RevelacaoIngressoDireto = ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        PRAZO_REVELACAO,
        "leitura RevelacaoIngressoDireto",
    )
    .await?;
    if compromisso(&rev.device_pub, &rev.x25519_pub, &rev.nonce_cliente) != pedido.compromisso {
        return Err(recusar(&mut stream, MotivoRecusaIngresso::CompromissoInvalido).await);
    }

    let transcrito = transcrito_sas(
        &servidor.cert_fp_sha256,
        &rev.device_pub,
        &rev.x25519_pub,
        &x25519_pub_servidor,
        &rev.nonce_cliente,
        &nonce_servidor,
    );
    let sas = sas_de_transcrito(&transcrito);
    let mut segredo_ecdh = ecdh(&secreto, &rev.x25519_pub)?;
    let mut chave = derivar_chave_boas_vindas(&segredo_ecdh, &tls_exporter, &transcrito)?;
    segredo_ecdh.zeroize();

    let solicitacao = SolicitacaoDelegacao {
        device_id: pedido.device_id.clone(),
        device_pub: rev.device_pub,
        x25519_pub: rev.x25519_pub,
        nome: pedido.nome_dispositivo.trim().to_owned(),
        papel: PapelDispositivo::Companion,
        os: pedido.os.trim().to_owned(),
        agentes_disponiveis: Vec::new(),
    };

    let _ = aprovacao.tx_pedido.send(PedidoAprovacaoPareamento {
        metodo: "ingresso_direto".into(),
        sas: Some(sas.clone()),
        candidato_nome: solicitacao.nome.clone(),
        candidato_os: solicitacao.os.clone(),
        papel: PapelDispositivo::Companion,
    });

    // Espera a decisão humana; se o celular fechar a conexão (cancelou), libera o pedido pendente.
    let prazo = ttl.saturating_sub(inicio.elapsed());
    let decisao: Result<bool, MotivoRecusaIngresso> = {
        let mut sonda = [0u8; 1];
        tokio::select! {
            r = tokio::time::timeout(prazo, aprovacao.rx_aprovacao) => match r {
                Ok(Ok(true)) => Ok(true),
                Ok(Ok(false)) | Ok(Err(_)) => Err(MotivoRecusaIngresso::RecusadoPeloUsuario),
                Err(_) => Err(MotivoRecusaIngresso::Expirado),
            },
            _ = stream.read(&mut sonda) => {
                chave.zeroize();
                return Err(ErroRede::Pareamento("ingresso direto cancelado pelo celular".into()));
            }
        }
    };
    if let Err(motivo) = decisao {
        chave.zeroize();
        let _ = escrever_json_com_timeout(
            &mut stream,
            &DecisaoIngresso::Recusa(RecusaIngressoDireto { motivo }),
            LIMITE_FRAME_CONTROLE,
            TIMEOUT_FRAME_PAREAMENTO,
            "envio de decisão (recusa)",
        )
        .await;
        return Err(erro_recusa(motivo));
    }

    // B3: persiste `Delegar` no log ANTES de enviar qualquer chave.
    let (boas_vindas, contexto) = match emitir_delegacao(&solicitacao).await {
        Ok(par) => par,
        Err(e) => {
            chave.zeroize();
            return Err(e);
        }
    };
    let aad_bv = montar_aad_pareamento(AAD_BOAS_VINDAS, &tls_exporter);
    let env_bv = match cifrar_json(&chave, &aad_bv, &boas_vindas) {
        Ok(e) => e,
        Err(e) => {
            chave.zeroize();
            ao_falhar_ack(contexto).await;
            return Err(e);
        }
    };
    let enviado = async {
        escrever_json_com_timeout(
            &mut stream,
            &DecisaoIngresso::Aprovado,
            LIMITE_FRAME_CONTROLE,
            TIMEOUT_FRAME_PAREAMENTO,
            "envio de decisão (aprovado)",
        )
        .await?;
        escrever_json_com_timeout(
            &mut stream,
            &env_bv,
            LIMITE_FRAME_PADRAO,
            TIMEOUT_BOAS_VINDAS,
            "envio PacoteBoasVindas",
        )
        .await
    }
    .await;
    if let Err(e) = enviado {
        chave.zeroize();
        ao_falhar_ack(contexto).await;
        return Err(e);
    }

    let env_ack: EnvelopeCifrado = match ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_BOAS_VINDAS,
        "leitura ACK boas-vindas",
    )
    .await
    {
        Ok(e) => e,
        Err(e) => {
            chave.zeroize();
            ao_falhar_ack(contexto).await;
            return Err(e);
        }
    };
    let aad_ack = montar_aad_pareamento(AAD_ACK_BOAS_VINDAS, &tls_exporter);
    let ack: ResRede<FrameAckBoasVindas> = decifrar_json(&chave, &aad_ack, &env_ack);
    if !matches!(ack, Ok(FrameAckBoasVindas { recebido: true })) {
        chave.zeroize();
        ao_falhar_ack(contexto).await;
        return Err(ErroRede::Pareamento(
            "celular não confirmou o recebimento e a persistência das boas-vindas".into(),
        ));
    }

    let aad_commit = montar_aad_pareamento(AAD_COMMIT_SERVIDOR, &tls_exporter);
    if let Ok(env_commit) = cifrar_json(&chave, &aad_commit, &FrameAckBoasVindas { recebido: true }) {
        let _ = escrever_json_com_timeout(
            &mut stream,
            &env_commit,
            LIMITE_FRAME_CONTROLE,
            TIMEOUT_FRAME_PAREAMENTO,
            "envio confirmação final servidor",
        )
        .await;
    }
    chave.zeroize();
    Ok(ResultadoPareamentoServidor {
        solicitacao,
        sas_confirmado: Some(sas),
    })
}

// ---------- cliente ----------

/// Ingresso direto depois do desafio: o celular já tem o SAS e aguarda o Aceitar no PC.
/// Soltar o valor fecha a conexão (cancelamento limpo).
pub struct IngressoDiretoPendente {
    stream: ClientTlsStream<TcpStream>,
    tls_exporter: [u8; 32],
    chave: [u8; 32],
    pub sessao_id: String,
    pub sas: String,
    pub nome_servidor: String,
    pub device_id_servidor: String,
}

impl Drop for IngressoDiretoPendente {
    fn drop(&mut self) {
        self.chave.zeroize();
    }
}

/// Fase 1: conecta (TLS sem pin prévio), envia o pedido, confere o desafio e revela as chaves.
/// Nada secreto é recebido aqui.
pub async fn iniciar_ingresso_direto_cliente(
    endereco: SocketAddr,
    solicitacao: &SolicitacaoDelegacao,
    x25519_secreto: &[u8; 32],
    timeout_conexao: Duration,
) -> ResRede<IngressoDiretoPendente> {
    let secreto = StaticSecret::from(*x25519_secreto);
    let x25519_pub = PublicKey::from(&secreto).to_bytes();
    if x25519_pub != solicitacao.x25519_pub {
        return Err(ErroRede::Invalido(
            "x25519 do celular diverge da solicitação".into(),
        ));
    }
    let (mut stream, tls_exporter) = conectar_tls_ingresso_direto(endereco, timeout_conexao).await?;
    let fp_visto = {
        let certs = stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|c| c.first())
            .ok_or_else(|| ErroRede::NaoAutorizado("o PC não apresentou certificado TLS".into()))?;
        fingerprint_certificado(certs.as_ref())
    };

    let nonce_cliente = aleatorio32()?;
    escrever_json_com_timeout(
        &mut stream,
        &PedidoIngressoDireto {
            v: VERSAO_INGRESSO_DIRETO,
            nome_dispositivo: solicitacao.nome.clone(),
            os: solicitacao.os.clone(),
            papel: solicitacao.papel,
            device_id: solicitacao.device_id.clone(),
            compromisso: compromisso(&solicitacao.device_pub, &x25519_pub, &nonce_cliente),
        },
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio PedidoIngressoDireto",
    )
    .await?;

    let resposta: RespostaPedido = ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "leitura DesafioIngressoDireto",
    )
    .await?;
    let desafio = match resposta {
        RespostaPedido::Desafio(d) => d,
        RespostaPedido::Recusa(r) => return Err(erro_recusa(r.motivo)),
    };
    if desafio.cert_fp_sha256 != fp_visto {
        return Err(ErroRede::NaoAutorizado(
            "o fingerprint informado pelo PC não é o do certificado TLS apresentado".into(),
        ));
    }

    escrever_json_com_timeout(
        &mut stream,
        &RevelacaoIngressoDireto {
            device_pub: solicitacao.device_pub,
            x25519_pub,
            nonce_cliente,
        },
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio RevelacaoIngressoDireto",
    )
    .await?;

    let transcrito = transcrito_sas(
        &desafio.cert_fp_sha256,
        &solicitacao.device_pub,
        &x25519_pub,
        &desafio.x25519_pub_servidor,
        &nonce_cliente,
        &desafio.nonce_servidor,
    );
    let mut segredo = ecdh(&secreto, &desafio.x25519_pub_servidor)?;
    let chave = derivar_chave_boas_vindas(&segredo, &tls_exporter, &transcrito)?;
    segredo.zeroize();
    Ok(IngressoDiretoPendente {
        stream,
        tls_exporter,
        chave,
        sessao_id: desafio.sessao_id,
        sas: sas_de_transcrito(&transcrito),
        nome_servidor: desafio.nome_servidor,
        device_id_servidor: desafio.device_id_servidor,
    })
}

impl IngressoDiretoPendente {
    /// Fase 2: espera o Aceitar/Recusar do PC (até `prazo`), valida e persiste as boas-vindas
    /// via `validar_e_persistir` **antes** do ACK.
    pub async fn aguardar_aprovacao<R, F, Fut>(
        mut self,
        prazo: Duration,
        validar_e_persistir: F,
    ) -> ResRede<R>
    where
        F: FnOnce(PacoteBoasVindas) -> Fut,
        Fut: Future<Output = ResRede<R>>,
    {
        let decisao: DecisaoIngresso = ler_json_com_timeout(
            &mut self.stream,
            LIMITE_FRAME_CONTROLE,
            prazo,
            "aguardando aprovação humana no PC",
        )
        .await?;
        match decisao {
            DecisaoIngresso::Recusa(r) => Err(erro_recusa(r.motivo)),
            DecisaoIngresso::Aprovado => {
                receber_boas_vindas_validar_e_enviar_ack(
                    &mut self.stream,
                    &self.tls_exporter,
                    &self.chave,
                    validar_e_persistir,
                )
                .await
            }
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn limite_de_taxa_por_ip_e_pendente_unico() {
        let c = ControladorIngressoDireto::default();
        let ip: IpAddr = "10.0.0.5".parse().unwrap();
        let outro: IpAddr = "10.0.0.6".parse().unwrap();
        for _ in 0..MAX_PEDIDOS_POR_JANELA_IP {
            assert!(c.registrar_tentativa(ip).is_ok());
        }
        assert_eq!(c.registrar_tentativa(ip), Err(MotivoRecusaIngresso::LimiteTaxa));
        assert!(c.registrar_tentativa(outro).is_ok());

        let r = c.reservar_pendente().unwrap();
        assert!(c.ha_pendente());
        assert_eq!(c.reservar_pendente().err(), Some(MotivoRecusaIngresso::Ocupado));
        drop(r);
        assert!(!c.ha_pendente());
        assert!(c.reservar_pendente().is_ok());
    }

    #[test]
    fn reserva_expirada_nao_libera_a_reserva_atual() {
        let c = ControladorIngressoDireto::default();
        let primeira = c.reservar_pendente().unwrap();
        // Simula a expiração sem depender do relógio do teste.
        c.estado.lock().unwrap().pendente.as_mut().unwrap().1 = Instant::now();
        let segunda = c.reservar_pendente().unwrap();

        drop(primeira);
        assert_eq!(c.reservar_pendente().err(), Some(MotivoRecusaIngresso::Ocupado));
        drop(segunda);
        assert!(!c.ha_pendente());
    }

    #[test]
    fn pendente_expira_pelo_ttl_e_janela_libera_o_ip() {
        let c = ControladorIngressoDireto::com_limites(
            1,
            Duration::from_millis(40),
            Duration::from_millis(40),
        );
        let ip: IpAddr = "10.0.0.5".parse().unwrap();
        assert!(c.registrar_tentativa(ip).is_ok());
        assert!(c.registrar_tentativa(ip).is_err());
        let _r = c.reservar_pendente().unwrap();
        assert!(c.reservar_pendente().is_err());
        std::thread::sleep(Duration::from_millis(60));
        assert!(c.registrar_tentativa(ip).is_ok());
        assert!(c.reservar_pendente().is_ok());
    }

    #[test]
    fn sas_tem_seis_digitos_e_depende_de_cada_campo() {
        let base = [1u8; 32];
        let t = transcrito_sas(&base, &[2; 32], &[3; 32], &[4; 32], &[5; 32], &[6; 32]);
        let sas = sas_de_transcrito(&t);
        assert_eq!(sas.len(), 6);
        assert!(sas.bytes().all(|b| b.is_ascii_digit()));
        let t2 = transcrito_sas(&base, &[2; 32], &[3; 32], &[4; 32], &[5; 32], &[7; 32]);
        assert_ne!(t, t2);
    }

    // ---------- protocolo ponta a ponta com TLS real ----------

    use crate::rede::cripto::ChaveSimetrica;
    use crate::rede::tipos::{AtestadoVigencia, CabecaLog};
    use crate::rede::transporte::{
        ConexaoEntrada, ConfigServidorTransporte, IdentidadeTransporte, OpcoesTransporte,
        ValidadorConexao, aceitar_conexao_entrada_com_ingresso, gerar_certificado_anonimo,
    };
    use ed25519_dalek::SigningKey;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    struct ValidadorDummy;
    impl ValidadorConexao for ValidadorDummy {
        fn validar_par(&self, _: &[u8; 32], _: &AtestadoVigencia) -> ResRede<()> {
            Ok(())
        }
    }

    fn id_dummy() -> IdentidadeTransporte {
        let chave = SigningKey::from_bytes(&[7u8; 32]);
        let device_pub = chave.verifying_key().to_bytes();
        IdentidadeTransporte {
            k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes([8u8; 32]))],
            chave_privada: chave,
            atestado: AtestadoVigencia {
                device_pub,
                dono_id: "dono".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                emitido_em: 1_750_000_000,
                expira_em: 1_750_000_000 + 86_400 * 180,
                cabeca_log: CabecaLog { seq: 1, hash: [1u8; 32] },
                assinaturas: vec![],
            },
        }
    }

    fn solicitacao_celular() -> (SolicitacaoDelegacao, [u8; 32]) {
        let x_sec = [0x33u8; 32];
        let x_pub = PublicKey::from(&StaticSecret::from(x_sec)).to_bytes();
        (
            SolicitacaoDelegacao {
                device_id: "celular-1".into(),
                device_pub: [0x11; 32],
                x25519_pub: x_pub,
                nome: "Pixel".into(),
                papel: PapelDispositivo::Companion,
                os: "android".into(),
                agentes_disponiveis: vec![],
            },
            x_sec,
        )
    }

    struct Servidor {
        addr: SocketAddr,
        listener: Arc<TcpListener>,
        cfg: ConfigServidorTransporte,
        servidor: IdentidadeServidorIngresso,
        controlador: ControladorIngressoDireto,
    }

    async fn montar() -> Servidor {
        let cert = gerar_certificado_anonimo().unwrap();
        let cfg = ConfigServidorTransporte::novo(&cert).unwrap();
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        Servidor {
            addr: listener.local_addr().unwrap(),
            listener,
            cfg,
            servidor: IdentidadeServidorIngresso {
                nome: "PC-A".into(),
                device_id: "pc-a".into(),
                cert_fp_sha256: cert.fingerprint_sha256,
            },
            controlador: ControladorIngressoDireto::default(),
        }
    }

    /// Atende uma conexão; devolve (pedido de aprovação, resultado).
    fn atender(
        s: &Servidor,
        elegivel: Result<(), MotivoRecusaIngresso>,
        decisao: Option<bool>,
        delegou: Arc<AtomicBool>,
    ) -> tokio::task::JoinHandle<(Option<PedidoAprovacaoPareamento>, ResRede<ResultadoPareamentoServidor>)>
    {
        let l = Arc::clone(&s.listener);
        let cfg = s.cfg.clone();
        let servidor = s.servidor.clone();
        let ctrl = s.controlador.clone();
        tokio::spawn(async move {
            let (tcp, peer) = l.accept().await.unwrap();
            let ConexaoEntrada::IngressoDireto { stream, tls_exporter, peer_addr } =
                aceitar_conexao_entrada_com_ingresso(
                    tcp, peer, &cfg, false, true, &id_dummy(), &ValidadorDummy,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
            else {
                panic!("esperava ingresso direto");
            };
            let (tx_ped, rx_ped) = oneshot::channel();
            let (tx_ok, rx_ok) = oneshot::channel();
            if let Some(d) = decisao {
                // aprova/recusa assim que o pedido chegar
                tokio::spawn(async move {
                    // o pedido só existe depois do SAS; o envio do `tx_ok` é imediato
                    let _ = tx_ok.send(d);
                });
            } else {
                std::mem::forget(tx_ok);
            }
            let res = atender_ingresso_direto_servidor(
                stream,
                tls_exporter,
                peer_addr.ip(),
                "sessao-1".into(),
                &ctrl,
                &servidor,
                || elegivel,
                AprovacaoServidor { tx_pedido: tx_ped, rx_aprovacao: rx_ok },
                |_s| {
                    delegou.store(true, Ordering::SeqCst);
                    async {
                        Ok((
                            PacoteBoasVindas {
                                dono_id: "dono".into(),
                                atestado: None,
                                envelopes: vec![],
                                enderecos_pares: vec!["127.0.0.1:7478".into()],
                                payload_extra: b"segredo".to_vec(),
                            },
                            (),
                        ))
                    }
                },
                |_| async {},
            )
            .await;
            (rx_ped.await.ok(), res)
        })
    }

    #[tokio::test]
    async fn aprovacao_entrega_boas_vindas_e_os_dois_lados_veem_o_mesmo_sas() {
        let s = montar().await;
        let delegou = Arc::new(AtomicBool::new(false));
        let srv = atender(&s, Ok(()), Some(true), Arc::clone(&delegou));
        let (sol, x_sec) = solicitacao_celular();
        let pendente = iniciar_ingresso_direto_cliente(s.addr, &sol, &x_sec, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(pendente.sas.len(), 6);
        assert_eq!(pendente.nome_servidor, "PC-A");
        let sas_cliente = pendente.sas.clone();
        let bv = pendente
            .aguardar_aprovacao(Duration::from_secs(5), |bv| async move { Ok(bv) })
            .await
            .unwrap();
        assert_eq!(bv.payload_extra, b"segredo");
        let (pedido, res) = srv.await.unwrap();
        let pedido = pedido.unwrap();
        assert_eq!(pedido.metodo, "ingresso_direto");
        assert_eq!(pedido.sas.as_deref(), Some(sas_cliente.as_str()));
        assert_eq!(pedido.candidato_nome, "Pixel");
        assert!(delegou.load(Ordering::SeqCst));
        assert_eq!(res.unwrap().sas_confirmado.as_deref(), Some(sas_cliente.as_str()));
    }

    #[tokio::test]
    async fn recusa_humana_nao_vaza_segredo_nem_persiste_delegacao() {
        let s = montar().await;
        let delegou = Arc::new(AtomicBool::new(false));
        let srv = atender(&s, Ok(()), Some(false), Arc::clone(&delegou));
        let (sol, x_sec) = solicitacao_celular();
        let pendente = iniciar_ingresso_direto_cliente(s.addr, &sol, &x_sec, Duration::from_secs(2))
            .await
            .unwrap();
        let err = pendente
            .aguardar_aprovacao(Duration::from_secs(5), |bv| async move { Ok(bv) })
            .await
            .unwrap_err();
        assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::RecusadoPeloUsuario));
        let (_, res) = srv.await.unwrap();
        assert!(res.is_err());
        assert!(!delegou.load(Ordering::SeqCst), "Delegar não pode ser gravado antes da aprovação");
    }

    #[tokio::test]
    async fn pc_inelegivel_e_pc_ocupado_recusam_sem_desafio() {
        let s = montar().await;
        let (sol, x_sec) = solicitacao_celular();
        let srv = atender(
            &s,
            Err(MotivoRecusaIngresso::ControleRemotoBloqueado),
            None,
            Arc::new(AtomicBool::new(false)),
        );
        let err = iniciar_ingresso_direto_cliente(s.addr, &sol, &x_sec, Duration::from_secs(2))
            .await
            .err()
            .unwrap();
        assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::ControleRemotoBloqueado));
        let _ = srv.await;

        // outro pedido já pendente: este recebe "ocupado"
        let _reserva = s.controlador.reservar_pendente().unwrap();
        let srv = atender(&s, Ok(()), None, Arc::new(AtomicBool::new(false)));
        let err = iniciar_ingresso_direto_cliente(s.addr, &sol, &x_sec, Duration::from_secs(2))
            .await
            .err()
            .unwrap();
        assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::Ocupado));
        let _ = srv.await;
    }

    #[tokio::test]
    async fn quarto_pedido_no_minuto_do_mesmo_ip_leva_limite_de_taxa() {
        let s = montar().await;
        let (sol, x_sec) = solicitacao_celular();
        for _ in 0..MAX_PEDIDOS_POR_JANELA_IP {
            let srv = atender(&s, Err(MotivoRecusaIngresso::NaoAdmin), None, Arc::new(AtomicBool::new(false)));
            let err = iniciar_ingresso_direto_cliente(s.addr, &sol, &x_sec, Duration::from_secs(2))
                .await
                .err()
                .unwrap();
            assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::NaoAdmin));
            let _ = srv.await;
        }
        let srv = atender(&s, Ok(()), None, Arc::new(AtomicBool::new(false)));
        let err = iniciar_ingresso_direto_cliente(s.addr, &sol, &x_sec, Duration::from_secs(2))
            .await
            .err()
            .unwrap();
        assert_eq!(motivo_de_erro(&err), Some(MotivoRecusaIngresso::LimiteTaxa));
        let _ = srv.await;
    }

    #[tokio::test]
    async fn cancelamento_do_celular_libera_o_pedido_pendente() {
        let s = montar().await;
        let (sol, x_sec) = solicitacao_celular();
        let srv = atender(&s, Ok(()), None, Arc::new(AtomicBool::new(false)));
        let pendente = iniciar_ingresso_direto_cliente(s.addr, &sol, &x_sec, Duration::from_secs(2))
            .await
            .unwrap();
        assert!(s.controlador.ha_pendente());
        drop(pendente);
        let (_, res) = tokio::time::timeout(Duration::from_secs(3), srv).await.unwrap().unwrap();
        assert!(res.is_err());
        assert!(!s.controlador.ha_pendente());
    }


    #[test]
    fn motivo_de_erro_faz_ida_e_volta() {
        let e = erro_recusa(MotivoRecusaIngresso::LimiteTaxa);
        assert_eq!(motivo_de_erro(&e), Some(MotivoRecusaIngresso::LimiteTaxa));
        assert_eq!(motivo_de_erro(&ErroRede::Timeout("x".into())), None);
    }
}
