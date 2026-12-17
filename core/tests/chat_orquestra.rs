//! O que o Paulo acompanha no modo Orquestrar: o título da tarefa que muda e as esperas de fora.

mod apoio;

use apoio::*;
use serde_json::{json, Value};

#[test]
fn o_titulo_acompanha_o_que_a_tarefa_faz() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    c.ferramenta("plano", json!({ "acao": "definir", "itens": ["Estudar a conversa"] }));
    c.ferramenta("despachar", json!({ "titulo": "Estudar a conversa", "modelo": "claude-haiku-5-5", "pedido": "{{diz estudei}}", "escreve": false }));
    c.espera_prompt("(Estudar a conversa), com o Haiku 5.5, terminou");
    let t = aba.espera("a tarefa", |m| m["equipe"][0]["id"].is_i64())["equipe"][0]["id"].clone();
    c.ferramenta("plano", json!({ "acao": "marcar", "item": 1, "estado": "feito" }));

    c.ferramenta("despachar", json!({ "tarefa_id": t, "titulo": "Consertar os testes", "pedido": "{{diz consertei}}" }));
    c.espera_prompt("(Consertar os testes), com o Haiku 5.5, terminou");
    let m = aba.espera("o título novo", |m| m["equipe"][0]["tarefa"] == "Consertar os testes");
    assert_eq!(m["equipe"][0]["anteriores"], json!(["Estudar a conversa"]));
    assert_eq!(m["equipe"][0]["vez"], 1, "outro título é outro trabalho: não está refazendo");
    let m = aba.espera("a lista", |m| m["estado"]["plano"]["itens"][0]["texto"] == "Consertar os testes");
    assert_eq!(m["estado"]["plano"]["itens"][0]["estado"], "fazendo", "o item feito volta: a tarefa voltou a trabalhar");
    let filha = m["equipe"][0]["conversa"].as_i64().or_else(|| aba.chegou.iter().find_map(|m| m["equipe"][0]["conversa"].as_i64())).unwrap();
    let lida = c.ferramenta("ler_conversa", json!({ "id": filha }));
    assert!(lida.as_str().unwrap().contains("— Consertar os testes ("), "{lida}");
    assert!(c.ferramenta("tarefas", json!({})).as_str().unwrap().contains("Consertar os testes"));

    // sem título, ou com o mesmo, o nome fica e a volta conta: está refazendo
    c.ferramenta("despachar", json!({ "tarefa_id": t, "pedido": "{{diz de novo}}" }));
    c.ferramenta("despachar", json!({ "tarefa_id": t, "titulo": "Consertar os testes", "pedido": "{{diz outra vez}}" }));
    let m = aba.espera("a terceira vez do mesmo título", |m| m["equipe"][0]["vez"] == 3);
    assert_eq!((&m["equipe"][0]["tarefa"], &m["equipe"][0]["anteriores"]), (&json!("Consertar os testes"), &json!(["Estudar a conversa"])));
}

#[test]
fn as_esperas_aparecem_na_conversa() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    assert!(c.recusada("esperando", json!({ "o_que": "testes" })).contains("modo Orquestrar"));
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    let r = c.ferramenta("esperando", json!({ "o_que": "testes no GitHub", "link": "https://exemplo.test/run/1", "tipico_min": 17 }));
    assert!(r.as_str().unwrap().starts_with("Espera 1 "), "{r}");
    let e = aba.espera("a espera", |m| m["estado"]["esperas"][0]["id"] == 1)["estado"]["esperas"][0].clone();
    assert_eq!((&e["o_que"], &e["tipico_min"], &e["fim"]), (&json!("testes no GitHub"), &json!(17), &Value::Null));
    c.ferramenta("esperando", json!({ "id": 1, "fim": "ok" }));
    aba.espera("o fim", |m| m["estado"]["esperas"][0]["fim"] == "ok");
    // quem abre a tela depois também vê
    let mut outra = c.aba();
    assert_eq!(outra.espera("a foto", |m| m["op"] == "tudo")["estado"]["esperas"][0]["fim"], "ok");
}

#[test]
fn o_numero_de_tarefas_juntas_e_o_configurado() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    pedir("PATCH", "/api/preferencias", json!({ "orquestrador": { "juntas": 2 } }));
    // com a sessão já aberta, ligar o modo manda as instruções junto da próxima mensagem
    aba.manda(json!({ "op": "enviar", "texto": "oi" }));
    c.espera_prompt("oi");
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    aba.manda(json!({ "op": "enviar", "texto": "comece" }));
    c.espera_prompt("no máximo 2 ao mesmo tempo");
    for t in ["Uma", "Duas", "Três"] {
        c.ferramenta("despachar", json!({ "titulo": t, "modelo": "claude-haiku-5-5", "pedido": "{{demora 60}}", "escreve": false }));
    }
    let estados = |m: &Value| m["equipe"].as_array().map(|l| l.iter().map(|t| t["estado"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>());
    let m = aba.espera("duas rodando e a terceira na fila", |m| estados(m).is_some_and(|e| e == ["rodando", "rodando", "fila"]));

    pedir("PATCH", "/api/preferencias", json!({ "orquestrador": { "juntas": 3 } }));
    aba.espera("a terceira sair da fila", |m| estados(m).is_some_and(|e| e == ["rodando", "rodando", "rodando"]));
    for t in m["equipe"].as_array().unwrap() {
        pedir("POST", &format!("/api/conversas/{}/tarefas/{}", c.id, t["id"]), json!({ "acao": "parar" }));
    }
}
