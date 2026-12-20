//! Rede Pessoal do Atelier (v0.5.0): identidade em 2 níveis, criptografia AEAD/HPKE,
//! log assinado de dispositivos, atestado de vigência autorrenovável, transporte mTLS
//! em 2 canais, pareamento PAKE/QR e descoberta cega em LAN.
//!
//! Compilado somente quando a feature `rede` está ativa (habilitada no app desktop
//! `src-tauri`, desabilitada no binário leve `atelier-mcp`).

pub mod api;
pub mod carga;
pub mod catalogo;
pub mod chaveiro;
pub mod cripto;
pub mod descoberta;
pub mod gerente;
pub mod librarian_cliente;
pub mod log_dispositivos;
pub mod pareamento;
pub mod protocolo_carga;
pub mod protocolo_p1;
pub mod rpc;
pub mod semente;
pub mod sync_catalogo;
pub mod sync_chat;
pub mod sync_cofre;
pub mod sync_p1;
pub mod tipos;
pub mod transporte;
pub mod vigencia;
pub mod watcher;

pub use tipos::*;

/// Versão do formato de envelope/cabeçalho cifrado de objetos de rede (sem padding interno AEAD).
pub const VERSAO_FORMATO: u8 = 1;

/// Versão do formato de envelope/cabeçalho cifrado com padding determinístico em faixas
/// dentro do plaintext antes da cifra AEAD (achado M1 — Zero-Knowledge sem vazamento de tamanho).
pub const VERSAO_FORMATO_PADDED: u8 = 2;

/// ALPN do restore do zero autenticado pela raiz da Chave de Recuperação (sem `K_rede`).
pub const ALPN_RESTORE: &[u8] = b"atelier-restore/1";

/// ALPN do canal normal de sincronização e RPC mTLS.
pub const ALPN_REDE: &[u8] = b"atelier-sync/1";

/// ALPN isolado para a janela explícita de pareamento (PAKE / QR).
pub const ALPN_PAREAMENTO: &[u8] = b"atelier-pair/1";

/// 1º byte pós-autenticação que identifica o canal urgente (`TCP_NODELAY`, P1 + RPC).
pub const CANAL_URGENTE: u8 = 0x01;

/// 1º byte pós-autenticação que identifica o canal de carga (chunks P0/P2).
pub const CANAL_CARGA: u8 = 0x02;

/// Teto máximo de vigência para um `par` (180 dias).
pub const TTL_VIGENCIA_PAR_SEGS: i64 = 180 * 86_400;

/// Teto máximo de vigência para um `librarian` (180 dias).
pub const TTL_VIGENCIA_LIBRARIAN_SEGS: i64 = 180 * 86_400;

/// Teto máximo de vigência para um `companion` (90 dias).
pub const TTL_VIGENCIA_COMPANION_SEGS: i64 = 90 * 86_400;

/// Idade do atestado a partir da qual ocorre autorrenovação silenciosa (7 dias).
pub const JANELA_RENOVACAO_SEGS: i64 = 7 * 86_400;

/// Tolerância máxima de adiantamento de relógio em atestados e HLC (5 minutos).
pub const TOLERANCIA_RELOGIO_SEGS: i64 = 5 * 60;

/// Prazo máximo para o cliente provar posse de `K_rede` após o handshake TLS (2s).
pub const TIMEOUT_AUTH_SEGS: u64 = 2;

/// Intervalo entre pings de heartbeat no `canal_urgente` (5s).
pub const HEARTBEAT_INTERVALO_SEGS: u64 = 5;

/// Tempo sem resposta de heartbeat para declarar o par inalcançável (15s).
pub const HEARTBEAT_TIMEOUT_SEGS: u64 = 15;

/// Validade máxima da janela de pareamento (3 minutos).
pub const PAREAMENTO_TTL_SEGS: u64 = 180;

/// Número máximo de tentativas por código de pareamento antes de encerrar a janela.
pub const PAREAMENTO_MAX_TENTATIVAS: u8 = 3;

/// Porta TCP/UDP padrão da Rede Pessoal do Atelier.
pub const PORTA_PADRAO: u16 = 7478;
