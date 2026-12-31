//! Descoberta oportunista cega em LAN via UDP multicast próprio (`rede_tag || nonce || porta_ofuscada`).
//!
//! - **ZERO mDNS**, **ZERO DNS-SD**, **ZERO `.local`**, **ZERO hostname/usuário/SO** no pacote.
//! - Pacote de exatamente **34 bytes** indistinguíveis de dados aleatórios para quem não possui `K_rede`.
//! - Tolerância de `±1` época de 1 hora, filtro anti-replay de nonces e descarte de pacotes próprios.
//! - Opera somente nas interfaces IPv4 explicitamente escolhidas e fecha todos os sockets quando pausado/desligado.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use sha2::Sha256;
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::cripto::ChaveSimetrica;
use super::tipos::{ErroRede, ResRede};
use super::transporte::{classificar_ip_privado, igual_tempo_constante};

type HmacSha256 = Hmac<Sha256>;

/// Endereço multicast IPv4 padrão (administratively scoped RFC 2365).
pub const MULTICAST_IPV4_PADRAO: Ipv4Addr = Ipv4Addr::new(239, 255, 74, 78);

/// Porta UDP multicast padrão da Rede Pessoal do Atelier.
pub const PORTA_MULTICAST_PADRAO: u16 = 7479;

/// Tamanho fixo do pacote binário de descoberta: `16 (rede_tag) + 16 (nonce) + 2 (porta_ofuscada)`.
pub const TAMANHO_PACOTE_DESCOBERTA: usize = 34;

/// Intervalo padrão entre anúncios multicast oportunistas na LAN.
pub const INTERVALO_ANUNCIO_PADRAO_SEGS: u64 = 10;

const CONTEXTO_DESCOBERTA: &[u8] = b"atelier-disc-v2";
const CAPACIDADE_MAX_REPLAY: usize = 2048;
const TTL_REPLAY_SEGS: u64 = 2 * 3600;

/// Calcula a época de 1 hora a partir de segundos Unix (`unix_secs / 3600`).
pub fn epoch_hora_de(unix_secs: u64) -> u64 {
    unix_secs / 3600
}

/// Retorna a época de 1 hora atual do relógio do sistema.
pub fn epoch_hora_atual() -> u64 {
    let segs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    epoch_hora_de(segs)
}

fn mascara_porta(k_rede: &[u8; 32], nonce: &[u8; 16]) -> u16 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(k_rede);
    hasher.update(nonce);
    let hash = hasher.finalize();
    u16::from_be_bytes([hash.as_bytes()[0], hash.as_bytes()[1]])
}

fn calcular_rede_tag(
    k_rede: &[u8; 32],
    epoch_hora: u64,
    nonce: &[u8; 16],
    porta: u16,
) -> [u8; 16] {
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(k_rede).expect("HMAC-SHA256 aceita chave de 32 bytes");
    mac.update(CONTEXTO_DESCOBERTA);
    mac.update(&epoch_hora.to_be_bytes());
    mac.update(nonce);
    mac.update(&porta.to_be_bytes());
    let completo = mac.finalize().into_bytes();
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&completo[..16]);
    tag
}

/// Monta um pacote UDP cego de 34 bytes para uma época e nonce explícitos (determinístico para testes).
///
/// Formato: `rede_tag (16 bytes) || nonce (16 bytes) || porta_ofuscada (2 bytes)`.
pub fn montar_pacote_descoberta(
    k_rede: &[u8; 32],
    epoch_hora: u64,
    nonce: [u8; 16],
    porta_tcp: u16,
) -> [u8; TAMANHO_PACOTE_DESCOBERTA] {
    let tag = calcular_rede_tag(k_rede, epoch_hora, &nonce, porta_tcp);
    let porta_ofuscada = porta_tcp ^ mascara_porta(k_rede, &nonce);

    let mut pacote = [0u8; TAMANHO_PACOTE_DESCOBERTA];
    pacote[0..16].copy_from_slice(&tag);
    pacote[16..32].copy_from_slice(&nonce);
    pacote[32..34].copy_from_slice(&porta_ofuscada.to_be_bytes());
    pacote
}

