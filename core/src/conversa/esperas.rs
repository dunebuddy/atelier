//! As esperas do orquestrador: o que ele aguarda de fora (um build no GitHub, instaladores, um comando demorado), para o
//! Paulo ver no card Orquestração. Ficam no estado da conversa (`estado.esperas`), no máximo `MAXIMO`, e nenhuma para
//! sempre: a esquecida vira "sem notícia" e depois sai.

use super::Ator;
use chrono::{DateTime, Duration, FixedOffset, Local};
use serde_json::{json, Value};

const MAXIMO: usize = 10;
/// Sem o fim, vira "sem notícia" depois disto, em minutos (o dobro do tempo típico, se for mais).
const PRAZO: i64 = 2 * 60;
const PRAZO_MAXIMO: i64 = 24 * 60;
/// Quanto cada fim fica na tela, em minutos.
const RESULTADO: i64 = 10;
const SEM_NOTICIA: i64 = 30;

fn hora(v: &Value) -> Option<DateTime<FixedOffset>> {
    v.as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok())
}

fn escrita(h: DateTime<FixedOffset>) -> Value {
    json!(h.format("%Y-%m-%dT%H:%M:%S%:z").to_string())
}

/// Vence as esquecidas e tira as que já ficaram o bastante na tela. Devolve se mudou.
fn vencer(l: &mut Vec<Value>, agora: DateTime<FixedOffset>) -> bool {
    let mut mudou = false;
    for e in l.iter_mut().filter(|e| e["fim"].is_null()) {
        let prazo = e["tipico_min"].as_i64().unwrap_or(0).saturating_mul(2).clamp(PRAZO, PRAZO_MAXIMO);
        let vence = hora(&e["desde"]).map(|d| d + Duration::minutes(prazo)).unwrap_or(agora);
        if agora >= vence {
            e["fim"] = json!("sem_noticia");
            e["terminou_em"] = escrita(vence);
            mudou = true;
        }
    }
    let antes = l.len();
    l.retain(|e| {
        let fica = if e["fim"] == "sem_noticia" { SEM_NOTICIA } else { RESULTADO };
        e["fim"].is_null() || hora(&e["terminou_em"]).is_some_and(|t| agora < t + Duration::minutes(fica))
    });
    mudou || l.len() != antes
}

/// Uma chamada de `esperando`: sem `id`, registra; com `id` e `fim`, encerra. `n`: o último número dado.
fn anotar(l: &mut Vec<Value>, n: &mut u64, a: &Value, agora: DateTime<FixedOffset>) -> Result<String, String> {
    let texto = |k: &str, max: usize| a[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(max).collect::<String>());
    let fim = texto("fim", 20);
    if let Some(id) = a["id"].as_u64() {
        let fim = fim.filter(|f| f == "ok" || f == "falhou").ok_or("informe `fim`: ok ou falhou")?;
        let e = l.iter_mut().find(|e| e["id"] == id).ok_or(format!("não há espera {id} (ela já saiu da tela)"))?;
        e["fim"] = json!(fim);
        e["terminou_em"] = escrita(agora);
        return Ok(format!("Espera {id} encerrada ({fim})."));
    }
    if fim.is_some() {
        return Err("para encerrar uma espera, informe o `id` dela".into());
    }
    let o_que = texto("o_que", 200).ok_or("informe `o_que` (o que você está esperando, numa frase curta)")?;
    let link = texto("link", 500);
    if link.as_deref().is_some_and(|x| !x.starts_with("https://") && !x.starts_with("http://")) {
        return Err("o `link` tem de ser um endereço http ou https".into());
    }
    if l.len() >= MAXIMO {
        let velha = l.iter().position(|e| !e["fim"].is_null()).ok_or(format!("já há {MAXIMO} esperas em aberto: encerre alguma"))?;
        l.remove(velha);
    }
    *n += 1;
    let tipico = a["tipico_min"].as_f64().filter(|m| *m > 0.0).map(|m| (m.round() as i64).clamp(1, PRAZO_MAXIMO));
    l.push(json!({ "id": *n, "o_que": o_que, "link": link, "tipico_min": tipico, "desde": escrita(agora), "fim": null, "terminou_em": null }));
    Ok(format!("Espera {n} na tela do Paulo. Quando souber o resultado, encerre com `esperando` {{ \"id\": {n}, \"fim\": \"ok\" ou \"falhou\" }}.", n = *n))
}

