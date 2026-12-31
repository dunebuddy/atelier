//! Transporte mTLS em 2 canais na mesma porta TCP, TLS 1.3 externo anônimo
//! (anti-enumeração em 2s), prova mútua vinculada ao `tls_exporter`, payload
//! `AuthCliente` cifrado sob `K_rede`, carência multi-chave de `K_rede`,
//! `LazyConfigAcceptor` para ocultar `ALPN atelier-pair/1` quando a janela está
//! fechada, heartbeat cancel-safe 5s/15s e escuta seletiva em interfaces privadas.
//!
//! Usa exclusivamente `rustls` com o provedor criptográfico `ring` (zero `aws-lc-rs`).

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{
    CryptoProvider, WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature,
};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::server::TlsStream as ServerTlsStream;
use tokio_rustls::{LazyConfigAcceptor, TlsConnector};
use zeroize::Zeroizing;

use super::cripto::ChaveSimetrica;
use super::log_dispositivos::EventoLogDispositivos;
use super::tipos::{AtestadoVigencia, CanalTransporte, EnvelopeChave, ErroRede, ResRede};
use super::{
    ALPN_INGRESSO_DIRETO, ALPN_PAREAMENTO, ALPN_REDE, HEARTBEAT_INTERVALO_SEGS, HEARTBEAT_TIMEOUT_SEGS, TIMEOUT_AUTH_SEGS,
};

type HmacSha256 = Hmac<Sha256>;

/// Rótulo do RFC 5705 / TLS 1.3 exporter usado para amarrar autenticação e pareamento ao túnel TLS.
pub const ROTULO_EXPORTER_REDE: &[u8] = b"EXPORTER-atelier-rede-v2";

/// Limite máximo para frames de autenticação e controle antes/durante o handshake (64 KiB).
pub const LIMITE_FRAME_CONTROLE: usize = 64 * 1024;

/// Limite máximo padrão para frames de dados no transporte (4 MiB).
pub const LIMITE_FRAME_PADRAO: usize = 4 * 1024 * 1024;

/// Máximo de versões históricas de `K_rede` aceitas no anel de transporte (servidor/receptor).
pub const MAX_HISTORICO_K_REDE_TRANSPORTE: usize = 128;

/// Máximo de versões de `K_rede` tentadas em fallback ordenado pelo cliente ao conectar.
pub const MAX_FALLBACK_K_REDE_CLIENTE: usize = 16;

/// Quadros de controle JSON trafegados sobre o canal `Urgente` após a autenticação mTLS
/// (Camada 0 de credenciais + renovação de vigência + sincronização de log).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum MensagemControleRede {
    RenovarPedido {
        atestado: AtestadoVigencia,
    },
    RenovarResposta {
        atestado: AtestadoVigencia,
    },
    SincronizarLog {
        eventos: Vec<EventoLogDispositivos>,
    },
    ErroControle {
        mensagem: String,
    },
    CredenciaisSyncPedido {
        ultimo_seq_log: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash_cabeca: Option<[u8; 32]>,
        versao_k_rede: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renovar_atestado: Option<AtestadoVigencia>,
    },
    CredenciaisSyncResposta {
        #[serde(default)]
        eventos_log: Vec<EventoLogDispositivos>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        envelope_k_rede: Option<EnvelopeChave>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        atestado_renovado: Option<AtestadoVigencia>,
        #[serde(default)]
        atestados_pares: Vec<AtestadoVigencia>,
    },
}

const CONTEXTO_AUTH_CLIENTE: &[u8] = b"atelier-auth-cli-v2";
const CONTEXTO_AUTH_SERVIDOR: &[u8] = b"atelier-auth-srv-v2";
const CONTEXTO_AUTH_CLI_ENC: &[u8] = b"atelier-auth-cli-enc-v2";
const TAG_QUADRO_PING: u8 = 0x01;
const TAG_QUADRO_PONG: u8 = 0x02;
const TAG_QUADRO_DADOS: u8 = 0x03;

static PROVEDOR_RING: OnceLock<Arc<CryptoProvider>> = OnceLock::new();

/// Retorna o `CryptoProvider` explícito baseado em `ring` (zero `aws-lc-rs`),
/// instalando-o como padrão de processo na primeira chamada se ainda não houver um.
#[allow(deprecated)]
pub fn provedor_crypto_ring() -> Arc<CryptoProvider> {
    PROVEDOR_RING
        .get_or_init(|| {
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let _ = CryptoProvider::install_default(rustls::crypto::ring::default_provider());
            provider
        })
        .clone()
}

/// Interface de rede elegível para escuta ou anúncio da Rede Pessoal.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct InterfaceElegivel {
    pub nome: String,
    pub ip: IpAddr,
    /// `"lan"`, `"tailscale"` ou `"cgnat"`.
    pub rota: String,
    /// `true` apenas para interfaces LAN ou Tailscale reais; `false` para `"cgnat"`
    /// e para bridges/interfaces virtuais (`docker*`, `br-*`, `virbr*`, `veth*`, `podman*`, `cni*`).
    pub padrao_selecionada: bool,
}

/// Identifica nomes de interface típicos do Tailscale (`tailscale*`, `ts*`, `utun*`).
pub fn eh_interface_tailscale(nome: &str) -> bool {
    let n = nome.trim().to_ascii_lowercase();
    if n.is_empty() {
        return false;
    }
    if n.contains("tailscale") || n.starts_with("utun") {
        return true;
    }
    if n == "ts" || n.starts_with("ts-") || n.starts_with("ts_") {
        return true;
    }
    if let Some(resto) = n.strip_prefix("ts")
        && !resto.is_empty()
        && resto.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

/// Identifica bridges e interfaces virtuais locais que não devem vir marcadas por padrão.
pub fn eh_interface_virtual(nome: &str) -> bool {
    let n = nome.trim().to_ascii_lowercase();
    const PREFIXOS: &[&str] = &[
        "docker", "br-", "virbr", "veth", "podman", "cni", "lxcbr", "incusbr", "vboxnet", "vmnet",
    ];
    PREFIXOS.iter().any(|p| n.starts_with(p))
}

/// Classifica um IP privado elegível em `"lan"`, `"tailscale"` (IPv6 `fd7a:115c:a1e0::/48`)
/// ou `"cgnat"` (`100.64.0.0/10` sem nome de interface confirmando Tailscale).
///
/// Rejeita IPs públicos, loopback (`127/8`, `::1`), não especificados (`0.0.0.0`, `::`),
/// link-local IPv4 (`169.254/16`), **link-local IPv6 (`fe80::/10`)** (pois o bind sem
/// `scope_id` falha com `EINVAL` no Linux/Windows) e multicast.
pub fn classificar_ip_privado(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            // CGNAT / Tailscale IPv4: 100.64.0.0/10 (100.64.0.0 - 100.127.255.255)
            // Sem o nome da interface, classifica conservadoramente como "cgnat".
            if a == 100 && (b & 0b1100_0000) == 64 {
                return Some("cgnat");
            }
            // RFC 1918: 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
            if a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) {
                return Some("lan");
            }
            None
        }
        IpAddr::V6(v6) => {
            // Link-local IPv6 (fe80::/10) é explicitamente descartado (bind sem scope_id dá EINVAL).
            if v6.is_unicast_link_local() {
                return None;
            }
            let segs = v6.segments();
            // Tailscale IPv6: fd7a:115c:a1e0::/48
            if segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0 {
                return Some("tailscale");
            }
            // ULA IPv6: fc00::/7
            if (segs[0] & 0xfe00) == 0xfc00 {
                return Some("lan");
            }
            None
        }
    }
}

/// Classifica um par `(nome_interface, ip)` distinguindo `"tailscale"` de `"cgnat"`.
pub fn classificar_interface_privada(nome: &str, ip: IpAddr) -> Option<&'static str> {
    let base = classificar_ip_privado(ip)?;
    if base == "cgnat" && eh_interface_tailscale(nome) {
        return Some("tailscale");
    }
    Some(base)
}

/// Monta um [`InterfaceElegivel`] a partir de `(nome, ip)` se for privado e elegível.
pub fn construir_interface_elegivel(nome: String, ip: IpAddr) -> Option<InterfaceElegivel> {
    let rota = classificar_interface_privada(&nome, ip)?;
    let padrao_selecionada =
        matches!(rota, "lan" | "tailscale") && !eh_interface_virtual(&nome);
    Some(InterfaceElegivel {
        nome,
        ip,
        rota: rota.to_string(),
        padrao_selecionada,
    })
}

/// Lista apenas interfaces privadas elegíveis (LAN, Tailscale e CGNAT) presentes na máquina.
///
/// Nunca inclui `0.0.0.0`, `::`, loopback, IPv6 link-local (`fe80::/10`) nem endereços públicos.
pub fn listar_interfaces_privadas() -> ResRede<Vec<InterfaceElegivel>> {
    let ifaces = if_addrs::get_if_addrs()
        .map_err(|e| ErroRede::Io(format!("falha ao listar interfaces de rede: {e}")))?;

    let mut resultado = Vec::new();
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        let ip = iface.ip();
        if let IpAddr::V6(v6) = ip
            && v6.is_unicast_link_local()
        {
            continue;
        }
        if let Some(item) = construir_interface_elegivel(iface.name, ip) {
            resultado.push(item);
        }
    }
    Ok(resultado)
}

/// Abre listeners TCP exclusivamente nos IPs informados.
///
/// **Proíbe categoricamente** escuta cega em `0.0.0.0` ou `::`, IPv6 link-local (`fe80::/10`)
/// e IPs públicos. Aceita IPs privados (`lan` / `tailscale` / `cgnat`) e, quando
/// `permitir_loopback` for `true`, loopback explícito (`127.0.0.1` / `::1`) para testes locais.
pub async fn vincular_ouvintes_seletivos(
    ips: &[IpAddr],
    porta: u16,
    permitir_loopback: bool,
) -> ResRede<Vec<TcpListener>> {
    if ips.is_empty() {
        return Err(ErroRede::Invalido(
            "nenhum endereço de interface selecionado para escuta".into(),
        ));
    }

    let mut ouvintes = Vec::with_capacity(ips.len());
    for &ip in ips {
        if ip.is_unspecified() {
            return Err(ErroRede::Invalido(format!(
                "escuta cega em {ip} é proibida; selecione interfaces privadas explícitas"
            )));
        }
        let permitido = classificar_ip_privado(ip).is_some()
            || (permitir_loopback && ip.is_loopback());
        if !permitido {
            return Err(ErroRede::Invalido(format!(
                "endereço {ip} não pertence a uma interface privada elegível (LAN/Tailscale)"
            )));
        }
        let listener = TcpListener::bind(SocketAddr::new(ip, porta))
            .await
            .map_err(|e| ErroRede::Transporte(format!("falha ao vincular {ip}:{porta}: {e}")))?;
        ouvintes.push(listener);
    }

    Ok(ouvintes)
}

/// Certificado TLS 1.3 efêmero e anônimo mantido apenas em RAM (anti-enumeração).
pub struct CertificadoAnonimo {
    pub cert_der: CertificateDer<'static>,
    pub chave_der: PrivateKeyDer<'static>,
    pub fingerprint_sha256: [u8; 32],
}

impl Clone for CertificadoAnonimo {
    fn clone(&self) -> Self {
        Self {
            cert_der: self.cert_der.clone(),
            chave_der: self.chave_der.clone_key(),
            fingerprint_sha256: self.fingerprint_sha256,
        }
    }
}

/// Calcula o fingerprint `SHA-256` (32 bytes) de um certificado X.509 em DER.
pub fn fingerprint_certificado(der: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(der);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Gera um certificado TLS efêmero/anônimo em RAM via `rcgen` com `ring`.
///
/// Não contém hostname, SNI, `dono_id`, `device_id` nem menção ao Atelier.
/// O CN é um identificador hexadecimal aleatório de 128 bits.
pub fn gerar_certificado_anonimo() -> ResRede<CertificadoAnonimo> {
    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| ErroRede::Cripto(format!("falha ao gerar chave TLS efêmera: {e}")))?;

    let mut cn_bytes = [0u8; 16];
    getrandom::getrandom(&mut cn_bytes)
        .map_err(|e| ErroRede::Cripto(format!("falha no CSPRNG ao gerar CN anônimo: {e}")))?;
    let cn_hex = hex_minusculo(&cn_bytes);

    let mut params = CertificateParams::new(Vec::<String>::new())
        .map_err(|e| ErroRede::Cripto(format!("falha ao montar parâmetros do certificado: {e}")))?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn_hex);
    params.distinguished_name = dn;
    params.subject_alt_names.clear();

    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| ErroRede::Cripto(format!("falha ao autoassinar certificado efêmero: {e}")))?;

    let cert_der = cert.der().clone();
    let fingerprint_sha256 = fingerprint_certificado(cert_der.as_ref());
    let chave_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));

    Ok(CertificadoAnonimo {
        cert_der,
        chave_der,
        fingerprint_sha256,
    })
}

