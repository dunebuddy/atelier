//! Ninguém é chamado por engano: o endereço é de um agente só, mesmo com bancadas e papéis de nomes iguais. Um teste só,
//! porque mexe nas bancadas, que são de todos.

mod apoio;

use apoio::*;
use serde_json::json;

fn papel(workspace: &str, c: &Conversa, papel: &str) {
    let (s, r) = http_em(workspace, "PATCH", &format!("/api/chat/agentes/{}", c.id), Some(TELA), &json!({ "papel": papel }));
    assert_eq!(s, 200, "{r}");
}

#[test]
fn workspaces_e_agentes_de_nome_igual() {
    let a = Conversa::nova();
    let k = Canal::novo(&[&a]);
    k.fala(&format!("Pergunte a @{}. {{{{diz eu respondo}}}}", a.endereco), &[&a]);
    k.espera("eu respondo");
    let principal = a.no_chat()["bancada"]["caminho"].as_str().unwrap().to_string();

    // a mesma conversa 1, o mesmo papel, outra bancada
    let oficina = CASA.pasta.join("oficina").to_string_lossy().into_owned();
    let mut chat = Aba::abrir("/api/chat/ws");
    pedir("POST", "/api/bancadas", json!({ "nome": "Oficina", "caminho": oficina }));
    chat.espera("as telas leem de novo", |m| m["op"] == "atrasou");
    let b = Conversa::em(&oficina);
    assert_eq!(a.id, b.id, "o mesmo número nas duas");
    papel(&principal, &a, "Gerente");
    papel(&oficina, &b, "Gerente");

    // no geral: o da oficina fala numa janela dela, e a partir daí os dois Gerentes estão lá
    let geral = Canal(1);
    let (s, r) = http_em(&oficina, "POST", "/api/chat/canais/1/mensagens", Some(TELA), &json!({ "texto": "para a oficina", "para": [b.endereco] }));
    assert_eq!(s, 200, "{r}");
    b.espera_prompt("para a oficina");
    geral.espera("entendido");
    assert!(geral.ver()["membros"].as_array().unwrap().contains(&json!(b.endereco)));
    geral.fala("só para o da oficina", &[&b]);
    b.espera_prompt("só para o da oficina");
    geral.fala("só para o da principal", &[&a]);
    let p = a.espera_prompt("só para o da principal");
    assert!(p.contains(&format!("Você é {} Gerente.", a.endereco)), "{p}");
    folga();
    assert!(!a.recebeu("prompt").iter().any(|t| t.contains("O PAULO chamou você:\nsó para o da oficina")));
    assert!(!b.recebeu("prompt").iter().any(|t| t.contains("principal.")), "{:?}", b.recebeu("prompt"));
    // os textos da Principal não vazam com o endereço errado, e quem falou vem com o endereço inteiro e o papel
    k.fala("e agora?", &[&a]);
    a.espera_prompt("e agora?");

    // as bancadas trocam de nome entre si: cada endereço continua sendo do mesmo agente, e os dois veem o nome de agora
    let renomear = |caminho: &str, nome: &str| { pedir("PATCH", "/api/bancadas", json!({ "nome": nome, "caminho": caminho })); };
    renomear(&oficina, "Tmp");
    renomear(&principal, "Oficina");
    renomear(&oficina, "Principal");
    assert_eq!((&a.no_chat()["bancada"]["nome"], &b.no_chat()["bancada"]["caminho"]), (&json!("Oficina"), &json!(oficina)));
    geral.fala("depois da troca, à primeira", &[&a]);
    let p = a.espera_prompt("depois da troca, à primeira");
    assert!(p.contains("Os endereços principal/ são do workspace \"Oficina\".") && p.contains("Os endereços oficina/ são do workspace \"Principal\"."), "{p}");
    geral.fala("depois da troca, à segunda", &[&b]);
    b.espera_prompt("depois da troca, à segunda");
    folga();
    assert!(!a.recebeu("prompt").iter().any(|t| t.contains("O PAULO chamou você:\ndepois da troca, à segunda")));
    let disse = k.mensagens().into_iter().find(|m| m["texto"].as_str().unwrap().starts_with("Pergunte a")).unwrap();
    assert!(disse["texto"].as_str().unwrap().starts_with(&format!("Pergunte a @{}.", a.endereco)), "{disse}");

    // uma terceira, com o nome que a primeira tinha: o endereço é outro
    let terceira = CASA.pasta.join("terceira").to_string_lossy().into_owned();
    renomear(&oficina, "Galpão");
    pedir("POST", "/api/bancadas", json!({ "nome": "Principal", "caminho": terceira }));
    let c = Conversa::em(&terceira);
    assert_eq!(c.id, 1);
    let na_terceira = |texto: &str, para: &str| http_em(&terceira, "POST", "/api/chat/canais/1/mensagens", Some(TELA), &json!({ "texto": texto, "para": [para] }));
    assert_eq!(na_terceira("à terceira", &c.endereco).0, 200);
    c.espera_prompt("à terceira");

    // ela sai da lista, a pasta é apagada e nasce outra igual no lugar, com outra conversa 1
    c.espera_situacao("fechada");
    std::thread::sleep(std::time::Duration::from_secs(12));
    pedir("DELETE", "/api/bancadas", json!({ "caminho": terceira }));
    std::fs::remove_dir_all(&terceira).unwrap();
    assert_eq!(c.no_chat()["situacao"], "apagada", "quem passou pelo chat continua lá");
    assert!(!std::path::Path::new(&terceira).exists(), "olhar a lista não recria a pasta");
    let velho = |oque: &str| { let (s, r) = na_terceira(oque, &c.endereco); assert_eq!(s, 400, "{r}"); r };
    pedir("POST", "/api/bancadas", json!({ "nome": "Principal", "caminho": terceira }));
    let d = Conversa::em(&terceira);
    assert_eq!(d.id, 1);
    assert!(velho("pelo endereço de antes").contains("foi apagada"));
    assert_eq!(d.endereco, "principal-2/1-2", "a nova ganha outro");
    assert_eq!(na_terceira("à nova", &d.endereco).0, 200);
    d.espera_prompt("à nova");
    assert!(!d.recebeu("prompt").iter().any(|t| t.contains("pelo endereço de antes") || t.contains("de novo")));
}
