//! O chat de ponta a ponta, sem janela. Cada teste usa as suas conversas e os seus canais.

mod apoio;

use apoio::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

// ---------- a tabela da seção 4 do plano (docs/conversa/CHAT.md) ----------

#[test]
fn parado_com_a_aba_aberta_comeca_na_hora() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    c.espera_situacao("parado");
    let k = Canal::novo(&[&c]);
    let t = Instant::now();
    k.fala("Qual a ordem? {{diz A ordem é pelo título.}}", &[&c]);
    let p = c.espera_prompt("Qual a ordem?");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert!(p.starts_with(&format!("[atelier] Canal {}, \"Busca\". Assunto: achar receita. Aqui: você ({}).\nO PAULO chamou você:\nQual a ordem?", k.0, c.endereco)), "{p}");
    let m = k.espera("A ordem é pelo título.");
    assert_eq!((&m["autor"], &m["tipo"]), (&json!(c.endereco), &json!("fala")));
    // na conversa dele: um cartão do chamado, e nenhum balão como se o Paulo tivesse escrito ali
    let ev = aba.espera("o cartão", |m| m["ev"]["tipo"] == "chamado")["ev"].clone();
    assert_eq!((&ev["canal"], &ev["nome"], &ev["de"]), (&json!(k.0), &json!("Busca"), &json!("paulo")));
    assert!(!aba.chegou.iter().any(|m| m["ev"]["tipo"] == "usuario"));
    aba.espera("a resposta ligada ao cartão", |x| x["ev"]["tipo"] == "chamado" && x["ev"]["resposta"] == m["id"]);
    let fim = aba.espera("o fim", |x| x["op"] == "fim");
    assert_eq!(fim["chamado"], true, "a tela não avisa deste fim como do turno comum");
}

#[test]
fn trabalhando_espera_o_turno_acabar() {
    let c = Conversa::nova();
    let aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "primeiro {{demora 2}}" }));
    c.espera_prompt("primeiro");
    c.espera_situacao("trabalhando");
    let k = Canal::novo(&[&c]);
    k.fala("do canal um", &[&c]);
    k.fala("do canal dois", &[&c]);
    assert_eq!(k.ver()["na_fila"], json!([c.endereco]));
    // o que o Paulo escreve na própria conversa vai na frente, e sozinho
    aba.manda(json!({ "op": "enviar", "texto": "segundo do Paulo" }));
    k.espera("entendido");
    assert_eq!(c.ordem(&["primeiro", "segundo do Paulo", "do canal um", "do canal dois"]), ["primeiro", "segundo do Paulo", "do canal um", "do canal dois"]);
    assert_eq!(c.recebeu("prompt").len(), 3, "os dois chamados do mesmo canal são um turno só");
    assert!(!c.recebeu("prompt")[1].contains("canal"));
    assert_eq!(k.ver()["na_fila"], json!([]));
}

#[test]
fn numa_sessao_recriada_o_chamado_continua_sendo_do_paulo() {
    let c = Conversa::nova();
    let aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "antes {{diz lembro}}" }));
    c.espera_prompt("antes");
    c.espera_situacao("parado");
    // ir e voltar de outro agente deixa a sessão para trás: a história vai junto do chamado
    aba.manda(json!({ "op": "trocar", "agente": "codex" }));
    aba.manda(json!({ "op": "trocar", "agente": "claude" }));
    let k = Canal::novo(&[&c]);
    k.fala("do canal", &[&c]);
    let p = c.espera_prompt("do canal");
    assert!(p.contains("<conversa>") && p.contains("lembro") && p.contains("\nMensagem nova do Paulo:\n[atelier] Canal"), "{p}");
    assert!(!p.contains("não é mensagem do Paulo"), "{p}");
}

