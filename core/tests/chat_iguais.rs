//! Dois agentes com o mesmo nome: a resposta de um turno não chama um deles no chute (seção 3 de docs/conversa/CHAT.md).

mod apoio;

use apoio::*;
use serde_json::{json, Value};

/// Duas conversas com o mesmo título, e uma com outro.
fn dois_iguais(titulo: &str) -> [Conversa; 3] {
    let l = [Conversa::nova(), Conversa::nova(), Conversa::nova()];
    l[0].mudar(json!({ "titulo": titulo }));
    l[1].mudar(json!({ "titulo": titulo }));
    l[2].mudar(json!({ "titulo": format!("{titulo}: outra") }));
    l
}

/// O agente passa a responder sempre isto, e já não ouviu há pouco: cita por conta própria. Vale enquanto a aba estiver aberta.
#[must_use]
fn por_conta_propria(c: &Conversa, texto: &str) -> Aba {
    // o título sai da primeira mensagem, e vai junto do que os outros leem: os comandos não podem estar nele
    c.mudar(json!({ "titulo": format!("Responde sempre {}", c.id) }));
    let aba = c.aba();
    for (manda, espera) in [(format!("{{{{sempre {texto}}}}}"), "sempre"), ("outro assunto".into(), "outro assunto")] {
        aba.manda(json!({ "op": "enviar", "texto": manda }));
        c.espera_prompt(espera);
        c.espera_situacao("parado");
    }
    aba
}

#[test]
fn o_chute_entre_dois_iguais_nao_acorda_ninguem() {
    let (a, [b, c, _]) = (Conversa::nova(), dois_iguais("Confere a resposta"));
    let _aba = por_conta_propria(&a, &format!("@{} confira", b.endereco));
    let k = Canal::novo(&[&a, &b, &c]);
    k.fala("está pronto?", &[&a]);
    let aviso = k.espera("não foi chamado");
    assert_eq!((&aviso["tipo"], &aviso["texto"]), (&json!("aviso"), &json!(format!("@{} não foi chamado: há mais de um agente com esse nome. Para chamar, escreva @ e escolha na lista.", b.endereco))));
    assert!(k.tem("confira").unwrap()["id"].as_i64() < aviso["id"].as_i64(), "a resposta é publicada, e o aviso vem depois dela");
    // o endereço estava na lista de quem está no canal, e isso não é alguém ter dito
    let p = a.espera_prompt("está pronto?");
    assert!(p.contains(&b.endereco) && p.contains(&c.endereco), "{p}");
    folga();
    assert!(b.recebeu("prompt").is_empty() && c.recebeu("prompt").is_empty());
    assert_eq!((&k.ver()["trabalhando"], &k.ver()["na_fila"]), (&json!([]), &json!([])));
    // nem por `falar`, com a mesma lista à vista
    assert!(a.recusada("falar", json!({ "onde": k.0, "texto": format!("@{} confira", b.endereco) })).contains("ninguém disse que é este"));
    // o Paulo chama o certo, pela caixa do canal
    k.fala(&format!("@{} é com você", b.endereco), &[&b]);
    b.espera_prompt("é com você");
    assert!(c.recebeu("prompt").is_empty());
}

#[test]
fn o_endereco_dito_pelo_paulo_chama_o_certo() {
    let (a, [b, c, _]) = (Conversa::nova(), dois_iguais("Confere o dito"));
    let _aba = por_conta_propria(&a, &format!("@{} confira", b.endereco));
    let k = Canal::novo(&[&a, &b, &c]);
    k.fala(&format!("quando acabar, passe para @{}", b.endereco), &[&a]);
    b.espera_prompt("confira");
    folga();
    assert!(c.recebeu("prompt").is_empty() && k.tem("não foi chamado").is_none());
}

#[test]
fn citar_quem_chamou_nao_e_chute() {
    let (a, [b, c, _]) = (Conversa::nova(), dois_iguais("Confere quem chamou"));
    let _aba = por_conta_propria(&a, &format!("@{} está certo", b.endereco));
    let k = Canal::novo(&[&a, &b, &c]);
    b.ferramenta("falar", json!({ "onde": k.0, "texto": format!("@{} está certo?", a.endereco) }));
    b.espera_prompt("está certo");
    // e continua valendo nesta troca, mesmo depois de outros turnos
    for vez in 2..=4 {
        k.fala("e agora?", &[&a]);
        esperar("a outra vez", || (b.recebeu("prompt").len() == vez).then_some(()));
    }
    folga();
    assert!(c.recebeu("prompt").is_empty() && k.tem("não foi chamado").is_none());
}

