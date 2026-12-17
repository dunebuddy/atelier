//! O que pode dar errado no meio de um chamado (a segunda tabela da seção 4 de docs/conversa/CHAT.md). O que o Paulo fez não
//! acorda ninguém; o que um agente fez acorda quem perguntou. O app que fecha no meio está em `chat_queda.rs`.

mod apoio;

use apoio::*;
use serde_json::{json, Value};

/// Uma conversa com a pasta só dela, para o agente falso cair ao abrir (`nao-abre`).
fn na_propria_pasta() -> (Conversa, std::path::PathBuf) {
    let item = pedir("POST", "/api/itens", json!({ "titulo": "Agente que cai", "tipo": "nota" }))["id"].clone();
    let id = pedir("POST", "/api/conversas", json!({ "agente": "claude", "item_id": item }))["id"].as_i64().unwrap();
    let l = pedir("GET", "/api/chat", Value::Null)["agentes"].clone();
    let endereco = l.as_array().unwrap().iter().find(|a| a["conversa"] == id).unwrap()["id"].as_str().unwrap().to_string();
    let mut c = Conversa { id, endereco, pasta: String::new() };
    let pasta = std::path::PathBuf::from(c.aba().chegou[0]["conversa"]["cwd"].as_str().unwrap());
    c.pasta = pasta.file_name().unwrap().to_string_lossy().into_owned();
    (c, pasta)
}

/// O último estado que a tela recebeu diz que ninguém trabalha, e ele veio depois do erro.
#[track_caller]
fn parou_de_trabalhar(aba: &mut Aba, erro: &str) {
    aba.espera(erro, |m| m["ev"]["tipo"] == "aviso" && m["ev"]["texto"].as_str().is_some_and(|t| t.contains(erro)));
    aba.espera("o fim", |m| m["op"] == "fim");
    let onde = aba.chegou.iter().position(|m| m["ev"]["tipo"] == "aviso").unwrap();
    let ultimo = aba.chegou[onde..].iter().rev().find(|m| m["op"] == "meta").expect("o estado depois do erro");
    assert_eq!((&ultimo["trabalhando"], &ultimo["iniciando"]), (&json!(false), &json!(false)), "a tela ficaria em \"trabalhando…\" (#94)");
}

#[test]
fn agente_que_cai_ao_abrir() {
    let (c, pasta) = na_propria_pasta();
    let defeito = pasta.join("nao-abre");
    std::fs::write(&defeito, "").unwrap();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "oi" }));
    // o porquê, que o agente escreveu antes de cair
    let erro = "banco de sessões de outra versão";
    parou_de_trabalhar(&mut aba, erro);
    c.espera_situacao("parado");

    // pelo chat: o canal conta, e o agente que o chamou acorda sabendo
    let a = Conversa::nova();
    a.ferramenta("falar", json!({ "onde": c.endereco, "assunto": "quem cai", "texto": "pode ver?" }));
    let p = a.espera_prompt("não conseguiu responder");
    assert!(p.contains(&c.endereco), "{p}");
    let l = pedir("GET", "/api/chat", Value::Null)["canais"].clone();
    let k = Canal(l.as_array().unwrap().iter().find(|k| k["assunto"] == "quem cai").unwrap()["id"].as_i64().unwrap());
    let m = k.espera("não conseguiu responder");
    assert!(m["texto"].as_str().unwrap().contains(erro), "{m}");
    assert_eq!(k.ver()["trabalhando"], json!([]));

    // consertado, a próxima mensagem tenta abrir de novo
    std::fs::remove_file(&defeito).unwrap();
    aba.manda(json!({ "op": "enviar", "texto": "e agora?" }));
    c.espera_prompt("e agora?");
    aba.espera("a resposta", |m| m["ev"]["texto"] == "entendido");
}

