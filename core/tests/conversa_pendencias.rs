//! O que a conversa espera do Paulo, de ponta a ponta: a contagem, ignorar (guardado) e responder.

mod apoio;

use apoio::*;
use serde_json::{json, Value};

/// A tela recebe a lista de pendências neste estado: os eventos que contam e os ignorados.
#[track_caller]
fn espera_pendencias(aba: &mut Aba, contam: usize, ignoradas: usize) -> Vec<Value> {
    let serve = |m: &Value| matches!(m["op"].as_str(), Some("pendencias" | "meta" | "tudo"));
    let achou = esperar(&format!("{contam} pendências e {ignoradas} ignoradas"), || {
        aba.espera("alguma lista", |_| true);
        let l = aba.chegou.iter().rev().find(|m| serve(m))?["pendencias"].as_array()?.clone();
        let n = l.iter().filter(|p| p["ignorada"] != true).count();
        (n == contam && l.len() - n == ignoradas).then_some(l)
    });
    achou
}

fn na_lista(c: &Conversa) -> i64 {
    let l = pedir("GET", "/api/conversas?arvore=1", Value::Null);
    l.as_array().unwrap().iter().find(|x| x["id"] == c.id).unwrap()["pendencias"].as_i64().unwrap()
}

#[test]
fn conta_ignora_guarda_e_responder_tira() {
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": false }));
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "a {{pergunta Qual cor? | azul | verde}}" }));
    aba.espera("o fim", |m| m["op"] == "fim" && m["motivo"] == "end_turn");
    aba.chegou.retain(|m| m["op"] != "fim");
    aba.manda(json!({ "op": "enviar", "texto": "b {{pergunta Qual nome? | um | dois}}" }));
    aba.espera("o fim", |m| m["op"] == "fim" && m["motivo"] == "end_turn");
    // a permissão deixa o turno parado, esperando
    aba.manda(json!({ "op": "enviar", "texto": "c {{pede}}" }));
    let l = espera_pendencias(&mut aba, 3, 0);
    assert_eq!(l.iter().map(|p| p["tipo"].as_str().unwrap()).collect::<Vec<_>>(), ["pergunta", "pergunta", "permissao"]);
    assert_eq!(na_lista(&c), 3);
    let (primeira, segunda, permissao) = (l[0]["evento"].clone(), l[1]["evento"].clone(), l[2]["evento"].clone());

    aba.manda(json!({ "op": "ignorar", "evento": primeira }));
    espera_pendencias(&mut aba, 2, 1);
    assert_eq!(na_lista(&c), 2);

    aba.manda(json!({ "op": "permissao", "evento": permissao, "opcao": "sim" }));
    espera_pendencias(&mut aba, 1, 1);

    // reabrir a conversa: a ignorada continua ignorada, no evento e na contagem
    drop(aba);
    let mut aba = c.aba();
    espera_pendencias(&mut aba, 1, 1);
    let foto = aba.chegou[0]["eventos"].as_array().unwrap().clone();
    assert_eq!(foto[primeira.as_u64().unwrap() as usize]["ignorada"], true);

    // a ignorada ainda se responde, e aí some de vez
    aba.manda(json!({ "op": "responder", "evento": primeira, "valor": "azul" }));
    espera_pendencias(&mut aba, 1, 0);
    let ev = aba.espera("a ignorada respondida", |m| m["op"] == "ev" && m["i"] == primeira && m["ev"]["resposta"] == "azul");
    assert!(ev["ev"]["ignorada"].is_null(), "{ev}");
    aba.manda(json!({ "op": "responder", "evento": segunda, "valor": "um" }));
    espera_pendencias(&mut aba, 0, 0);
    esperar("a lista zerar", || (na_lista(&c) == 0).then_some(()));
}

#[test]
fn a_ignorada_vale_com_a_conversa_fora_da_memoria() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "a {{pergunta Fica? | sim | não}}" }));
    aba.espera("o fim", |m| m["op"] == "fim" && m["motivo"] == "end_turn");
    let l = espera_pendencias(&mut aba, 1, 0);
    c.espera_situacao("esperando");
    aba.manda(json!({ "op": "ignorar", "evento": l[0]["evento"] }));
    espera_pendencias(&mut aba, 0, 1);
    c.espera_situacao("parado");
    // direto do banco, como depois de fechar o app
    let banco = pedir("GET", "/api/chat", Value::Null)["bancada"].as_str().unwrap().to_string();
    let dev = atelier_core::sync::DeviceLocal::para_teste("teste-conversa-pendencias", "linux");
    let conn = atelier_core::db::abrir_com_device(&atelier_core::workspace::banco_da(&banco), &dev).unwrap();
    let guardado = atelier_core::conversa::banco::eventos(&conn, c.id).unwrap();
    assert!(guardado.iter().any(|e| e["tipo"] == "pergunta" && e["ignorada"] == true), "{guardado:?}");
    let na_lista = atelier_core::conversa::banco::listar(&conn, None, false, false).unwrap();
    assert_eq!(na_lista.iter().find(|x| x["id"] == c.id).unwrap()["pendencias"], 0);
}