/// Verificador TLS customizado:
/// - Nunca bloqueia por `notAfter`, CA ou hostname (vigência é verificada no `AtestadoVigencia` pós-TLS).
/// - Valida sempre a assinatura criptográfica do handshake TLS 1.3 contra a chave pública do certificado.
/// - Quando `fingerprint_esperado` está presente (modo QR), exige igualdade exata de SHA-256 em tempo constante.
struct VerificadorServidorTls {
    fingerprint_esperado: Option<[u8; 32]>,
    algoritmos: WebPkiSupportedAlgorithms,
}

impl fmt::Debug for VerificadorServidorTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerificadorServidorTls")
            .field("tem_fingerprint_fixado", &self.fingerprint_esperado.is_some())
            .finish()
    }
}

impl VerificadorServidorTls {
    fn novo(provider: &CryptoProvider, fingerprint_esperado: Option<[u8; 32]>) -> Self {
        Self {
            fingerprint_esperado,
            algoritmos: provider.signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for VerificadorServidorTls {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if let Some(esperado) = self.fingerprint_esperado {
            let obtido = fingerprint_certificado(end_entity.as_ref());
            if !igual_tempo_constante(&obtido, &esperado) {
                return Err(RustlsError::InvalidCertificate(
                    CertificateError::BadSignature,
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls12_signature(message, cert, dss, &self.algoritmos)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13_signature(message, cert, dss, &self.algoritmos)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algoritmos.supported_schemes()
    }
}

/// Par de configurações TLS 1.3 de servidor pré-construídas para seleção dinâmica via
/// `LazyConfigAcceptor`:
/// - `cfg_so_rede`: anuncia apenas `ALPN_REDE` (usada quando a janela de pareamento está fechada);
/// - `cfg_rede_e_pareamento`: anuncia `ALPN_REDE` e `ALPN_PAREAMENTO` (quando a janela está aberta).
#[derive(Clone)]
pub struct ConfigServidorTransporte {
    pub cfg_so_rede: Arc<ServerConfig>,
    pub cfg_rede_e_pareamento: Arc<ServerConfig>,
    /// `ALPN_REDE` + `ALPN_INGRESSO_DIRETO` (ingresso direto por Nome/IP, sem janela de pareamento).
    pub cfg_rede_e_ingresso: Arc<ServerConfig>,
    /// `ALPN_REDE` + `ALPN_PAREAMENTO` + `ALPN_INGRESSO_DIRETO`.
    pub cfg_todos: Arc<ServerConfig>,
    /// SHA-256 do certificado TLS efêmero apresentado por este listener.
    pub cert_fp_sha256: [u8; 32],
}

impl ConfigServidorTransporte {
    pub fn novo(cert: &CertificadoAnonimo) -> ResRede<Self> {
        let cfg_so_rede = configurar_servidor_tls_com_alpns(cert, vec![ALPN_REDE.to_vec()])?;
        let cfg_rede_e_pareamento = configurar_servidor_tls_com_alpns(
            cert,
            vec![ALPN_REDE.to_vec(), ALPN_PAREAMENTO.to_vec()],
        )?;
        let cfg_rede_e_ingresso = configurar_servidor_tls_com_alpns(
            cert,
            vec![ALPN_REDE.to_vec(), ALPN_INGRESSO_DIRETO.to_vec()],
        )?;
        let cfg_todos = configurar_servidor_tls_com_alpns(
            cert,
            vec![
                ALPN_REDE.to_vec(),
                ALPN_PAREAMENTO.to_vec(),
                ALPN_INGRESSO_DIRETO.to_vec(),
            ],
        )?;
        Ok(Self {
            cfg_so_rede,
            cfg_rede_e_pareamento,
            cfg_rede_e_ingresso,
            cfg_todos,
            cert_fp_sha256: cert.fingerprint_sha256,
        })
    }
}

/// Constrói a configuração `rustls::ServerConfig` (TLS 1.3 exclusivo com `ring`)
/// anunciando `ALPN_REDE` e `ALPN_PAREAMENTO` no mesmo listener TCP.
pub fn configurar_servidor_tls(cert: &CertificadoAnonimo) -> ResRede<Arc<ServerConfig>> {
    configurar_servidor_tls_com_alpns(
        cert,
        vec![ALPN_REDE.to_vec(), ALPN_PAREAMENTO.to_vec()],
    )
}

/// Constrói a configuração `rustls::ServerConfig` com lista explícita de ALPNs.
pub fn configurar_servidor_tls_com_alpns(
    cert: &CertificadoAnonimo,
    alpns: Vec<Vec<u8>>,
) -> ResRede<Arc<ServerConfig>> {
    let provider = provedor_crypto_ring();
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| ErroRede::Cripto(format!("falha ao configurar TLS 1.3 no servidor: {e}")))?
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert_der.clone()], cert.chave_der.clone_key())
        .map_err(|e| ErroRede::Cripto(format!("falha ao carregar certificado efêmero: {e}")))?;

    cfg.alpn_protocols = alpns;
    Ok(Arc::new(cfg))
}

/// Constrói a configuração `rustls::ClientConfig` (TLS 1.3 exclusivo com `ring`),
/// sem SNI (`enable_sni = false`) e com validação opcional por fingerprint SHA-256 (modo QR).
pub fn configurar_cliente_tls(
    alpn: &[u8],
    fingerprint_esperado: Option<[u8; 32]>,
) -> ResRede<Arc<ClientConfig>> {
    let provider = provedor_crypto_ring();
    let verificador = Arc::new(VerificadorServidorTls::novo(
        &provider,
        fingerprint_esperado,
    ));

    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| ErroRede::Cripto(format!("falha ao configurar TLS 1.3 no cliente: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verificador)
        .with_no_client_auth();

    cfg.enable_sni = false;
    cfg.alpn_protocols = vec![alpn.to_vec()];
    Ok(Arc::new(cfg))
}

/// Extrai o segredo `tls_exporter` (32 bytes) de uma sessão TLS de servidor.
pub fn extrair_exporter_servidor(conn: &rustls::ServerConnection) -> ResRede<[u8; 32]> {
    conn.export_keying_material([0u8; 32], ROTULO_EXPORTER_REDE, None)
        .map_err(|e| ErroRede::Cripto(format!("falha ao exportar material TLS no servidor: {e}")))
}

/// Extrai o segredo `tls_exporter` (32 bytes) de uma sessão TLS de cliente.
pub fn extrair_exporter_cliente(conn: &rustls::ClientConnection) -> ResRede<[u8; 32]> {
    conn.export_keying_material([0u8; 32], ROTULO_EXPORTER_REDE, None)
        .map_err(|e| ErroRede::Cripto(format!("falha ao exportar material TLS no cliente: {e}")))
}

/// Escreve um frame com prefixo `u32` big-endian aplicando teto rígido anti-OOM.
pub async fn escrever_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
    limite_maximo: usize,
) -> ResRede<()> {
    if payload.len() > limite_maximo {
        return Err(ErroRede::FormatoInvalido(format!(
            "frame excede limite máximo ({} > {limite_maximo} bytes)",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| ErroRede::FormatoInvalido("tamanho de frame excede u32".into()))?;
    writer
        .write_all(&len.to_be_bytes())
        .await
        .map_err(|e| ErroRede::Transporte(format!("falha ao enviar cabeçalho do frame: {e}")))?;
    if !payload.is_empty() {
        writer
            .write_all(payload)
            .await
            .map_err(|e| ErroRede::Transporte(format!("falha ao enviar corpo do frame: {e}")))?;
    }
    writer
        .flush()
        .await
        .map_err(|e| ErroRede::Transporte(format!("falha ao descarregar frame: {e}")))?;
    Ok(())
}

/// Lê um frame com prefixo `u32` big-endian validando `len <= limite_maximo` antes de alocar.
pub async fn ler_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    limite_maximo: usize,
) -> ResRede<Vec<u8>> {
    let mut cabecalho = [0u8; 4];
    reader
        .read_exact(&mut cabecalho)
        .await
        .map_err(|e| ErroRede::Transporte(format!("falha ao ler cabeçalho do frame: {e}")))?;
    let len = u32::from_be_bytes(cabecalho) as usize;
    if len > limite_maximo {
        return Err(ErroRede::FormatoInvalido(format!(
            "frame recebido excede teto permitido ({len} > {limite_maximo} bytes)"
        )));
    }
    let mut buf = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|e| ErroRede::Transporte(format!("falha ao ler corpo do frame: {e}")))?;
    }
    Ok(buf)
}

/// Serializa em JSON e envia como frame delimitado por tamanho.
pub async fn escrever_json<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    valor: &T,
    limite_maximo: usize,
) -> ResRede<()> {
    let bytes = serde_json::to_vec(valor)
        .map_err(|e| ErroRede::FormatoInvalido(format!("falha ao serializar JSON: {e}")))?;
    escrever_frame(writer, &bytes, limite_maximo).await
}

/// Lê um frame delimitado por tamanho e desserializa de JSON.
pub async fn ler_json<R: AsyncRead + Unpin, T: DeserializeOwned>(
    reader: &mut R,
    limite_maximo: usize,
) -> ResRede<T> {
    let bytes = ler_frame(reader, limite_maximo).await?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ErroRede::FormatoInvalido(format!("falha ao desserializar JSON: {e}")))
}

/// Primeiro frame pós-TLS enviado pelo cliente dentro do orçamento unificado de `TIMEOUT_AUTH_SEGS` (2s).
///
/// O payload interno (`device_pub`, `atestado` com `dono_id`, assinatura e canal) é cifrado com
/// `XChaCha20-Poly1305` sob chave derivada via `HKDF-SHA256(K_rede, tls_exporter || "atelier-auth-cli-enc-v2")`,
/// garantindo que um servidor falso sem `K_rede` nunca descubra `dono_id` nem `device_pub`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AuthCliente {
    pub prova_rede: [u8; 32],
    pub nonce: [u8; 24],
    #[serde(with = "super::tipos::serde_bytes_b64")]
    pub ciphertext: Vec<u8>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct PayloadAuthCliente {
    pub device_pub: [u8; 32],
    pub assinatura_exporter: Vec<u8>,
    pub atestado: AtestadoVigencia,
    pub canal: CanalTransporte,
}

/// Resposta pós-TLS enviada pelo servidor **somente** após validar o cliente.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AuthServidor {
    pub hmac_rede: [u8; 32],
    pub device_pub: [u8; 32],
    pub assinatura_exporter: Vec<u8>,
    pub atestado: AtestadoVigencia,
    #[serde(default)]
    pub somente_renovacao: bool,
}

/// Credenciais locais necessárias para autenticar o transporte mTLS.
///
/// Mantém `k_rede_vigentes` (chave atual + versões anteriores ainda em carência após rotação),
/// todas armazenadas em [`ChaveSimetrica`] (`ZeroizeOnDrop` e `Debug` mascarado).
#[derive(Clone)]
pub struct IdentidadeTransporte {
    pub k_rede_vigentes: Vec<(u32, ChaveSimetrica)>,
    pub chave_privada: SigningKey,
    pub atestado: AtestadoVigencia,
}

impl fmt::Debug for IdentidadeTransporte {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let versoes: Vec<u32> = self.k_rede_vigentes.iter().map(|(v, _)| *v).collect();
        f.debug_struct("IdentidadeTransporte")
            .field("k_rede_versoes", &versoes)
            .field("device_pub", &hex_minusculo(&self.device_pub()))
            .field("chave_privada", &"<oculto>")
            .finish()
    }
}

impl IdentidadeTransporte {
    pub fn device_pub(&self) -> [u8; 32] {
        self.chave_privada.verifying_key().to_bytes()
    }

    /// Retorna a versão mais recente de `K_rede` disponível localmente (usada pelo cliente ao conectar).
    pub fn k_rede_atual(&self) -> ResRede<(u32, &ChaveSimetrica)> {
        self.k_rede_vigentes
            .iter()
            .max_by_key(|(v, _)| *v)
            .map(|(v, k)| (*v, k))
            .ok_or_else(|| ErroRede::Cripto("nenhuma K_rede vigente na identidade de transporte".into()))
    }
}

