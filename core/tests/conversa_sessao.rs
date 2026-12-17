//! "Reiniciar sessão" e o aviso de erro do agente, de ponta a ponta, com o agente falso.

mod apoio;

use apoio::*;
use serde_json::{json, Value};

/// Manda, e espera o turno acabar.
#[track_caller]
fn turno(aba: &mut Aba, texto: &str) {
    aba.chegou.clear();
    aba.manda(json!({ "op": "enviar", "texto": texto }));
    aba.espera(texto, |m| m["op"] == "fim");
}

#[track_caller]
fn reiniciar(aba: &mut Aba) -> Value {
    aba.chegou.clear();
    aba.manda(json!({ "op": "reiniciar" }));
    aba.espera("o aviso de reiniciada", |m| m["ev"]["texto"].as_str().is_some_and(|t| t.contains("reiniciada")))["ev"].clone()
}

#[track_caller]
fn aviso(aba: &mut Aba, trecho: &str) -> Value {
    aba.espera(trecho, |m| m["ev"]["tipo"] == "aviso" && m["ev"]["texto"].as_str().is_some_and(|t| t.contains(trecho)))["ev"].clone()
}

#[test]
fn abre_outro_processo_e_retoma_a_sessao() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    turno(&mut aba, "antes");
    let ev = reiniciar(&mut aba);
    assert!(ev["texto"].as_str().unwrap().contains("continua de onde estava"), "{ev}");
    let pids = c.recebeu("pid");
    assert_eq!(pids.len(), 2, "{pids:?}");
    assert_ne!(pids[0], pids[1], "processo novo");
    assert_eq!((c.recebeu("new").len(), c.recebeu("resume").len()), (1, 1));
    turno(&mut aba, "depois");
    let p = c.espera_prompt("depois");
    assert!(!p.contains("<conversa>"), "a sessão retomada já sabe a conversa: {p}");
}

#[test]
fn sem_retomar_vai_o_historico() {
    let (c, pasta) = Conversa::na_propria_pasta();
    let mut aba = c.aba();
    turno(&mut aba, "o segredo é laranja");
    std::fs::write(pasta.join("sem-retomar"), "").unwrap();
    let ev = reiniciar(&mut aba);
    assert!(ev["texto"].as_str().unwrap().contains("leva a conversa inteira"), "{ev}");
    turno(&mut aba, "qual era?");
    let p = c.espera_prompt("qual era?");
    assert!(p.contains("<conversa>") && p.contains("o segredo é laranja"), "{p}");
    assert_eq!(c.recebeu("new").len(), 2);
}

#[test]
fn no_meio_do_turno_para_e_a_fila_segue_na_sessao_nova() {
    let c = Conversa::nova();
    c.mudar(json!({ "titulo": "No meio" }));
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "longa {{demora 60}}" }));
    c.espera_prompt("longa");
    aba.manda(json!({ "op": "enviar", "texto": "a da fila" }));
    aba.espera("a fila", |m| m["op"] == "meta" && m["fila"].as_array().is_some_and(|f| f.len() == 1));
    reiniciar(&mut aba);
    aviso(&mut aba, "Parado.");
    c.espera_prompt("a da fila");
    aba.espera("a resposta", |m| m["ev"]["texto"] == "entendido");
    c.espera_situacao("parado");
    let pids = c.recebeu("pid");
    assert!(pids.len() == 2 && pids[0] != pids[1], "{pids:?}");
}

#[test]
fn o_modo_vale_na_sessao_reaberta() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "planejar" }));
    turno(&mut aba, "planeje");
    reiniciar(&mut aba);
    turno(&mut aba, "de novo");
    let modos = c.recebeu("modo");
    assert_eq!(modos.iter().filter(|m| *m == "plan").count(), 2, "{modos:?}");
    // saiu do Planejar e reiniciou antes de escrever: a sessão retomada não pode ficar planejando
    aba.manda(json!({ "op": "modo", "modo": "fazer" }));
    reiniciar(&mut aba);
    turno(&mut aba, "agora faça");
    assert_ne!(c.recebeu("modo").last().unwrap(), "plan");
}

