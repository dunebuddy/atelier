//! Os MCP que o atelier já viu conectados, para saber dizer "venceu" (os agentes só dizem "precisa entrar"). Guarda
//! agente, nome e data: nada de endereço nem de token.

use std::collections::BTreeMap;
use std::sync::Mutex;

static TRAVA: Mutex<()> = Mutex::new(());

fn arquivo() -> std::path::PathBuf {
    crate::workspace::pasta_atelier().join("mcp-conectados.json")
}

fn ler() -> BTreeMap<String, String> {
    std::fs::read_to_string(arquivo()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn visto(agente: &str, nome: &str) {
    let _t = TRAVA.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = ler();
    let hoje = crate::db::agora().chars().take(10).collect::<String>();
    if m.insert(format!("{agente} {nome}"), hoje.clone()) != Some(hoje) {
        let _ = std::fs::create_dir_all(crate::workspace::pasta_atelier());
        let _ = std::fs::write(arquivo(), serde_json::to_string_pretty(&m).unwrap_or_default());
    }
}

pub fn quando(agente: &str, nome: &str) -> Option<String> {
    ler().remove(&format!("{agente} {nome}"))
}
