//! O cartão de login de MCP na conversa, com o agente falso: os estados, o `/mcp reconnect` mandado cru e o que o agente
//! responde a cada botão.

mod apoio;

use apoio::*;
use serde_json::{json, Value};

const CONECTADO: &str = "exemplo: https://mcp.exemplo.com/mcp (HTTP) - ✔ Connected\n";
const SEM_LOGIN: &str = "exemplo: https://mcp.exemplo.com/mcp (HTTP) - ! Needs authentication\n";

/// Espera o cartão chegar a um estado; devolve o número do evento e o evento.
fn cartao(aba: &mut Aba, estado: &str) -> (Value, Value) {
    let m = aba.espera(estado, |m| m["op"] == "ev" && m["ev"]["tipo"] == "mcp_login" && m["ev"]["estado"] == estado);
    (m["i"].clone(), m["ev"].clone())
}

fn recebeu(c: &Conversa, oque: &str) -> Vec<String> {
    let arq = CASA.pasta.join("log").join(&c.pasta).join(format!("{}.jsonl", c.id));
    std::fs::read_to_string(arq).unwrap_or_default().lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["oque"] == oque)
        .map(|v| v["texto"].as_str().unwrap_or("").to_string())
        .collect()
}

#[test]
fn abre_confere_e_conecta() {
    let _ = &*CASA;
    let (c, pasta) = Conversa::na_propria_pasta();
    std::fs::write(pasta.join("mcp-list"), CONECTADO).unwrap();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{login exemplo}}" }));
    let (i, ev) = cartao(&mut aba, "pronto");
    assert_eq!((ev["servidor"].as_str(), ev["url"].as_str()), (Some("exemplo"), Some("https://auth.exemplo.com/authorize?x=1")));
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "abrir" }));
    cartao(&mut aba, "esperando");
    cartao(&mut aba, "conectado");
    assert_eq!(recebeu(&c, "login"), ["accept"]);
}

#[test]
fn o_fim_que_nao_entrou_vira_falha() {
    let _ = &*CASA;
    let (c, pasta) = Conversa::na_propria_pasta();
    std::fs::write(pasta.join("mcp-list"), SEM_LOGIN).unwrap();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{login exemplo}}" }));
    let (i, _) = cartao(&mut aba, "pronto");
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "abrir" }));
    cartao(&mut aba, "falhou");
}

#[test]
fn agora_nao() {
    let _ = &*CASA;
    let (c, _) = Conversa::na_propria_pasta();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{login exemplo}}" }));
    let (i, _) = cartao(&mut aba, "pronto");
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "recusar" }));
    cartao(&mut aba, "recusado");
    esperar("o agente saber", || (recebeu(&c, "login") == ["decline"]).then_some(()));
}

#[test]
fn o_agente_desistiu() {
    let _ = &*CASA;
    let (c, _) = Conversa::na_propria_pasta();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{desiste exemplo}}" }));
    cartao(&mut aba, "venceu");
}

#[test]
fn entrar_manda_o_reconnect_cru() {
    let _ = &*CASA;
    let (c, pasta) = Conversa::na_propria_pasta();
    std::fs::write(pasta.join("mcp-list"), CONECTADO).unwrap();
    let mut aba = c.aba();
    // o Claude Code diz que o servidor espera login, e o agente fala nele: entra o cartão
    aba.manda(json!({ "op": "enviar", "texto": "{{semlogin exemplo}} {{diz O servidor exemplo precisa de autorização.}}" }));
    let (i, ev) = cartao(&mut aba, "precisa");
    assert_eq!(ev["servidor"], "exemplo");
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "entrar" }));
    let (j, _) = cartao(&mut aba, "pronto");
    assert_eq!(i, j, "o mesmo cartão segue o login");
    // o comando vai sozinho, sem história nem nota na frente, e a resposta dele não aparece na conversa
    assert!(recebeu(&c, "prompt").contains(&"/mcp reconnect exemplo".to_string()), "{:?}", recebeu(&c, "prompt"));
    assert!(!aba.chegou.iter().any(|m| m.to_string().contains("Couldn't reconnect")));
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "abrir" }));
    cartao(&mut aba, "conectado");
}