#[test]
fn o_banco_do_codex_de_outra_instalacao() {
    let (c, pasta) = Conversa::na_propria_pasta();
    let cru = "Error: failed to migrate state DB at state.sqlite: migration 1 was previously applied but has been modified";
    std::fs::write(pasta.join("nao-abre"), cru).unwrap();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "oi" }));
    let ev = aviso(&mut aba, "não consegue abrir os dados criados por outra instalação dele");
    assert!(ev["detalhes"].as_str().unwrap().contains(cru) && !ev["texto"].as_str().unwrap().contains("migration"), "{ev}");
    assert_eq!((&ev["nivel"], &ev["reiniciar"]), (&json!("erro"), &json!(true)));
    aba.espera("o fim", |m| m["op"] == "fim");
    // ainda quebrado: reiniciar avisa de novo, sem ficar "trabalhando…"
    aba.chegou.clear();
    aba.manda(json!({ "op": "reiniciar" }));
    aviso(&mut aba, "outra instalação");
    aba.espera("o estado", |m| m["op"] == "meta" && m["trabalhando"] == false && m["iniciando"] == false);
    std::fs::remove_file(pasta.join("nao-abre")).unwrap();
    reiniciar(&mut aba);
    turno(&mut aba, "voltou?");
    c.espera_prompt("voltou?");
}

#[test]
fn mcp_que_nao_ligou_oferece_reiniciar() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "oi {{mcp planilhas}}" }));
    let ev = aviso(&mut aba, "O servidor MCP \"planilhas\" não ligou");
    assert_eq!((&ev["nivel"], &ev["reiniciar"], &ev["detalhes"]), (&json!("aviso"), &json!(true), &json!("handshake failed: connection closed")));
}

#[test]
fn a_tarefa_da_equipe_reinicia_e_continua() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    turno(&mut aba, "divide");
    c.ferramenta("despachar", json!({ "titulo": "Contar", "modelo": "claude-haiku-5-5", "pedido": "{{demora 60}}", "escreve": false }));
    let m = aba.espera("a tarefa", |m| m["equipe"][0]["estado"] == "rodando");
    let tarefa = m["equipe"][0]["id"].clone();
    let dela = Conversa { id: 0, endereco: String::new(), pasta: c.pasta.clone() };
    let da_tarefa = |oque: &str| {
        let t = std::fs::read_to_string(CASA.pasta.join("log").join(&dela.pasta).join("tarefa.jsonl")).unwrap_or_default();
        t.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["oque"] == oque).map(|v| v["texto"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    esperar("o pedido chegar à tarefa", || da_tarefa("prompt").iter().any(|p| p.contains("demora")).then_some(()));
    pedir("POST", &format!("/api/conversas/{}/tarefas/{tarefa}", c.id), json!({ "acao": "reiniciar" }));
    c.espera_prompt("(Contar), com o Haiku 5.5, terminou");
    assert!(da_tarefa("prompt").iter().any(|p| p.contains("foi reiniciada")));
    let pids = da_tarefa("pid");
    assert!(pids.len() == 2 && pids[0] != pids[1], "{pids:?}");
}

#[test]
fn no_meio_de_um_chamado_do_chat() {
    let (a, b) = (Conversa::nova(), Conversa::nova());
    a.mudar(json!({ "titulo": "Chamado no meio" }));
    let mut aba = a.aba();
    let k = Canal::novo(&[&a, &b]);
    k.fala("{{demora 60}} veja isto", &[&a]);
    a.espera_prompt("veja isto");
    reiniciar(&mut aba);
    k.espera("Você parou @");
    k.espera_lista("trabalhando", 0);
    // e ele continua podendo ser chamado, no processo novo
    k.fala("{{diz voltei}}", &[&a]);
    k.espera("voltei");
    assert_eq!(a.recebeu("pid").len(), 2);
}
