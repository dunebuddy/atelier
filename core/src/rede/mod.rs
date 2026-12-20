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
pub mod companion_rpc;
pub mod descoberta;
pub mod gerente;
pub mod librarian_cliente;
pub mod protocolo_carga;
pub mod protocolo_p1;
pub mod rpc;
pub mod semente;
pub mod sync_catalogo;
pub mod sync_chat;
pub mod sync_cofre;
pub mod sync_p1;
pub mod watcher;

pub use atelier_rede_protocolo::rede::*;

impl From<ErroRede> for crate::db::Erro {
    fn from(e: ErroRede) -> Self {
        Self::Invalido(e.to_string())
    }
}

impl From<crate::db::Erro> for ErroRede {
    fn from(e: crate::db::Erro) -> Self {
        Self::Banco(e.to_string())
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn erro_rede_converte_para_db_erro() {
        let e: crate::db::Erro = ErroRede::VigenciaInvalida("expirado".into()).into();
        assert!(e.to_string().contains("expirado"));
    }
}
