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
    // Esperas (e timers) funcionam em qualquer conversa-raiz, mesmo fora do modo Orquestrar
    let r = c.ferramenta("esperando", json!({ "o_que": "testes no GitHub", "link": "https://exemplo.test/run/1", "tipico_min": 17 }));
    assert!(r.as_str().unwrap().starts_with("Espera 1 "), "{r}");
    let e = aba.espera("a espera", |m| m["estado"]["esperas"][0]["id"] == 1)["estado"]["esperas"][0].clone();
    assert_eq!((&e["o_que"], &e["tipico_min"], &e["fim"]), (&json!("testes no GitHub"), &json!(17), &Value::Null));
    c.ferramenta("esperando", json!({ "id": 1, "fim": "ok" }));
    aba.espera("o fim", |m| m["estado"]["esperas"][0]["fim"] == "ok");
    // quem abre a tela depois também vê
    let mut outra = c.aba();
    assert_eq!(outra.espera("a foto", |m| m["op"] == "tudo")["estado"]["esperas"][0]["fim"], "ok");

    // Em tarefa filha (`pai.is_some()`), `esperando` continua sendo recusada
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    c.ferramenta("despachar", json!({ "titulo": "Subtarefa sem espera", "modelo": "claude-haiku-5-5", "pedido": "{{diz ok}}", "escreve": false }));
    c.espera_prompt("(Subtarefa sem espera), com o Haiku 5.5, terminou");
    let m = aba.espera("a tarefa filha", |m| m["equipe"][0]["conversa"].is_i64());
    let filha = m["equipe"][0]["conversa"].as_i64().unwrap();
    let rec = pedir("POST", &format!("/api/conversas/{filha}/ferramenta"), json!({ "nome": "esperando", "args": { "o_que": "testes" } }));
    assert_eq!(rec["ok"], false, "{rec}");
    assert!(rec["erro"].as_str().unwrap_or("").contains("conversa principal"), "{rec}");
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