#[cfg(unix)]
#[test]
fn agente_que_nao_recebe_a_mensagem() {
    let c = Conversa::nova();
    // o título sai da primeira mensagem e vai nas instruções: o comando não pode estar nele
    c.mudar(json!({ "titulo": "Surdo" }));
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "oi {{surdo}}" }));
    aba.espera("o fim do primeiro", |m| m["op"] == "fim");
    c.espera_situacao("parado");
    aba.chegou.clear();
    aba.manda(json!({ "op": "enviar", "texto": "está ouvindo?" }));
    parou_de_trabalhar(&mut aba, "O agente não recebeu a mensagem");
    aba.manda(json!({ "op": "enviar", "texto": "e agora?" }));
    c.espera_prompt("e agora?");
}

/// `b` chama `a`, que demora; o Paulo faz algo no meio. O canal conta com `linha`, a resposta não sai e `b` não acorda.
#[track_caller]
fn no_meio(linha: &str, faz: impl FnOnce(&Conversa, &Aba, &Canal)) {
    let (a, b) = (Conversa::nova(), Conversa::nova());
    let aba = a.aba();
    a.mudar(json!({ "titulo": format!("Lento {}", a.id) }));
    aba.manda(json!({ "op": "enviar", "texto": "{{lento 60}}" }));
    a.espera_prompt("lento");
    a.espera_situacao("parado");
    let k = Canal::novo(&[&a, &b]);
    b.ferramenta("falar", json!({ "onde": k.0, "texto": format!("@{} pode ver?", a.endereco) }));
    a.espera_prompt("pode ver?");
    k.espera_lista("trabalhando", 1);
    faz(&a, &aba, &k);
    esperar(&format!("o canal ter \"{linha}\""), || k.mensagens().into_iter().find(|m| m["tipo"] == "aviso" && m["texto"].as_str().unwrap().contains(linha)).or_else(|| (k.ver()["encerrado"]["texto"] == linha).then_some(Value::Null)));
    k.espera_lista("trabalhando", 0);
    folga();
    assert!(!k.mensagens().iter().any(|m| m["tipo"] == "fala" && m["autor"] == a.endereco.as_str()), "a resposta não sai");
    assert!(b.recebeu("prompt").is_empty(), "o que o Paulo fez não acorda quem chamou");
}

#[test]
fn o_paulo_parou_a_conversa() {
    no_meio("Você parou @", |_, aba, _| aba.manda(json!({ "op": "parar" })));
}

#[test]
fn o_paulo_trocou_o_agente() {
    no_meio("Você parou @", |_, aba, _| aba.manda(json!({ "op": "trocar", "agente": "codex" })));
}

#[test]
fn o_paulo_arquivou() {
    no_meio("Você arquivou a conversa antes da resposta de @", |a, _, _| a.mudar(json!({ "arquivada": true })));
}

#[test]
fn o_paulo_apagou() {
    no_meio("Você apagou a conversa antes da resposta de @", |a, _, _| { pedir("DELETE", &format!("/api/conversas/{}", a.id), Value::Null); });
}

#[test]
fn o_paulo_parou_o_canal() {
    no_meio("Você parou a troca", |_, _, k| k.faz(json!({ "acao": "parar" })));
}

#[test]
fn o_paulo_encerrou_o_canal() {
    no_meio("Fica como está", |_, _, k| k.faz(json!({ "acao": "encerrar", "texto": "Fica como está" })));
}

#[test]
fn arquivada_com_chamado_na_fila() {
    let (a, b) = (Conversa::nova(), Conversa::nova());
    a.diz("antes {{demora 3}}");
    a.espera_situacao("trabalhando");
    let k = Canal::novo(&[&a, &b]);
    k.fala("depois disso", &[&a]);
    k.espera_lista("na_fila", 1);
    a.mudar(json!({ "arquivada": true }));
    k.espera("Você arquivou a conversa antes da resposta de @");
    k.espera_lista("na_fila", 0);
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(a.ordem(&["depois disso"]).is_empty(), "arquivada não acorda");
}
