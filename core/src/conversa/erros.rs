//! O erro de um agente, do jeito que a tela mostra: uma frase em português com o que fazer, e o texto técnico recolhido
//! em "detalhes". O aviso também diz se vale oferecer "Reiniciar sessão".

use super::{agentes, cortar, Ator};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// O que o atelier fazia quando deu errado.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Quando {
    Abrir,
    Enviar,
    Turno,
    Importar,
    ListarImportaveis,
    Mudar,
}

pub(super) struct Explicado {
    pub texto: String,
    pub detalhes: Option<String>,
    pub reiniciar: bool,
    pub reparar_codex: bool,
    pub codex_npm: bool,
    pub precisa_login: bool,
}

pub(crate) struct BackupCodex {
    pub pasta_backup: Option<PathBuf>,
    pub movidos: usize,
    pub arquivos: Vec<String>,
    pub mensagem: String,
    pub codex_npm: bool,
}

/// Frases que o próprio atelier escreve, já em português e com o que fazer: vão inteiras, sem "detalhes".
const DO_ATELIER: [&str; 5] = ["ainda não foi baixado", "não está instalado", "roda pelo Bun", "não tem pasta de trabalho", "e não consegui criar"];

pub(super) fn codex_e_npm(codex: Option<&Path>) -> bool {
    let Some(c) = codex else { return false };
    let real = c.canonicalize().unwrap_or_else(|_| c.to_path_buf()).to_string_lossy().replace('\\', "/").to_lowercase();
    real.contains("node_modules") || real.contains("/npm/") || real.contains(".npm-global")
}

pub(super) fn explicar(quando: Quando, agente: &str, cru: &str) -> Explicado {
    let nome = agentes::nome(agente);
    let baixo = cru.to_lowercase();
    let tem = |l: &[&str]| l.iter().any(|t| baixo.contains(t));
    let e = |texto: String, reiniciar: bool| Explicado {
        texto,
        detalhes: Some(cortar(cru.trim(), 4000)).filter(|d| !d.is_empty()),
        reiniciar,
        reparar_codex: false,
        codex_npm: false,
        precisa_login: false,
    };
    if DO_ATELIER.iter().any(|t| cru.contains(t)) {
        return Explicado {
            texto: format!("Não consegui falar com o {nome}: {}", cru.trim()),
            detalhes: None,
            reiniciar: true,
            reparar_codex: false,
            codex_npm: false,
            precisa_login: false,
        };
    }
    if tem(&["failed to migrate state db", "previously applied but has been modified"]) {
        let codex = agentes::achar("codex");
        let npm = codex_e_npm(codex.as_deref());
        return Explicado {
            texto: banco_do_codex(codex),
            detalhes: Some(cortar(cru.trim(), 4000)).filter(|d| !d.is_empty()),
            reiniciar: true,
            reparar_codex: true,
            codex_npm: npm,
            precisa_login: false,
        };
    }
    if tem(&["limite de uso", "usage limit", "rate limit"]) {
        return e(format!("O {nome} parou: limite de uso atingido. Espere o limite voltar ou continue com outro agente."), false);
    }
    if matches!(quando, Quando::Abrir | Quando::Importar | Quando::ListarImportaveis)
        && tem(&["auth", "login", "api key", "credential", "unauthorized", "not logged"])
    {
        let fim = if quando == Quando::ListarImportaveis { "Depois, tente de novo." } else { "Depois, reinicie a sessão." };
        let mut ex = e(format!("O {nome} não abriu: parece que falta entrar na sua conta. {} {fim}", agentes::dica_login(agente)), true);
        ex.precisa_login = true;
        return ex;
    }
    let fechou = tem(&["o agente fechou", "o agente não está ouvindo"]);
    let texto = match quando {
        Quando::Abrir => format!("Não consegui abrir o {nome}. Reinicie a sessão; se continuar, veja os detalhes."),
        Quando::Importar => format!("Não consegui importar a sessão do {nome}. Reinicie a sessão para tentar de novo."),
        Quando::ListarImportaveis => format!("Não consegui listar as sessões do {nome}. Tente de novo; se continuar, veja os detalhes."),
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
        if codex_e_npm(Some(&c)) {
            format!(
                "\n\nAtenção: o atelier está usando o codex de {} (instalado pelo npm). Vale instalar o Codex oficial avulso e remover o do npm (npm uninstall -g @openai/codex).",
                c.display()
            )
        } else {
            format!("\n\nO atelier está usando o codex de {}.", c.display())
        }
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

fn pasta_codex() -> Result<PathBuf, String> {
    if let Some(v) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(v));
    }
    dirs::home_dir()
        .map(|h| h.join(".codex"))
        .ok_or_else(|| "Não consegui encontrar a pasta do usuário para localizar a pasta .codex.".to_string())
}