#[test]
fn so_quem_nao_tem_duvida_acorda() {
    let (a, [b, c, d]) = (Conversa::nova(), dois_iguais("Confere a mista"));
    let _aba = por_conta_propria(&a, &format!("@{} e @{} confiram", b.endereco, d.endereco));
    let k = Canal::novo(&[&a, &b, &c, &d]);
    k.fala("está pronto?", &[&a]);
    d.espera_prompt("confiram");
    assert!(k.espera("não foi chamado")["texto"].as_str().unwrap().starts_with(&format!("@{} não foi chamado", b.endereco)));
    folga();
    assert!(b.recebeu("prompt").is_empty() && c.recebeu("prompt").is_empty());
}

/// O que volta de chamar um destes neste canal, e se deu certo.
fn chama(a: &Conversa, k: &Canal, quem: &Conversa) -> Result<(), String> {
    let r = pedir("POST", &format!("/api/conversas/{}/ferramenta", a.id), json!({ "nome": "falar", "args": { "onde": k.0, "texto": format!("@{} confira", quem.endereco) } }));
    if r["ok"] == true { Ok(()) } else { Err(r["erro"].as_str().unwrap().into()) }
}

#[test]
fn da_pergunta_vale_a_resposta_nunca_as_opcoes() {
    let (a, [b, c, _]) = (Conversa::nova(), dois_iguais("Confere a escolha"));
    let k = Canal::novo(&[&a, &b, &c]);
    let mut aba = a.aba();
    let opcoes = [format!("{} · Confere a escolha", b.endereco), format!("{} · Confere a escolha", c.endereco)];
    let mut ultima = -1;
    let mut responde = |resposta: &str| {
        a.ferramenta("perguntar", json!({ "pergunta": "Qual dos dois?", "opcoes": opcoes }));
        let evento = aba.espera("a pergunta", |m| m["ev"]["tipo"] == "pergunta" && m["i"].as_i64() > Some(ultima))["i"].as_i64().unwrap();
        ultima = evento;
        aba.manda(json!({ "op": "responder", "evento": evento, "valor": resposta }));
        a.espera_prompt(&format!("Resposta à pergunta \"Qual dos dois?\": {resposta}"));
        a.espera_situacao("parado");
    };
    // sem endereço na resposta, ninguém foi escolhido; a recusa diz como perguntar para a resposta valer
    responde("o primeiro");
    for x in [&b, &c] {
        let e = chama(&a, &k, x).unwrap_err();
        assert!(e.contains("ninguém disse que é este") && e.contains(&format!("sempre com o endereço escrito nela (\"{} · Confere a escolha\")", x.endereco)), "{e}");
    }
    responde(&opcoes[0]);
    assert!(chama(&a, &k, &c).unwrap_err().contains("ninguém disse que é este"), "ele escolheu o outro");
    assert_eq!(chama(&a, &k, &b), Ok(()));
    b.espera_prompt("confira");
    assert!(c.recebeu("prompt").is_empty());
}

#[test]
fn no_canal_a_opcao_clicada_escolhe_um_so() {
    let (a, [b, c, _]) = (Conversa::nova(), dois_iguais("Confere o clique"));
    let k = Canal::novo(&[&a, &b, &c]);
    // o Paulo falou nos dois, e depois escolheu um
    k.fala(&format!("ou @{} ou @{} {{{{pergunta Qual? | {} · Confere | {} · Confere}}}}", b.endereco, c.endereco, b.endereco, c.endereco), &[&a]);
    let ajuda = k.espera("Qual?");
    pedir("POST", &format!("{}/mensagens", k.rota()), json!({ "texto": ajuda["opcoes"][0], "para": [], "responde": ajuda["id"] }));
    a.espera_prompt("O PAULO respondeu ao seu pedido de ajuda");
    k.espera("entendido");
    assert!(chama(&a, &k, &c).unwrap_err().contains("ninguém disse que é este"));
    assert_eq!(chama(&a, &k, &b), Ok(()));
    b.espera_prompt("confira");
    assert!(c.recebeu("prompt").is_empty());
}

#[test]
fn o_nome_de_uma_fechada_antiga_tambem_e_nome() {
    let a = Conversa::nova();
    let outras: Vec<Conversa> = (0..20).map(|n| { let c = Conversa::nova(); c.mudar(json!({ "titulo": format!("Receita de {n} ovos") })); c }).collect();
    let lista = a.ferramenta("chat", json!({}));
    let na_lista = |c: &&Conversa| lista.as_str().unwrap().contains(&format!("\n{} ·", c.endereco));
    let (nome, antiga) = outras.iter().enumerate().find(|(_, c)| !na_lista(c)).expect("a lista continua curta");
    let e = a.recusada("falar", json!({ "onde": outras[(nome + 1) % 20].endereco, "assunto": "as receitas", "texto": format!("peça também\n@receita de {nome} ovos, por favor") }));
    assert!(e.contains(&format!("\"@Receita de {nome} ovos\" é um nome, não um endereço")) && e.contains(&format!("\n{} ·", antiga.endereco)), "{e}");
    assert!(!pedir("GET", "/api/chat", Value::Null)["canais"].as_array().unwrap().iter().any(|k| k["assunto"] == "as receitas"), "nada foi enviado");
}