#[test]
fn formulario_e_login_contam_enquanto_o_agente_espera() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "a {{formulario Qual nome?}}" }));
    let l = espera_pendencias(&mut aba, 1, 0);
    assert_eq!(l[0]["tipo"], "formulario");
    aba.manda(json!({ "op": "formulario", "evento": l[0]["evento"], "acao": "accept", "conteudo": { "nome": "um" } }));
    espera_pendencias(&mut aba, 0, 0);
    c.espera_situacao("parado");

    aba.manda(json!({ "op": "enviar", "texto": "b {{entrar https://exemplo.test/entrar}}" }));
    let l = espera_pendencias(&mut aba, 1, 0);
    aba.manda(json!({ "op": "ignorar", "evento": l[0]["evento"] }));
    espera_pendencias(&mut aba, 0, 1);
    // parado o turno, ninguém mais recebe a resposta
    aba.manda(json!({ "op": "parar" }));
    espera_pendencias(&mut aba, 0, 0);
}

#[test]
fn a_permissao_pedida_pela_equipe_conta_e_se_ignora() {
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": false }));
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    c.ferramenta("despachar", json!({ "titulo": "Rodar", "modelo": "claude-haiku-5-5", "pedido": "{{pede}}", "escreve": false }));
    let p = espera_pendencias(&mut aba, 1, 0).remove(0);
    assert_eq!(p["tipo"], "equipe");
    assert_eq!(na_lista(&c), 1);
    aba.manda(json!({ "op": "ignorar", "evento": p["evento"], "tarefa": p["tarefa"] }));
    espera_pendencias(&mut aba, 0, 1);
    drop(aba);
    let mut aba = c.aba();
    espera_pendencias(&mut aba, 0, 1);
    assert_eq!(na_lista(&c), 0);
    // ignorada, ainda se permite: aí some
    pedir("POST", &format!("/api/conversas/{}/tarefas/{}", c.id, p["tarefa"]), json!({ "acao": "permitir", "evento": p["evento"], "opcao": "sim" }));
    espera_pendencias(&mut aba, 0, 0);
}

#[test]
fn ignorar_todas_guarda_cada_uma() {
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": false }));
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    for texto in ["a {{pergunta Qual cor? | azul | verde}}", "b {{pergunta Qual nome? | um | dois}}"] {
        aba.chegou.retain(|m| m["op"] != "fim");
        aba.manda(json!({ "op": "enviar", "texto": texto }));
        aba.espera("o fim", |m| m["op"] == "fim" && m["motivo"] == "end_turn");
    }
    c.ferramenta("despachar", json!({ "titulo": "Rodar", "modelo": "claude-haiku-5-5", "pedido": "{{pede}}", "escreve": false }));
    espera_pendencias(&mut aba, 3, 0);
    aba.manda(json!({ "op": "enviar", "texto": "c {{pede}}" }));
    espera_pendencias(&mut aba, 4, 0);

    aba.chegou.clear();
    aba.manda(json!({ "op": "ignorar_todas" }));
    let l = espera_pendencias(&mut aba, 0, 4);
    let listas = aba.chegou.iter().filter(|m| m["op"] == "pendencias").count();
    assert_eq!(listas, 1, "a tela recebe a lista nova de uma vez: {:?}", aba.chegou);
    assert_eq!(na_lista(&c), 0);

    // reabrir: continuam todas ignoradas, e no banco também
    drop(aba);
    let mut aba = c.aba();
    espera_pendencias(&mut aba, 0, 4);
    let banco = pedir("GET", "/api/chat", Value::Null)["bancada"].as_str().unwrap().to_string();
    let dev = atelier_core::sync::DeviceLocal::para_teste("teste-conversa-pendencias", "linux");
    let conn = atelier_core::db::abrir_com_device(&atelier_core::workspace::banco_da(&banco), &dev).unwrap();
    let guardado = atelier_core::conversa::banco::eventos(&conn, c.id).unwrap();
    assert_eq!(guardado.iter().filter(|e| e["ignorada"] == true).count(), 3, "duas perguntas e a permissão: {guardado:?}");
    let linha = atelier_core::conversa::banco::ler(&conn, c.id).unwrap();
    assert_eq!(linha.estado["equipe_ignorada"].as_array().map(Vec::len), Some(1), "e a da equipe");

    // uma ignorada ainda se responde
    let primeira = l[0]["evento"].clone();
    aba.manda(json!({ "op": "responder", "evento": primeira, "valor": "azul" }));
    espera_pendencias(&mut aba, 0, 3);
}

