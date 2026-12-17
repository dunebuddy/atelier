//! O erro de um agente, do jeito que a tela mostra: uma frase em português com o que fazer, e o texto técnico recolhido
//! em "detalhes". O aviso também diz se vale oferecer "Reiniciar sessão".

use super::{agentes, cortar, Ator};
use serde_json::{json, Value};

/// O que o atelier fazia quando deu errado.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Quando {
    Abrir,
    Enviar,
    Turno,
    Importar,
    Mudar,
}

pub(super) struct Explicado {
    pub texto: String,
    pub detalhes: Option<String>,
    pub reiniciar: bool,
}

/// Frases que o próprio atelier escreve, já em português e com o que fazer: vão inteiras, sem "detalhes".
const DO_ATELIER: [&str; 5] = ["ainda não foi baixado", "não está instalado", "roda pelo Bun", "não tem pasta de trabalho", "e não consegui criar"];

pub(super) fn explicar(quando: Quando, agente: &str, cru: &str) -> Explicado {
    let nome = agentes::nome(agente);
    let baixo = cru.to_lowercase();
    let tem = |l: &[&str]| l.iter().any(|t| baixo.contains(t));
    let e = |texto: String, reiniciar: bool| Explicado { texto, detalhes: Some(cortar(cru.trim(), 4000)).filter(|d| !d.is_empty()), reiniciar };
    if DO_ATELIER.iter().any(|t| cru.contains(t)) {
        return Explicado { texto: format!("Não consegui falar com o {nome}: {}", cru.trim()), detalhes: None, reiniciar: true };
    }
    if tem(&["failed to migrate state db", "previously applied but has been modified"]) {
        return e(banco_do_codex(agentes::achar("codex")), true);
    }
    if tem(&["limite de uso", "usage limit", "rate limit"]) {
        return e(format!("O {nome} parou: limite de uso atingido. Espere o limite voltar ou continue com outro agente."), false);
    }
    if matches!(quando, Quando::Abrir | Quando::Importar) && tem(&["auth", "login", "api key", "credential", "unauthorized", "not logged"]) {
        return e(format!("O {nome} não abriu: parece que falta entrar na sua conta. {} Depois, reinicie a sessão.", agentes::dica_login(agente)), true);
    }
    let fechou = tem(&["o agente fechou", "o agente não está ouvindo"]);
    let texto = match quando {
        Quando::Abrir => format!("Não consegui abrir o {nome}. Reinicie a sessão; se continuar, veja os detalhes."),
        Quando::Importar => format!("Não consegui importar a sessão do {nome}. Reinicie a sessão para tentar de novo."),
        Quando::Enviar => "O agente não recebeu a mensagem. Reinicie a sessão e mande de novo.".to_string(),
        Quando::Turno if fechou => format!("O {nome} fechou no meio do trabalho. Reinicie a sessão e peça para continuar."),
        Quando::Turno => format!("O {nome} parou com um erro. Mande a mensagem de novo; se continuar, reinicie a sessão."),
        Quando::Mudar => format!("Não consegui mudar essa opção do {nome}. Reinicie a sessão e tente de novo."),
    };
    e(texto, true)
}

/// O banco em `~/.codex` foi criado por outra instalação do Codex (npm e avulsa usam os mesmos arquivos).
fn banco_do_codex(codex: Option<std::path::PathBuf>) -> String {
    let usando = codex.map(|c| {
        let real = c.canonicalize().unwrap_or_else(|_| c.clone()).to_string_lossy().replace('\\', "/").to_lowercase();
        let npm = if real.contains("node_modules") || real.contains("/npm/") || real.contains(".npm-global") { " (instalado pelo npm)" } else { "" };
        format!("\n\nO atelier está usando o codex de {}{npm}.", c.display())
    });
    format!(
        "O Codex instalado aqui não consegue abrir os dados criados por outra instalação dele.\n\n\
         O que fazer, sem apagar nada:\n\
         1. Feche o Codex, inclusive o servidor que ele deixa ligado ao fundo (reiniciar o computador resolve).\n\
         2. Fique com o Codex oficial avulso: instale-o e, se houver o do npm, tire (npm uninstall -g @openai/codex).\n\
         3. Na pasta .codex da sua pasta de usuário, mova os arquivos .sqlite (e os -wal e -shm) para uma pasta ao lado.\n\
         4. Reinicie a sessão.{}",
        usando.unwrap_or_default()
    )
}