#[test]
fn com_permissao_pendente_espera() {
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": false }));
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "{{pede}}" }));
    let evento = aba.espera("a permissão", |m| m["ev"]["tipo"] == "permissao")["i"].clone();
    c.espera_situacao("esperando");
    let k = Canal::novo(&[&c]);
    k.fala("do canal", &[&c]);
    folga();
    assert_eq!(c.recebeu("prompt").len(), 1);
    assert_eq!(k.ver()["permissoes"], json!([]), "a permissão é de outro assunto, não do canal");
    aba.manda(json!({ "op": "permissao", "evento": evento, "opcao": "sim" }));
    k.espera("entendido");
}

#[test]
fn com_pergunta_em_aberto_comeca_e_ela_continua() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "começa {{demora 1}}" }));
    c.espera_prompt("começa");
    c.ferramenta("perguntar", json!({ "pergunta": "Título ou data?", "opcoes": ["Título", "Data"] }));
    c.espera_situacao("esperando");
    let k = Canal::novo(&[&c]);
    k.fala("do canal", &[&c]);
    let p = c.espera_prompt("do canal");
    assert!(p.contains("Isto não responde à pergunta que você fez ao Paulo: ela continua em aberto."), "{p}");
    k.espera("entendido");
    c.espera_situacao("esperando");
    // a resposta do Paulo chega depois, como sempre
    let evento = aba.espera("a pergunta", |m| m["ev"]["tipo"] == "pergunta")["i"].clone();
    aba.manda(json!({ "op": "responder", "evento": evento, "valor": "Data" }));
    c.espera_prompt("Resposta à pergunta \"Título ou data?\": Data");
    c.espera_situacao("parado");
    k.fala("de novo", &[&c]);
    assert!(!c.espera_prompt("de novo").contains("pergunta que você fez"));
}

#[test]
fn fechada_acorda_sem_aba_e_sai_da_memoria() {
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    c.espera_situacao("fechada");
    k.fala("acorda {{diz um}}", &[&c]);
    k.espera("um");
    assert_eq!((c.recebeu("new").len(), c.recebeu("resume").len()), (1, 0));
    c.espera_situacao("fechada");
    // dez segundos quieto, e o agente sai; o chamado seguinte retoma a mesma sessão
    std::thread::sleep(Duration::from_secs(12));
    k.fala("outra vez {{diz dois}}", &[&c]);
    k.espera("dois");
    assert_eq!((c.recebeu("new").len(), c.recebeu("resume")), (1, vec![format!("falsa-{}", c.id)]));
}

#[test]
fn no_modo_planejar_roda_planejando() {
    let c = Conversa::nova();
    let aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "planejar" }));
    let k = Canal::novo(&[&c]);
    k.fala("do canal", &[&c]);
    k.espera("entendido");
    assert_eq!(c.recebeu("modo").last().unwrap(), "plan");
}

#[test]
fn orquestrando_atende_e_a_equipe_segue() {
    let c = Conversa::nova();
    let aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.manda(json!({ "op": "enviar", "texto": "divide" }));
    c.espera_prompt("divide");
    c.espera_situacao("parado");
    c.ferramenta("despachar", json!({ "titulo": "Contar", "modelo": "claude-haiku-5-5", "pedido": "{{demora 4}} {{diz contei 42}}", "escreve": false }));
    let k = Canal::novo(&[&c]);
    k.fala("do canal", &[&c]);
    k.espera("entendido");
    let relato = "(Contar), com o Haiku 5.5, terminou";
    assert!(!c.recebeu("prompt").iter().any(|t| t.contains(relato)), "respondeu com a tarefa ainda rodando");
    assert!(c.espera_prompt(relato).contains("contei 42"), "o relato tem o que a tarefa disse");
    folga();
    assert_eq!(k.mensagens().iter().filter(|m| m["tipo"] == "fala" && m["autor"] != "paulo").count(), 1, "o relato da tarefa não vai para o canal");
}