#[test]
fn acrescimo_na_fila_soma_ao_pedido_original() {
    let c = Conversa::nova();
    let pasta = CASA.pasta.join("pasta-fila-118");
    std::fs::create_dir_all(&pasta).unwrap();
    let pasta_s = pasta.to_string_lossy().to_string();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);

    // na mesma pasta, só uma tarefa que escreve roda por vez: a segunda fica na fila
    c.ferramenta("despachar", json!({ "titulo": "Bloqueia a pasta", "modelo": "claude-haiku-5-5", "pasta": &pasta_s, "pedido": "{{demora 60}}", "escreve": true }));
    c.ferramenta("despachar", json!({ "titulo": "Na fila", "modelo": "claude-haiku-5-5", "pasta": &pasta_s, "pedido": "parte original {{diz pronto}}", "escreve": true }));
    let m = aba.espera("uma rodando e a outra na fila", |m| {
        m["equipe"].as_array().is_some_and(|l| l.len() == 2 && l[0]["estado"] == "rodando" && l[1]["estado"] == "fila")
    });
    let t1 = m["equipe"][0]["id"].as_i64().unwrap();
    let t2 = m["equipe"][1]["id"].as_i64().unwrap();

    // acréscimo enquanto ainda está na fila deve se somar ao pedido original
    let r = c.ferramenta("despachar", json!({ "tarefa_id": t2, "pedido": "parte acrescentada depois" }));
    assert!(r.as_str().unwrap().contains("fila"), "{r}");

    // libera a pasta para a segunda tarefa começar
    c.ferramenta("parar_tarefa", json!({ "tarefa_id": t1 }));
    c.espera_prompt("(Na fila), com o Haiku 5.5, terminou");

    // a tarefa filha grava no log do agente falso como `tarefa.jsonl` dentro da pasta dela
    let log = std::fs::read_to_string(CASA.pasta.join("log").join("pasta-fila-118").join("tarefa.jsonl")).unwrap_or_default();
    let prompts: Vec<String> = log
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["oque"] == "prompt" && v["texto"].as_str().is_some_and(|t| !t.contains("{{demora 60}}")))
        .map(|v| v["texto"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(prompts.len(), 1, "deve ter recebido um único prompt inicial com as duas partes: {prompts:?}");
    let primeiro = &prompts[0];
    let i_orig = primeiro.find("parte original").expect("faltou o pedido original no primeiro prompt");
    let i_acr = primeiro.find("parte acrescentada depois").expect("faltou o acréscimo no primeiro prompt");
    assert!(i_orig < i_acr, "o pedido original deve vir antes do acréscimo: {primeiro}");
}

#[test]
fn esforco_pedido_e_aplicado_na_tarefa() {
    let c = Conversa::nova();
    let pasta = CASA.pasta.join("pasta-esforco-122");
    std::fs::create_dir_all(&pasta).unwrap();
    let pasta_s = pasta.to_string_lossy().to_string();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    let arq = pasta.join("opcoes-esforco.json");

    let achar = |aba: &mut Aba, titulo: &str| {
        let m = aba.espera(titulo, |m| {
            m["equipe"].as_array().is_some_and(|l| l.iter().any(|t| t["tarefa"] == titulo && t["estado"] == "pronta"))
        });
        m["equipe"].as_array().unwrap().iter().find(|t| t["tarefa"] == titulo).unwrap().clone()
    };

    // 1. agente sem opção de esforço
    let _ = std::fs::remove_file(&arq);
    c.ferramenta("despachar", json!({ "titulo": "Sem opção", "modelo": "claude-haiku-5-5", "pasta": &pasta_s, "esforco": "high", "pedido": "{{diz feito 1}}", "escreve": false }));
    let p1 = c.espera_prompt("(Sem opção), com o Haiku 5.5, terminou");
    let t1 = achar(&mut aba, "Sem opção");
    assert_eq!((&t1["esforco"], &t1["esforco_aplicado"]), (&json!("high"), &json!("")));
    assert!(t1["esforco_erro"].as_str().unwrap().contains("não suportada"), "{t1}");
    assert!(p1.contains("Aviso de esforço") && p1.contains("`high`"), "{p1}");

    // 2. agente aceita o valor pedido diretamente
    std::fs::write(&arq, json!({ "id": "effort", "category": "thought_level", "currentValue": "medium", "options": ["low", "medium", "high"] }).to_string()).unwrap();
    c.ferramenta("despachar", json!({ "titulo": "Aceita direto", "modelo": "claude-haiku-5-5", "pasta": &pasta_s, "esforco": "high", "pedido": "{{diz feito 2}}", "escreve": false }));
    let p2 = c.espera_prompt("(Aceita direto), com o Haiku 5.5, terminou");
    let t2 = achar(&mut aba, "Aceita direto");
    assert_eq!((&t2["esforco"], &t2["esforco_aplicado"], &t2["esforco_erro"]), (&json!("high"), &json!("high"), &json!("")));
    assert!(p2.contains("Esforço aplicado: `high`."), "{p2}");

    // 3. agente mapeia alias e usa id `reasoning_effort` sem `category`
    std::fs::write(&arq, json!({ "id": "reasoning_effort", "currentValue": "medium", "options": ["low", "medium", "high", "extra_high"] }).to_string()).unwrap();
    c.ferramenta("despachar", json!({ "titulo": "Mapeia alias", "modelo": "claude-haiku-5-5", "pasta": &pasta_s, "esforco": "xhigh", "pedido": "{{diz feito 3}}", "escreve": false }));
    let p3 = c.espera_prompt("(Mapeia alias), com o Haiku 5.5, terminou");
    let t3 = achar(&mut aba, "Mapeia alias");
    assert_eq!((&t3["esforco"], &t3["esforco_aplicado"], &t3["esforco_erro"]), (&json!("xhigh"), &json!("extra_high"), &json!("")));
    assert!(p3.contains("Esforço aplicado: `extra_high` (pedido `xhigh`)."), "{p3}");

    // 4. agente não oferece o nível pedido (ex.: Gemini sem `max`)
    std::fs::write(&arq, json!({ "id": "thought_level", "category": "thought_level", "currentValue": "medium", "options": ["low", "medium", "high", "xhigh"] }).to_string()).unwrap();
    c.ferramenta("despachar", json!({ "titulo": "Sem max", "modelo": "claude-haiku-5-5", "pasta": &pasta_s, "esforco": "max", "pedido": "{{diz feito 4}}", "escreve": false }));
    let p4 = c.espera_prompt("(Sem max), com o Haiku 5.5, terminou");
    let t4 = achar(&mut aba, "Sem max");
    assert_eq!((&t4["esforco"], &t4["esforco_aplicado"]), (&json!("max"), &json!("medium")));
    assert!(t4["esforco_erro"].as_str().unwrap().contains("não aceito") && t4["esforco_erro"].as_str().unwrap().contains("xhigh"), "{t4}");
    assert!(p4.contains("Aviso de esforço") && p4.contains("rodou em `medium`"), "{p4}");

    // 5. agente anuncia o valor mas recusa aplicar
    std::fs::write(&arq, json!({ "id": "effort", "category": "thought_level", "currentValue": "medium", "options": ["low", "medium", "high"], "recusar": ["high"] }).to_string()).unwrap();
    c.ferramenta("despachar", json!({ "titulo": "Recusado", "modelo": "claude-haiku-5-5", "pasta": &pasta_s, "esforco": "high", "pedido": "{{diz feito 5}}", "escreve": false }));
    let p5 = c.espera_prompt("(Recusado), com o Haiku 5.5, terminou");
    let t5 = achar(&mut aba, "Recusado");
    assert_eq!((&t5["esforco"], &t5["esforco_aplicado"]), (&json!("high"), &json!("medium")));
    assert!(t5["esforco_erro"].as_str().unwrap().contains("não aceito pelo agente"), "{t5}");
    assert!(p5.contains("Aviso de esforço") && p5.contains("rodou em `medium`"), "{p5}");
}