/// Gera um novo pacote UDP cego de 34 bytes com nonce aleatório CSPRNG para a época informada.
pub fn gerar_pacote_descoberta(
    k_rede: &[u8; 32],
    epoch_hora: u64,
    porta_tcp: u16,
) -> ResRede<[u8; TAMANHO_PACOTE_DESCOBERTA]> {
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| ErroRede::Cripto(format!("falha no CSPRNG ao gerar nonce UDP: {e}")))?;
    Ok(montar_pacote_descoberta(k_rede, epoch_hora, nonce, porta_tcp))
}

/// Resultado da validação criptográfica de um pacote de descoberta recebido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnuncioValidado {
    pub porta_tcp: u16,
    pub nonce: [u8; 16],
    pub epoch_hora: u64,
}

/// Valida um pacote UDP de descoberta contra `k_rede` com tolerância estrita de `±1` época.
///
/// Rejeita silenciosamente pacotes com tamanho incorreto, `K_rede` diferente, porta `0`
/// ou fora da janela `[epoch_atual - 1, epoch_atual + 1]`.
pub fn validar_pacote_descoberta(
    k_rede: &[u8; 32],
    epoch_atual: u64,
    pacote: &[u8],
) -> Option<AnuncioValidado> {
    if pacote.len() != TAMANHO_PACOTE_DESCOBERTA {
        return None;
    }

    let tag_recebida = &pacote[0..16];
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&pacote[16..32]);
    let porta_ofuscada = u16::from_be_bytes([pacote[32], pacote[33]]);
    let porta_tcp = porta_ofuscada ^ mascara_porta(k_rede, &nonce);

    if porta_tcp == 0 {
        return None;
    }

    let mut candidatas = [epoch_atual; 3];
    let mut qtd = 1usize;
    if let Some(ant) = epoch_atual.checked_sub(1) {
        candidatas[qtd] = ant;
        qtd += 1;
    }
    if let Some(prox) = epoch_atual.checked_add(1) {
        candidatas[qtd] = prox;
        qtd += 1;
    }

    for &ep in &candidatas[..qtd] {
        let esperada = calcular_rede_tag(k_rede, ep, &nonce, porta_tcp);
        if igual_tempo_constante(tag_recebida, &esperada) {
            return Some(AnuncioValidado {
                porta_tcp,
                nonce,
                epoch_hora: ep,
            });
        }
    }

    None
}

/// Valida um pacote UDP de descoberta contra uma lista ordenada de chaves `K_rede`
/// (da mais nova para a mais antiga), retornando o primeiro anúncio válido.
pub fn validar_pacote_descoberta_multi(
    chaves: &[ChaveSimetrica],
    epoch_atual: u64,
    pacote: &[u8],
) -> Option<AnuncioValidado> {
    for chave in chaves {
        if let Some(anuncio) = validar_pacote_descoberta(chave.as_bytes(), epoch_atual, pacote) {
            return Some(anuncio);
        }
    }
    None
}

/// Filtro anti-replay em memória para nonces recentes de descoberta.
#[derive(Debug)]
pub struct FiltroAntiReplay {
    vistos: HashMap<[u8; 16], Instant>,
    ttl: Duration,
    capacidade_max: usize,
}

impl Default for FiltroAntiReplay {
    fn default() -> Self {
        Self::novo(Duration::from_secs(TTL_REPLAY_SEGS), CAPACIDADE_MAX_REPLAY)
    }
}

impl FiltroAntiReplay {
    pub fn novo(ttl: Duration, capacidade_max: usize) -> Self {
        Self {
            vistos: HashMap::new(),
            ttl,
            capacidade_max: capacidade_max.max(1),
        }
    }

    /// Registra o nonce se ainda não foi visto na janela vigente.
    /// Retorna `true` se for inédito e `false` se for replay.
    pub fn aceitar_se_inedito(&mut self, nonce: [u8; 16], agora: Instant) -> bool {
        self.podar_expirados(agora);
        if self.vistos.contains_key(&nonce) {
            return false;
        }
        if self.vistos.len() >= self.capacidade_max {
            // Remove a entrada mais antiga para manter uso de memória estritamente limitado.
            if let Some(mais_antigo) = self
                .vistos
                .iter()
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| *k)
            {
                self.vistos.remove(&mais_antigo);
            }
        }
        self.vistos.insert(nonce, agora);
        true
    }

    fn podar_expirados(&mut self, agora: Instant) {
        let ttl = self.ttl;
        self.vistos
            .retain(|_, ts| agora.saturating_duration_since(*ts) <= ttl);
    }
}