fn e_banco_sqlite(nome: &str) -> bool {
    let b = nome.to_lowercase();
    b.ends_with(".sqlite") || b.ends_with(".sqlite-wal") || b.ends_with(".sqlite-shm")
}

/// Move (nunca apaga) os arquivos `.sqlite`, `.sqlite-wal` e `.sqlite-shm` da pasta do Codex para uma subpasta datada.
pub(crate) fn guardar_bancos_codex() -> Result<BackupCodex, String> {
    let pasta = pasta_codex()?;
    let mut r = guardar_bancos_codex_em(&pasta)?;
    r.codex_npm = codex_e_npm(agentes::achar("codex").as_deref());
    Ok(r)
}

pub(crate) fn guardar_bancos_codex_em(pasta: &Path) -> Result<BackupCodex, String> {
    if !pasta.exists() {
        return Ok(BackupCodex {
            pasta_backup: None,
            movidos: 0,
            arquivos: vec![],
            mensagem: format!("A pasta do Codex ({}) não existe; não há bancos .sqlite para guardar.", pasta.display()),
            codex_npm: false,
        });
    }
    let meta = fs::symlink_metadata(pasta).map_err(|e| format!("Não consegui conferir a pasta do Codex: {e}"))?;
    if !meta.file_type().is_dir() {
        return Err(format!(
            "A pasta do Codex ({}) não é um diretório comum (pode ser um link simbólico); nada foi movido por segurança.",
            pasta.display()
        ));
    }
    let base = fs::canonicalize(pasta).map_err(|e| format!("Não consegui abrir a pasta do Codex: {e}"))?;
    let mut candidatos: Vec<(String, PathBuf)> = vec![];
    for ent in fs::read_dir(&base).map_err(|e| format!("Não consegui listar a pasta do Codex: {e}"))? {
        let Ok(ent) = ent else { continue };
        let caminho = ent.path();
        let Ok(m) = fs::symlink_metadata(&caminho) else { continue };
        if !m.file_type().is_file() {
            continue;
        }
        let nome = ent.file_name().to_string_lossy().into_owned();
        if !e_banco_sqlite(&nome) {
            continue;
        }
        if caminho.parent() != Some(base.as_path()) {
            continue;
        }
        let Ok(real) = fs::canonicalize(&caminho) else { continue };
        if !real.starts_with(&base) || real.parent() != Some(base.as_path()) {
            continue;
        }
        candidatos.push((nome, real));
    }
    candidatos.sort_by(|a, b| a.0.cmp(&b.0));
    if candidatos.is_empty() {
        return Ok(BackupCodex {
            pasta_backup: None,
            movidos: 0,
            arquivos: vec![],
            mensagem: format!("Não encontrei arquivos .sqlite, .sqlite-wal ou .sqlite-shm em {} para guardar.", base.display()),
            codex_npm: false,
        });
    }
    let carimbo = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut dest = base.join(format!("backup-sqlite-{carimbo}"));
    let mut n = 2u32;
    while dest.exists() {
        dest = base.join(format!("backup-sqlite-{carimbo}-{n}"));
        n += 1;
    }
    fs::create_dir(&dest).map_err(|e| format!("Não consegui criar a pasta de backup {}: {e}", dest.display()))?;
    let mut arquivos = Vec::with_capacity(candidatos.len());
    for (nome, origem) in candidatos {
        let alvo = dest.join(&nome);
        fs::rename(&origem, &alvo).map_err(|e| {
            format!(
                "Não consegui mover {nome} para {}: {e}. Feche o Codex (e qualquer processo dele ao fundo) e tente de novo.",
                dest.display()
            )
        })?;
        arquivos.push(nome);
    }
    let movidos = arquivos.len();
    let s = if movidos == 1 { "arquivo guardado" } else { "arquivos guardados" };
    let mensagem = format!("{movidos} {s} em {}.", dest.display());
    Ok(BackupCodex { pasta_backup: Some(dest), movidos, arquivos, mensagem, codex_npm: false })
}

impl Ator {
    pub(super) fn aviso_de_erro(&mut self, quando: Quando, agente: &str, cru: &str) {
        let a = explicar(quando, agente, cru);
        self.corrente = None;
        let mut ev = json!({ "tipo": "aviso", "nivel": "erro", "texto": a.texto, "detalhes": a.detalhes, "reiniciar": a.reiniciar });
        if a.reparar_codex {
            ev["reparar_codex"] = json!(true);
            ev["codex_npm"] = json!(a.codex_npm);
        }
        if a.precisa_login {
            ev["precisa_login"] = json!(true);
            ev["agente_login"] = json!(agente);
        }
        self.novo_evento(ev);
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
        assert_eq!((a.detalhes.as_deref(), a.reiniciar, a.reparar_codex), (Some(CODEX), true, true));
        assert!(banco_do_codex(Some("/opt/lib/node_modules/@openai/codex/bin/codex".into())).contains("(instalado pelo npm)"));
        assert!(!banco_do_codex(Some("/opt/codex/bin/codex".into())).contains("pelo npm"));
        let imp = explicar(Quando::ListarImportaveis, "codex", CODEX);
        assert!(imp.reparar_codex);
    }