#[test]
fn tarefa_e_arquivada_nao_podem_ser_chamadas() {
    let c = Conversa::nova();
    let mut aba = c.aba();
    aba.manda(json!({ "op": "modo", "modo": "orquestrar" }));
    aba.espera("o modo", |m| m["estado"]["orquestrar"] == true);
    c.ferramenta("despachar", json!({ "titulo": "Contar", "modelo": "claude-haiku-5-5", "pedido": "oi", "escreve": false }));
    let filha = aba.espera("a tarefa", |m| m["equipe"][0]["conversa"].is_i64())["equipe"][0]["conversa"].clone();
    let k = Canal::novo(&[&c]);
    let chama = |e: &str| recusa(&k.rota(), json!({ "acao": "convidar", "quem": [e] }));
    assert!(chama(&format!("principal/{filha}")).contains("não existe"), "a tarefa não está no chat: só a conversa que a passou fala com ela");

    let velha = Conversa::nova();
    k.faz(json!({ "acao": "convidar", "quem": [velha.endereco] }));
    velha.mudar(json!({ "arquivada": true }));
    let porque = recusa(&format!("{}/mensagens", k.rota()), json!({ "texto": "oi", "para": [velha.endereco] }));
    assert!(porque.contains("está arquivada. Tire do arquivo para chamar."), "{porque}");
    assert!(k.mensagens().iter().all(|m| m["tipo"] == "aviso"), "recusada, a mensagem não entra");
    assert!(chama("principal/99999").contains("principal/99999 não existe"));
    assert!(chama("oficina/1").contains("oficina/1 não existe"));
}

// ---------- o resto do que a etapa promete ----------

#[test]
fn enquanto_o_paulo_escreve_o_chamado_espera() {
    let c = Conversa::nova();
    let aba = c.aba();
    aba.manda(json!({ "op": "digitando", "sim": true }));
    c.espera_situacao("parado");
    let k = Canal::novo(&[&c]);
    k.fala("do canal", &[&c]);
    folga();
    assert!(c.recebeu("prompt").is_empty());
    aba.manda(json!({ "op": "digitando", "sim": false }));
    k.espera("entendido");
}

#[test]
fn parar_na_conversa_segura_os_proximos() {
    let c = Conversa::nova();
    let aba = c.aba();
    let (k, outro) = (Canal::novo(&[&c]), Canal::novo(&[&c]));
    k.fala("longo {{demora 60}} {{diz nunca}}", &[&c]);
    c.espera_prompt("longo");
    outro.fala("do outro", &[&c]);
    aba.manda(json!({ "op": "parar" }));
    k.espera(&format!("Você parou @{} antes da resposta", c.endereco));
    folga();
    assert!(k.tem("nunca").is_none() && c.ordem(&["do outro"]).is_empty());
    // o próximo turno da conversa solta o que esperava
    aba.manda(json!({ "op": "enviar", "texto": "segue" }));
    outro.espera("entendido");
    assert_eq!(c.ordem(&["segue", "do outro"]), ["segue", "do outro"]);
}

#[test]
fn mensagem_que_fura_a_fila_devolve_o_chamado() {
    let c = Conversa::nova();
    let aba = c.aba();
    let k = Canal::novo(&[&c]);
    k.fala("do canal {{demora 3}} {{diz enfim}}", &[&c]);
    c.espera_prompt("do canal");
    aba.manda(json!({ "op": "enviar", "texto": "urgente" }));
    aba.manda(json!({ "op": "empurrar" }));
    k.espera("enfim");
    assert_eq!(c.ordem(&["do canal", "urgente"]), ["do canal", "urgente", "do canal"]);
    assert!(k.tem("parou").is_none());
}

