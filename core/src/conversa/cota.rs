//! Quanto resta da conta de cada provedor, perguntado ao próprio agente instalado (sem programa extra, sem gastar
//! pedido e sem ler credencial). Falta de resposta é "cota desconhecida", nunca 0 nem 100%. Da resposta só saem os
//! números: conta, e-mail e plano ficam de fora.

use super::agentes;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const VALE: Duration = Duration::from_secs(180);
const ESPERA: Duration = Duration::from_secs(20);

type Guardada = HashMap<String, (Instant, Value)>;
static LIDAS: LazyLock<Mutex<Guardada>> = LazyLock::new(Default::default);

/// Roda o programa, manda as linhas e devolve a primeira mensagem que serve.
fn perguntar(c: &mut Command, linhas: &[Value], serve: impl Fn(&Value) -> bool) -> Option<Value> {
    crate::sistema::ambiente_limpo(c);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let mut p = c.current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let (mut entrada, saida) = (p.stdin.take()?, p.stdout.take()?);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for l in BufReader::new(saida).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    for l in linhas {
        let _ = writeln!(entrada, "{l}");
    }
    let _ = entrada.flush();
    let fim = Instant::now() + ESPERA;
    let mut achei = None;
    while let Ok(l) = rx.recv_timeout(fim.saturating_duration_since(Instant::now())) {
        if let Some(m) = serde_json::from_str::<Value>(&l).ok().filter(&serve) {
            achei = Some(m);
            break;
        }
    }
    drop(entrada);
    let _ = p.kill();
    let _ = p.wait();
    achei
}

fn janela(nome: &str, grupo: &str, usado: f64, volta: Value) -> Value {
    json!({ "nome": nome, "grupo": grupo, "usado": usado.clamp(0.0, 100.0).round(), "volta": volta })
}

fn do_claude(r: &Value) -> Option<Value> {
    if r["rate_limits_available"] != true {
        return None;
    }
    let l = &r["rate_limits"];
    let mut j: Vec<Value> = [("five_hour", "5 h"), ("seven_day", "Semana")].iter()
        .filter_map(|(k, nome)| Some(janela(nome, "", l[k]["utilization"].as_f64()?, l[k]["resets_at"].clone()))).collect();
    for m in l["model_scoped"].as_array().into_iter().flatten() {
        if let (Some(n), Some(u)) = (m["display_name"].as_str(), m["utilization"].as_f64()) {
            j.push(janela(&format!("Semana, {n}"), &n.to_lowercase(), u, m["resets_at"].clone()));
        }
    }
    (!j.is_empty()).then(|| json!({ "janelas": j }))
}

fn do_codex(r: &Value) -> Option<Value> {
    let l = &r["rateLimits"];
    let j: Vec<Value> = ["primary", "secondary"].iter().filter_map(|k| {
        let minutos = l[k]["windowDurationMins"].as_u64()?;
        let nome = match minutos { 300 => "5 h".to_string(), 10080 => "Semana".into(), m if m % 1440 == 0 => format!("{} dias", m / 1440), m => format!("{} h", m / 60) };
        let volta = l[k]["resetsAt"].as_i64().and_then(|s| chrono::DateTime::from_timestamp(s, 0)).map(|d| d.to_rfc3339());
        Some(janela(&nome, "", l[k]["usedPercent"].as_f64()?, json!(volta)))
    }).collect();
    let acabou = r["ordinaryUsageAllowed"] == false || l["rateLimitReachedType"].is_string();
    (!j.is_empty() || acabou).then(|| json!({ "janelas": j, "acabou": acabou }))
}

/// Só o grupo dos modelos Gemini: o dos modelos de outros (`3p-*`) é outra cota.
fn do_antigravity(r: &Value) -> Option<Value> {
    let j: Vec<Value> = r["command"]["data"]["groups"].as_array()?.iter().flat_map(|g| g["buckets"].as_array().cloned().unwrap_or_default())
        .filter(|b| b["id"].as_str().is_some_and(|i| i.starts_with("gemini")))
        .filter_map(|b| {
            let nome = match b["window"].as_str()? { "5h" => "5 h", "weekly" => "Semana", w => w }.to_string();
            Some(janela(&nome, "", 100.0 - b["remaining_fraction"].as_f64()? * 100.0, b["reset_time"].clone()))
        }).collect();
    (!j.is_empty()).then(|| json!({ "janelas": j }))
}

