//! Contratos congelados de fio da v0.7.5 compartilhados por `rede-protocolo`, `core` e `librarian`.
//!
//! A v0.8.0 renomeia "bancada" para "workspace" nos identificadores do código, mas os bytes que já
//! circulam entre máquinas (escopos de chave, AAD de objetos, envelopes) continuam os da v0.7.5.
//! Estes valores **nunca** mudam sem migração explícita: `scripts/conferir-vocabulario.mjs` confere
//! os literais e os testes `tests/kat_compat_v075.rs` congelam os bytes que dependem deles.

/// Prefixo do escopo de chave/AAD de um workspace (`"bancada:<bancada_id>"`).
pub const ESCOPO_PREFIXO_WORKSPACE_WIRE: &str = "bancada:";

/// Prefixo do escopo do cofre sincronizado de um workspace (`"cofre:<bancada_id>"`).
pub const ESCOPO_PREFIXO_COFRE_WIRE: &str = "cofre:";

/// Prefixo do escopo de um canal de chat (`"canal:<uuid>"`).
pub const ESCOPO_PREFIXO_CANAL_WIRE: &str = "canal:";

/// Nome serializado de [`crate::rede::TipoChave::Bancada`] (JSON e AAD de envelope de chave).
pub const TIPO_CHAVE_WORKSPACE_WIRE: &str = "bancada";

/// Domínio da mensagem canônica assinada (ECDSA P-256, Android Keystore biométrico) pelo Companion para
/// elevar uma sessão do Portal Remoto de Tela para `Controlar` (#150, v0.8.x). Novo na v0.8.x: não existia
/// na v0.7.5, mas, como todo literal de fio, só muda com migração explícita.
pub const DOMINIO_ASSINATURA_TELA_CONTROLAR: &[u8] = b"atelier-tela-controlar-v1\0";

/// Monta o escopo de fio de um workspace: `"bancada:<id>"`.
pub fn escopo_workspace(bancada_id: &str) -> String {
    format!("{ESCOPO_PREFIXO_WORKSPACE_WIRE}{bancada_id}")
}

/// Monta o escopo de fio do cofre de um workspace: `"cofre:<id>"`.
pub fn escopo_cofre(bancada_id: &str) -> String {
    format!("{ESCOPO_PREFIXO_COFRE_WIRE}{bancada_id}")
}

/// Monta o escopo de fio de um canal: `"canal:<uuid>"`.
pub fn escopo_canal(canal_uuid: &str) -> String {
    format!("{ESCOPO_PREFIXO_CANAL_WIRE}{canal_uuid}")
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn literais_congelados_da_v075() {
        assert_eq!(ESCOPO_PREFIXO_WORKSPACE_WIRE, "bancada:");
        assert_eq!(ESCOPO_PREFIXO_COFRE_WIRE, "cofre:");
        assert_eq!(ESCOPO_PREFIXO_CANAL_WIRE, "canal:");
        assert_eq!(TIPO_CHAVE_WORKSPACE_WIRE, "bancada");
        assert_eq!(escopo_workspace("x"), "bancada:x");
        assert_eq!(escopo_cofre("x"), "cofre:x");
        assert_eq!(escopo_canal("x"), "canal:x");
        assert_eq!(DOMINIO_ASSINATURA_TELA_CONTROLAR, b"atelier-tela-controlar-v1\0");
    }
}