#[test]
fn parar_e_encerrar_o_canal() {
    let c = Conversa::nova();
    let _aba = c.aba();
    let (k, outro) = (Canal::novo(&[&c]), Canal::novo(&[&c]));
    k.fala("longo {{demora 60}}", &[&c]);
    c.espera_prompt("longo");
    k.espera_lista("trabalhando", 1);
    outro.fala("do outro", &[&c]);
    k.faz(json!({ "acao": "parar" }));
    k.espera("Você parou a troca");
    outro.espera("entendido");
    assert_eq!(k.ver()["trabalhando"], json!([]));
    assert!(k.tem(&format!("parou @{}", c.endereco)).is_none(), "um aviso só");
    assert_eq!(Some(&k.ver()["ultima"]), k.mensagens().last().map(|m| &m["id"]), "a tela sabe que falta o aviso");

    k.fala("de novo {{demora 60}}", &[&c]);
    c.espera_prompt("de novo");
    assert!(recusa(&k.rota(), json!({ "acao": "encerrar", "texto": " " })).contains("o que ficou decidido"));
    k.faz(json!({ "acao": "encerrar", "texto": "Fica pelo título" }));
    c.espera_situacao("parado");
    let v = k.ver();
    assert_eq!((&v["encerrado"]["por"], &v["encerrado"]["texto"]), (&json!("paulo"), &json!("Fica pelo título")));
    assert!(!k.mensagens().iter().any(|m| m["autor"] == c.endereco.as_str()));
    assert!(recusa(&format!("{}/mensagens", k.rota()), json!({ "texto": "oi", "para": [] })).contains("já foi encerrado"));
}

#[test]
fn falha_vira_aviso_no_canal() {
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    k.fala("{{erro}}", &[&c]);
    let m = k.espera("não conseguiu responder");
    assert_eq!(m["tipo"], "aviso");
    assert!(m["texto"].as_str().unwrap().contains("limite de uso atingido"), "{m}");
    k.fala("{{cai}}", &[&c]);
    esperar("a segunda falha", || (k.mensagens().iter().filter(|m| m["tipo"] == "aviso" && m["texto"].as_str().unwrap().contains("não conseguiu")).count() == 2).then_some(()));
    // e a conversa segue de pé
    k.fala("{{diz voltei}}", &[&c]);
    k.espera("voltei");
}

#[test]
fn sem_nada_a_dizer_o_canal_fica_quieto() {
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    k.fala("{{diz [nada a dizer]}}", &[&c]);
    c.espera_prompt("nada a dizer");
    k.espera_lista("trabalhando", 0);
    folga();
    assert_eq!(k.mensagens().iter().filter(|m| m["tipo"] == "fala").count(), 1);
}

#[test]
fn permissao_de_um_chamado_aparece_no_canal() {
    let c = Conversa::nova();
    c.mudar(json!({ "yolo": false }));
    let k = Canal::novo(&[&c]);
    k.fala("{{pede}} {{diz rodei}}", &[&c]);
    let p = k.espera_lista("permissoes", 1)["permissoes"][0].clone();
    assert_eq!((&p["agente"], &p["titulo"], &p["opcoes"][0]["nome"]), (&json!(c.endereco), &json!("Rodar os testes"), &json!("Permitir")));
    assert_eq!(p["comando"], "bun test src/busca");
    assert_eq!(p["fechada"], true, "sem aba, quem avisa o Paulo é o canal");
    k.faz(json!({ "acao": "permitir", "quem": c.endereco, "evento": p["evento"], "opcao": "sim" }));
    k.espera("rodei");
    k.espera(&format!("Você permitiu a @{}: Rodar os testes", c.endereco));
    assert_eq!(k.ver()["permissoes"], json!([]));
    // em Planejar, o que se aprova é o plano: ele vem junto
    k.fala("{{plano 1. mudar a capa}} {{diz mudei}}", &[&c]);
    let p = k.espera_lista("permissoes", 1)["permissoes"][0].clone();
    assert_eq!((&p["titulo"], &p["plano"]), (&json!("Aprovar o plano"), &json!("1. mudar a capa")));
    k.faz(json!({ "acao": "permitir", "quem": c.endereco, "evento": p["evento"], "opcao": "sim" }));
    k.espera("mudei");
    // respondida na própria conversa, dá no mesmo
    let mut aba = c.aba();
    k.fala("{{pede}} {{diz de novo}}", &[&c]);
    let p = k.espera_lista("permissoes", 1)["permissoes"][0].clone();
    assert_eq!(p["fechada"], false);
    aba.manda(json!({ "op": "permissao", "evento": p["evento"], "opcao": "nao" }));
    k.espera("de novo");
    k.espera("Você não permitiu a");
    aba.espera("o cartão", |m| m["ev"]["tipo"] == "chamado");
}

