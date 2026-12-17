//! A telemetria na API: o que a tela lê, o que a tela anota e o cronômetro de cada rota.

use super::{agora_ms, coletor, desde_a_abertura, Coletor, Evento, Filtro};
use crate::db::Erro;
use axum::{
    extract::{MatchedPath, Query, Request},
    http::Method,
    middleware::Next,
    response::Response,
    Json,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Instant;

type R = Result<Json<Value>, Erro>;
type Q = Query<HashMap<String, String>>;

/// Cronometra cada rota pelo molde dela (`/api/itens/{id}`), nunca o endereço pedido. Fica de fora: a própria
/// telemetria, os WebSockets e o pedido ao cofre (que espera a pessoa responder).
pub async fn medir_rota(req: Request, next: Next) -> Response {
    let rota = req.extensions().get::<MatchedPath>().map(|m| m.as_str().to_string());
    let rota = rota.filter(|r| {
        coletor().is_some()
            && req.method() != Method::OPTIONS
            && !req.headers().contains_key(axum::http::header::UPGRADE)
            && !r.starts_with("/api/telemetria")
            && r != "/api/cofre/pedir"
    });
    let Some(rota) = rota else { return next.run(req).await };
    let metodo = req.method().clone();
    let t = Instant::now();
    let resposta = next.run(req).await;
    let status = resposta.status().as_u16();
    super::registrar(&format!("api {metodo} {rota}"), t.elapsed(), (status >= 400).then(|| format!("status={status}")));
    resposta
}

/// `dias=N` (até agora) ou `de=&ate=` em milissegundos; `versao` e `maquina` opcionais.
fn filtro(q: &HashMap<String, String>) -> Filtro {
    let n = |k: &str| q.get(k).and_then(|v| v.parse::<i64>().ok());
    let ate = n("ate").unwrap_or_else(|| agora_ms() + 1);
    let de = n("de").unwrap_or_else(|| ate - n("dias").unwrap_or(7).clamp(1, 3650) * 86_400_000);
    let dito = |k: &str| q.get(k).filter(|v| !v.is_empty()).cloned();
    Filtro { de, ate, versao: dito("versao"), maquina: dito("maquina") }
}

async fn consultar(f: impl FnOnce(&Coletor) -> Result<Value, String> + Send + 'static) -> R {
    let Some(c): Option<Arc<Coletor>> = coletor().cloned() else {
        return Err(Erro::Invalido("a telemetria não está ligada neste processo".into()));
    };
    tokio::task::spawn_blocking(move || f(&c))
        .await
        .map_err(|e| Erro::Invalido(e.to_string()))?
        .map(Json)
        .map_err(Erro::Invalido)
}

/// `GET /api/telemetria`
pub async fn geral(Query(q): Q) -> R {
    let f = filtro(&q);
    consultar(move |c| c.geral(&f)).await
}

/// `GET /api/telemetria/etapa?etapa=&grao=hora|dia|semana`
pub async fn etapa(Query(q): Q) -> R {
    let f = filtro(&q);
    let etapa = q.get("etapa").cloned().ok_or_else(|| Erro::Invalido("diga a etapa".into()))?;
    let grao = q.get("grao").cloned().unwrap_or_default();
    consultar(move |c| c.serie(&f, &etapa, &grao)).await
}

/// `GET /api/telemetria/caso?quando=&duracao=`
pub async fn caso(Query(q): Q) -> R {
    let quando = q.get("quando").and_then(|v| v.parse::<i64>().ok()).ok_or_else(|| Erro::Invalido("diga quando".into()))?;
    let duracao = q.get("duracao").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    consultar(move |c| c.em_volta(quando, duracao)).await
}

/// O que a tela pode anotar. O resto é recusado: nada de texto livre aqui.
const DA_TELA: [&str; 5] = ["abrir.tela", "abrir.documento", "abrir.visao", "abrir.conversa", "ditado.transcrever"];
const CHAVES: [&str; 5] = ["layout", "itens", "eventos", "motor", "audio_s"];

/// `chave=valor` separados por espaço, com chaves conhecidas e valores curtos. Fora disso, o detalhe inteiro cai.
fn detalhe_limpo(d: &str) -> Option<String> {
    let ok = !d.is_empty()
        && d.len() <= 80
        && d.split(' ').all(|par| {
            par.split_once('=').is_some_and(|(k, v)| {
                CHAVES.contains(&k) && !v.is_empty() && v.len() <= 16 && v.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_')
            })
        });
    ok.then(|| d.to_string())
}

/// Os eventos de um pedido da tela que valem.
fn da_tela(d: &Value) -> Vec<(String, f64, Option<String>)> {
    d["eventos"]
        .as_array()
        .into_iter()
        .flatten()
        .take(100)
        .filter_map(|e| {
            let etapa = e["etapa"].as_str().filter(|n| DA_TELA.contains(n))?;
            let ms = e["duracao_ms"].as_f64().filter(|ms| (0.0..86_400_000.0).contains(ms))?;
            Some((etapa.to_string(), ms, e["detalhe"].as_str().and_then(detalhe_limpo)))
        })
        .collect()
}

/// `POST /api/telemetria/eventos` `{ "eventos": [{ "etapa", "duracao_ms", "detalhe"? }] }`
pub async fn eventos(Json(d): Json<Value>) -> R {
    // "abrir o app até pronto": da partida do processo até a primeira vez que a tela diz que está pronta
    static PRONTO: AtomicBool = AtomicBool::new(false);
    let Some(c) = coletor() else { return Ok(Json(json!({ "ok": false }))) };
    for (etapa, ms, detalhe) in da_tela(&d) {
        if etapa == "abrir.tela" && !PRONTO.swap(true, Relaxed) {
            // muito depois da partida não é o app abrindo (o servidor sem janela, com o navegador aberto mais tarde)
            if let Some(t) = desde_a_abertura().filter(|t| t.as_secs() < 300) {
                c.registrar(Evento::duracao(agora_ms(), "abrir.app", t.as_secs_f64() * 1000.0, None));
            }
        }
        c.registrar(Evento::duracao(agora_ms(), &etapa, ms, detalhe));
    }
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn da_tela_nao_entra_conteudo() {
        let d = json!({ "eventos": [
            { "etapa": "abrir.visao", "duracao_ms": 12.5, "detalhe": "layout=tabela itens=40" },
            { "etapa": "abrir.documento", "duracao_ms": 3, "detalhe": "Dívida com o banco" },
            { "etapa": "abrir.documento", "duracao_ms": 3, "detalhe": "titulo=segredo" },
            { "etapa": "abrir.documento", "duracao_ms": 3, "detalhe": "motor=/home/x/arquivo" },
            { "etapa": "o que eu quiser", "duracao_ms": 1 },
            { "etapa": "abrir.tela", "duracao_ms": -1 },
        ]});
        let v = da_tela(&d);
        assert_eq!(v.len(), 4);
        assert_eq!(v[0].2.as_deref(), Some("layout=tabela itens=40"));
        assert!(v[1..].iter().all(|e| e.2.is_none()));
    }
}
