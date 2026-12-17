//! A entrada e o resultado de uma chamada de ferramenta: o evento guarda o começo, e o "Abrir" recebe o texto inteiro.

mod apoio;

use apoio::*;
use serde_json::Value;

#[test]
fn o_texto_inteiro_volta_para_o_abrir() {
    let (c, pasta) = Conversa::na_propria_pasta();
    let grande = serde_json::json!({ "itens": (0..3000).map(|i| serde_json::json!({ "id": i, "nome": "ação" })).collect::<Vec<_>>() }).to_string();
    std::fs::write(pasta.join("grande.json"), &grande).unwrap();
    std::fs::write(pasta.join("curto.txt"), "só uma linha").unwrap();
    let mut aba = c.aba();
    aba.manda(serde_json::json!({ "op": "enviar", "texto": "{{le Ler o grande | grande.json}} {{le Ler o curto | curto.txt}}" }));
    let grande_ev = aba.espera("a leitura do grande", |m| m["op"] == "ev" && m["ev"]["titulo"] == "Ler o grande" && m["ev"]["saida_arquivo"].is_string());
    let curto = aba.espera("a leitura do curto", |m| m["op"] == "ev" && m["ev"]["titulo"] == "Ler o curto" && m["ev"]["saida"] == "só uma linha");
    assert!(grande_ev["ev"]["saida"].as_str().unwrap().contains("(cortado: "));
    assert!(curto["ev"]["saida_arquivo"].is_null());

    let ler = |m: &Value, campo: &str| {
        let rota = format!("/api/conversas/{}/texto?evento={}&ferramenta={}&campo={campo}", c.id, m["i"], m["ev"]["id"].as_str().unwrap());
        http("GET", &rota, Some(TELA), &Value::Null)
    };
    assert_eq!(ler(&grande_ev, "saida"), (200, grande));
    assert_eq!(ler(&curto, "saida"), (200, "só uma linha".into()));
    assert_eq!(ler(&curto, "entrada"), (200, r#"{"file_path":"curto.txt"}"#.into()));
    assert_eq!(ler(&curto, "outro").0, 400);
    // posição errada (a conversa voltou atrás): acha pelo id; id que não existe: 404
    let mut fora = curto.clone();
    fora["i"] = serde_json::json!(999);
    assert_eq!(ler(&fora, "saida").0, 200);
    fora["ev"]["id"] = serde_json::json!("nada");
    assert_eq!(ler(&fora, "saida").0, 404);
}