#[test]
fn quem_a_mensagem_chama() {
    let (a, b) = (Conversa::nova(), Conversa::nova());
    let k = Canal::novo(&[&a, &b]);
    // canal aberto pelo Paulo: sem @, o primeiro que entrou. No geral, ninguém
    assert_eq!(k.ver()["sem_citar"], a.endereco.as_str());
    let geral = Canal(1);
    assert_eq!(geral.ver()["sem_citar"], Value::Null);
    geral.fala("Avisem quando terminar", &[]);
    k.fala("{{diz resposta de a}}", &[&a]);
    k.espera("resposta de a");
    assert!(b.recebeu("prompt").is_empty());
    // b lê o que perdeu, e o aviso do geral; a fala de a vai citada, não como pedido
    k.fala("e você?", &[&b]);
    let p = b.espera_prompt("e você?");
    assert!(p.contains(&format!("{} (Conversa {})", a.endereco, a.id)) && p.contains("> resposta de a") && p.contains("> Avisem quando terminar"), "{p}");
    k.espera("entendido");
    k.fala("mais uma", &[&b]);
    let p = b.espera_prompt("mais uma");
    assert!(!p.contains("> resposta de a") && !p.contains("Avisem"), "o que já leu não se repete: {p}");
    // alguém de fora do canal não é chamado por ele, mas pelo geral sim
    let c = Conversa::nova();
    assert!(recusa(&format!("{}/mensagens", k.rota()), json!({ "texto": "oi", "para": [c.endereco] })).contains("não está neste canal"));
    // só por endereço que existe: nem pelo nome, nem por número que não há
    for errado in ["Gerente", "principal/99999", "outra/1", ""] {
        assert!(recusa("/api/chat/canais/1/mensagens", json!({ "texto": "para quem não existe", "para": [errado] })).contains("erro"), "{errado}");
    }
    assert!(!geral.mensagens().iter().any(|m| m["texto"] == "para quem não existe"));
    geral.fala("no geral {{diz do geral}}", &[&c]);
    geral.espera("do geral");
    k.fala("por fim", &[&b]);
    assert!(!b.espera_prompt("por fim").contains("no geral {{"), "chamou outro: não é aviso para todos");
    // tirado do canal, também não
    k.faz(json!({ "acao": "tirar", "quem": a.endereco }));
    assert_eq!((&k.ver()["membros"], &k.ver()["sem_citar"]), (&json!([b.endereco]), &json!(b.endereco)));
}

#[test]
fn a_tela_recebe_as_mudancas_na_hora() {
    let c = Conversa::nova();
    let mut tela = Aba::abrir("/api/chat/ws");
    let k = Canal::novo(&[&c]);
    let do_canal = |m: &Value| m["op"] == "canal" && m["canal"]["id"] == k.0;
    tela.espera("o canal novo", do_canal);
    k.fala("{{demora 1}} {{diz pronto}}", &[&c]);
    tela.espera("o agente trabalhando", |m| m["op"] == "agente" && m["agente"]["id"] == c.endereco.as_str() && m["agente"]["situacao"] == "trabalhando");
    tela.espera("quem trabalha no canal", |m| do_canal(m) && m["canal"]["trabalhando"] == json!([c.endereco]));
    tela.espera("a resposta", |m| m["op"] == "mensagem" && m["canal"] == k.0 && m["mensagem"]["texto"] == "pronto");
    // o total não conta os avisos, e a resposta é novidade até o Paulo ver
    tela.espera("as contas", |m| do_canal(m) && m["canal"]["total"] == 2 && m["canal"]["novas"] == 1);
    k.faz(json!({ "acao": "lido" }));
    tela.espera("lido", |m| do_canal(m) && m["canal"]["total"] == 2 && m["canal"]["novas"] == 0);
}

