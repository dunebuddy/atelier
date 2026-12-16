//! O número de uma conversa apagada volta na próxima; o endereço dela, não. Um teste só, para ninguém pegar o número antes.

mod apoio;

use apoio::*;
use serde_json::{json, Value};

#[test]
fn o_endereco_de_uma_apagada_nao_chama_a_que_herdou_o_numero() {
    let k = Canal::novo(&[]);
    let velha = Conversa::nova();
    k.faz(json!({ "acao": "convidar", "quem": [velha.endereco] }));
    pedir("DELETE", &format!("/api/conversas/{}", velha.id), Value::Null);
    let id = pedir("POST", "/api/conversas", json!({ "agente": "claude" }))["id"].as_i64().unwrap();
    assert_eq!(id, velha.id, "o número voltou");
    let mensagens = format!("{}/mensagens", k.rota());
    let recusada = || {
        let porque = recusa(&mensagens, json!({ "texto": "para a apagada", "para": [velha.endereco] }));
        assert!(porque.contains(&format!("A conversa de {}", velha.endereco)) && porque.contains("foi apagada"), "{porque}");
    };
    // antes de a nova aparecer em alguma lista, e depois
    recusada();
    let l = pedir("GET", "/api/chat", Value::Null)["agentes"].clone();
    let endereco = l.as_array().unwrap().iter().find(|a| a["conversa"] == id).unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(endereco, format!("{}-2", velha.endereco));
    recusada();
    let nova = Conversa { id, endereco, pasta: velha.pasta.clone() };
    k.faz(json!({ "acao": "convidar", "quem": [nova.endereco] }));
    k.fala("para a nova", &[&nova]);
    assert!(nova.espera_prompt("para a nova").contains(&format!("você ({})", nova.endereco)));
    assert!(nova.recebeu("prompt").iter().all(|t| !t.contains("para a apagada")));
}
