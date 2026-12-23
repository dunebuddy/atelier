//! A conversa que ninguém usa sai da memória; a que alguém usa, ou em que algo está pendente, fica. Aqui o prazo é de 2 s.

mod apoio;

use apoio::*;
use serde_json::{json, Value};
use std::sync::Once;
use std::time::Duration;

/// Encurta o prazo. Antes de qualquer conversa: a API lê uma vez só.
fn nova() -> Conversa {
    static PRAZO: Once = Once::new();
    PRAZO.call_once(|| unsafe { std::env::set_var("ATELIER_SOLTA_CONVERSA", "2") });
    Conversa::nova()
}

fn na_memoria(id: i64) -> bool {
    let workspace = pedir("GET", "/api/chat", Value::Null)["bancada"].as_str().unwrap().to_string();
    atelier_core::conversa::na_memoria(&workspace, id)
}

#[track_caller]
fn espera_sair(id: i64) {
    esperar(&format!("a conversa {id} sair da memória"), || (!na_memoria(id)).then_some(()));
}

/// Bem mais que o prazo: o que ia sair já teria saído.
#[track_caller]
fn fica(id: i64) {
    std::thread::sleep(Duration::from_secs(5));
    assert!(na_memoria(id), "a conversa {id} saiu da memória com algo pendente");
}

#[test]
fn fechada_e_parada_sai_e_volta_inteira() {
    let c = nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "guarda isto {{diz guardei}}" }));
    aba.espera("o fim", |m| m["op"] == "fim");
    drop(aba);
    espera_sair(c.id);
    let mut aba = c.aba();
    let foto = aba.espera("a foto", |m| m["op"] == "tudo");
    let textos: Vec<&str> = foto["eventos"].as_array().unwrap().iter().filter_map(|e| e["texto"].as_str()).collect();
    assert_eq!(textos, ["guarda isto {{diz guardei}}", "guardei"]);
    // o processo do agente saiu junto: a mensagem seguinte retoma a mesma sessão
    aba.manda(json!({ "op": "enviar", "texto": "outra" }));
    aba.espera("o fim", |m| m["op"] == "fim");
    assert_eq!((c.recebeu("new").len(), c.recebeu("resume")), (1, vec![format!("falsa-{}", c.id)]));
}

#[test]
fn com_a_aba_aberta_nao_sai() {
    let c = nova();
    let aba = c.aba();
    fica(c.id);
    drop(aba);
    espera_sair(c.id);
}

#[test]
fn trabalhando_nao_sai() {
    let c = nova();
    c.diz("demora {{demora 8}} {{diz acabei}}");
    c.espera_prompt("demora");
    fica(c.id);
    assert_eq!(c.no_chat()["situacao"], "trabalhando");
    espera_sair(c.id);
    let aba = c.aba();
    assert!(aba.chegou[0]["eventos"].as_array().unwrap().iter().any(|e| e["texto"] == "acabei"));
}

#[test]
fn com_permissao_ou_pergunta_pendente_nao_sai() {
    let (pede, pergunta) = (nova(), nova());
    pede.mudar(json!({ "yolo": false }));
    pede.diz("{{pede}}");
    pergunta.diz("{{pergunta Título ou data? | Título | Data}}");
    pede.espera_situacao("esperando");
    pergunta.espera_situacao("esperando");
    fica(pede.id);
    fica(pergunta.id);

    let mut aba = pede.aba();
    let evento = aba.espera("a foto", |m| m["op"] == "tudo")["eventos"].as_array().unwrap().iter().position(|e| e["tipo"] == "permissao").unwrap();
    aba.manda(json!({ "op": "permissao", "evento": evento, "opcao": "sim" }));
    aba.espera("o fim", |m| m["op"] == "fim" && m["motivo"] == "end_turn");
    drop(aba);
    espera_sair(pede.id);
}

#[test]
fn com_mensagem_na_fila_nao_sai() {
    let c = nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "longo {{demora 60}}" }));
    c.espera_prompt("longo");
    aba.manda(json!({ "op": "enviar", "texto": "depois" }));
    aba.espera("a fila", |m| m["fila"][0]["texto"] == "depois");
    drop(aba);
    pedir("POST", &format!("/api/conversas/{}/encerrar", c.id), Value::Null);
    fica(c.id);
    assert_eq!(c.aba().chegou[0]["fila"][0]["texto"], "depois");
}

#[test]
fn com_tarefa_da_equipe_nao_sai_e_depois_saem_as_duas() {
    let c = nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    c.ferramenta("despachar", json!({ "titulo": "Contar", "modelo": "claude-haiku-5-5", "pedido": "{{demora 8}} {{diz contei 42}}", "escreve": false }));
    let filha = aba.espera("a tarefa", |m| m["equipe"][0]["conversa"].is_i64())["equipe"][0]["conversa"].as_i64().unwrap();
    drop(aba);
    fica(c.id);
    assert!(na_memoria(filha), "a tarefa está trabalhando");
    c.espera_prompt("contei 42");
    espera_sair(filha);
    espera_sair(c.id);
}

#[test]
fn esperando_a_resposta_do_chat_nao_sai() {
    let (quem, outro) = (nova(), nova());
    // o agente falso não obedece a texto citado pelo chat: o outro já fica demorado antes
    outro.diz("{{sempre pelo titulo}} {{lento 8}}");
    outro.espera_prompt("lento");
    outro.espera_situacao("fechada");
    quem.ferramenta("falar", json!({ "onde": outro.endereco, "assunto": "ordem", "texto": "Qual a ordem?" }));
    fica(quem.id);
    quem.espera_prompt("pelo titulo");
    espera_sair(quem.id);
    espera_sair(outro.id);
}