/// Verifica se o pacote anunciado corresponde ao próprio dispositivo (mesmo IP local e mesma porta TCP).
pub fn eh_proprio_anuncio(
    origem_ip: Ipv4Addr,
    porta_anunciada: u16,
    ips_locais: &HashSet<Ipv4Addr>,
    porta_local: u16,
) -> bool {
    porta_anunciada == porta_local && ips_locais.contains(&origem_ip)
}

/// Par descoberto oportunisticamente na LAN via pacote UDP cego autenticado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParDescoberto {
    pub endereco_tcp: SocketAddr,
    pub visto_em: Instant,
}

/// Configuração do serviço de descoberta UDP multicast.
///
/// Mantém `k_rede` em [`ChaveSimetrica`] (`ZeroizeOnDrop` e `Debug` mascarado como `"<oculto>"`).
#[derive(Clone, Debug)]
pub struct ConfigDescoberta {
    /// Chave `K_rede` vigente (usada exclusivamente pelo emissor de anúncios UDP).
    pub k_rede: ChaveSimetrica,
    /// Conjunto de chaves `K_rede` aceitas pelo receptor (da mais nova para a mais antiga).
    /// Quando vazio, utiliza apenas `[k_rede]`.
    pub k_rede_recepcao: Vec<ChaveSimetrica>,
    pub porta_tcp_anunciada: u16,
    pub grupo_multicast: Ipv4Addr,
    pub porta_multicast: u16,
    /// Interfaces IPv4 privadas explicitamente escolhidas (nunca vazio nem `0.0.0.0`).
    pub interfaces_ipv4: Vec<Ipv4Addr>,
    pub intervalo_anuncio: Duration,
    /// Usado apenas em testes locais controlados.
    pub permitir_loopback: bool,
}

impl ConfigDescoberta {
    pub fn padrao(
        k_rede: ChaveSimetrica,
        porta_tcp_anunciada: u16,
        interfaces_ipv4: Vec<Ipv4Addr>,
    ) -> Self {
        Self {
            k_rede_recepcao: vec![k_rede.clone()],
            k_rede,
            porta_tcp_anunciada,
            grupo_multicast: MULTICAST_IPV4_PADRAO,
            porta_multicast: PORTA_MULTICAST_PADRAO,
            interfaces_ipv4,
            intervalo_anuncio: Duration::from_secs(INTERVALO_ANUNCIO_PADRAO_SEGS),
            permitir_loopback: false,
        }
    }

    /// Configura o anel de chaves `K_rede` aceitas na recepção (ordenadas da mais nova para a mais antiga).
    /// O emissor continua anunciando exclusivamente com `self.k_rede`.
    pub fn com_chaves_recepcao(mut self, chaves: Vec<ChaveSimetrica>) -> Self {
        if !chaves.is_empty() {
            self.k_rede_recepcao = chaves;
        }
        self
    }

    fn validar(&self) -> ResRede<()> {
        if self.porta_tcp_anunciada == 0 {
            return Err(ErroRede::Invalido(
                "porta TCP anunciada não pode ser 0".into(),
            ));
        }
        if !self.grupo_multicast.is_multicast() {
            return Err(ErroRede::Invalido(format!(
                "endereço {} não é multicast IPv4",
                self.grupo_multicast
            )));
        }
        if self.interfaces_ipv4.is_empty() {
            return Err(ErroRede::Invalido(
                "selecione ao menos uma interface IPv4 privada para a descoberta".into(),
            ));
        }
        for &ip in &self.interfaces_ipv4 {
            if ip.is_unspecified() {
                return Err(ErroRede::Invalido(
                    "interface 0.0.0.0 é proibida na descoberta multicast".into(),
                ));
            }
            let permitido = classificar_ip_privado(IpAddr::V4(ip)).is_some()
                || (self.permitir_loopback && ip.is_loopback());
            if !permitido {
                return Err(ErroRede::Invalido(format!(
                    "interface IPv4 {ip} não pertence a uma rede privada elegível"
                )));
            }
        }
        Ok(())
    }
}