/// Modo de autorização concedido a um par durante o handshake mTLS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModoValidacaoPar {
    /// Par plenamente autorizado (atestado vigente e válido).
    Completo,
    /// Modo restrito (§3.2 / B1): `companion` ou `librarian` ativo e não revogado/suspenso
    /// com atestado vencido conectando no canal `Urgente` a um `admin` ativo; o servidor aceita
    /// exclusivamente quadros de renovação/credenciais nesta sessão.
    SomenteRenovacao,
    /// Modo restrito de bootstrap de catálogo no canal `Urgente`: o catálogo local está atrás
    /// do par (ex.: testemunha ou `Par` recém-delegado). Só quadros de credenciais/catálogo
    /// são aceitos até revalidar o atestado do par contra o catálogo atualizado.
    BootstrapCatalogo,
}

/// Validador plugável de confiança de pares (log assinado + revogações + suspensões + atestado de vigência).
pub trait ValidadorConexao: Send + Sync {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()>;

    /// Valida um par levando em conta o canal escolhido, permitindo que um servidor `admin`
    /// aceite `companion`/`librarian` vencidos em modo restrito `SomenteRenovacao` no canal `Urgente`.
    fn validar_par_no_canal(
        &self,
        device_pub: &[u8; 32],
        atestado: &AtestadoVigencia,
        _canal: CanalTransporte,
    ) -> ResRede<ModoValidacaoPar> {
        self.validar_par(device_pub, atestado)
            .map(|()| ModoValidacaoPar::Completo)
    }

    /// Valida um par informando também a versão de `K_rede` efetivamente negociada no handshake,
    /// permitindo aplicar piso anti-downgrade por dispositivo.
    fn validar_par_com_versao_rede(
        &self,
        device_pub: &[u8; 32],
        atestado: &AtestadoVigencia,
        canal: CanalTransporte,
        _k_rede_versao: u32,
    ) -> ResRede<ModoValidacaoPar> {
        self.validar_par_no_canal(device_pub, atestado, canal)
    }
}

/// Calcula `HMAC-SHA256(k_rede, tls_exporter || papel)`.
pub fn calcular_hmac_rede(k_rede: &[u8; 32], tls_exporter: &[u8; 32], papel: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(k_rede)
        .expect("HMAC-SHA256 aceita chave de 32 bytes");
    mac.update(tls_exporter);
    mac.update(papel);
    let resultado = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&resultado);
    out
}

fn derivar_chave_enc_auth_cli(
    k_rede: &[u8; 32],
    tls_exporter: &[u8; 32],
) -> ResRede<Zeroizing<[u8; 32]>> {
    let hk = Hkdf::<Sha256>::new(None, k_rede);
    let mut info = Vec::with_capacity(32 + CONTEXTO_AUTH_CLI_ENC.len());
    info.extend_from_slice(tls_exporter);
    info.extend_from_slice(CONTEXTO_AUTH_CLI_ENC);
    let mut out = Zeroizing::new([0u8; 32]);
    hk.expand(&info, &mut *out)
        .map_err(|e| ErroRede::Cripto(format!("falha HKDF ao derivar chave AuthCliente: {e}")))?;
    Ok(out)
}

fn aad_auth_cli(prova_rede: &[u8; 32], tls_exporter: &[u8; 32]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(32 + 32 + CONTEXTO_AUTH_CLI_ENC.len());
    aad.extend_from_slice(prova_rede);
    aad.extend_from_slice(tls_exporter);
    aad.extend_from_slice(CONTEXTO_AUTH_CLI_ENC);
    aad
}

fn cifrar_auth_cliente(
    k_rede: &[u8; 32],
    tls_exporter: &[u8; 32],
    payload: &PayloadAuthCliente,
) -> ResRede<AuthCliente> {
    let prova_rede = calcular_hmac_rede(k_rede, tls_exporter, b"cliente");
    let chave_enc = derivar_chave_enc_auth_cli(k_rede, tls_exporter)?;
    let plaintext = Zeroizing::new(
        serde_json::to_vec(payload)
            .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando AuthCliente: {e}")))?,
    );
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| ErroRede::Cripto(format!("falha CSPRNG ao gerar nonce AuthCliente: {e}")))?;
    let aad = aad_auth_cli(&prova_rede, tls_exporter);
    let cipher = XChaCha20Poly1305::new((&*chave_enc).into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| ErroRede::Cripto("falha ao cifrar AuthCliente".into()))?;
    Ok(AuthCliente {
        prova_rede,
        nonce,
        ciphertext,
    })
}

fn decifrar_auth_cliente(
    k_rede: &[u8; 32],
    tls_exporter: &[u8; 32],
    auth_cli: &AuthCliente,
) -> ResRede<PayloadAuthCliente> {
    let chave_enc = derivar_chave_enc_auth_cli(k_rede, tls_exporter)?;
    let aad = aad_auth_cli(&auth_cli.prova_rede, tls_exporter);
    let cipher = XChaCha20Poly1305::new((&*chave_enc).into());
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&auth_cli.nonce),
                Payload {
                    msg: &auth_cli.ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| {
                ErroRede::NaoAutorizado("falha ao autenticar/decifrar payload AuthCliente".into())
            })?,
    );
    serde_json::from_slice(&plaintext)
        .map_err(|e| ErroRede::FormatoInvalido(format!("payload AuthCliente inválido: {e}")))
}

fn mensagem_auth_cliente(tls_exporter: &[u8; 32], canal: CanalTransporte) -> Vec<u8> {
    let mut msg = Vec::with_capacity(CONTEXTO_AUTH_CLIENTE.len() + 33);
    msg.extend_from_slice(CONTEXTO_AUTH_CLIENTE);
    msg.extend_from_slice(tls_exporter);
    msg.push(canal.to_byte());
    msg
}

fn mensagem_auth_servidor(tls_exporter: &[u8; 32]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(CONTEXTO_AUTH_SERVIDOR.len() + 32);
    msg.extend_from_slice(CONTEXTO_AUTH_SERVIDOR);
    msg.extend_from_slice(tls_exporter);
    msg
}

fn assinar_ed25519(chave: &SigningKey, mensagem: &[u8]) -> Vec<u8> {
    chave.sign(mensagem).to_bytes().to_vec()
}

fn verificar_ed25519(device_pub: &[u8; 32], mensagem: &[u8], assinatura: &[u8]) -> ResRede<()> {
    let vk = VerifyingKey::from_bytes(device_pub)
        .map_err(|e| ErroRede::AssinaturaInvalida(format!("chave pública Ed25519 inválida: {e}")))?;
    let sig_bytes: [u8; 64] = assinatura.try_into().map_err(|_| {
        ErroRede::AssinaturaInvalida(format!(
            "assinatura Ed25519 com tamanho inválido: {}",
            assinatura.len()
        ))
    })?;
    let sig = Signature::from_bytes(&sig_bytes);
    vk.verify_strict(mensagem, &sig)
        .map_err(|e| ErroRede::AssinaturaInvalida(format!("falha na verificação Ed25519: {e}")))
}

/// Opções do handshake de autenticação pós-TLS.
#[derive(Clone, Copy, Debug)]
pub struct OpcoesTransporte {
    pub timeout_auth: Duration,
    pub limite_frame: usize,
}

impl Default for OpcoesTransporte {
    fn default() -> Self {
        Self {
            timeout_auth: Duration::from_secs(TIMEOUT_AUTH_SEGS),
            limite_frame: LIMITE_FRAME_PADRAO,
        }
    }
}

/// Conexão mTLS autenticada (em um dos dois canais: `Urgente` ou `Carga`).
pub struct ConexaoAutenticada<S> {
    pub stream: S,
    pub canal: CanalTransporte,
    pub par_pub: [u8; 32],
    pub par_atestado: AtestadoVigencia,
    pub tls_exporter: [u8; 32],
    pub limite_frame: usize,
    /// Versão de `K_rede` efetivamente negociada (pode ser anterior durante recuperação/carência pós-rotação).
    pub k_rede_versao_negociada: u32,
    /// `true` quando a sessão está restrita exclusivamente a renovação de atestado vencido (`Urgente`).
    pub somente_renovacao: bool,
    /// `true` quando a sessão está em bootstrap restrito de catálogo/credenciais (`Urgente`).
    pub bootstrap_catalogo: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> ConexaoAutenticada<S> {
    pub async fn enviar_frame(&mut self, dados: &[u8]) -> ResRede<()> {
        escrever_frame(&mut self.stream, dados, self.limite_frame).await
    }

    pub async fn receber_frame(&mut self) -> ResRede<Vec<u8>> {
        ler_frame(&mut self.stream, self.limite_frame).await
    }

    pub async fn enviar_quadro(&mut self, quadro: &QuadroTransporte) -> ResRede<()> {
        let bytes = quadro.codificar();
        escrever_frame(&mut self.stream, &bytes, self.limite_frame).await
    }

    pub async fn receber_quadro(&mut self) -> ResRede<QuadroTransporte> {
        let bytes = ler_frame(&mut self.stream, self.limite_frame).await?;
        QuadroTransporte::decodificar(&bytes)
    }

    pub fn into_inner(self) -> S {
        self.stream
    }
}

impl ConexaoAutenticada<ClientTlsStream<TcpStream>> {
    /// Consulta se `TCP_NODELAY` está ativo no socket subjacente do cliente.
    pub fn nodelay(&self) -> ResRede<bool> {
        self.stream
            .get_ref()
            .0
            .nodelay()
            .map_err(|e| ErroRede::Io(e.to_string()))
    }
}

impl ConexaoAutenticada<ServerTlsStream<TcpStream>> {
    /// Consulta se `TCP_NODELAY` está ativo no socket subjacente do servidor.
    pub fn nodelay(&self) -> ResRede<bool> {
        self.stream
            .get_ref()
            .0
            .nodelay()
            .map_err(|e| ErroRede::Io(e.to_string()))
    }
}

/// Resultado do despacho ALPN no listener unificado (mesma porta TCP para rede e pareamento).
pub enum ConexaoEntrada {
    /// Conexão `ALPN atelier-sync/1` já autenticada mutuamente.
    Rede(ConexaoAutenticada<ServerTlsStream<TcpStream>>),
    /// Conexão `ALPN atelier-pair/1` pronta para o módulo `pareamento` validar contra a janela.
    Pareamento {
        stream: ServerTlsStream<TcpStream>,
        tls_exporter: [u8; 32],
        peer_addr: SocketAddr,
    },
    /// Conexão `ALPN atelier-ingresso-direto/1` pronta para o módulo `ingresso_direto`.
    IngressoDireto {
        stream: ServerTlsStream<TcpStream>,
        tls_exporter: [u8; 32],
        peer_addr: SocketAddr,
    },
}

/// Aceita uma conexão TCP no listener unificado usando `LazyConfigAcceptor`:
/// - Inspeciona o `ClientHello` / ALPN antes de aceitar: quando `pareamento_aberto == false`,
///   `ALPN atelier-pair/1` **nunca** é negociado (e clientes pedindo apenas pareamento são
///   descartados silenciosamente com 0 bytes!).
/// - Aplica um **prazo total unificado** de `opcoes.timeout_auth` (padrão 2s) cobrindo o
///   handshake TLS completo + leitura do primeiro frame `AuthCliente`.
/// - Em qualquer violação, fecha o socket silenciosamente sem enviar resposta descritiva.
pub async fn aceitar_conexao_entrada(
    tcp: TcpStream,
    peer_addr: SocketAddr,
    cfg_srv: &ConfigServidorTransporte,
    pareamento_aberto: bool,
    identidade: &IdentidadeTransporte,
    validador: &dyn ValidadorConexao,
    opcoes: OpcoesTransporte,
) -> ResRede<ConexaoEntrada> {
    aceitar_conexao_entrada_com_ingresso(
        tcp,
        peer_addr,
        cfg_srv,
        pareamento_aberto,
        false,
        identidade,
        validador,
        opcoes,
    )
    .await
}

/// Como [`aceitar_conexao_entrada`], mas também negocia `ALPN atelier-ingresso-direto/1` quando
/// `ingresso_direto_ativo` (rede ativa neste PC). A elegibilidade fina (admin, controle remoto,
/// limite de taxa) é decidida pelo módulo `ingresso_direto`, que responde com recusa limpa.
#[allow(clippy::too_many_arguments)]
pub async fn aceitar_conexao_entrada_com_ingresso(
    tcp: TcpStream,
    peer_addr: SocketAddr,
    cfg_srv: &ConfigServidorTransporte,
    pareamento_aberto: bool,
    ingresso_direto_ativo: bool,
    identidade: &IdentidadeTransporte,
    validador: &dyn ValidadorConexao,
    opcoes: OpcoesTransporte,
) -> ResRede<ConexaoEntrada> {
    let prazo_final = Instant::now() + opcoes.timeout_auth;

    let start = tokio::time::timeout_at(
        prazo_final,
        LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp),
    )
    .await
    .map_err(|_| ErroRede::Timeout("tempo esgotado lendo ClientHello TLS".into()))?
    .map_err(|e| ErroRede::Transporte(format!("falha ao ler ClientHello TLS: {e}")))?;