    #[test]
    fn erro_desconhecido_fica_nos_detalhes() {
        let a = explicar(Quando::Abrir, "claude", "Internal error: {\"code\":-32603}\n");
        assert_eq!(a.texto, "Não consegui abrir o Claude Code. Reinicie a sessão; se continuar, veja os detalhes.");
        assert_eq!(a.detalhes.as_deref(), Some("Internal error: {\"code\":-32603}"));
        assert!(!a.reparar_codex);
        assert!(explicar(Quando::Turno, "codex", "o agente fechou").texto.starts_with("O Codex fechou no meio"));
        assert!(explicar(Quando::Abrir, "claude", "Authentication required").texto.contains("claude"));
        assert_eq!(
            explicar(Quando::ListarImportaveis, "codex", "Internal error").texto,
            "Não consegui listar as sessões do Codex. Tente de novo; se continuar, veja os detalhes."
        );
    }

    #[test]
    fn frase_do_atelier_vai_inteira() {
        let a = explicar(Quando::Abrir, "codex", "Codex não está instalado nesta máquina");
        assert_eq!((a.texto.as_str(), a.detalhes), ("Não consegui falar com o Codex: Codex não está instalado nesta máquina", None));
    }

    #[test]
    fn guardar_bancos_codex_move_apenas_sqlite_sem_apagar_nada() {
        let unq = format!(
            "atelier-teste-codex-backup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let dir = std::env::temp_dir().join(unq);
        fs::create_dir_all(dir.join("sessions")).unwrap();
        fs::write(dir.join("state.sqlite"), b"dados-sqlite").unwrap();
        fs::write(dir.join("state.sqlite-wal"), b"dados-wal").unwrap();
        fs::write(dir.join("state.sqlite-shm"), b"dados-shm").unwrap();
        fs::write(dir.join("config.toml"), b"model = 'o3'\n").unwrap();
        fs::write(dir.join("auth.json"), b"{\"ok\":true}\n").unwrap();
        fs::write(dir.join("sessions").join("nested.sqlite"), b"subpasta").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("config.toml"), dir.join("link.sqlite")).unwrap();

        let res = guardar_bancos_codex_em(&dir).unwrap();
        assert_eq!(res.movidos, 3);
        assert_eq!(res.arquivos, vec!["state.sqlite", "state.sqlite-shm", "state.sqlite-wal"]);
        let backup = res.pasta_backup.expect("deve criar pasta de backup");
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with("backup-sqlite-"));
        assert_eq!(backup.parent(), Some(fs::canonicalize(&dir).unwrap().as_path()));

        // Os 3 arquivos foram movidos intactos e saíram da raiz
        assert!(!dir.join("state.sqlite").exists());
        assert!(!dir.join("state.sqlite-wal").exists());
        assert!(!dir.join("state.sqlite-shm").exists());
        assert_eq!(fs::read(backup.join("state.sqlite")).unwrap(), b"dados-sqlite");
        assert_eq!(fs::read(backup.join("state.sqlite-wal")).unwrap(), b"dados-wal");
        assert_eq!(fs::read(backup.join("state.sqlite-shm")).unwrap(), b"dados-shm");

        // Nenhum outro arquivo foi tocado
        assert_eq!(fs::read(dir.join("config.toml")).unwrap(), b"model = 'o3'\n");
        assert_eq!(fs::read(dir.join("auth.json")).unwrap(), b"{\"ok\":true}\n");
        assert_eq!(fs::read(dir.join("sessions").join("nested.sqlite")).unwrap(), b"subpasta");
        #[cfg(unix)]
        assert!(fs::symlink_metadata(dir.join("link.sqlite")).unwrap().file_type().is_symlink());

        // Segunda chamada sem arquivos .sqlite devolve mensagem clara sem criar pasta vazia
        let res2 = guardar_bancos_codex_em(&dir).unwrap();
        assert_eq!(res2.movidos, 0);
        assert!(res2.pasta_backup.is_none());
        assert!(res2.mensagem.contains("Não encontrei arquivos .sqlite"), "{}", res2.mensagem);

        let _ = fs::remove_dir_all(&dir);
    }
}