fn criar_socket_receptor_multicast(
    grupo: Ipv4Addr,
    porta: u16,
    interfaces: &[Ipv4Addr],
) -> ResRede<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| ErroRede::Io(format!("falha ao criar socket UDP receptor: {e}")))?;
    sock.set_reuse_address(true)
        .map_err(|e| ErroRede::Io(format!("falha em SO_REUSEADDR no receptor multicast: {e}")))?;
    sock.set_nonblocking(true)
        .map_err(|e| ErroRede::Io(format!("falha ao configurar socket receptor nonblocking: {e}")))?;

    // No Linux e no Windows, o bind do receptor multicast precisa usar INADDR_ANY na porta multicast,
    // mas a associação aos grupos (IP_ADD_MEMBERSHIP) ocorre EXCLUSIVAMENTE nas interfaces escolhidas.
    let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, porta);
    sock.bind(&SockAddr::from(bind_addr))
        .map_err(|e| ErroRede::Io(format!("falha ao vincular receptor multicast na porta {porta}: {e}")))?;

    for &iface in interfaces {
        sock.join_multicast_v4(&grupo, &iface).map_err(|e| {
            ErroRede::Io(format!(
                "falha ao entrar no grupo multicast {grupo} na interface {iface}: {e}"
            ))
        })?;
    }

    let std_udp: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_udp)
        .map_err(|e| ErroRede::Io(format!("falha ao registrar socket receptor no Tokio: {e}")))
}

fn criar_socket_emissor_multicast(iface: Ipv4Addr, loopback: bool) -> ResRede<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| ErroRede::Io(format!("falha ao criar socket UDP emissor: {e}")))?;
    sock.set_nonblocking(true)
        .map_err(|e| ErroRede::Io(format!("falha ao configurar emissor nonblocking: {e}")))?;
    sock.bind(&SockAddr::from(SocketAddrV4::new(iface, 0)))
        .map_err(|e| ErroRede::Io(format!("falha ao vincular emissor à interface {iface}: {e}")))?;
    sock.set_multicast_if_v4(&iface)
        .map_err(|e| ErroRede::Io(format!("falha em IP_MULTICAST_IF para {iface}: {e}")))?;
    sock.set_multicast_ttl_v4(1)
        .map_err(|e| ErroRede::Io(format!("falha ao fixar TTL=1 no multicast: {e}")))?;
    sock.set_multicast_loop_v4(loopback)
        .map_err(|e| ErroRede::Io(format!("falha ao configurar multicast loop: {e}")))?;

    let std_udp: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_udp)
        .map_err(|e| ErroRede::Io(format!("falha ao registrar socket emissor no Tokio: {e}")))
}

/// Serviço ativo de descoberta cega em LAN.
///
/// Ao chamar `parar()` ou descartar (`Drop`), interrompe imediatamente emissão e recepção
/// e fecha todos os sockets UDP (respeitando Modo Offline / Rede Pausada).
pub struct ServicoDescoberta {
    parar_tx: watch::Sender<bool>,
    tarefas: Vec<JoinHandle<()>>,
}

impl ServicoDescoberta {
    /// Inicia o emissor e receptor UDP multicast apenas nas interfaces especificadas em `cfg`,
    /// criando um novo filtro anti-replay local.
    pub fn iniciar(cfg: ConfigDescoberta) -> ResRede<(Self, mpsc::Receiver<ParDescoberto>)> {
        Self::iniciar_com_filtro(cfg, Arc::new(Mutex::new(FiltroAntiReplay::default())))
    }