    let oferece_rede = start
        .client_hello()
        .alpn()
        .is_some_and(|mut iter| iter.any(|p| p == ALPN_REDE));
    let oferece_pareamento = start
        .client_hello()
        .alpn()
        .is_some_and(|mut iter| iter.any(|p| p == ALPN_PAREAMENTO));
    let oferece_ingresso = start
        .client_hello()
        .alpn()
        .is_some_and(|mut iter| iter.any(|p| p == ALPN_INGRESSO_DIRETO));

    let aceita_pareamento = pareamento_aberto && oferece_pareamento;
    let aceita_ingresso = ingresso_direto_ativo && oferece_ingresso;
    if !oferece_rede && !aceita_pareamento && !aceita_ingresso {
        // Janela fechada / rede inativa: nunca negociamos `atelier-pair/1` nem o ingresso direto,
        // e clientes sem `ALPN_REDE` são descartados silenciosamente (0 bytes).
        drop(start);
        return Err(ErroRede::NaoAutorizado(
            "ALPN não suportado ou janela de pareamento fechada".into(),
        ));
    }

    let server_cfg = match (pareamento_aberto, ingresso_direto_ativo) {
        (true, true) => cfg_srv.cfg_todos.clone(),
        (true, false) => cfg_srv.cfg_rede_e_pareamento.clone(),
        (false, true) => cfg_srv.cfg_rede_e_ingresso.clone(),
        (false, false) => cfg_srv.cfg_so_rede.clone(),
    };

    let tls_stream = tokio::time::timeout_at(prazo_final, start.into_stream(server_cfg))
        .await
        .map_err(|_| ErroRede::Timeout("tempo esgotado no handshake TLS".into()))?
        .map_err(|e| ErroRede::Transporte(format!("falha no handshake TLS do servidor: {e}")))?;

    let alpn = tls_stream
        .get_ref()
        .1
        .alpn_protocol()
        .map(|p| p.to_vec());

    match alpn.as_deref() {
        Some(p) if p == ALPN_REDE => {
            let conn = autenticar_servidor_rede_ate(
                tls_stream,
                identidade,
                validador,
                opcoes,
                prazo_final,
            )
            .await?;
            Ok(ConexaoEntrada::Rede(conn))
        }
        Some(p) if p == ALPN_PAREAMENTO && pareamento_aberto => {
            let tls_exporter = extrair_exporter_servidor(tls_stream.get_ref().1)?;
            Ok(ConexaoEntrada::Pareamento {
                stream: tls_stream,
                tls_exporter,
                peer_addr,
            })
        }
        Some(p) if p == ALPN_INGRESSO_DIRETO && ingresso_direto_ativo => {
            let tls_exporter = extrair_exporter_servidor(tls_stream.get_ref().1)?;
            Ok(ConexaoEntrada::IngressoDireto {
                stream: tls_stream,
                tls_exporter,
                peer_addr,
            })
        }
        _ => {
            drop(tls_stream);
            Err(ErroRede::NaoAutorizado("ALPN não suportado".into()))
        }
    }
}

/// Executa a prova mútua pós-TLS no lado servidor (`ALPN_REDE`) com orçamento de tempo `opcoes.timeout_auth`.
pub async fn autenticar_servidor_rede(
    stream: ServerTlsStream<TcpStream>,
    identidade: &IdentidadeTransporte,
    validador: &dyn ValidadorConexao,
    opcoes: OpcoesTransporte,
) -> ResRede<ConexaoAutenticada<ServerTlsStream<TcpStream>>> {
    let prazo_final = Instant::now() + opcoes.timeout_auth;
    autenticar_servidor_rede_ate(stream, identidade, validador, opcoes, prazo_final).await
}

async fn autenticar_servidor_rede_ate(
    mut stream: ServerTlsStream<TcpStream>,
    identidade: &IdentidadeTransporte,
    validador: &dyn ValidadorConexao,
    opcoes: OpcoesTransporte,
    prazo_final: Instant,
) -> ResRede<ConexaoAutenticada<ServerTlsStream<TcpStream>>> {
    let tls_exporter = extrair_exporter_servidor(stream.get_ref().1)?;

    // 1. Ler AuthCliente dentro do prazo unificado anti-enumeração (2s totais com handshake TLS).
    let auth_cli: AuthCliente = match tokio::time::timeout_at(
        prazo_final,
        ler_json(&mut stream, LIMITE_FRAME_CONTROLE),
    )
    .await
    {
        Ok(Ok(frame)) => frame,
        Ok(Err(e)) => {
            drop(stream);
            return Err(e);
        }
        Err(_) => {
            drop(stream);
            return Err(ErroRede::Timeout(
                "cliente não enviou prova pós-TLS no prazo".into(),
            ));
        }
    };

    // 2. Testar `prova_rede` em tempo constante contra todas as versões vigentes/em carência de `K_rede`.
    let mut casada: Option<(u32, &ChaveSimetrica)> = None;
    for (versao, chave) in &identidade.k_rede_vigentes {
        let esperada = calcular_hmac_rede(chave.as_bytes(), &tls_exporter, b"cliente");
        if igual_tempo_constante(&auth_cli.prova_rede, &esperada) && casada.is_none() {
            casada = Some((*versao, chave));
        }
    }
    let Some((versao_casada, chave_casada)) = casada else {
        drop(stream);
        return Err(ErroRede::NaoAutorizado("prova K_rede inválida".into()));
    };

    // 3. Decifrar o payload interno de AuthCliente sob a mesma K_rede casada.
    let payload_cli = match decifrar_auth_cliente(chave_casada.as_bytes(), &tls_exporter, &auth_cli) {
        Ok(p) => p,
        Err(e) => {
            drop(stream);
            return Err(e);
        }
    };

    // 4. Validar coerência entre device_pub e atestado + assinatura Ed25519 sobre exporter e canal.
    if payload_cli.device_pub != payload_cli.atestado.device_pub {
        drop(stream);
        return Err(ErroRede::NaoAutorizado(
            "device_pub diverge do atestado apresentado".into(),
        ));
    }
    let msg_cli = mensagem_auth_cliente(&tls_exporter, payload_cli.canal);
    if let Err(e) = verificar_ed25519(
        &payload_cli.device_pub,
        &msg_cli,
        &payload_cli.assinatura_exporter,
    ) {
        drop(stream);
        return Err(e);
    }

    // 5. Delegar validação de revogação/suspensão/piso K_rede/vigência+testemunha ao ValidadorConexao.
    let modo_validacao = match validador.validar_par_com_versao_rede(
        &payload_cli.device_pub,
        &payload_cli.atestado,
        payload_cli.canal,
        versao_casada,
    ) {
        Ok(m) => m,
        Err(e) => {
            drop(stream);
            return Err(e);
        }
    };
    let somente_renovacao = modo_validacao == ModoValidacaoPar::SomenteRenovacao;
    let bootstrap_catalogo = modo_validacao == ModoValidacaoPar::BootstrapCatalogo;
    if (somente_renovacao || bootstrap_catalogo) && payload_cli.canal != CanalTransporte::Urgente {
        drop(stream);
        return Err(ErroRede::VigenciaInvalida(
            "modo restrito (somente_renovacao/bootstrap_catalogo) só é permitido no canal Urgente"
                .into(),
        ));
    }

    // 6. Configurar TCP_NODELAY conforme o canal escolhido pelo cliente.
    let nodelay = matches!(payload_cli.canal, CanalTransporte::Urgente | CanalTransporte::Tela);
    stream
        .get_ref()
        .0
        .set_nodelay(nodelay)
        .map_err(|e| ErroRede::Io(format!("falha ao configurar TCP_NODELAY={nodelay}: {e}")))?;

    // 7. Somente após validar o cliente, responder AuthServidor provando a MESMA versão K_rede casada!
    let msg_srv = mensagem_auth_servidor(&tls_exporter);
    let auth_srv = AuthServidor {
        hmac_rede: calcular_hmac_rede(chave_casada.as_bytes(), &tls_exporter, b"servidor"),
        device_pub: identidade.device_pub(),
        assinatura_exporter: assinar_ed25519(&identidade.chave_privada, &msg_srv),
        atestado: identidade.atestado.clone(),
        somente_renovacao,
    };
    escrever_json(&mut stream, &auth_srv, LIMITE_FRAME_CONTROLE).await?;

    Ok(ConexaoAutenticada {
        stream,
        canal: payload_cli.canal,
        par_pub: payload_cli.device_pub,
        par_atestado: payload_cli.atestado,
        tls_exporter,
        limite_frame: opcoes.limite_frame,
        k_rede_versao_negociada: versao_casada,
        somente_renovacao,
        bootstrap_catalogo,
    })
}

enum ErroLeituraAuthServidor {
    EofZeroBytes,
    Outro(ErroRede),
}

async fn ler_auth_servidor<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<AuthServidor, ErroLeituraAuthServidor> {
    let mut cabecalho = [0u8; 4];
    let mut lidos = 0usize;
    while lidos < 4 {
        match reader.read(&mut cabecalho[lidos..]).await {
            Ok(0) => {
                if lidos == 0 {
                    return Err(ErroLeituraAuthServidor::EofZeroBytes);
                }
                return Err(ErroLeituraAuthServidor::Outro(ErroRede::Transporte(
                    "conexão encerrada no meio do cabeçalho de AuthServidor".into(),
                )));
            }
            Ok(n) => lidos += n,
            Err(e) if lidos == 0 && e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(ErroLeituraAuthServidor::EofZeroBytes);
            }
            Err(e) => {
                return Err(ErroLeituraAuthServidor::Outro(ErroRede::Transporte(
                    format!("falha ao ler cabeçalho de AuthServidor: {e}"),
                )));
            }
        }
    }
    let len = u32::from_be_bytes(cabecalho) as usize;
    if len > LIMITE_FRAME_CONTROLE {
        return Err(ErroLeituraAuthServidor::Outro(ErroRede::FormatoInvalido(
            format!(
                "frame AuthServidor excede teto permitido ({len} > {LIMITE_FRAME_CONTROLE} bytes)"
            ),
        )));
    }
    let mut buf = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut buf).await.map_err(|e| {
            ErroLeituraAuthServidor::Outro(ErroRede::Transporte(format!(
                "falha ao ler corpo de AuthServidor: {e}"
            )))
        })?;
    }
    serde_json::from_slice(&buf).map_err(|e| {
        ErroLeituraAuthServidor::Outro(ErroRede::FormatoInvalido(format!(
            "falha ao desserializar AuthServidor: {e}"
        )))
    })
}

/// Seleciona até `MAX_FALLBACK_K_REDE_CLIENTE` versões de `K_rede` em ordem estritamente
/// decrescente de versão, garantindo incluir a versão mais antiga do anel caso haja mais versões.
pub fn selecionar_chaves_fallback_cliente(
    k_rede_vigentes: &[(u32, ChaveSimetrica)],
) -> ResRede<Vec<(u32, &ChaveSimetrica)>> {
    if k_rede_vigentes.is_empty() {
        return Err(ErroRede::Cripto(
            "nenhuma K_rede vigente na identidade de transporte".into(),
        ));
    }
    let mut ordenadas: Vec<(u32, &ChaveSimetrica)> =
        k_rede_vigentes.iter().map(|(v, k)| (*v, k)).collect();
    ordenadas.sort_by(|a, b| b.0.cmp(&a.0));
    ordenadas.dedup_by_key(|(v, _)| *v);
    if ordenadas.len() > MAX_FALLBACK_K_REDE_CLIENTE {
        let mais_antiga = *ordenadas.last().expect("não vazio");
        ordenadas.truncate(MAX_FALLBACK_K_REDE_CLIENTE - 1);
        ordenadas.push(mais_antiga);
    }
    Ok(ordenadas)
}