/// Quem está conectado se cuida sozinho: ninguém recarrega a tela nem se inscreve.
#[test]
fn a_lista_de_agentes_acompanha_as_conversas() {
    let mut chat = Aba::abrir("/api/chat/ws");
    let c = Conversa::nova();
    let mut espera = |oque: &str, serve: &dyn Fn(&Value) -> bool| {
        let a = chat.espera(oque, |m| m["op"] == "agente" && m["agente"]["id"] == c.endereco.as_str() && serve(&m["agente"]))["agente"].clone();
        chat.chegou.clear();
        a
    };
    let nova = espera("a conversa nova", &|_| true);
    assert_eq!((&nova["situacao"], &nova["titulo"], &nova["papel"]), (&json!("fechada"), &json!(format!("Conversa {}", c.id)), &Value::Null));
    let aba = c.aba();
    espera("abriu", &|a| a["situacao"] == "parado");
    c.mudar(json!({ "titulo": "Aberta" }));
    espera("título com a aba aberta", &|a| a["titulo"] == "Aberta" && a["situacao"] == "parado");
    aba.manda(json!({ "op": "trocar", "agente": "codex" }));
    espera("trocou de agente", &|a| a["agente"] == "codex");
    drop(aba);
    espera("fechou", &|a| a["situacao"] == "fechada");
    pedir("PATCH", &format!("/api/chat/agentes/{}", c.id), json!({ "papel": "Porteiro" }));
    espera("papel", &|a| a["papel"] == "Porteiro");
    c.mudar(json!({ "arquivada": true }));
    espera("arquivou", &|a| a["situacao"] == "arquivada");
    c.mudar(json!({ "arquivada": false }));
    espera("tirou do arquivo", &|a| a["situacao"] == "fechada");
    let (_, r) = http("DELETE", &format!("/api/conversas/{}", c.id), Some(TELA), &Value::Null);
    assert!(r.contains("ok"), "{r}");
    let saiu = chat.espera("apagou", |m| m["op"] == "saiu" && m["id"] == c.endereco.as_str());
    assert_eq!(saiu["ficou"]["situacao"], "apagada", "passou pelo chat: o registro fica");

    // o título que o atelier dá sozinho, o ramo e a conversa que nunca foi aberta
    let d = Conversa::nova();
    let aba = d.aba();
    aba.manda(json!({ "op": "enviar", "texto": "Arrumar a busca" }));
    chat.espera("título automático", |m| m["agente"]["id"] == d.endereco.as_str() && m["agente"]["titulo"].as_str().unwrap().contains("Arrumar a busca"));
    d.espera_situacao("parado");
    let ramo = pedir("POST", &format!("/api/conversas/{}/ramo", d.id), json!({ "evento": 1 }))["id"].clone();
    chat.espera("o ramo", |m| m["op"] == "agente" && m["agente"]["conversa"] == ramo);
    let e = Conversa::nova();
    chat.espera("outra nova", |m| m["agente"]["id"] == e.endereco.as_str());
    http("DELETE", &format!("/api/conversas/{}", e.id), Some(TELA), &Value::Null);
    let saiu = chat.espera("apagou sem nunca abrir", |m| m["op"] == "saiu" && m["id"] == e.endereco.as_str());
    assert!(saiu["ficou"].is_null());
}

