//! Contratos congelados de formato, fio, cripto e chaveiro da v0.7.5 (issue #138).
//!
//! A v0.8.0 troca "bancada" por "workspace" nos identificadores do código, mas o que já está no
//! disco (bancos, `config.toml`), no chaveiro do sistema e no fio entre máquinas continua com os
//! nomes da v0.7.5. Todo ponto que grava ou lê esses nomes usa as constantes daqui, nunca o literal.
//! `scripts/conferir-vocabulario.mjs` confere os valores, e `tests/kat_compat_v075.rs` congela os
//! bytes que dependem deles. Mudar um valor exige migração explícita e decisão registrada.

// Escopos de fio compartilhados com `rede-protocolo` (a fonte é lá quando a feature `rede` está
// ligada; sem ela, como no `atelier-mcp`, os mesmos literais ficam aqui).
#[cfg(feature = "rede")]
pub use atelier_rede_protocolo::rede::contratos_v1::{
    ESCOPO_PREFIXO_CANAL_WIRE, ESCOPO_PREFIXO_COFRE_WIRE, ESCOPO_PREFIXO_WORKSPACE_WIRE,
    TIPO_CHAVE_WORKSPACE_WIRE, escopo_canal, escopo_cofre, escopo_workspace,
};

/// Prefixo do escopo de chave/AAD de um workspace (`"bancada:<bancada_id>"`).
#[cfg(not(feature = "rede"))]
pub const ESCOPO_PREFIXO_WORKSPACE_WIRE: &str = "bancada:";
/// Prefixo do escopo do cofre sincronizado de um workspace (`"cofre:<bancada_id>"`).
#[cfg(not(feature = "rede"))]
pub const ESCOPO_PREFIXO_COFRE_WIRE: &str = "cofre:";
/// Prefixo do escopo de um canal de chat (`"canal:<uuid>"`).
#[cfg(not(feature = "rede"))]
pub const ESCOPO_PREFIXO_CANAL_WIRE: &str = "canal:";
/// Nome serializado de `TipoChave::Bancada`.
#[cfg(not(feature = "rede"))]
pub const TIPO_CHAVE_WORKSPACE_WIRE: &str = "bancada";

/// Serviço do chaveiro do sistema que guarda a chave local do cofre de cada workspace.
pub const CHAVEIRO_COFRE_SERVICO: &str = "atelier-cofre";

/// Prefixo da conta do cofre no chaveiro: `"bancada:<bancada_id>"`.
pub const CHAVEIRO_COFRE_PREFIXO_CONTA: &str = "bancada:";

/// Serviço do chaveiro do sistema que guarda as chaves da Rede Pessoal.
pub const CHAVEIRO_REDE_SERVICO: &str = "atelier-rede";

/// Prefixo das contas de segredo **local** (nunca sincronizado) no serviço `atelier-rede` do chaveiro.
/// Novo na v0.8.x (#150): não existia na v0.7.5.
pub const CHAVEIRO_REDE_PREFIXO_SEGREDO_LOCAL: &str = "local:";

/// Conta do chaveiro com a chave HMAC-SHA256 do selo de integridade da `ConfigTelaRemota` (#150).
pub const CHAVEIRO_REDE_CONTA_SELO_TELA: &str = "local:tela_selo_v1";

/// Tipo curto da chave de workspace na conta do chaveiro da rede (`<perfil>:k:b:<escopo>:<versão>`).
pub const CHAVEIRO_REDE_TIPO_WORKSPACE: &str = "b";

/// Tabela P1 sincronizada das mesas de painéis (usada no `uuid_semente`, no `objeto_tag` e na
/// assinatura de operações). Atenção: o nome no fio é `workspaces` desde a v0.7.x.
pub const TABELA_SYNC_BANCADAS_WIRE: &str = "workspaces";

/// Chave do id estável do workspace em `sync_meta` e `cofre_sync_meta`.
pub const META_CHAVE_WORKSPACE_ID_SQL: &str = "bancada_id";

/// Prefixo dos caminhos portáteis relativos à pasta do workspace (`@bancada/<relativo>`).
pub const PREFIXO_CAMINHO_PORTATIL_WORKSPACE: &str = "@bancada";