/// Abre uma conexão mTLS (`ALPN_REDE`) em um dos canais (`Urgente`, `Carga` ou `Tela`)
/// e executa a prova mútua pós-TLS com o servidor tentando primeiro `k_rede_atual()` e, em caso
/// de fechamento de 0 bytes pós-`AuthCliente`, fazendo fallback ordenado pelas versões anteriores
/// de `identidade.k_rede_vigentes` (até `MAX_FALLBACK_K_REDE_CLIENTE`).
pub async fn conectar_canal_rede(
    endereco: SocketAddr,
    canal: CanalTransporte,
    identidade: &IdentidadeTransporte,
    validador: &dyn ValidadorConexao,
    opcoes: OpcoesTransporte,
) -> ResRede<ConexaoAutenticada<ClientTlsStream<TcpStream>>> {
    let candidatas = selecionar_chaves_fallback_cliente(&identidade.k_rede_vigentes)?;
    let cfg = configurar_cliente_tls(ALPN_REDE, None)?;
    let connector = TlsConnector::from(cfg);
    let server_name = ServerName::IpAddress(endereco.ip().into());
    let nodelay = matches!(canal, CanalTransporte::Urgente | CanalTransporte::Tela);
    let msg_cli_base = identidade.device_pub();

    for &(versao_local, k_rede_local) in &candidatas {
        let tcp = tokio::time::timeout(opcoes.timeout_auth, TcpStream::connect(endereco))
            .await
            .map_err(|_| {
                ErroRede::Timeout(format!("tempo esgotado ao conectar TCP em {endereco}"))
            })?
            .map_err(|e| {
                ErroRede::Transporte(format!("falha ao conectar TCP em {endereco}: {e}"))
            })?;

        tcp.set_nodelay(nodelay).map_err(|e| {
            ErroRede::Io(format!("falha ao configurar TCP_NODELAY={nodelay}: {e}"))
        })?;

        let mut stream = tokio::time::timeout(
            opcoes.timeout_auth,
            connector.connect(server_name.clone(), tcp),
        )
        .await
        .map_err(|_| ErroRede::Timeout("tempo esgotado no handshake TLS do cliente".into()))?
        .map_err(|e| ErroRede::Transporte(format!("falha no handshake TLS do cliente: {e}")))?;

        let tls_exporter = extrair_exporter_cliente(stream.get_ref().1)?;

        // 1. Cliente prova posse de K_rede e envia payload cifrado (protegendo dono_id e device_pub).
        let msg_cli = mensagem_auth_cliente(&tls_exporter, canal);
        let payload_cli = PayloadAuthCliente {
            device_pub: msg_cli_base,
            assinatura_exporter: assinar_ed25519(&identidade.chave_privada, &msg_cli),
            atestado: identidade.atestado.clone(),
            canal,
        };
        let auth_cli = cifrar_auth_cliente(k_rede_local.as_bytes(), &tls_exporter, &payload_cli)?;
        escrever_json(&mut stream, &auth_cli, LIMITE_FRAME_CONTROLE).await?;

        // 2. Aguardar resposta autenticada do servidor; EOF de 0 bytes dispara fallback para a próxima K_rede.
        let auth_srv = match tokio::time::timeout(
            opcoes.timeout_auth,
            ler_auth_servidor(&mut stream),
        )
        .await
        {
            Ok(Ok(resp)) => resp,
            Ok(Err(ErroLeituraAuthServidor::EofZeroBytes)) => {
                drop(stream);
                continue;
            }
            Ok(Err(ErroLeituraAuthServidor::Outro(e))) => return Err(e),
            Err(_) => {
                return Err(ErroRede::Timeout(
                    "tempo esgotado aguardando autenticação do servidor".into(),
                ));
            }
        };

        // 3. Validar HMAC(K_rede, tls_exporter || "servidor"), assinatura Ed25519 e atestado.
        let hmac_esperado = calcular_hmac_rede(k_rede_local.as_bytes(), &tls_exporter, b"servidor");
        if !igual_tempo_constante(&auth_srv.hmac_rede, &hmac_esperado) {
            return Err(ErroRede::NaoAutorizado(
                "HMAC do servidor inválido na prova mútua".into(),
            ));
        }
        if auth_srv.device_pub != auth_srv.atestado.device_pub {
            return Err(ErroRede::NaoAutorizado(
                "device_pub do servidor diverge do atestado apresentado".into(),
            ));
        }
        let msg_srv = mensagem_auth_servidor(&tls_exporter);
        verificar_ed25519(
            &auth_srv.device_pub,
            &msg_srv,
            &auth_srv.assinatura_exporter,
        )?;
        let modo_cli = validador.validar_par_com_versao_rede(
            &auth_srv.device_pub,
            &auth_srv.atestado,
            canal,
            versao_local,
        )?;
        let bootstrap_catalogo = match modo_cli {
            ModoValidacaoPar::Completo => false,
            ModoValidacaoPar::BootstrapCatalogo => {
                if canal != CanalTransporte::Urgente {
                    return Err(ErroRede::VigenciaInvalida(
                        "modo bootstrap_catalogo só é permitido no canal Urgente".into(),
                    ));
                }
                true
            }
            ModoValidacaoPar::SomenteRenovacao => {
                return Err(ErroRede::VigenciaInvalida(
                    "atestado do servidor está expirado".into(),
                ));
            }
        };

        return Ok(ConexaoAutenticada {
            stream,
            canal,
            par_pub: auth_srv.device_pub,
            par_atestado: auth_srv.atestado,
            tls_exporter,
            limite_frame: opcoes.limite_frame,
            k_rede_versao_negociada: versao_local,
            somente_renovacao: auth_srv.somente_renovacao,
            bootstrap_catalogo,
        });
    }

    Err(ErroRede::AutenticacaoRecusada(format!(
        "servidor em {endereco} recusou autenticação (0 bytes) para todas as {} versões de K_rede tentadas",
        candidatas.len()
    )))
}

/// Abre um túnel TLS 1.3 cru com `ALPN_PAREAMENTO` (e fingerprint opcional no modo QR).
pub async fn conectar_tls_pareamento(
    endereco: SocketAddr,
    fingerprint_esperado: Option<[u8; 32]>,
    timeout_conexao: Duration,
) -> ResRede<(ClientTlsStream<TcpStream>, [u8; 32])> {
    let tcp = tokio::time::timeout(timeout_conexao, TcpStream::connect(endereco))
        .await
        .map_err(|_| ErroRede::Timeout(format!("tempo esgotado ao conectar em {endereco}")))?
        .map_err(|e| ErroRede::Transporte(format!("falha ao conectar TCP em {endereco}: {e}")))?;

    tcp.set_nodelay(true)
        .map_err(|e| ErroRede::Io(format!("falha ao ativar TCP_NODELAY: {e}")))?;

    let cfg = configurar_cliente_tls(ALPN_PAREAMENTO, fingerprint_esperado)?;
    let connector = TlsConnector::from(cfg);
    let server_name = ServerName::IpAddress(endereco.ip().into());

    let stream = tokio::time::timeout(timeout_conexao, connector.connect(server_name, tcp))
        .await
        .map_err(|_| ErroRede::Timeout("tempo esgotado no handshake TLS de pareamento".into()))?
        .map_err(|e| ErroRede::Transporte(format!("falha no handshake TLS de pareamento: {e}")))?;

    let tls_exporter = extrair_exporter_cliente(stream.get_ref().1)?;
    Ok((stream, tls_exporter))
}

/// Abre um túnel TLS 1.3 cru com `ALPN_INGRESSO_DIRETO`, **sem** pin de certificado: a autenticação
/// do PC vem do SAS de 6 dígitos conferido por um humano (o fingerprint entra no SAS).
pub async fn conectar_tls_ingresso_direto(
    endereco: SocketAddr,
    timeout_conexao: Duration,
) -> ResRede<(ClientTlsStream<TcpStream>, [u8; 32])> {
    let tcp = tokio::time::timeout(timeout_conexao, TcpStream::connect(endereco))
        .await
        .map_err(|_| ErroRede::Timeout(format!("tempo esgotado ao conectar em {endereco}")))?
        .map_err(|e| ErroRede::Transporte(format!("falha ao conectar TCP em {endereco}: {e}")))?;
    tcp.set_nodelay(true)
        .map_err(|e| ErroRede::Io(format!("falha ao ativar TCP_NODELAY: {e}")))?;

    let cfg = configurar_cliente_tls(ALPN_INGRESSO_DIRETO, None)?;
    let connector = TlsConnector::from(cfg);
    let server_name = ServerName::IpAddress(endereco.ip().into());
    let stream = tokio::time::timeout(timeout_conexao, connector.connect(server_name, tcp))
        .await
        .map_err(|_| ErroRede::Timeout("tempo esgotado no handshake TLS do ingresso direto".into()))?
        .map_err(|e| ErroRede::Transporte(format!("falha no handshake TLS do ingresso direto: {e}")))?;
    let tls_exporter = extrair_exporter_cliente(stream.get_ref().1)?;
    Ok((stream, tls_exporter))
}

/// Quadros trafegados sobre um canal autenticado (`Ping`, `Pong` e `Dados`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuadroTransporte {
    Ping(u64),
    Pong(u64),
    Dados(Vec<u8>),
}

impl QuadroTransporte {
    /// Codifica o quadro em formato binário compacto (1 byte de tag + payload).
    pub fn codificar(&self) -> Vec<u8> {
        match self {
            QuadroTransporte::Ping(seq) => {
                let mut out = Vec::with_capacity(9);
                out.push(TAG_QUADRO_PING);
                out.extend_from_slice(&seq.to_be_bytes());
                out
            }
            QuadroTransporte::Pong(seq) => {
                let mut out = Vec::with_capacity(9);
                out.push(TAG_QUADRO_PONG);
                out.extend_from_slice(&seq.to_be_bytes());
                out
            }
            QuadroTransporte::Dados(payload) => {
                let mut out = Vec::with_capacity(1 + payload.len());
                out.push(TAG_QUADRO_DADOS);
                out.extend_from_slice(payload);
                out
            }
        }
    }

    /// Decodifica um quadro a partir dos bytes recebidos no frame.
    pub fn decodificar(bytes: &[u8]) -> ResRede<Self> {
        let (&tag, resto) = bytes
            .split_first()
            .ok_or_else(|| ErroRede::FormatoInvalido("quadro de transporte vazio".into()))?;
        match tag {
            TAG_QUADRO_PING => {
                let seq_bytes: [u8; 8] = resto.try_into().map_err(|_| {
                    ErroRede::FormatoInvalido("quadro Ping com tamanho inválido".into())
                })?;
                Ok(QuadroTransporte::Ping(u64::from_be_bytes(seq_bytes)))
            }
            TAG_QUADRO_PONG => {
                let seq_bytes: [u8; 8] = resto.try_into().map_err(|_| {
                    ErroRede::FormatoInvalido("quadro Pong com tamanho inválido".into())
                })?;
                Ok(QuadroTransporte::Pong(u64::from_be_bytes(seq_bytes)))
            }
            TAG_QUADRO_DADOS => Ok(QuadroTransporte::Dados(resto.to_vec())),
            outro => Err(ErroRede::FormatoInvalido(format!(
                "tag de quadro desconhecida: 0x{outro:02x}"
            ))),
        }
    }
}

/// Parâmetros de heartbeat (padrão: ping a cada 5s, timeout em 15s).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigHeartbeat {
    pub intervalo: Duration,
    pub timeout: Duration,
}

impl Default for ConfigHeartbeat {
    fn default() -> Self {
        Self {
            intervalo: Duration::from_secs(HEARTBEAT_INTERVALO_SEGS),
            timeout: Duration::from_secs(HEARTBEAT_TIMEOUT_SEGS),
        }
    }
}