impl Ator {
    pub(super) fn aviso_de_erro(&mut self, quando: Quando, agente: &str, cru: &str) {
        let a = explicar(quando, agente, cru);
        self.corrente = None;
        self.novo_evento(json!({ "tipo": "aviso", "nivel": "erro", "texto": a.texto, "detalhes": a.detalhes, "reiniciar": a.reiniciar }));
    }

    /// Um servidor MCP que não ligou (o Codex avisa como uma ferramenta `mcp_startup.*` que falhou): vira um aviso, com
    /// o botão de reiniciar. Devolve se era isso.
    pub(super) fn mcp_nao_ligou(&mut self, u: &Value) -> bool {
        let Some(resto) = u["toolCallId"].as_str().and_then(|i| i.strip_prefix("mcp_startup.")) else { return false };
        if u["status"] != "failed" {
            return false;
        }
        let servidor = u["title"].as_str().and_then(|t| t.strip_prefix("mcp__")?.strip_suffix("__startup")).unwrap_or_else(|| resto.rsplit_once('.').map_or(resto, |x| x.0));
        let porque: Vec<&str> = u["content"].as_array().into_iter().flatten().filter_map(|c| c["content"]["text"].as_str()).collect();
        self.corrente = None;
        self.novo_evento(json!({
            "tipo": "aviso", "nivel": "aviso", "reiniciar": true,
            "texto": format!("O servidor MCP \"{servidor}\" não ligou: o agente está sem as ferramentas dele. Confira a configuração e reinicie a sessão."),
            "detalhes": Some(cortar(&porque.join("\n"), 4000)).filter(|d| !d.is_empty()),
        }));
        true
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const CODEX: &str = "o agente fechou\nError: failed to migrate state DB at /home/x/.codex/state.sqlite: migration 1 was previously applied but has been modified";

    #[test]
    fn banco_do_codex_de_outra_instalacao() {
        let a = explicar(Quando::Abrir, "codex", CODEX);
        assert!(a.texto.starts_with("O Codex instalado aqui não consegue abrir os dados criados por outra instalação dele."), "{}", a.texto);
        assert!(a.texto.contains("sem apagar nada") && !a.texto.contains("migration"), "{}", a.texto);
        assert_eq!((a.detalhes.as_deref(), a.reiniciar), (Some(CODEX), true));
        assert!(banco_do_codex(Some("/opt/lib/node_modules/@openai/codex/bin/codex".into())).contains("(instalado pelo npm)"));
        assert!(!banco_do_codex(Some("/opt/codex/bin/codex".into())).contains("pelo npm"));
    }

    #[test]
    fn erro_desconhecido_fica_nos_detalhes() {
        let a = explicar(Quando::Abrir, "claude", "Internal error: {\"code\":-32603}\n");
        assert_eq!(a.texto, "Não consegui abrir o Claude Code. Reinicie a sessão; se continuar, veja os detalhes.");
        assert_eq!(a.detalhes.as_deref(), Some("Internal error: {\"code\":-32603}"));
        assert!(explicar(Quando::Turno, "codex", "o agente fechou").texto.starts_with("O Codex fechou no meio"));
        assert!(explicar(Quando::Abrir, "claude", "Authentication required").texto.contains("claude"));
    }

    #[test]
    fn frase_do_atelier_vai_inteira() {
        let a = explicar(Quando::Abrir, "codex", "Codex não está instalado nesta máquina");
        assert_eq!((a.texto.as_str(), a.detalhes), ("Não consegui falar com o Codex: Codex não está instalado nesta máquina", None));
    }
}