    /// Inicia o emissor e receptor UDP multicast reutilizando um [`FiltroAntiReplay`] compartilhado
    /// (preservado entre `pausar_rede()` e `retomar_rede()` no gerente).
    pub fn iniciar_com_filtro(
        cfg: ConfigDescoberta,
        filtro_compartilhado: Arc<Mutex<FiltroAntiReplay>>,
    ) -> ResRede<(Self, mpsc::Receiver<ParDescoberto>)> {
        cfg.validar()?;

        let receptor =
            criar_socket_receptor_multicast(cfg.grupo_multicast, cfg.porta_multicast, &cfg.interfaces_ipv4)?;
        let mut emissores = Vec::with_capacity(cfg.interfaces_ipv4.len());
        for &iface in &cfg.interfaces_ipv4 {
            emissores.push(criar_socket_emissor_multicast(iface, cfg.permitir_loopback)?);
        }

        let (parar_tx, parar_rx_recv) = watch::channel(false);
        let parar_rx_send = parar_tx.subscribe();
        let (tx_descobertos, rx_descobertos) = mpsc::channel(64);

        let ips_locais: HashSet<Ipv4Addr> = cfg.interfaces_ipv4.iter().copied().collect();
        let k_rede_recv_lista: Vec<ChaveSimetrica> = if cfg.k_rede_recepcao.is_empty() {
            vec![cfg.k_rede.clone()]
        } else {
            cfg.k_rede_recepcao.clone()
        };
        let porta_local = cfg.porta_tcp_anunciada;
        let permitir_loopback = cfg.permitir_loopback;

        // Tarefa receptora: valida tag/época ±1 (testando da mais nova para a mais antiga),
        // aplica anti-replay e ignora próprios pacotes.
        let tarefa_recv = tokio::spawn(async move {
            let mut parar = parar_rx_recv;
            let mut buf = [0u8; 128];

            loop {
                tokio::select! {
                    _ = parar.changed() => {
                        if *parar.borrow() {
                            break;
                        }
                    }
                    res = receptor.recv_from(&mut buf) => {
                        let Ok((n, origem)) = res else {
                            break;
                        };
                        let IpAddr::V4(ip_origem) = origem.ip() else {
                            continue;
                        };
                        // Descarta pacotes vindos de fora da faixa privada (exceto loopback em teste).
                        if classificar_ip_privado(IpAddr::V4(ip_origem)).is_none()
                            && !(permitir_loopback && ip_origem.is_loopback())
                        {
                            continue;
                        }
                        let Some(anuncio) = validar_pacote_descoberta_multi(
                            &k_rede_recv_lista,
                            epoch_hora_atual(),
                            &buf[..n],
                        ) else {
                            continue;
                        };
                        if eh_proprio_anuncio(ip_origem, anuncio.porta_tcp, &ips_locais, porta_local) {
                            continue;
                        }
                        let agora = Instant::now();
                        let inedito = filtro_compartilhado
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .aceitar_se_inedito(anuncio.nonce, agora);
                        if !inedito {
                            continue;
                        }
                        let par = ParDescoberto {
                            endereco_tcp: SocketAddr::new(IpAddr::V4(ip_origem), anuncio.porta_tcp),
                            visto_em: agora,
                        };
                        if tx_descobertos.try_send(par).is_err() {
                            // Canal cheio ou fechado; descartamos oportunisticamente sem travar o receptor.
                        }
                    }
                }
            }
            // Ao sair do loop, `receptor` é descartado e o socket UDP é fechado imediatamente.
        });

        // Tarefa emissora: envia pacotes cegos periodicamente apenas nas interfaces escolhidas.
        let k_rede_send = cfg.k_rede;
        let destino = SocketAddrV4::new(cfg.grupo_multicast, cfg.porta_multicast);
        let intervalo = cfg.intervalo_anuncio;
        let tarefa_send = tokio::spawn(async move {
            let mut parar = parar_rx_send;
            let mut ticker = tokio::time::interval(intervalo);
            loop {
                tokio::select! {
                    _ = parar.changed() => {
                        if *parar.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        let epoch = epoch_hora_atual();
                        for emissor in &emissores {
                            if let Ok(pacote) = gerar_pacote_descoberta(k_rede_send.as_bytes(), epoch, porta_local) {
                                let _ = emissor.send_to(&pacote, destino).await;
                            }
                        }
                    }
                }
            }
            // Ao sair do loop, todos os `emissores` são descartados e os sockets UDP fechados.
        });

        Ok((
            Self {
                parar_tx,
                tarefas: vec![tarefa_recv, tarefa_send],
            },
            rx_descobertos,
        ))
    }

    /// Para o serviço de descoberta, fecha todos os sockets UDP e aguarda as tarefas encerrarem.
    pub async fn parar(mut self) {
        let _ = self.parar_tx.send(true);
        for h in self.tarefas.drain(..) {
            let _ = h.await;
        }
    }
}