/// Executa o loop bidirecional cancel-safe com heartbeat automático sobre uma conexão autenticada.
///
/// Separa o stream via `tokio::io::split` em duas tarefas independentes:
/// - **Leitor:** executa exclusivamente `tokio::time::timeout(cfg.timeout, ler_frame(&mut reader, limite))`
///   — nunca dentro de `select!` que possa cancelar `ler_frame` no meio de um frame e corromper o stream.
/// - **Escritor:** serializa `Pong`, `Ping` (no ticker `cfg.intervalo`) e `Dados` de `rx_enviar` com
///   timeout de escrita, sem jamais bloquear o leitor.
pub async fn executar_loop_heartbeat<S: AsyncRead + AsyncWrite + Send + 'static>(
    stream: S,
    limite_frame: usize,
    cfg: ConfigHeartbeat,
    mut rx_enviar: mpsc::Receiver<Vec<u8>>,
    tx_recebidos: mpsc::Sender<Vec<u8>>,
) -> ResRede<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tx_pong, mut rx_pong) = mpsc::channel::<u64>(32);
    let (cancelar_tx, cancelar_rx_escritor) = watch::channel(false);

    let cancelar_leitor = cancelar_tx.clone();
    let tarefa_leitor = tokio::spawn(async move {
        loop {
            let raw = match tokio::time::timeout(cfg.timeout, ler_frame(&mut reader, limite_frame))
                .await
            {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(e)) => {
                    let _ = cancelar_leitor.send(true);
                    return Err(e);
                }
                Err(_) => {
                    let _ = cancelar_leitor.send(true);
                    return Err(ErroRede::Timeout(
                        "heartbeat expirado: par sem resposta".into(),
                    ));
                }
            };

            match QuadroTransporte::decodificar(&raw) {
                Ok(QuadroTransporte::Ping(n)) => {
                    // Enfileira Pong sem bloquear o leitor mesmo sob contrapressão de escrita.
                    let _ = tx_pong.try_send(n);
                }
                Ok(QuadroTransporte::Pong(_)) => {
                    // Atividade confirmada; próximo `timeout(cfg.timeout, ler_frame)` reinicia prazo.
                }
                Ok(QuadroTransporte::Dados(dados)) => {
                    if tx_recebidos.send(dados).await.is_err() {
                        let _ = cancelar_leitor.send(true);
                        return Ok(());
                    }
                }
                Err(e) => {
                    let _ = cancelar_leitor.send(true);
                    return Err(e);
                }
            }
        }
    });

    enum SaidaEscritor {
        FechadoPeloChamador,
        CanceladoPeloLeitor,
        Erro(ErroRede),
    }

    let cancelar_escritor = cancelar_tx.clone();
    let tarefa_escritor = tokio::spawn(async move {
        let mut cancelar_rx = cancelar_rx_escritor;
        let mut seq_ping: u64 = 1;
        let mut ticker = tokio::time::interval(cfg.intervalo);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Consome o primeiro tick imediato para o 1º ping respeitar `cfg.intervalo`.
        ticker.tick().await;

        let timeout_escrita = cfg.timeout;

        loop {
            if *cancelar_rx.borrow() {
                return SaidaEscritor::CanceladoPeloLeitor;
            }

            let quadro_a_enviar = tokio::select! {
                biased;
                _ = cancelar_rx.changed() => {
                    if *cancelar_rx.borrow() {
                        return SaidaEscritor::CanceladoPeloLeitor;
                    }
                    continue;
                }
                Some(n) = rx_pong.recv() => {
                    QuadroTransporte::Pong(n)
                }
                _ = ticker.tick() => {
                    let q = QuadroTransporte::Ping(seq_ping);
                    seq_ping = seq_ping.wrapping_add(1);
                    q
                }
                maybe_dados = rx_enviar.recv() => {
                    match maybe_dados {
                        Some(payload) => QuadroTransporte::Dados(payload),
                        None => {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(1),
                                writer.shutdown(),
                            )
                            .await;
                            let _ = cancelar_escritor.send(true);
                            return SaidaEscritor::FechadoPeloChamador;
                        }
                    }
                }
            };

            let bytes = quadro_a_enviar.codificar();
            match tokio::time::timeout(
                timeout_escrita,
                escrever_frame(&mut writer, &bytes, limite_frame),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let _ = cancelar_escritor.send(true);
                    return SaidaEscritor::Erro(e);
                }
                Err(_) => {
                    let _ = cancelar_escritor.send(true);
                    return SaidaEscritor::Erro(ErroRede::Timeout(
                        "tempo esgotado ao escrever frame no transporte".into(),
                    ));
                }
            }
        }
    });

    struct AbortarAoLargar(tokio::task::AbortHandle);
    impl Drop for AbortarAoLargar {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    let _guard_leitor = AbortarAoLargar(tarefa_leitor.abort_handle());
    let _guard_escritor = AbortarAoLargar(tarefa_escritor.abort_handle());

    tokio::pin!(tarefa_leitor);
    tokio::pin!(tarefa_escritor);

    let resultado = tokio::select! {
        res_l = &mut tarefa_leitor => {
            let _ = cancelar_tx.send(true);
            tarefa_escritor.abort();
            match res_l {
                Ok(r) => r,
                Err(e) => Err(ErroRede::Transporte(format!("tarefa leitora encerrada: {e}"))),
            }
        }
        res_e = &mut tarefa_escritor => {
            match res_e {
                Ok(SaidaEscritor::CanceladoPeloLeitor) => {
                    match tarefa_leitor.await {
                        Ok(r) => r,
                        Err(e) => Err(ErroRede::Transporte(format!("tarefa leitora encerrada: {e}"))),
                    }
                }
                Ok(SaidaEscritor::FechadoPeloChamador) => {
                    let _ = cancelar_tx.send(true);
                    tarefa_leitor.abort();
                    Ok(())
                }
                Ok(SaidaEscritor::Erro(e)) => {
                    let _ = cancelar_tx.send(true);
                    tarefa_leitor.abort();
                    Err(e)
                }
                Err(e) => {
                    let _ = cancelar_tx.send(true);
                    tarefa_leitor.abort();
                    Err(ErroRede::Transporte(format!("tarefa escritora encerrada: {e}")))
                }
            }
        }
    };

    resultado
}

