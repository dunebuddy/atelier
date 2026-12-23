//! Librarian do atelier (v0.6.0): peer headless 24/7 **Zero-Knowledge**.
//!
//! Guarda e serve apenas ciphertext, cabeçalhos autenticados e envelopes opacos; jamais possui
//! `K_bancada` (chave do Workspace; o nome e o prefixo de fio `bancada:<uuid>` são do formato v1 e
//! ficam congelados), `K_cofre_sync`, `K_canal`, `K_catalogo` nem `R_priv`. Veja `README.md`.
//!
//! Módulos (uma responsabilidade por arquivo):
//! - [`config`]: TOML + variáveis de ambiente, validação estrita;
//! - [`padding`] e [`armazenamento`]: storage compactado por `objeto_tag` com padding em faixas;
//! - [`escalonador`]: *Ingestão > Servir* com piso de 20% anti-starvation;
//! - [`identidade`]: dispositivo `Librarian` (sem `admin`) e participação na rede (`K_rede`);
//! - [`testemunha`]: testemunha de vigência;
//! - [`protocolo`], [`servidor`], [`cliente`]: ingestão, servir e restore do zero por mTLS;
//! - [`daemon`]: supervisor (pareamento descoberto, pulso, healthcheck, desligamento limpo).

pub mod armazenamento;
pub mod cliente;
pub mod config;
pub mod daemon;
pub mod escalonador;
pub mod identidade;
pub mod padding;
pub mod protocolo;
pub mod servidor;
pub mod testemunha;

/// Versão do Librarian.
pub const VERSAO: &str = env!("CARGO_PKG_VERSION");

/// Registro mínimo em stderr (sem dependência de subscriber): `<unix> nível mensagem`.
pub fn registrar(nivel: &str, mensagem: &str) {
    let agora = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    eprintln!("{agora} {nivel} {mensagem}");
}