/// Quem fechou no meio do trabalho continua conectado até acabar; encerrado à força, sai na hora.
#[test]
fn fechada_trabalhando_continua_conectada() {
    let mut chat = Aba::abrir("/api/chat/ws");
    let c = Conversa::nova();
    let aba = c.aba();
    aba.manda(json!({ "op": "enviar", "texto": "longo {{demora 60}}" }));
    c.espera_prompt("longo");
    drop(aba);
    folga();
    assert_eq!(c.no_chat()["situacao"], "trabalhando");
    chat.espera("trabalhando", |m| m["agente"]["id"] == c.endereco.as_str() && m["agente"]["situacao"] == "trabalhando");
    chat.chegou.clear();
    pedir("POST", &format!("/api/conversas/{}/encerrar", c.id), Value::Null);
    chat.espera("fechada", |m| m["agente"]["id"] == c.endereco.as_str() && m["agente"]["situacao"] == "fechada");
}

#[test]
fn so_a_tela_fala_pelo_paulo() {
    let c = Conversa::nova();
    let k = Canal::novo(&[&c]);
    let papel = format!("/api/chat/agentes/{}", c.id);
    for (metodo, rota) in [("POST", "/api/chat/canais"), ("POST", &k.rota()), ("POST", &format!("{}/mensagens", k.rota())), ("PATCH", &papel), ("GET", "/api/chat/ws")] {
        let (s, _) = http(metodo, rota, None, &json!({ "nome": "x", "texto": "x", "papel": "x" }));
        assert!(s == 403, "{metodo} {rota}: {s}");
    }
    assert_eq!(k.mensagens().len(), 1);
}

#[test]
fn papel_e_conversa_apagada() {
    let (a, b) = (Conversa::nova(), Conversa::nova());
    let papel = |c: &Conversa, p: &str| http("PATCH", &format!("/api/chat/agentes/{}", c.id), Some(TELA), &json!({ "papel": p }));
    assert_eq!(papel(&a, "Revisor").0, 200);
    assert_eq!(a.no_chat()["papel"], "Revisor");
    let (s, e) = papel(&b, "revisor");
    assert!(s == 400 && e.contains("Já existe Revisor neste workspace"), "{s} {e}");
    let k = Canal::novo(&[&a, &b]);
    k.fala("{{diz assino embaixo}}", &[&a]);
    k.espera("assino embaixo");
    pedir("DELETE", &format!("/api/conversas/{}", a.id), Value::Null);
    // o que ele disse fica, com o nome que tinha; o papel fica livre
    assert_eq!(k.ver()["membros"], json!([b.endereco]));
    let autor = k.tem("assino embaixo").unwrap()["autor"].clone();
    let l = pedir("GET", "/api/chat", Value::Null)["agentes"].clone();
    let antigo = l.as_array().unwrap().iter().find(|x| x["id"] == autor).unwrap();
    assert_eq!((&antigo["situacao"], &antigo["titulo"]), (&json!("apagada"), &json!(format!("Conversa {}", a.id))));
    assert_eq!(papel(&b, "Revisor").0, 200);
}

/// A tela recebe o canal aos pedaços: um canal comprido não vai inteiro para a memória dela.
#[test]
fn as_mensagens_vem_aos_pedacos() {
    let k = Canal::novo(&[&Conversa::nova()]);
    (0..205).for_each(|i| k.fala(&format!("recado {i}"), &[]));
    let ler = |q: String| pedir("GET", &format!("{}/mensagens{q}", k.rota()), Value::Null).as_array().unwrap().iter().map(|m| m["id"].as_i64().unwrap()).collect::<Vec<_>>();
    let (fim, v) = (ler(String::new()), k.ver());
    assert_eq!((fim.len(), fim.last().copied()), (200, v["ultima"].as_i64()));
    let antes = ler(format!("?antes={}", fim[0]));
    assert_eq!((antes.len(), antes.first().copied()), (6, v["primeira"].as_i64()), "os 5 primeiros recados e o aviso da criação");
    assert!(ler(format!("?antes={}", antes[0])).is_empty());
    assert_eq!(ler(format!("?de={}", antes[4])), [&antes[4..], &fim[..]].concat());
}