impl Ator {
    pub(super) fn esperando(&mut self, a: &Value) -> Result<Value, String> {
        let (estado, pai) = self.q(|q| (q.linha.estado.clone(), q.linha.pai_id));
        if pai.is_some() {
            return Err("quem registra esperas é o orquestrador: devolva no relato o que ficou pendente".into());
        }
        if a["id"].is_null() && estado["orquestrar"] != true {
            return Err("esta conversa não está no modo Orquestrar (quem liga é o Paulo, ao lado da caixa de escrever)".into());
        }
        let mut l = estado["esperas"].as_array().cloned().unwrap_or_default();
        let mut n = estado["esperas_n"].as_u64().unwrap_or(0);
        let agora = Local::now().fixed_offset();
        vencer(&mut l, agora);
        let r = anotar(&mut l, &mut n, a, agora)?;
        self.mudar_linha(|x| {
            x.estado["esperas"] = json!(l);
            x.estado["esperas_n"] = json!(n);
        });
        Ok(json!(r))
    }

    /// No relógio do ator. Não conta como a conversa ter mudado (a lista de conversas não troca de ordem).
    pub(super) fn cuidar_das_esperas(&mut self) {
        let Some(mut l) = self.q(|q| q.linha.estado["esperas"].as_array().filter(|l| !l.is_empty()).cloned()) else { return };
        if vencer(&mut l, Local::now().fixed_offset()) {
            self.q(|q| q.linha.estado["esperas"] = json!(l));
            self.linha_suja = true;
            self.meta();
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn h(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(&format!("2026-12-17T{s}:00-03:00")).unwrap()
    }

    #[test]
    fn registra_e_encerra() {
        let (mut l, mut n) = (vec![], 0);
        anotar(&mut l, &mut n, &json!({ "o_que": "testes no GitHub", "link": "https://exemplo.test/1", "tipico_min": 17 }), h("10:00")).unwrap();
        assert_eq!((&l[0]["id"], &l[0]["tipico_min"], &l[0]["fim"]), (&json!(1), &json!(17), &Value::Null));
        assert!(anotar(&mut l, &mut n, &json!({ "id": 1 }), h("10:01")).is_err());
        assert!(anotar(&mut l, &mut n, &json!({ "id": 9, "fim": "ok" }), h("10:01")).is_err());
        assert!(anotar(&mut l, &mut n, &json!({ "fim": "ok" }), h("10:01")).is_err());
        assert!(anotar(&mut l, &mut n, &json!({ "o_que": "x", "link": "file:///etc/passwd" }), h("10:01")).is_err());
        anotar(&mut l, &mut n, &json!({ "id": 1, "fim": "falhou" }), h("10:05")).unwrap();
        assert!(!vencer(&mut l, h("10:14")), "o resultado fica na tela");
        assert!(vencer(&mut l, h("10:15")) && l.is_empty(), "e depois sai");
    }

    #[test]
    fn esquecida_nao_fica_para_sempre() {
        let (mut l, mut n) = (vec![], 0);
        anotar(&mut l, &mut n, &json!({ "o_que": "curta" }), h("10:00")).unwrap();
        anotar(&mut l, &mut n, &json!({ "o_que": "longa", "tipico_min": 90 }), h("10:00")).unwrap();
        assert!(!vencer(&mut l, h("11:59")));
        assert!(vencer(&mut l, h("12:00")));
        assert_eq!((&l[0]["fim"], &l[1]["fim"]), (&json!("sem_noticia"), &Value::Null), "a longa tem o dobro do típico");
        assert!(vencer(&mut l, h("12:30")));
        assert_eq!(l.len(), 1);
        // o app ficou fechado muito tempo: sai tudo de uma vez
        assert!(vencer(&mut l, h("20:00")) && l.is_empty());
    }

    #[test]
    fn nao_cresce_sem_limite() {
        let (mut l, mut n) = (vec![], 0);
        for _ in 0..MAXIMO {
            anotar(&mut l, &mut n, &json!({ "o_que": "x" }), h("10:00")).unwrap();
        }
        assert!(anotar(&mut l, &mut n, &json!({ "o_que": "mais uma" }), h("10:00")).unwrap_err().contains("encerre"));
        anotar(&mut l, &mut n, &json!({ "id": 3, "fim": "ok" }), h("10:00")).unwrap();
        anotar(&mut l, &mut n, &json!({ "o_que": "mais uma" }), h("10:00")).unwrap();
        assert_eq!(l.len(), MAXIMO);
        assert!(!l.iter().any(|e| e["id"] == 3));
        assert_eq!(l.last().unwrap()["id"], 11);
    }
}