impl Drop for ServicoDescoberta {
    fn drop(&mut self) {
        let _ = self.parar_tx.send(true);
        for h in &self.tarefas {
            h.abort();
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn pacote_valido_na_epoca_atual_e_mais_ou_menos_uma_rejeita_fora_da_janela() {
        let k_rede = [0x33u8; 32];
        let epoch_atual = 500_000u64;
        let porta = 7478u16;

        // Época atual (0)
        let p0 = gerar_pacote_descoberta(&k_rede, epoch_atual, porta).unwrap();
        assert_eq!(p0.len(), TAMANHO_PACOTE_DESCOBERTA);
        let v0 = validar_pacote_descoberta(&k_rede, epoch_atual, &p0).unwrap();
        assert_eq!(v0.porta_tcp, porta);
        assert_eq!(v0.epoch_hora, epoch_atual);

        // Época -1 (aceito)
        let pm1 = gerar_pacote_descoberta(&k_rede, epoch_atual - 1, porta).unwrap();
        let vm1 = validar_pacote_descoberta(&k_rede, epoch_atual, &pm1).unwrap();
        assert_eq!(vm1.porta_tcp, porta);
        assert_eq!(vm1.epoch_hora, epoch_atual - 1);

        // Época +1 (aceito)
        let pp1 = gerar_pacote_descoberta(&k_rede, epoch_atual + 1, porta).unwrap();
        let vp1 = validar_pacote_descoberta(&k_rede, epoch_atual, &pp1).unwrap();
        assert_eq!(vp1.porta_tcp, porta);
        assert_eq!(vp1.epoch_hora, epoch_atual + 1);

        // Época -2 (rejeitado)
        let pm2 = gerar_pacote_descoberta(&k_rede, epoch_atual - 2, porta).unwrap();
        assert!(validar_pacote_descoberta(&k_rede, epoch_atual, &pm2).is_none());

        // Época +2 (rejeitado)
        let pp2 = gerar_pacote_descoberta(&k_rede, epoch_atual + 2, porta).unwrap();
        assert!(validar_pacote_descoberta(&k_rede, epoch_atual, &pp2).is_none());
    }

    #[test]
    fn rejeita_k_rede_errada_pacote_adulterado_e_tamanho_invalido() {
        let k_certa = [0x55u8; 32];
        let k_errada = [0x56u8; 32];
        let epoch = 500_000u64;

        let pacote = gerar_pacote_descoberta(&k_certa, epoch, 7478).unwrap();
        assert!(validar_pacote_descoberta(&k_errada, epoch, &pacote).is_none());

        // Adultera 1 bit da tag
        let mut p_tag = pacote;
        p_tag[0] ^= 0x01;
        assert!(validar_pacote_descoberta(&k_certa, epoch, &p_tag).is_none());

        // Adultera 1 bit da porta ofuscada
        let mut p_porta = pacote;
        p_porta[33] ^= 0x01;
        assert!(validar_pacote_descoberta(&k_certa, epoch, &p_porta).is_none());

        // Tamanho incorreto
        assert!(validar_pacote_descoberta(&k_certa, epoch, &pacote[..33]).is_none());
        assert!(validar_pacote_descoberta(&k_certa, epoch, &[0u8; 40]).is_none());
    }

    #[test]
    fn pacote_cego_nao_vaza_hostname_usuario_so_nem_porta_em_claro() {
        let k_rede = [0x99u8; 32];
        let epoch = epoch_hora_atual();
        let porta = 7478u16;

        let p1 = gerar_pacote_descoberta(&k_rede, epoch, porta).unwrap();
        let p2 = gerar_pacote_descoberta(&k_rede, epoch, porta).unwrap();

        // Dois pacotes consecutivos devem ter nonces e payloads completamente distintos
        assert_ne!(p1, p2);
        assert_ne!(&p1[16..32], &p2[16..32]);

        // Não contém porta em claro no final (alta probabilidade e nunca em ambos)
        let porta_be = porta.to_be_bytes();
        assert!(&p1[32..34] != &porta_be || &p2[32..34] != &porta_be);

        // Não contém hostname, usuário, SO nem strings de serviço
        let texto = String::from_utf8_lossy(&p1).to_lowercase();
        for sensivel in ["atelier", "linux", "windows", "macos", ".local", "_tcp", "_udp"] {
            assert!(
                !texto.contains(sensivel),
                "pacote UDP cego não pode conter '{sensivel}'"
            );
        }
        for var in ["USER", "USERNAME", "HOSTNAME", "COMPUTERNAME"] {
            if let Ok(val) = std::env::var(var) {
                if val.len() >= 3 {
                    assert!(
                        !texto.contains(&val.to_lowercase()),
                        "pacote UDP cego não pode conter variável {var}"
                    );
                }
            }
        }
    }

    #[test]
    fn filtro_anti_replay_e_descarte_de_proprio_anuncio() {
        let mut filtro = FiltroAntiReplay::novo(Duration::from_secs(60), 4);
        let t0 = Instant::now();
        let n1 = [1u8; 16];
        let n2 = [2u8; 16];

        assert!(filtro.aceitar_se_inedito(n1, t0));
        assert!(!filtro.aceitar_se_inedito(n1, t0), "replay deve ser rejeitado");
        assert!(filtro.aceitar_se_inedito(n2, t0));

        // Após expirar TTL, nonce antigo é podado
        let t_depois = t0 + Duration::from_secs(120);
        assert!(filtro.aceitar_se_inedito(n1, t_depois));

        // Próprio anúncio (mesmo IP local + mesma porta) é ignorado; outra porta ou outro IP passa
        let mut locais = HashSet::new();
        locais.insert(Ipv4Addr::new(192, 168, 1, 10));
        assert!(eh_proprio_anuncio(Ipv4Addr::new(192, 168, 1, 10), 7478, &locais, 7478));
        assert!(!eh_proprio_anuncio(Ipv4Addr::new(192, 168, 1, 10), 7480, &locais, 7478));
        assert!(!eh_proprio_anuncio(Ipv4Addr::new(192, 168, 1, 11), 7478, &locais, 7478));
    }

    #[test]
    fn config_descoberta_rejeita_vazio_zero_e_ip_publico_e_mascara_k_rede_no_debug() {
        let k = ChaveSimetrica::de_bytes([0xAAu8; 32]);
        assert!(ConfigDescoberta::padrao(k.clone(), 7478, vec![]).validar().is_err());
        assert!(
            ConfigDescoberta::padrao(k.clone(), 7478, vec![Ipv4Addr::UNSPECIFIED])
                .validar()
                .is_err()
        );
        assert!(
            ConfigDescoberta::padrao(k.clone(), 7478, vec![Ipv4Addr::new(8, 8, 8, 8)])
                .validar()
                .is_err()
        );
        let cfg_ok = ConfigDescoberta::padrao(k, 7478, vec![Ipv4Addr::new(192, 168, 1, 20)]);
        assert!(cfg_ok.validar().is_ok());
        let dbg = format!("{cfg_ok:?}");
        assert!(dbg.contains("<oculto>"));
        assert!(!dbg.contains("170, 170"));
    }

    #[test]
    fn descoberta_multi_chave_valida_chaves_historicas_em_ordem_e_rejeita_desconhecida() {
        let k1 = ChaveSimetrica::de_bytes([0x11u8; 32]);
        let k2 = ChaveSimetrica::de_bytes([0x22u8; 32]);
        let k3 = ChaveSimetrica::de_bytes([0x33u8; 32]);
        let k_intruso = ChaveSimetrica::de_bytes([0x99u8; 32]);
        let epoch = 500_000u64;

        let chaves_receptor = vec![k3.clone(), k2.clone(), k1.clone()];
        let pkt_v3 = gerar_pacote_descoberta(k3.as_bytes(), epoch, 7478).unwrap();
        let pkt_v1 = gerar_pacote_descoberta(k1.as_bytes(), epoch, 7480).unwrap();
        let pkt_intruso = gerar_pacote_descoberta(k_intruso.as_bytes(), epoch, 7481).unwrap();

        let a3 = validar_pacote_descoberta_multi(&chaves_receptor, epoch, &pkt_v3).unwrap();
        assert_eq!(a3.porta_tcp, 7478);

        let a1 = validar_pacote_descoberta_multi(&chaves_receptor, epoch, &pkt_v1).unwrap();
        assert_eq!(a1.porta_tcp, 7480);

        assert!(validar_pacote_descoberta_multi(&chaves_receptor, epoch, &pkt_intruso).is_none());
    }
}