/// Espera o próximo cartão de login neste estado; devolve o número do evento. O que veio do login até ali fica lido: o
/// mesmo estado, numa vez seguinte, é esperado de novo.
#[track_caller]
fn cartao(aba: &mut Aba, estado: &str) -> Value {
    let login = |m: &Value| m["op"] == "ev" && m["ev"]["tipo"] == "mcp_login";
    let serve = |m: &Value| login(m) && m["ev"]["estado"] == estado;
    let achado = aba.espera(estado, serve);
    let ate = aba.chegou.iter().position(serve).unwrap();
    let mut n = 0;
    aba.chegou.retain(|m| { n += 1; n > ate + 1 || !login(m) });
    achado["i"].clone()
}

#[test]
fn o_login_de_mcp_conta_ate_entrar() {
    let (c, pasta) = Conversa::na_propria_pasta();
    std::fs::write(pasta.join("mcp-list"), "exemplo: https://mcp.exemplo.com/mcp (HTTP) - ✔ Connected\n").unwrap();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{semlogin exemplo}} {{diz O servidor exemplo precisa de autorização.}}" }));
    let i = cartao(&mut aba, "precisa");
    let l = espera_pendencias(&mut aba, 1, 0);
    assert_eq!((l[0]["tipo"].as_str(), &l[0]["evento"]), (Some("mcp_login"), &i));
    assert_eq!(na_lista(&c), 1);

    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "entrar" }));
    cartao(&mut aba, "pronto");
    espera_pendencias(&mut aba, 1, 0);
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "abrir" }));
    cartao(&mut aba, "conectado");
    espera_pendencias(&mut aba, 0, 0);
    esperar("a lista zerar", || (na_lista(&c) == 0).then_some(()));
}

#[test]
fn o_login_que_falhou_conta_ignora_e_volta_ao_tentar() {
    let (c, pasta) = Conversa::na_propria_pasta();
    std::fs::write(pasta.join("mcp-list"), "exemplo: https://mcp.exemplo.com/mcp (HTTP) - ! Needs authentication\n").unwrap();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{login exemplo}}" }));
    let i = cartao(&mut aba, "pronto");
    espera_pendencias(&mut aba, 1, 0);
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "abrir" }));
    cartao(&mut aba, "falhou");
    espera_pendencias(&mut aba, 1, 0);

    aba.manda(json!({ "op": "ignorar", "evento": i }));
    espera_pendencias(&mut aba, 0, 1);
    assert_eq!(na_lista(&c), 0);
    // tentar de novo é voltar a mexer nele: conta outra vez, e "agora não" o resolve
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "entrar" }));
    cartao(&mut aba, "pronto");
    espera_pendencias(&mut aba, 1, 0);
    aba.manda(json!({ "op": "mcp_login", "evento": i, "acao": "recusar" }));
    cartao(&mut aba, "recusado");
    espera_pendencias(&mut aba, 0, 0);
}

#[test]
fn do_login_vencido_vale_o_cartao_mais_novo() {
    let (c, _) = Conversa::na_propria_pasta();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{desiste exemplo}}" }));
    let velho = cartao(&mut aba, "venceu");
    espera_pendencias(&mut aba, 1, 0);
    c.espera_situacao("parado");
    // direto do banco, como depois de fechar o app
    let banco = pedir("GET", "/api/chat", Value::Null)["bancada"].as_str().unwrap().to_string();
    let dev = atelier_core::sync::DeviceLocal::para_teste("teste-conversa-pendencias", "linux");
    let conn = atelier_core::db::abrir_com_device(&atelier_core::workspace::banco_da(&banco), &dev).unwrap();
    let contadas = || atelier_core::conversa::banco::listar(&conn, None, false, false).unwrap().iter().find(|x| x["id"] == c.id).unwrap()["pendencias"].clone();
    esperar("gravar", || (contadas() == 1).then_some(()));

    // o agente pede de novo: outro cartão, e o vencido não conta junto
    aba.manda(json!({ "op": "enviar", "texto": "{{login exemplo}}" }));
    let novo = cartao(&mut aba, "pronto");
    assert_ne!(velho, novo);
    let l = espera_pendencias(&mut aba, 1, 0);
    assert_eq!(l[0]["evento"], novo);
    aba.manda(json!({ "op": "mcp_login", "evento": novo, "acao": "recusar" }));
    espera_pendencias(&mut aba, 0, 0);
    esperar("gravar", || (contadas() == 0).then_some(()));
}

#[test]
fn o_login_vencido_se_resolve_quando_o_servidor_aparece_conectado() {
    let (c, _) = Conversa::na_propria_pasta();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{desiste exemplo}}" }));
    cartao(&mut aba, "venceu");
    espera_pendencias(&mut aba, 1, 0);
    c.espera_situacao("parado");
    aba.manda(json!({ "op": "enviar", "texto": "{{comlogin exemplo}}" }));
    cartao(&mut aba, "conectado");
    espera_pendencias(&mut aba, 0, 0);
}