pub fn igual_tempo_constante(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hex_minusculo(bytes: &[u8]) -> String {
    const TAB: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(TAB[(b >> 4) as usize] as char);
        out.push(TAB[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn decodificar_hex(s: &str) -> ResRede<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return Err(ErroRede::FormatoInvalido(
            "string hexadecimal com comprimento ímpar".into(),
        ));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for par in bytes.chunks_exact(2) {
        let hi = nibble_hex(par[0])?;
        let lo = nibble_hex(par[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn nibble_hex(c: u8) -> ResRede<u8> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(ErroRede::FormatoInvalido(format!(
            "caractere hexadecimal inválido: {}",
            c as char
        ))),
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::rede::tipos::{CabecaLog, PapelDispositivo};
    use std::net::{Ipv4Addr, Ipv6Addr};

    struct ValidadorSempreAceita;
    impl ValidadorConexao for ValidadorSempreAceita {
        fn validar_par(&self, _device_pub: &[u8; 32], _atestado: &AtestadoVigencia) -> ResRede<()> {
            Ok(())
        }
    }

    struct ValidadorSempreRejeita;
    impl ValidadorConexao for ValidadorSempreRejeita {
        fn validar_par(&self, _device_pub: &[u8; 32], _atestado: &AtestadoVigencia) -> ResRede<()> {
            Err(ErroRede::DispositivoRevogado("revogado no teste".into()))
        }
    }

    fn identidade_teste(seed_byte: u8, k_rede: [u8; 32]) -> IdentidadeTransporte {
        identidade_teste_multi(seed_byte, vec![(1, ChaveSimetrica::de_bytes(k_rede))])
    }

    fn identidade_teste_multi(
        seed_byte: u8,
        k_rede_vigentes: Vec<(u32, ChaveSimetrica)>,
    ) -> IdentidadeTransporte {
        let chave = SigningKey::from_bytes(&[seed_byte; 32]);
        let device_pub = chave.verifying_key().to_bytes();
        let atestado = AtestadoVigencia {
            device_pub,
            dono_id: "dono-teste-secreto-xyz".into(),
            papel: PapelDispositivo::Par,
            capacidades: vec!["sync".into(), "admin".into()],
            emitido_em: 1_750_000_000,
            expira_em: 1_750_000_000 + 86_400 * 180,
            cabeca_log: CabecaLog {
                seq: 1,
                hash: [0xAB; 32],
            },
            assinaturas: vec![],
        };
        IdentidadeTransporte {
            k_rede_vigentes,
            chave_privada: chave,
            atestado,
        }
    }

    #[test]
    fn classificacao_de_ips_privados_descarta_link_local_e_distingue_cgnat_tailscale_virtuais() {
        // LAN IPv4
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))), Some("lan"));
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(172, 16, 1, 2))), Some("lan"));
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(172, 31, 255, 1))), Some("lan"));
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))), Some("lan"));

        // 100.64/10 sem nome de interface -> "cgnat"; com nome Tailscale -> "tailscale"
        let ip_ts = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1));
        assert_eq!(classificar_ip_privado(ip_ts), Some("cgnat"));
        assert_eq!(classificar_interface_privada("eth0", ip_ts), Some("cgnat"));
        assert_eq!(classificar_interface_privada("tailscale0", ip_ts), Some("tailscale"));
        assert_eq!(classificar_interface_privada("Tailscale", ip_ts), Some("tailscale"));
        assert_eq!(classificar_interface_privada("ts0", ip_ts), Some("tailscale"));
        assert_eq!(classificar_interface_privada("utun3", ip_ts), Some("tailscale"));

        // Tailscale IPv6 exclusivo
        assert_eq!(
            classificar_ip_privado(IpAddr::V6("fd7a:115c:a1e0::1".parse::<Ipv6Addr>().unwrap())),
            Some("tailscale")
        );

        // Link-local IPv6 (fe80::/10) é DESCARTADO (C2: bind sem scope_id dá EINVAL)
        assert_eq!(
            classificar_ip_privado(IpAddr::V6("fe80::1".parse::<Ipv6Addr>().unwrap())),
            None
        );
        // ULA IPv6 continua aceito como LAN
        assert_eq!(
            classificar_ip_privado(IpAddr::V6("fd12:3456::1".parse::<Ipv6Addr>().unwrap())),
            Some("lan")
        );

        // padrao_selecionada: true para LAN/Tailscale reais; false para cgnat e virtuais
        assert!(construir_interface_elegivel("enp3s0".into(), IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))).unwrap().padrao_selecionada);
        assert!(construir_interface_elegivel("tailscale0".into(), ip_ts).unwrap().padrao_selecionada);
        assert!(!construir_interface_elegivel("eth0".into(), ip_ts).unwrap().padrao_selecionada);
        for v in ["docker0", "br-1234abcd", "virbr0", "veth99a", "podman0", "cni0"] {
            let iface = construir_interface_elegivel(v.into(), IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1))).unwrap();
            assert!(!iface.padrao_selecionada, "interface virtual {v} não pode vir selecionada por padrão");
        }

        // Rejeitados: 0.0.0.0, loopback, público, fora do range
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::UNSPECIFIED)), None);
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::LOCALHOST)), None);
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))), None);
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(100, 63, 255, 255))), None);
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(100, 128, 0, 1))), None);
        assert_eq!(classificar_ip_privado(IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1))), None);
        assert_eq!(classificar_ip_privado(IpAddr::V6(Ipv6Addr::UNSPECIFIED)), None);
        assert_eq!(classificar_ip_privado(IpAddr::V6(Ipv6Addr::LOCALHOST)), None);
        assert_eq!(
            classificar_ip_privado(IpAddr::V6("2001:4860:4860::8888".parse::<Ipv6Addr>().unwrap())),
            None
        );
    }

    #[tokio::test]
    async fn vincular_ouvintes_seletivos_proibe_zero_link_local_e_publico() {
        let err_zero = vincular_ouvintes_seletivos(&[IpAddr::V4(Ipv4Addr::UNSPECIFIED)], 0, true)
            .await
            .unwrap_err();
        assert!(err_zero.to_string().contains("proibida"));

        let err_pub = vincular_ouvintes_seletivos(&[IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))], 0, true)
            .await
            .unwrap_err();
        assert!(err_pub.to_string().contains("não pertence"));

        let err_fe80 = vincular_ouvintes_seletivos(
            &[IpAddr::V6("fe80::1".parse::<Ipv6Addr>().unwrap())],
            0,
            true,
        )
        .await
        .unwrap_err();
        assert!(err_fe80.to_string().contains("não pertence"));

        let ok = vincular_ouvintes_seletivos(&[IpAddr::V4(Ipv4Addr::LOCALHOST)], 0, true)
            .await
            .unwrap();
        assert_eq!(ok.len(), 1);
    }

    #[test]
    fn certificado_anonimo_nao_vaza_identidade_e_identidade_transporte_mascara_debug() {
        let cert = gerar_certificado_anonimo().unwrap();
        assert_eq!(cert.fingerprint_sha256, fingerprint_certificado(cert.cert_der.as_ref()));
        let texto_lossy = String::from_utf8_lossy(cert.cert_der.as_ref()).to_lowercase();
        assert!(!texto_lossy.contains("atelier"));

        let id = identidade_teste(7, [0xEE; 32]);
        let dbg = format!("{id:?}");
        assert!(dbg.contains("<oculto>"));
        assert!(!dbg.contains("238, 238"));
    }

    #[tokio::test]
    async fn mtls_dois_canais_na_mesma_porta_carencia_multi_chave_e_alpn_fechado() {
        let k_v1 = [0x41u8; 32];
        let k_v2 = [0x42u8; 32];
        let id_srv = identidade_teste_multi(
            1,
            vec![
                (2, ChaveSimetrica::de_bytes(k_v2)),
                (1, ChaveSimetrica::de_bytes(k_v1)),
            ],
        );
        let id_cli_v2 = identidade_teste(2, k_v2);
        let id_cli_v1 = identidade_teste_multi(3, vec![(1, ChaveSimetrica::de_bytes(k_v1))]);

        let cert = gerar_certificado_anonimo().unwrap();
        let cfg_srv = ConfigServidorTransporte::novo(&cert).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let id_srv_clone = id_srv.clone();
        let cfg_srv_clone = cfg_srv.clone();
        let srv_task = tokio::spawn(async move {
            let val = ValidadorSempreAceita;
            let opcoes = OpcoesTransporte::default();

            // 1) Primeiro testa ALPN_PAREAMENTO com janela FECHADA -> deve rejeitar sem negociar!
            {
                let (tcp, peer) = listener.accept().await.unwrap();
                let res_pair = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_srv_clone,
                    false,
                    &id_srv_clone,
                    &val,
                    opcoes,
                )
                .await;
                assert!(matches!(res_pair, Err(ErroRede::NaoAutorizado(_))));
            }

            // 2) Aceita 3 conexões ALPN_REDE: urgente v2, carga v2, e urgente v1 (carência A2!)
            let mut versoes = Vec::new();
            for _ in 0..3 {
                let (tcp, peer) = listener.accept().await.unwrap();
                let entrada = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_srv_clone,
                    false,
                    &id_srv_clone,
                    &val,
                    opcoes,
                )
                .await
                .unwrap();

                match entrada {
                    ConexaoEntrada::Rede(mut conn) => {
                        if conn.canal == CanalTransporte::Urgente {
                            assert!(conn.nodelay().unwrap());
                        }
                        versoes.push((conn.canal, conn.k_rede_versao_negociada));
                        let msg = conn.receber_frame().await.unwrap();
                        let mut resp = b"eco:".to_vec();
                        resp.extend_from_slice(&msg);
                        conn.enviar_frame(&resp).await.unwrap();
                    }
                    ConexaoEntrada::Pareamento { .. } | ConexaoEntrada::IngressoDireto { .. } => panic!("esperava ALPN_REDE"),
                }
            }
            versoes
        });

        let val = ValidadorSempreAceita;
        let opcoes = OpcoesTransporte::default();

        // Tentativa de ALPN_PAREAMENTO enquanto janela fechada -> servidor derruba sem negociar!
        let err_pair = conectar_tls_pareamento(addr, None, Duration::from_secs(2)).await;
        assert!(
            err_pair.is_err(),
            "atelier-pair/1 não pode ser negociado quando a janela está fechada"
        );

        // Canal urgente (v2)
        let mut cli_urgente =
            conectar_canal_rede(addr, CanalTransporte::Urgente, &id_cli_v2, &val, opcoes)
                .await
                .unwrap();
        assert!(cli_urgente.nodelay().unwrap());
        assert_eq!(cli_urgente.par_pub, id_srv.device_pub());
        cli_urgente.enviar_frame(b"ping-p1").await.unwrap();
        assert_eq!(cli_urgente.receber_frame().await.unwrap(), b"eco:ping-p1");

        // Canal carga na mesma porta (v2)
        let mut cli_carga =
            conectar_canal_rede(addr, CanalTransporte::Carga, &id_cli_v2, &val, opcoes)
                .await
                .unwrap();
        assert_eq!(cli_carga.canal, CanalTransporte::Carga);
        cli_carga.enviar_frame(b"chunk-p0").await.unwrap();
        assert_eq!(cli_carga.receber_frame().await.unwrap(), b"eco:chunk-p0");

        // Canal urgente com cliente ainda na K_rede v1 (carência A2!)
        let mut cli_v1 =
            conectar_canal_rede(addr, CanalTransporte::Urgente, &id_cli_v1, &val, opcoes)
                .await
                .unwrap();
        assert_eq!(cli_v1.k_rede_versao_negociada, 1);
        cli_v1.enviar_frame(b"carencia-v1").await.unwrap();
        assert_eq!(cli_v1.receber_frame().await.unwrap(), b"eco:carencia-v1");

        let versoes = srv_task.await.unwrap();
        assert_eq!(
            versoes,
            vec![
                (CanalTransporte::Urgente, 2),
                (CanalTransporte::Carga, 2),
                (CanalTransporte::Urgente, 1),
            ]
        );
    }

    #[tokio::test]
    async fn auth_cliente_cifrado_nao_vaza_dono_id_nem_device_pub_para_servidor_falso() {
        let k_rede = [0x66u8; 32];
        let id_cli = identidade_teste(55, k_rede);
        let cert_falso = gerar_certificado_anonimo().unwrap();
        let cfg_falso = configurar_servidor_tls(&cert_falso).unwrap();
        let acceptor_falso = tokio_rustls::TlsAcceptor::from(cfg_falso);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_falso = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor_falso.accept(tcp).await.unwrap();
            // Lê os bytes crus do primeiro frame AuthCliente enviado pelo cliente
            ler_frame(&mut tls, LIMITE_FRAME_CONTROLE).await.unwrap()
        });

        let cli_task = tokio::spawn(async move {
            let _ = conectar_canal_rede(
                addr,
                CanalTransporte::Urgente,
                &id_cli,
                &ValidadorSempreAceita,
                OpcoesTransporte {
                    timeout_auth: Duration::from_millis(250),
                    ..Default::default()
                },
            )
            .await;
        });

        let frame_cru = srv_falso.await.unwrap();
        let _ = cli_task.await;
        let texto = String::from_utf8_lossy(&frame_cru);
        assert!(
            !texto.contains("dono-teste-secreto-xyz"),
            "dono_id não pode trafegar em claro no AuthCliente"
        );
        let pub_json = serde_json::to_string(&identidade_teste(55, k_rede).device_pub()).unwrap();
        assert!(
            !texto.contains(&pub_json),
            "device_pub não pode trafegar em claro no AuthCliente"
        );
    }

    #[tokio::test]
    async fn anti_enumeracao_envia_zero_bytes_antes_de_fechar_em_timeout_k_rede_e_revogacao() {
        let k_rede = [0x11u8; 32];
        let id_srv = identidade_teste(10, k_rede);
        let cert = gerar_certificado_anonimo().unwrap();
        let cfg_srv = ConfigServidorTransporte::novo(&cert).unwrap();

        // Caso 1: cliente silencioso -> servidor derruba dentro do prazo enviando EXATAMENTE 0 bytes
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let id_s = id_srv.clone();
            let srv = tokio::spawn(async move {
                let (tcp, peer) = listener.accept().await.unwrap();
                let op = OpcoesTransporte {
                    timeout_auth: Duration::from_millis(180),
                    ..Default::default()
                };
                aceitar_conexao_entrada(tcp, peer, &cfg_c, false, &id_s, &ValidadorSempreAceita, op)
                    .await
            });

            let tcp = TcpStream::connect(addr).await.unwrap();
            let connector = TlsConnector::from(configurar_cliente_tls(ALPN_REDE, None).unwrap());
            let mut cli = connector
                .connect(ServerName::IpAddress(addr.ip().into()), tcp)
                .await
                .unwrap();

            let mut buf = Vec::new();
            let res_leitura = cli.read_to_end(&mut buf).await;
            assert!(
                buf.is_empty(),
                "servidor não pode enviar nenhum byte ao scanner silencioso (enviou {} bytes)",
                buf.len()
            );
            if let Ok(n) = res_leitura {
                assert_eq!(n, 0);
            }
            assert!(matches!(srv.await.unwrap(), Err(ErroRede::Timeout(_))));
        }

        // Caso 2: cliente com K_rede errada -> servidor envia 0 bytes e fecha (EOF imediato)
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let id_s = id_srv.clone();
            let srv = tokio::spawn(async move {
                let (tcp, peer) = listener.accept().await.unwrap();
                aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    false,
                    &id_s,
                    &ValidadorSempreAceita,
                    OpcoesTransporte::default(),
                )
                .await
            });

            let tcp = TcpStream::connect(addr).await.unwrap();
            let connector = TlsConnector::from(configurar_cliente_tls(ALPN_REDE, None).unwrap());
            let mut cli = connector
                .connect(ServerName::IpAddress(addr.ip().into()), tcp)
                .await
                .unwrap();
            let exp = extrair_exporter_cliente(cli.get_ref().1).unwrap();
            let id_err = identidade_teste(20, [0x99u8; 32]);
            let msg = mensagem_auth_cliente(&exp, CanalTransporte::Urgente);
            let payload = PayloadAuthCliente {
                device_pub: id_err.device_pub(),
                assinatura_exporter: assinar_ed25519(&id_err.chave_privada, &msg),
                atestado: id_err.atestado.clone(),
                canal: CanalTransporte::Urgente,
            };
            let frame = cifrar_auth_cliente(&[0x99u8; 32], &exp, &payload).unwrap();
            escrever_json(&mut cli, &frame, LIMITE_FRAME_CONTROLE).await.unwrap();

            let mut buf = Vec::new();
            let _ = cli.read_to_end(&mut buf).await;
            assert_eq!(buf.len(), 0, "servidor deve fechar com 0 bytes quando K_rede falha");
            assert!(matches!(srv.await.unwrap(), Err(ErroRede::NaoAutorizado(_))));
        }

        // Caso 3: cliente revogado -> servidor envia 0 bytes e fecha
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let id_s = id_srv.clone();
            let srv = tokio::spawn(async move {
                let (tcp, peer) = listener.accept().await.unwrap();
                aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    false,
                    &id_s,
                    &ValidadorSempreRejeita,
                    OpcoesTransporte::default(),
                )
                .await
            });

            let tcp = TcpStream::connect(addr).await.unwrap();
            let connector = TlsConnector::from(configurar_cliente_tls(ALPN_REDE, None).unwrap());
            let mut cli = connector
                .connect(ServerName::IpAddress(addr.ip().into()), tcp)
                .await
                .unwrap();
            let exp = extrair_exporter_cliente(cli.get_ref().1).unwrap();
            let id_cli = identidade_teste(30, k_rede);
            let msg = mensagem_auth_cliente(&exp, CanalTransporte::Urgente);
            let payload = PayloadAuthCliente {
                device_pub: id_cli.device_pub(),
                assinatura_exporter: assinar_ed25519(&id_cli.chave_privada, &msg),
                atestado: id_cli.atestado.clone(),
                canal: CanalTransporte::Urgente,
            };
            let frame = cifrar_auth_cliente(&k_rede, &exp, &payload).unwrap();
            escrever_json(&mut cli, &frame, LIMITE_FRAME_CONTROLE).await.unwrap();

            let mut buf = Vec::new();
            let _ = cli.read_to_end(&mut buf).await;
            assert_eq!(buf.len(), 0, "servidor deve fechar com 0 bytes quando par está revogado");
            assert!(matches!(
                srv.await.unwrap(),
                Err(ErroRede::DispositivoRevogado(_))
            ));
        }
    }

    #[tokio::test]
    async fn heartbeat_cancel_safe_frames_grandes_concorrentes_com_pings_e_timeout() {
        let k_rede = [0x77u8; 32];
        let id_srv = identidade_teste(40, k_rede);
        let id_cli = identidade_teste(41, k_rede);
        let cert = gerar_certificado_anonimo().unwrap();
        let cfg_srv = ConfigServidorTransporte::novo(&cert).unwrap();

        // Subteste A: envio bidirecional concorrente de frames grandes (256 KiB x 8) + pings a cada 15ms
        // prova ausência de perda de bytes, corrupção de framing e deadlock!
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let id_s = id_srv.clone();
            let cfg_hb = ConfigHeartbeat {
                intervalo: Duration::from_millis(15),
                timeout: Duration::from_secs(3),
            };

            let srv = tokio::spawn(async move {
                let (tcp, peer) = listener.accept().await.unwrap();
                let ConexaoEntrada::Rede(conn) = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    false,
                    &id_s,
                    &ValidadorSempreAceita,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
                else {
                    panic!("esperava rede");
                };
                let (tx_out, rx_out) = mpsc::channel(16);
                let (tx_in, mut rx_in) = mpsc::channel(16);
                let loop_h = tokio::spawn(executar_loop_heartbeat(
                    conn.into_inner(),
                    LIMITE_FRAME_PADRAO,
                    cfg_hb,
                    rx_out,
                    tx_in,
                ));

                // Concorre envio de 8 frames grandes do servidor enquanto recebe 8 frames grandes do cliente
                let tx_out_env = tx_out.clone();
                let envio_srv = tokio::spawn(async move {
                    for i in 0u8..8 {
                        let bloco = vec![0xB0u8.wrapping_add(i); 256 * 1024];
                        tx_out_env.send(bloco).await.unwrap();
                    }
                });

                let mut recebidos = Vec::new();
                for _ in 0..8 {
                    recebidos.push(rx_in.recv().await.unwrap());
                }
                envio_srv.await.unwrap();
                // Mantém brevemente para o cliente terminar de ler
                tokio::time::sleep(Duration::from_millis(60)).await;
                drop(tx_out);
                let _ = loop_h.await;
                recebidos
            });

            let conn_cli = conectar_canal_rede(
                addr,
                CanalTransporte::Carga,
                &id_cli,
                &ValidadorSempreAceita,
                OpcoesTransporte::default(),
            )
            .await
            .unwrap();
            let (tx_out, rx_out) = mpsc::channel(16);
            let (tx_in, mut rx_in) = mpsc::channel(16);
            let loop_cli = tokio::spawn(executar_loop_heartbeat(
                conn_cli.into_inner(),
                LIMITE_FRAME_PADRAO,
                cfg_hb,
                rx_out,
                tx_in,
            ));

            let tx_out_env = tx_out.clone();
            let envio_cli = tokio::spawn(async move {
                for i in 0u8..8 {
                    let bloco = vec![0xA0u8.wrapping_add(i); 256 * 1024];
                    tx_out_env.send(bloco).await.unwrap();
                }
            });

            let mut recebidos_cli = Vec::new();
            for _ in 0..8 {
                recebidos_cli.push(rx_in.recv().await.unwrap());
            }
            envio_cli.await.unwrap();

            let recebidos_srv = srv.await.unwrap();
            drop(tx_out);
            let _ = loop_cli.await;

            assert_eq!(recebidos_srv.len(), 8);
            assert_eq!(recebidos_cli.len(), 8);
            for i in 0usize..8 {
                assert_eq!(recebidos_srv[i].len(), 256 * 1024);
                assert!(recebidos_srv[i].iter().all(|&b| b == 0xA0u8.wrapping_add(i as u8)));
                assert_eq!(recebidos_cli[i].len(), 256 * 1024);
                assert!(recebidos_cli[i].iter().all(|&b| b == 0xB0u8.wrapping_add(i as u8)));
            }
        }

        // Subteste B: par travado (não responde Ping) dispara timeout limpo em ~160ms
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let id_s = id_srv.clone();

            let srv = tokio::spawn(async move {
                let (tcp, peer) = listener.accept().await.unwrap();
                let ConexaoEntrada::Rede(conn) = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    false,
                    &id_s,
                    &ValidadorSempreAceita,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
                else {
                    panic!("esperava rede");
                };
                tokio::time::sleep(Duration::from_secs(2)).await;
                drop(conn);
            });

            let conn_cli = conectar_canal_rede(
                addr,
                CanalTransporte::Urgente,
                &id_cli,
                &ValidadorSempreAceita,
                OpcoesTransporte::default(),
            )
            .await
            .unwrap();
            let (_tx_out, rx_out) = mpsc::channel(8);
            let (tx_in, _rx_in) = mpsc::channel(8);
            let cfg_curta = ConfigHeartbeat {
                intervalo: Duration::from_millis(40),
                timeout: Duration::from_millis(160),
            };
            let res = executar_loop_heartbeat(
                conn_cli.into_inner(),
                LIMITE_FRAME_PADRAO,
                cfg_curta,
                rx_out,
                tx_in,
            )
            .await;
            assert!(matches!(res, Err(ErroRede::Timeout(_))));
            srv.abort();
        }
    }

    #[tokio::test]
    async fn fallback_ordenado_k_rede_cliente_v4_para_v1_e_autenticacao_recusada_com_zero_bytes() {
        let cert = gerar_certificado_anonimo().unwrap();
        let cfg_srv = ConfigServidorTransporte::novo(&cert).unwrap();

        let sk_srv = SigningKey::from_bytes(&[0x31u8; 32]);
        let sk_cli = SigningKey::from_bytes(&[0x32u8; 32]);
        let at_srv = AtestadoVigencia {
            device_pub: sk_srv.verifying_key().to_bytes(),
            dono_id: "dono-fb".into(),
            papel: PapelDispositivo::Par,
            capacidades: vec!["admin".into()],
            emitido_em: 1_760_000_000,
            expira_em: 1_775_000_000,
            cabeca_log: CabecaLog { seq: 1, hash: [1; 32] },
            assinaturas: vec![],
        };
        let at_cli = AtestadoVigencia {
            device_pub: sk_cli.verifying_key().to_bytes(),
            dono_id: "dono-fb".into(),
            papel: PapelDispositivo::Par,
            capacidades: vec!["admin".into()],
            emitido_em: 1_760_000_000,
            expira_em: 1_775_000_000,
            cabeca_log: CabecaLog { seq: 4, hash: [4; 32] },
            assinaturas: vec![],
        };

        let k1 = ChaveSimetrica::de_bytes([0x11u8; 32]);
        let k2 = ChaveSimetrica::de_bytes([0x22u8; 32]);
        let k3 = ChaveSimetrica::de_bytes([0x33u8; 32]);
        let k4 = ChaveSimetrica::de_bytes([0x44u8; 32]);

        // Caso A: servidor só conhece v1; cliente tem [v4, v3, v2, v1] -> faz fallback ordenado v4->v3->v2->v1 e autentica em v1!
        {
            let id_srv = IdentidadeTransporte {
                k_rede_vigentes: vec![(1, k1.clone())],
                chave_privada: sk_srv.clone(),
                atestado: at_srv.clone(),
            };
            let id_cli = IdentidadeTransporte {
                k_rede_vigentes: vec![(4, k4.clone()), (3, k3.clone()), (2, k2.clone()), (1, k1.clone())],
                chave_privada: sk_cli.clone(),
                atestado: at_cli.clone(),
            };
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let tentativas_srv = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let tent_c = Arc::clone(&tentativas_srv);

            let srv = tokio::spawn(async move {
                loop {
                    let (tcp, peer) = listener.accept().await.unwrap();
                    tent_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(ConexaoEntrada::Rede(conn)) = aceitar_conexao_entrada(
                        tcp,
                        peer,
                        &cfg_c,
                        false,
                        &id_srv,
                        &ValidadorSempreAceita,
                        OpcoesTransporte::default(),
                    )
                    .await
                    {
                        return conn.k_rede_versao_negociada;
                    }
                }
            });

            let conn_cli = conectar_canal_rede(
                addr,
                CanalTransporte::Urgente,
                &id_cli,
                &ValidadorSempreAceita,
                OpcoesTransporte::default(),
            )
            .await
            .unwrap();
            assert_eq!(conn_cli.k_rede_versao_negociada, 1);
            let versao_srv = srv.await.unwrap();
            assert_eq!(versao_srv, 1);
            assert_eq!(
                tentativas_srv.load(std::sync::atomic::Ordering::SeqCst),
                4,
                "deve tentar v4, v3, v2 (0 bytes cada) e casar na 4ª tentativa (v1)"
            );
        }

        // Caso B: servidor rejeita todas (ou dispositivo revogado) fechando com 0 bytes -> ErroRede::AutenticacaoRecusada!
        {
            let id_srv = IdentidadeTransporte {
                k_rede_vigentes: vec![(4, k4.clone()), (3, k3.clone()), (2, k2.clone()), (1, k1.clone())],
                chave_privada: sk_srv.clone(),
                atestado: at_srv.clone(),
            };
            let id_cli = IdentidadeTransporte {
                k_rede_vigentes: vec![(4, k4.clone()), (3, k3.clone()), (2, k2.clone()), (1, k1.clone())],
                chave_privada: sk_cli.clone(),
                atestado: at_cli.clone(),
            };
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let srv = tokio::spawn(async move {
                for _ in 0..4 {
                    let (tcp, peer) = listener.accept().await.unwrap();
                    let res = aceitar_conexao_entrada(
                        tcp,
                        peer,
                        &cfg_c,
                        false,
                        &id_srv,
                        &ValidadorSempreRejeita,
                        OpcoesTransporte::default(),
                    )
                    .await;
                    assert!(matches!(res, Err(ErroRede::DispositivoRevogado(_))));
                }
            });

            let err = conectar_canal_rede(
                addr,
                CanalTransporte::Urgente,
                &id_cli,
                &ValidadorSempreAceita,
                OpcoesTransporte::default(),
            )
            .await
            .err()
            .expect("deve falhar com AutenticacaoRecusada");
            assert!(
                matches!(err, ErroRede::AutenticacaoRecusada(_)),
                "esperado AutenticacaoRecusada, veio: {err:?}"
            );
            srv.await.unwrap();
        }

        // Caso C: selecionar_chaves_fallback_cliente limita em MAX_FALLBACK_K_REDE_CLIENTE e inclui sempre a mais antiga.
        let mut anel_grande = Vec::new();
        for v in 1u32..=30 {
            anel_grande.push((v, ChaveSimetrica::de_bytes([v as u8; 32])));
        }
        let sel = selecionar_chaves_fallback_cliente(&anel_grande).unwrap();
        assert_eq!(sel.len(), MAX_FALLBACK_K_REDE_CLIENTE);
        assert_eq!(sel.first().unwrap().0, 30);
        assert_eq!(sel.last().unwrap().0, 1);

        // Caso D: anti-enumeração 0 bytes com anel histórico quando revogado (verificação direta de 0 bytes lidos no cliente).
        {
            let id_srv = IdentidadeTransporte {
                k_rede_vigentes: vec![(4, k4), (3, k3), (2, k2), (1, k1.clone())],
                chave_privada: sk_srv,
                atestado: at_srv,
            };
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let cfg_c = cfg_srv.clone();
            let srv = tokio::spawn(async move {
                let (tcp, peer) = listener.accept().await.unwrap();
                let _ = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    false,
                    &id_srv,
                    &ValidadorSempreRejeita,
                    OpcoesTransporte::default(),
                )
                .await;
            });

            let tcp = TcpStream::connect(addr).await.unwrap();
            let cfg_cli = configurar_cliente_tls(ALPN_REDE, None).unwrap();
            let connector = TlsConnector::from(cfg_cli);
            let mut tls = connector
                .connect(ServerName::IpAddress(addr.ip().into()), tcp)
                .await
                .unwrap();
            let exporter = extrair_exporter_cliente(tls.get_ref().1).unwrap();
            let msg_cli = mensagem_auth_cliente(&exporter, CanalTransporte::Urgente);
            let payload_cli = PayloadAuthCliente {
                device_pub: sk_cli.verifying_key().to_bytes(),
                assinatura_exporter: assinar_ed25519(&sk_cli, &msg_cli),
                atestado: at_cli,
                canal: CanalTransporte::Urgente,
            };
            let auth_cli = cifrar_auth_cliente(k1.as_bytes(), &exporter, &payload_cli).unwrap();
            escrever_json(&mut tls, &auth_cli, LIMITE_FRAME_CONTROLE)
                .await
                .unwrap();
            let mut buf = [0u8; 64];
            let lidos = match tls.read(&mut buf).await {
                Ok(n) => n,
                Err(_) => 0,
            };
            assert_eq!(lidos, 0, "servidor com anel histórico deve fechar enviando 0 bytes para revogado");
            srv.await.unwrap();
        }
    }

    #[tokio::test]
    async fn ler_auth_servidor_connection_reset_retorna_transporte_nao_recusa() {
        use std::pin::Pin;
        use std::task::{Context, Poll};

        struct LeitorErro(std::io::ErrorKind);
        impl AsyncRead for LeitorErro {
            fn poll_read(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                _buf: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Err(std::io::Error::new(self.0, "erro simulado")))
            }
        }

        // ConnectionReset e BrokenPipe DEVEM virar ErroRede::Transporte (nunca EofZeroBytes / AutenticacaoRecusada).
        for kind in [
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::BrokenPipe,
        ] {
            let mut r = LeitorErro(kind);
            let res = ler_auth_servidor(&mut r).await;
            assert!(
                matches!(res, Err(ErroLeituraAuthServidor::Outro(ErroRede::Transporte(_)))),
                "{kind:?} deve retornar Transporte, não EofZeroBytes"
            );
        }

        // Apenas UnexpectedEof (e Ok(0) limpo) conta como EofZeroBytes.
        let mut r_eof = LeitorErro(std::io::ErrorKind::UnexpectedEof);
        assert!(matches!(
            ler_auth_servidor(&mut r_eof).await,
            Err(ErroLeituraAuthServidor::EofZeroBytes)
        ));
        let mut vazio: &[u8] = &[];
        assert!(matches!(
            ler_auth_servidor(&mut vazio).await,
            Err(ErroLeituraAuthServidor::EofZeroBytes)
        ));
    }
}