fn ler_agora(agente: &str) -> Option<Value> {
    let cli = agentes::achar(match agente { "claude" => "claude", "codex" => "codex", "antigravity" => "agy", _ => return None })?;
    let mut c = Command::new(cli);
    match agente {
        "claude" => {
            c.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--strict-mcp-config", "--setting-sources", ""]);
            let r = perguntar(&mut c, &[
                json!({ "type": "control_request", "request_id": "i", "request": { "subtype": "initialize" } }),
                json!({ "type": "control_request", "request_id": "u", "request": { "subtype": "get_usage", "skip_behaviors": true } }),
            ], |m| m["type"] == "control_response" && m["response"]["request_id"] == "u")?;
            do_claude(&r["response"]["response"])
        }
        "codex" => {
            c.arg("app-server");
            let r = perguntar(&mut c, &[
                json!({ "id": 1, "method": "initialize", "params": { "clientInfo": { "name": "atelier", "title": "atelier", "version": env!("CARGO_PKG_VERSION") } } }),
                json!({ "method": "initialized" }),
                json!({ "id": 2, "method": "account/rateLimits/read" }),
            ], |m| m["id"] == 2)?;
            do_codex(&r["result"])
        }
        _ => {
            c.args(["usage", "--json"]);
            do_antigravity(&perguntar(&mut c, &[], |m| m["command"].is_object())?)
        }
    }
}

/// A cota do agente: `null` se ele não está instalado, `{}` se não deu para saber. Bloqueia (até uns segundos); a
/// leitura vale alguns minutos. `lida`: há quantos segundos.
pub fn ler(agente: &str) -> Value {
    let guardada = |l: &Guardada| l.get(agente).filter(|(q, _)| q.elapsed() < VALE).map(|(q, v)| (q.elapsed(), v.clone()));
    let pronta = guardada(&LIDAS.lock().unwrap_or_else(|e| e.into_inner()));
    let (idade, mut v) = pronta.unwrap_or_else(|| {
        let bin = match agente { "antigravity" => "agy", a => a };
        let v = if agentes::achar(bin).is_none() { Value::Null } else { ler_agora(agente).unwrap_or_else(|| json!({ "janelas": [] })) };
        LIDAS.lock().unwrap_or_else(|e| e.into_inner()).insert(agente.into(), (Instant::now(), v.clone()));
        (Duration::ZERO, v)
    });
    if v.is_object() {
        v["lida"] = json!(idade.as_secs());
    }
    v
}

/// As dos três, ao mesmo tempo.
pub fn todas(quais: &[&str]) -> HashMap<String, Value> {
    std::thread::scope(|s| {
        let l: Vec<_> = quais.iter().map(|a| (a.to_string(), s.spawn(move || ler(a)))).collect();
        l.into_iter().map(|(a, h)| (a, h.join().unwrap_or(json!({ "janelas": [] })))).collect()
    })
}

/// Quanto resta (em %) para um modelo: a menor sobra entre as janelas que valem para ele. None: não se sabe.
pub fn resta(cota: &Value, modelo: &str) -> Option<i64> {
    if cota["acabou"] == true {
        return Some(0);
    }
    cota["janelas"].as_array()?.iter()
        .filter(|j| j["grupo"].as_str().is_some_and(|g| g.is_empty() || modelo.to_lowercase().contains(g)))
        .filter_map(|j| j["usado"].as_f64()).map(|u| (100.0 - u) as i64).min()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn claude() {
        let c = do_claude(&json!({ "rate_limits_available": true, "rate_limits": {
            "five_hour": { "utilization": 77, "resets_at": "x" }, "seven_day": { "utilization": 38, "resets_at": "y" },
            "model_scoped": [{ "display_name": "Fable", "utilization": 95, "resets_at": "y" }] } })).unwrap();
        assert_eq!(resta(&c, "claude-opus-5-5"), Some(23));
        assert_eq!(resta(&c, "claude-fable-5-2"), Some(5));
        assert!(do_claude(&json!({ "rate_limits_available": false })).is_none(), "sem login não é conta cheia");
    }

    #[test]
    fn codex_e_antigravity() {
        let c = do_codex(&json!({ "ordinaryUsageAllowed": true, "rateLimits": { "primary": { "usedPercent": 19, "windowDurationMins": 10080, "resetsAt": 1797805501 }, "rateLimitReachedType": null } })).unwrap();
        assert_eq!(c["janelas"][0]["nome"], "Semana", "a janela vale pela duração, não pelo lugar");
        assert_eq!(resta(&c, "gpt-6-luna"), Some(81));
        let c = do_codex(&json!({ "ordinaryUsageAllowed": false, "rateLimits": {} })).unwrap();
        assert_eq!(resta(&c, "gpt-6-luna"), Some(0));
        let c = do_antigravity(&json!({ "command": { "data": { "groups": [{ "buckets": [
            { "id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.13 }, { "id": "3p-weekly", "window": "weekly", "remaining_fraction": 0 }] }] } } })).unwrap();
        assert_eq!(resta(&c, "gemini-4-neon"), Some(13));
        assert_eq!(resta(&json!({ "janelas": [] }), "x"), None);
    }
}