/// Tabela do diretório de workspaces no `chat.db` (sincronizada no canal do diretório).
pub const TABELA_CHAT_WORKSPACES_WIRE: &str = "bancadas";

/// Nomes que, na mesa `geral`, significam "sem nome próprio" (gravados por versões antigas ou
/// pela tela como rótulo padrão): viram `None` no banco.
pub const SENTINELAS_BANCADA_GERAL: &[&str] = &["Bancada", "Workspace", "Geral"];

/// Rótulo padrão mostrado para a mesa `geral` sem nome próprio.
pub const ROTULO_PADRAO_BANCADA_GERAL: &str = "Geral";

/// Sem a feature `rede`, monta o escopo de fio de um workspace: `"bancada:<id>"`.
#[cfg(not(feature = "rede"))]
pub fn escopo_workspace(bancada_id: &str) -> String {
    format!("{ESCOPO_PREFIXO_WORKSPACE_WIRE}{bancada_id}")
}

/// Sem a feature `rede`, monta o escopo de fio do cofre de um workspace: `"cofre:<id>"`.
#[cfg(not(feature = "rede"))]
pub fn escopo_cofre(bancada_id: &str) -> String {
    format!("{ESCOPO_PREFIXO_COFRE_WIRE}{bancada_id}")
}

/// Sem a feature `rede`, monta o escopo de fio de um canal: `"canal:<uuid>"`.
#[cfg(not(feature = "rede"))]
pub fn escopo_canal(canal_uuid: &str) -> String {
    format!("{ESCOPO_PREFIXO_CANAL_WIRE}{canal_uuid}")
}

/// `nome` é uma sentinela de "sem nome" para a mesa de chave `chave`? Só vale para `geral`.
pub fn eh_sentinela_bancada_geral(chave: &str, nome: &str) -> bool {
    chave == "geral" && SENTINELAS_BANCADA_GERAL.contains(&nome)
}

/// Caminho portátil com barra: `"@bancada/"`.
pub fn prefixo_caminho_portatil_com_barra() -> String {
    format!("{PREFIXO_CAMINHO_PORTATIL_WORKSPACE}/")
}

/// Conta do cofre no chaveiro para um workspace com `bancada_id`: `"bancada:<id>"`.
pub fn conta_chaveiro_cofre(bancada_id: &str) -> String {
    format!("{CHAVEIRO_COFRE_PREFIXO_CONTA}{bancada_id}")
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
        assert_eq!(CHAVEIRO_COFRE_SERVICO, "atelier-cofre");
        assert_eq!(CHAVEIRO_COFRE_PREFIXO_CONTA, "bancada:");
        assert_eq!(CHAVEIRO_REDE_SERVICO, "atelier-rede");
        assert_eq!(CHAVEIRO_REDE_TIPO_WORKSPACE, "b");
        assert_eq!(TABELA_SYNC_BANCADAS_WIRE, "workspaces");
        assert_eq!(META_CHAVE_WORKSPACE_ID_SQL, "bancada_id");
        assert_eq!(PREFIXO_CAMINHO_PORTATIL_WORKSPACE, "@bancada");
        assert_eq!(TABELA_CHAT_WORKSPACES_WIRE, "bancadas");
        assert_eq!(SENTINELAS_BANCADA_GERAL, &["Bancada", "Workspace", "Geral"]);
        assert_eq!(ROTULO_PADRAO_BANCADA_GERAL, "Geral");
        assert_eq!(escopo_workspace("u"), "bancada:u");
        assert_eq!(escopo_cofre("u"), "cofre:u");
        assert_eq!(escopo_canal("u"), "canal:u");
        assert_eq!(conta_chaveiro_cofre("u"), "bancada:u");
        assert_eq!(prefixo_caminho_portatil_com_barra(), "@bancada/");
    }

    #[test]
    fn sentinelas_so_valem_para_geral() {
        for s in ["Bancada", "Workspace", "Geral"] {
            assert!(eh_sentinela_bancada_geral("geral", s));
            assert!(!eh_sentinela_bancada_geral("abc", s));
        }
        assert!(!eh_sentinela_bancada_geral("geral", "Minha Mesa"));
        assert!(!eh_sentinela_bancada_geral("geral", "bancada"));
    }
}
