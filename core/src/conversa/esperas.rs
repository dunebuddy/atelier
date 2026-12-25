//! As esperas de uma conversa: o que o agente aguarda de fora (um build no GitHub, instaladores, um comando demorado
//! ou um timer agendado para acordar depois), exibido ao Paulo no card de tarefas/esperas. Ficam no estado da conversa
//! (`estado.esperas`), no máximo `MAXIMO`, e nenhuma para sempre: a esquecida vira "sem notícia" e depois sai.
//!
//! - Quando o `link` casa com um [`AlvoVigia`] conhecido (hoje, runs do GitHub Actions `/actions/runs/<id>`), uma task
//!   Tokio desacoplada do `Ator` acompanha o status em segundo plano via `gh api`, atualiza a UI ao vivo e acorda o
//!   agente uma única vez ao concluir.
//! - Quando a espera traz `acordar_em_seg` ou `acordar_em_min`, ela grava um timer local na tabela `conversa_timers`
//!   (estado local do mandatário, sem sync) e um scheduler leve (1 task Tokio por workspace, zero polling) dorme até o
//!   próximo vencimento e acorda a conversa sozinho.

use crate::db;
use super::{agentes, banco, chave, conexao, obter, viva_se_houver, Ator, Cmd};
use chrono::{DateTime, Duration, FixedOffset, Local, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration as StdDuration;
use tokio::sync::Notify;

const MAXIMO: usize = 10;
/// Sem o fim, vira "sem notícia" depois disto, em minutos (o dobro do tempo típico, se for mais).
const PRAZO: i64 = 2 * 60;
const PRAZO_MAXIMO: i64 = 24 * 60;
/// Quanto cada fim fica na tela, em minutos.
const RESULTADO: i64 = 10;
const SEM_NOTICIA: i64 = 30;

/// Limites de timer / acordar.
pub const TIMER_MIN_SEGS: i64 = 10;
pub const TIMER_MAX_SEGS: i64 = 86_400;
pub const TIMER_REPETIR_MIN_SEGS: i64 = 60;
pub const TIMER_MAX_VEZES: i64 = 12;
/// Janela de tolerância pós-fechamento do app: timers vencidos há mais de 15 min expiram sem acordar o agente.
pub const TIMER_JANELA_TOLERANCIA_MS: i64 = 15 * 60 * 1000;
/// Atraso mínimo para acrescentar nota de atraso ao acordar o agente.
const TIMER_NOTA_ATRASO_MIN_MS: i64 = 60 * 1000;

/// Intervalo entre consultas do vigia de CI (segundos).
const POLL_INICIAL_SEGS: u64 = 3;
const POLL_INTERVALO_SEGS: u64 = 25;
/// Timeout de cada chamada `gh` (segundos).
const TIMEOUT_GH_SEGS: u64 = 15;
/// Após quantas falhas consecutivas do `gh` o vigia desliga e mantém a espera manual.
const MAX_FALHAS_SEGUIDAS: u32 = 3;
/// Limites do trecho de log coletado quando o run falha.
const LOG_FALHA_MAX_LINHAS: usize = 40;
const LOG_FALHA_MAX_BYTES: usize = 3 * 1024;

/// Alvo externo que o atelier sabe vigiar automaticamente em segundo plano.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlvoVigia {
    GitHubActionsRun {
        owner: String,
        repo: String,
        run_id: u64,
    },
}

fn segmento_github_valido(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl AlvoVigia {
    /// Tenta extrair um alvo vigiável a partir de uma URL.
    /// Reconhece `https://github.com/<owner>/<repo>/actions/runs/<run_id>` (ignorando query, `#fragment` e `/job/...`).
    pub fn de_url(url: &str) -> Option<Self> {
        let s = url.trim();
        let sem_esquema = s
            .strip_prefix("https://")
            .or_else(|| s.strip_prefix("http://"))?;
        // corta query e fragment antes de fatiar o caminho
        let sem_frag = sem_esquema.split('#').next().unwrap_or(sem_esquema);
        let sem_query = sem_frag.split('?').next().unwrap_or(sem_frag);
        let (host, caminho) = sem_query.split_once('/')?;
        let host_norm = host.to_ascii_lowercase();
        if host_norm != "github.com" && host_norm != "www.github.com" {
            return None;
        }
        let partes: Vec<&str> = caminho.split('/').filter(|p| !p.is_empty()).collect();
        if partes.len() < 5 {
            return None;
        }
        let (owner, repo, actions, runs, run_str) = (partes[0], partes[1], partes[2], partes[3], partes[4]);
        if !actions.eq_ignore_ascii_case("actions") || !runs.eq_ignore_ascii_case("runs") {
            return None;
        }
        if !segmento_github_valido(owner) || !segmento_github_valido(repo) {
            return None;
        }
        let run_id = run_str.parse::<u64>().ok().filter(|&n| n > 0)?;
        Some(AlvoVigia::GitHubActionsRun {
            owner: owner.to_string(),
            repo: repo.to_string(),
            run_id,
        })
    }
}

/// Mapeia a `conclusion` do GitHub Actions para o `fim` da espera (`"ok"` ou `"falhou"`).
pub fn mapear_conclusao(conclusao: Option<&str>) -> &'static str {
    match conclusao.map(str::trim) {
        Some(c) if c.eq_ignore_ascii_case("success") => "ok",
        _ => "falhou",
    }
}

/// Recorta um log de falha preservando as últimas `max_linhas` e no máximo `max_bytes` UTF-8 válidos.
pub fn recortar_log_falha(texto: &str, max_linhas: usize, max_bytes: usize) -> String {
    let linhas: Vec<&str> = texto.lines().collect();
    let inicio = linhas.len().saturating_sub(max_linhas);
    let mut recorte = linhas[inicio..].join("\n").trim().to_string();
    if recorte.len() > max_bytes {
        let mut corte = recorte.len() - max_bytes;
        while corte < recorte.len() && !recorte.is_char_boundary(corte) {
            corte += 1;
        }
        recorte = format!("…\n{}", recorte[corte..].trim_start());
    }
    recorte
}

#[derive(Debug, Default)]
struct ResumoJobs {
    total: usize,
    concluidos: usize,
    falhados: Vec<String>,
    linhas: Vec<String>,
}

fn resumir_jobs(v: &Value) -> ResumoJobs {
    let mut r = ResumoJobs::default();
    let Some(jobs) = v["jobs"].as_array() else { return r };
    r.total = jobs.len();
    for j in jobs {
        let nome = j["name"].as_str().unwrap_or("job");
        let status = j["status"].as_str().unwrap_or("");
        let concl = j["conclusion"].as_str();
        if status == "completed" {
            r.concluidos += 1;
            if let Some(c) = concl {
                if !c.eq_ignore_ascii_case("success")
                    && !c.eq_ignore_ascii_case("skipped")
                    && !c.eq_ignore_ascii_case("neutral")
                {
                    r.falhados.push(format!("{nome} ({c})"));
                }
            }
        }
        if r.linhas.len() < 20 {
            let estado = match (status, concl) {
                ("completed", Some(c)) => c.to_string(),
                (s, _) if !s.is_empty() => s.to_string(),
                _ => "desconhecido".to_string(),
            };
            r.linhas.push(format!("- {nome}: {estado}"));
        }
    }
    r
}

fn texto_detalhe_run(status: &str, jobs: Option<&ResumoJobs>, conclusao: Option<&str>) -> String {
    match status {
        "queued" | "waiting" | "requested" | "pending" => "Na fila".into(),
        "in_progress" => match jobs {
            Some(j) if j.total > 0 => format!("Rodando · {}/{} jobs", j.concluidos, j.total),
            _ => "Rodando".into(),
        },
        "completed" => {
            let fim = mapear_conclusao(conclusao);
            match jobs {
                Some(j) if j.total > 0 && fim == "falhou" && !j.falhados.is_empty() => {
                    format!("Falhou · {}/{} jobs com erro", j.falhados.len(), j.total)
                }
                Some(j) if j.total > 0 => format!("Concluído · {}/{} jobs", j.concluidos, j.total),
                _ if fim == "ok" => "Concluído".into(),
                _ => "Falhou".into(),
            }
        }
        outro if !outro.is_empty() => outro.to_string(),
        _ => "Acompanhando".into(),
    }
}

fn hora(v: &Value) -> Option<DateTime<FixedOffset>> {
    v.as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok())
}

fn escrita(h: DateTime<FixedOffset>) -> Value {
    json!(h.format("%Y-%m-%dT%H:%M:%S%:z").to_string())
}

fn formatar_intervalo_curto(seg: i64) -> String {
    if seg < 60 {
        format!("{seg} s")
    } else if seg % 60 == 0 && seg < 3600 {
        format!("{} min", seg / 60)
    } else if seg < 3600 {
        format!("{} min {} s", seg / 60, seg % 60)
    } else {
        let h = seg / 3600;
        let m = (seg % 3600) / 60;
        if m == 0 {
            format!("{h} h")
        } else {
            format!("{h} h {m} min")
        }
    }
}

/// Vence as esquecidas e tira as que já ficaram o bastante na tela. Devolve se mudou.
///
/// Para esperas do tipo `"timer"`, respeita `vence_em + TIMER_JANELA_TOLERANCIA_MS` para não
/// marcar um timer longo como `"sem_noticia"` antes da hora de disparo.
fn vencer(l: &mut Vec<Value>, agora: DateTime<FixedOffset>) -> bool {
    let mut mudou = false;
    let agora_ms = agora.timestamp_millis();
    for e in l.iter_mut().filter(|e| e["fim"].is_null()) {
        if e["tipo"] == "timer" {
            if let Some(vence_em) = e["vence_em"].as_i64() {
                if agora_ms > vence_em.saturating_add(TIMER_JANELA_TOLERANCIA_MS) {
                    e["fim"] = json!("sem_noticia");
                    e["terminou_em"] = escrita(agora);
                    mudou = true;
                }
                continue;
            }
        }
        let prazo = e["tipico_min"].as_i64().unwrap_or(0).saturating_mul(2).clamp(PRAZO, PRAZO_MAXIMO);
        let vence = hora(&e["desde"]).map(|d| d + Duration::minutes(prazo)).unwrap_or(agora);
        if agora >= vence {
            e["fim"] = json!("sem_noticia");
            e["terminou_em"] = escrita(vence);
            e["vigiado"] = json!(false);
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

#[derive(Debug)]
enum AcaoAnotar {
    Manual,
    IniciarVigia {
        id: u64,
        o_que: String,
        link: String,
        alvo: AlvoVigia,
    },
    IniciarTimer {
        id: u64,
        motivo: String,
        mensagem: String,
        disparar_em: i64,
        repetir_cada_seg: i64,
        max_vezes: i64,
        criado_em: String,
    },
    Cancelar {
        id: u64,
    },
}

fn extrair_inteiro_exato(v: &Value) -> Option<i64> {
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
        Some(f as i64)
    } else {
        None
    }
}

/// Extrai e valida a configuração de timer (`delay_seg`, `repetir_cada_seg`, `max_vezes`) de `args`.
fn extrair_config_timer(a: &Value) -> Result<Option<(i64, i64, i64)>, String> {
    let tem_seg = !a["acordar_em_seg"].is_null();
    let tem_min = !a["acordar_em_min"].is_null();
    if tem_seg && tem_min {
        return Err("informe apenas um de `acordar_em_seg` ou `acordar_em_min`, não ambos".into());
    }

    let delay_seg = if tem_seg {
        let seg = extrair_inteiro_exato(&a["acordar_em_seg"])
            .ok_or("`acordar_em_seg` deve ser um número inteiro de segundos (entre 10 e 86400)")?;
        if !(TIMER_MIN_SEGS..=TIMER_MAX_SEGS).contains(&seg) {
            return Err(format!(
                "`acordar_em_seg` deve ficar entre {TIMER_MIN_SEGS} e {TIMER_MAX_SEGS} segundos (24 horas)"
            ));
        }
        Some(seg)
    } else if tem_min {
        let min = a["acordar_em_min"]
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or("`acordar_em_min` deve ser um número finito de minutos (entre 10/60 e 1440)")?;
        let min_limite = (TIMER_MIN_SEGS as f64) / 60.0;
        let max_limite = (TIMER_MAX_SEGS as f64) / 60.0;
        if min < min_limite - 1e-9 || min > max_limite {
            return Err(
                "`acordar_em_min` deve ficar entre 10/60 (~0,17) e 1440 minutos (24 horas)".into(),
            );
        }
        let seg = (min * 60.0).round() as i64;
        Some(seg.clamp(TIMER_MIN_SEGS, TIMER_MAX_SEGS))
    } else {
        None
    };

    let tem_rep = !a["repetir_cada_min"].is_null();
    let tem_max = !a["max_vezes"].is_null();
    let Some(seg) = delay_seg else {
        if tem_rep || tem_max {
            return Err(
                "`repetir_cada_min` e `max_vezes` exigem `acordar_em_seg` ou `acordar_em_min`".into(),
            );
        }
        return Ok(None);
    };

    let max_vezes = if tem_max {
        let m = extrair_inteiro_exato(&a["max_vezes"])
            .ok_or("`max_vezes` deve ser um número inteiro entre 1 e 12")?;
        if !(1..=TIMER_MAX_VEZES).contains(&m) {
            return Err(format!(
                "`max_vezes` deve ficar entre 1 e {TIMER_MAX_VEZES} (para evitar loops infinitos)"
            ));
        }
        m
    } else {
        1
    };

    let repetir_cada_seg = if tem_rep {
        let r = a["repetir_cada_min"]
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or("`repetir_cada_min` deve ser um número finito de minutos (>= 1)")?;
        let max_limite = (TIMER_MAX_SEGS as f64) / 60.0;
        if r < 1.0 || r > max_limite {
            return Err("`repetir_cada_min` deve ficar entre 1 e 1440 minutos".into());
        }
        ((r * 60.0).round() as i64).clamp(TIMER_REPETIR_MIN_SEGS, TIMER_MAX_SEGS)
    } else if max_vezes > 1 {
        if seg >= TIMER_REPETIR_MIN_SEGS {
            seg
        } else {
            return Err(
                "com `max_vezes` > 1 e atraso menor que 1 minuto, informe `repetir_cada_min` (>= 1)"
                    .into(),
            );
        }
    } else {
        0
    };

    Ok(Some((seg, repetir_cada_seg, max_vezes)))
}

/// Uma chamada de `esperando`:
/// - `acao: "cancelar"` com `id`: cancela uma espera/timer aberto.
/// - `id` + `fim` (`"ok" | "falhou" | "cancelado"`): encerra a espera.
/// - sem `id`: registra nova espera (manual, vigia de GitHub Actions ou timer).
fn anotar_com_acao(
    l: &mut Vec<Value>,
    n: &mut u64,
    a: &Value,
    agora: DateTime<FixedOffset>,
) -> Result<(String, AcaoAnotar), String> {
    let texto = |k: &str, max: usize| {
        a[k].as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(max).collect::<String>())
    };
    let acao = texto("acao", 20);
    let fim = texto("fim", 20);

    if let Some(ref ac) = acao {
        if ac != "cancelar" {
            return Err("`acao` inválida: use \"cancelar\"".into());
        }
        let id = a["id"]
            .as_u64()
            .ok_or("para cancelar uma espera, informe o `id` dela")?;
        let e = l
            .iter_mut()
            .find(|e| e["id"] == id)
            .ok_or(format!("não há espera {id} (ela já saiu da tela)"))?;
        if !e["fim"].is_null() {
            return Ok((
                format!("Espera {id} já estava encerrada."),
                AcaoAnotar::Cancelar { id },
            ));
        }
        e["fim"] = json!("cancelado");
        e["terminou_em"] = escrita(agora);
        if e.get("vigiado").is_some() {
            e["vigiado"] = json!(false);
        }
        return Ok((format!("Espera {id} cancelada."), AcaoAnotar::Cancelar { id }));
    }

    if let Some(id) = a["id"].as_u64() {
        let fim = fim
            .filter(|f| matches!(f.as_str(), "ok" | "falhou" | "cancelado"))
            .ok_or("informe `fim`: ok, falhou ou cancelado (ou `acao`: \"cancelar\")")?;
        let e = l
            .iter_mut()
            .find(|e| e["id"] == id)
            .ok_or(format!("não há espera {id} (ela já saiu da tela)"))?;
        e["fim"] = json!(fim);
        e["terminou_em"] = escrita(agora);
        if e.get("vigiado").is_some() {
            e["vigiado"] = json!(false);
        }
        let msg = if fim == "cancelado" {
            format!("Espera {id} cancelada.")
        } else {
            format!("Espera {id} encerrada ({fim}).")
        };
        return Ok((msg, AcaoAnotar::Cancelar { id }));
    }
    if fim.is_some() {
        return Err("para encerrar uma espera, informe o `id` dela".into());
    }

    let o_que = texto("o_que", 200)
        .ok_or("informe `o_que` (o que você está esperando, numa frase curta)")?;
    let link = texto("link", 500);
    if link
        .as_deref()
        .is_some_and(|x| !x.starts_with("https://") && !x.starts_with("http://"))
    {
        return Err("o `link` tem de ser um endereço http ou https".into());
    }
    let config_timer = extrair_config_timer(a)?;

    if l.len() >= MAXIMO {
        let velha = l
            .iter()
            .position(|e| !e["fim"].is_null())
            .ok_or(format!("já há {MAXIMO} esperas em aberto: encerre alguma"))?;
        l.remove(velha);
    }
    *n += 1;
    let tipico = a["tipico_min"]
        .as_f64()
        .filter(|m| *m > 0.0)
        .map(|m| (m.round() as i64).clamp(1, PRAZO_MAXIMO));
    let agora_str = agora.format("%Y-%m-%dT%H:%M:%S%:z").to_string();

    let mut item = json!({
        "id": *n,
        "o_que": o_que,
        "link": link,
        "tipico_min": tipico,
        "desde": agora_str,
        "fim": null,
        "terminou_em": null
    });

    if let Some((delay_seg, repetir_cada_seg, max_vezes)) = config_timer {
        let mensagem = texto("mensagem", 2000).unwrap_or_else(|| o_que.clone());
        let disparar_em = agora
            .timestamp_millis()
            .saturating_add(delay_seg.saturating_mul(1000));
        item["tipo"] = json!("timer");
        item["vence_em"] = json!(disparar_em);
        item["vez"] = json!(1);
        item["max_vezes"] = json!(max_vezes);
        l.push(item);
        let rep_txt = if max_vezes > 1 && repetir_cada_seg > 0 {
            format!(
                " (até {max_vezes} vezes, a cada {})",
                formatar_intervalo_curto(repetir_cada_seg)
            )
        } else {
            String::new()
        };
        let msg = format!(
            "Timer {n} agendado para daqui a {tempo}{rep_txt}. Pode encerrar o turno: o atelier vai acordar esta conversa sozinho quando vencer (ou cancele com `esperando` {{ \"id\": {n}, \"acao\": \"cancelar\" }}).",
            n = *n,
            tempo = formatar_intervalo_curto(delay_seg),
        );
        return Ok((
            msg,
            AcaoAnotar::IniciarTimer {
                id: *n,
                motivo: o_que,
                mensagem,
                disparar_em,
                repetir_cada_seg,
                max_vezes,
                criado_em: agora_str,
            },
        ));
    }

    let alvo = link.as_deref().and_then(AlvoVigia::de_url);
    if let (Some(alvo), Some(link_str)) = (alvo, link) {
        item["vigiado"] = json!(true);
        item["status_externo"] = Value::Null;
        item["conclusao"] = Value::Null;
        item["detalhe"] = json!("Acompanhando CI");
        l.push(item);
        let msg = format!(
            "Espera {n} na tela do Paulo. O atelier está vigiando este run do GitHub Actions automaticamente em segundo plano e vai acordar você quando terminar (pode encerrar o turno).",
            n = *n
        );
        return Ok((
            msg,
            AcaoAnotar::IniciarVigia {
                id: *n,
                o_que,
                link: link_str,
                alvo,
            },
        ));
    }
    l.push(item);
    Ok((
        format!(
            "Espera {n} na tela do Paulo. Quando souber o resultado, encerre com `esperando` {{ \"id\": {n}, \"fim\": \"ok\" ou \"falhou\" }}.",
            n = *n
        ),
        AcaoAnotar::Manual,
    ))
}

#[cfg(test)]
fn anotar(
    l: &mut Vec<Value>,
    n: &mut u64,
    a: &Value,
    agora: DateTime<FixedOffset>,
) -> Result<String, String> {
    anotar_com_acao(l, n, a, agora).map(|(msg, _)| msg)
}

/// Aplica atualização de progresso em uma espera ainda aberta. Devolve `true` se algo mudou.
fn aplicar_atualizacao(
    l: &mut [Value],
    id: u64,
    vigiado: Option<bool>,
    status_externo: Option<&str>,
    detalhe: Option<&str>,
) -> bool {
    let Some(e) = l.iter_mut().find(|e| e["id"] == id) else { return false };
    if !e["fim"].is_null() {
        return false;
    }
    let mut mudou = false;
    if let Some(v) = vigiado {
        if e["vigiado"] != json!(v) {
            e["vigiado"] = json!(v);
            mudou = true;
        }
        if !v && e.get("detalhe").is_some() && detalhe.is_none() {
            e["detalhe"] = Value::Null;
            mudou = true;
        }
    }
    if let Some(st) = status_externo {
        if e["status_externo"] != json!(st) {
            e["status_externo"] = json!(st);
            mudou = true;
        }
    }
    if let Some(det) = detalhe {
        if e["detalhe"] != json!(det) {
            e["detalhe"] = json!(det);
            mudou = true;
        }
    }
    mudou
}

/// Aplica conclusão de uma espera de forma idempotente.
/// Se a espera não existir ou já tiver `fim` preenchido, retorna `None` (não acorda o agente novamente).
fn aplicar_conclusao(
    l: &mut [Value],
    id: u64,
    fim: &str,
    status_externo: Option<&str>,
    conclusao: Option<&str>,
    detalhe: Option<&str>,
    agora: DateTime<FixedOffset>,
) -> Option<(String, Option<String>)> {
    let e = l.iter_mut().find(|e| e["id"] == id)?;
    if !e["fim"].is_null() {
        return None;
    }
    let o_que = e["o_que"].as_str().unwrap_or("").to_string();
    let link = e["link"].as_str().map(String::from);
    e["fim"] = json!(fim);
    e["terminou_em"] = escrita(agora);
    e["vigiado"] = json!(false);
    if let Some(st) = status_externo {
        e["status_externo"] = json!(st);
    }
    if let Some(c) = conclusao {
        e["conclusao"] = json!(c);
    }
    if let Some(det) = detalhe {
        e["detalhe"] = json!(det);
    }
    Some((o_que, link))
}

fn montar_mensagem_conclusao(
    id: u64,
    o_que: &str,
    link: Option<&str>,
    fim: &str,
    conclusao: Option<&str>,
    resumo: &str,
) -> String {
    let concl_txt = conclusao
        .filter(|c| !c.trim().is_empty())
        .map(|c| format!(" (conclusão: {c})"))
        .unwrap_or_default();
    let mut msg = format!("[atelier] A espera {id} ({o_que}) terminou: {fim}{concl_txt}.");
    if let Some(u) = link.filter(|u| !u.trim().is_empty()) {
        msg.push_str(&format!("\nLink: {u}"));
    }
    if !resumo.trim().is_empty() {
        msg.push_str("\n\n");
        msg.push_str(resumo.trim());
    }
    msg
}

fn montar_mensagem_timer(
    id: u64,
    motivo: &str,
    mensagem: &str,
    nota_atraso: Option<&str>,
    vez_disparada: i64,
    max_vezes: i64,
    proxima_vez: Option<(i64, i64)>,
) -> String {
    let vez_txt = if max_vezes > 1 {
        format!(" (vez {vez_disparada}/{max_vezes})")
    } else {
        String::new()
    };
    let atraso_txt = nota_atraso
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!(" {s}"))
        .unwrap_or_default();
    let mut msg = format!(
        "[atelier] Timer da espera {id} ({motivo}) disparou{vez_txt}{atraso_txt}."
    );
    if !mensagem.trim().is_empty() && mensagem.trim() != motivo.trim() {
        msg.push_str("\n\n");
        msg.push_str(mensagem.trim());
    }
    if let Some((nova_vez, _)) = proxima_vez {
        msg.push_str(&format!(
            "\n\nPróximo disparo agendado ({nova_vez}/{max_vezes}); se já concluiu, cancele com `esperando` {{ \"id\": {id}, \"acao\": \"cancelar\" }}."
        ));
    }
    msg
}

// ---------- persistência SQLite de timers (estado local do mandatário) ----------

/// Registro persistido na tabela local `conversa_timers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistroTimer {
    pub id: i64,
    pub conversa_id: i64,
    pub espera_id: u64,
    pub motivo: String,
    pub mensagem: String,
    pub disparar_em: i64,
    pub repetir_cada_seg: i64,
    pub vez_atual: i64,
    pub max_vezes: i64,
    pub estado: String,
    pub criado_em: String,
}

/// Resultado de [`marcar_timer_disparado_ou_reagendar_db`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProximoPassoTimer {
    Disparado,
    Reagendado { nova_vez: i64, novo_disparar_em: i64 },
}

/// Decisão ao processar um timer vencido no SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisaoTimer {
    /// Conversa inexistente, arquivada, aposentada, fora do bastão local ou espera já encerrada.
    IgnoradoCancelado,
    /// Venceu há mais de 15 min: expirado como `"sem_noticia"` sem acordar o agente.
    Expirado,
    /// Venceu dentro da janela de 15 min: pronto para acordar a conversa.
    Disparar {
        conversa_id: i64,
        espera_id: u64,
        motivo: String,
        mensagem: String,
        nota_atraso: Option<String>,
        vez_disparada: i64,
        max_vezes: i64,
        proximo: ProximoPassoTimer,
    },
}

/// Grava (ou substitui idempotentemente) um timer ativo em `conversa_timers`.
#[allow(clippy::too_many_arguments)]
pub fn criar_timer_db(
    conn: &Connection,
    conversa_id: i64,
    espera_id: u64,
    motivo: &str,
    mensagem: &str,
    disparar_em: i64,
    repetir_cada_seg: i64,
    max_vezes: i64,
    criado_em: &str,
) -> db::Res<i64> {
    conn.execute(
        "INSERT INTO conversa_timers \
         (conversa_id, espera_id, motivo, mensagem, disparar_em, repetir_cada_seg, vez_atual, max_vezes, estado, criado_em) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, 'ativo', ?8) \
         ON CONFLICT(conversa_id, espera_id) DO UPDATE SET \
             motivo = excluded.motivo, \
             mensagem = excluded.mensagem, \
             disparar_em = excluded.disparar_em, \
             repetir_cada_seg = excluded.repetir_cada_seg, \
             vez_atual = 1, \
             max_vezes = excluded.max_vezes, \
             estado = 'ativo', \
             criado_em = excluded.criado_em",
        params![
            conversa_id,
            espera_id as i64,
            motivo,
            mensagem,
            disparar_em,
            repetir_cada_seg,
            max_vezes,
            criado_em,
        ],
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM conversa_timers WHERE conversa_id = ?1 AND espera_id = ?2",
        params![conversa_id, espera_id as i64],
        |r| r.get(0),
    )?;
    Ok(id)
}

/// Cancela um timer ativo específico de uma conversa. Retorna quantas linhas mudaram.
pub fn cancelar_timer_db(conn: &Connection, conversa_id: i64, espera_id: u64) -> db::Res<usize> {
    let n = conn.execute(
        "UPDATE conversa_timers SET estado = 'cancelado' \
         WHERE conversa_id = ?1 AND espera_id = ?2 AND estado = 'ativo'",
        params![conversa_id, espera_id as i64],
    )?;
    Ok(n)
}

/// Cancela todos os timers ativos de uma conversa. Retorna quantas linhas mudaram.
pub fn cancelar_timers_da_conversa_db(conn: &Connection, conversa_id: i64) -> db::Res<usize> {
    let n = conn.execute(
        "UPDATE conversa_timers SET estado = 'cancelado' \
         WHERE conversa_id = ?1 AND estado = 'ativo'",
        [conversa_id],
    )?;
    Ok(n)
}

/// Busca o próximo timer `'ativo'` mais iminente do workspace (usa o índice `idx_conversa_timers_ativos`).
pub fn proximo_timer_ativo_db(conn: &Connection) -> db::Res<Option<RegistroTimer>> {
    conn.query_row(
        "SELECT id, conversa_id, espera_id, motivo, mensagem, disparar_em, repetir_cada_seg, \
                vez_atual, max_vezes, estado, criado_em \
         FROM conversa_timers \
         WHERE estado = 'ativo' \
         ORDER BY disparar_em ASC, id ASC \
         LIMIT 1",
        [],
        |r| {
            Ok(RegistroTimer {
                id: r.get(0)?,
                conversa_id: r.get(1)?,
                espera_id: r.get::<_, i64>(2)?.max(0) as u64,
                motivo: r.get(3)?,
                mensagem: r.get(4)?,
                disparar_em: r.get(5)?,
                repetir_cada_seg: r.get(6)?,
                vez_atual: r.get(7)?,
                max_vezes: r.get(8)?,
                estado: r.get(9)?,
                criado_em: r.get(10)?,
            })
        },
    )
    .optional()
    .map_err(db::Erro::from)
}

fn marcar_timer_disparado_ou_reagendar_na_tx(
    conn: &Connection,
    timer_id: i64,
    agora_ms: i64,
) -> db::Res<Option<ProximoPassoTimer>> {
    let row: Option<(i64, i64, i64, String)> = conn
        .query_row(
            "SELECT vez_atual, max_vezes, repetir_cada_seg, estado FROM conversa_timers WHERE id = ?1",
            [timer_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((vez_atual, max_vezes, repetir_cada_seg, estado)) = row else {
        return Ok(None);
    };
    if estado != "ativo" {
        return Ok(None);
    }
    let resultado = if vez_atual < max_vezes && repetir_cada_seg > 0 {
        let nova_vez = vez_atual + 1;
        let novo_disparar_em = agora_ms.saturating_add(repetir_cada_seg.saturating_mul(1000));
        conn.execute(
            "UPDATE conversa_timers SET vez_atual = ?1, disparar_em = ?2 \
             WHERE id = ?3 AND estado = 'ativo'",
            params![nova_vez, novo_disparar_em, timer_id],
        )?;
        ProximoPassoTimer::Reagendado {
            nova_vez,
            novo_disparar_em,
        }
    } else {
        conn.execute(
            "UPDATE conversa_timers SET estado = 'disparado' WHERE id = ?1 AND estado = 'ativo'",
            [timer_id],
        )?;
        ProximoPassoTimer::Disparado
    };
    Ok(Some(resultado))
}

/// Avança um timer ativo atomicamente:
/// - se `vez_atual < max_vezes && repetir_cada_seg > 0`, incrementa `vez_atual` e reagenda `disparar_em`;
/// - caso contrário, marca `estado = 'disparado'`.
/// Retorna `None` se o timer não existir ou não estiver mais `'ativo'`.
pub fn marcar_timer_disparado_ou_reagendar_db(
    conn: &Connection,
    timer_id: i64,
    agora_ms: i64,
) -> db::Res<Option<ProximoPassoTimer>> {
    let tx = db::TxGuard::iniciar(conn)?;
    let resultado = marcar_timer_disparado_ou_reagendar_na_tx(conn, timer_id, agora_ms)?;
    tx.commit()?;
    Ok(resultado)
}

/// Marca um timer ativo como `'expirado'`. Retorna `true` se a linha mudou.
pub fn marcar_timer_expirado_db(conn: &Connection, timer_id: i64) -> db::Res<bool> {
    let n = conn.execute(
        "UPDATE conversa_timers SET estado = 'expirado' WHERE id = ?1 AND estado = 'ativo'",
        [timer_id],
    )?;
    Ok(n > 0)
}

fn marcar_timer_expirado_por_espera_db(
    conn: &Connection,
    conversa_id: i64,
    espera_id: u64,
) -> db::Res<usize> {
    let n = conn.execute(
        "UPDATE conversa_timers SET estado = 'expirado' \
         WHERE conversa_id = ?1 AND espera_id = ?2 AND estado = 'ativo'",
        params![conversa_id, espera_id as i64],
    )?;
    Ok(n)
}

/// Revalida o timer vencido no SQLite, aplica a janela de tolerância de 15 min, atualiza
/// `conversa_timers` e o espelho visual `conversas.estado["esperas"]` na mesma transação SQLite,
/// e devolve a [`DecisaoTimer`].
pub fn processar_vencimento_timer_db(
    conn: &Connection,
    timer: &RegistroTimer,
    agora_ms: i64,
    agora_dt: DateTime<FixedOffset>,
) -> db::Res<DecisaoTimer> {
    processar_vencimento_timer_db_com_opcoes(conn, timer, agora_ms, agora_dt, true, true)
}

/// Variante interna usada pelo scheduler:
/// - `gravar_estado_se_expirado`: quando `true` (conversa fora de `VIVAS`), atualiza `conversas.estado`
///   na mesma transação SQLite em caso de expiração silenciosa (`> 15 min`);
/// - `gravar_estado_ao_disparar`: quando `false`, delega a escrita de `conversas.estado["esperas"]`
///   exclusivamente ao `Ator::processar_timer_vencido` (evitando corrida com o `Ator` em memória).
fn processar_vencimento_timer_db_com_opcoes(
    conn: &Connection,
    timer: &RegistroTimer,
    agora_ms: i64,
    agora_dt: DateTime<FixedOffset>,
    gravar_estado_se_expirado: bool,
    gravar_estado_ao_disparar: bool,
) -> db::Res<DecisaoTimer> {
    let local_dev = db::contexto_sync(conn)
        .map(|(d, _)| d.device_id)
        .unwrap_or_default();

    let tx = db::TxGuard::iniciar(conn)?;

    let aposentada: Option<Option<String>> = conn
        .query_row(
            "SELECT aposentada_em FROM conversas WHERE id = ?1",
            [timer.conversa_id],
            |r| r.get(0),
        )
        .optional()?;

    let Some(aposentada_em) = aposentada else {
        let _ = cancelar_timer_db(conn, timer.conversa_id, timer.espera_id);
        tx.commit()?;
        return Ok(DecisaoTimer::IgnoradoCancelado);
    };
    if aposentada_em.is_some() {
        let _ = cancelar_timer_db(conn, timer.conversa_id, timer.espera_id);
        tx.commit()?;
        return Ok(DecisaoTimer::IgnoradoCancelado);
    }

    let Ok(mut linha) = banco::ler(conn, timer.conversa_id) else {
        let _ = cancelar_timer_db(conn, timer.conversa_id, timer.espera_id);
        tx.commit()?;
        return Ok(DecisaoTimer::IgnoradoCancelado);
    };
    if linha.arquivada || !banco::eh_mandatario_local(&linha, &local_dev) {
        let _ = cancelar_timer_db(conn, timer.conversa_id, timer.espera_id);
        tx.commit()?;
        return Ok(DecisaoTimer::IgnoradoCancelado);
    }

    let mut l = linha.estado["esperas"].as_array().cloned().unwrap_or_default();
    let idx = l
        .iter()
        .position(|e| e["id"] == timer.espera_id && e["fim"].is_null());
    let Some(idx) = idx else {
        let _ = cancelar_timer_db(conn, timer.conversa_id, timer.espera_id);
        tx.commit()?;
        return Ok(DecisaoTimer::IgnoradoCancelado);
    };

    let atraso_ms = agora_ms.saturating_sub(timer.disparar_em);
    if atraso_ms > TIMER_JANELA_TOLERANCIA_MS {
        if !marcar_timer_expirado_db(conn, timer.id)? {
            tx.commit()?;
            return Ok(DecisaoTimer::IgnoradoCancelado);
        }
        if gravar_estado_se_expirado {
            l[idx]["fim"] = json!("sem_noticia");
            l[idx]["terminou_em"] = escrita(agora_dt);
            linha.estado["esperas"] = json!(l);
            banco::gravar(conn, &linha)?;
        }
        tx.commit()?;
        return Ok(DecisaoTimer::Expirado);
    }

    let Some(proximo) = marcar_timer_disparado_ou_reagendar_na_tx(conn, timer.id, agora_ms)? else {
        tx.commit()?;
        return Ok(DecisaoTimer::IgnoradoCancelado);
    };

    if gravar_estado_ao_disparar {
        match proximo {
            ProximoPassoTimer::Reagendado {
                nova_vez,
                novo_disparar_em,
            } => {
                l[idx]["vez"] = json!(nova_vez);
                l[idx]["vence_em"] = json!(novo_disparar_em);
            }
            ProximoPassoTimer::Disparado => {
                l[idx]["fim"] = json!("ok");
                l[idx]["terminou_em"] = escrita(agora_dt);
            }
        }
        linha.estado["esperas"] = json!(l);
        banco::gravar(conn, &linha)?;
    }

    tx.commit()?;

    let nota_atraso = if atraso_ms >= TIMER_NOTA_ATRASO_MIN_MS {
        let mins = (atraso_ms / 60_000).max(1);
        Some(format!("(atrasado {mins} min porque o atelier estava fechado)"))
    } else {
        None
    };

    Ok(DecisaoTimer::Disparar {
        conversa_id: timer.conversa_id,
        espera_id: timer.espera_id,
        motivo: timer.motivo.clone(),
        mensagem: timer.mensagem.clone(),
        nota_atraso,
        vez_disparada: timer.vez_atual,
        max_vezes: timer.max_vezes,
        proximo,
    })
}

// ---------- scheduler central leve por workspace (zero polling) ----------

static SCHEDULERS: LazyLock<Mutex<HashMap<String, Arc<Notify>>>> = LazyLock::new(Default::default);

/// Acorda o scheduler do workspace (quando um timer é criado, cancelado ou alterado).
pub fn notificar_scheduler(workspace: &str) {
    let k = chave(workspace);
    if let Some(n) = SCHEDULERS.lock().unwrap_or_else(|e| e.into_inner()).get(&k).cloned() {
        n.notify_one();
    }
}

/// Inicia (de forma idempotente) a task única de scheduler do workspace:
/// - no boot, retoma também eventuais vigias de CI pendentes de conversas ativas;
/// - dorme com `tokio::select!` até o próximo `disparar_em` ou `Notify` (zero polling, sem `Ator` em RAM).
#[allow(dead_code)]
pub fn iniciar_scheduler_workspace(workspace: String) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    let k = chave(&workspace);
    let notify = {
        let mut mapa = SCHEDULERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existente) = mapa.get(&k) {
            existente.notify_one();
            return;
        }
        let n = Arc::new(Notify::new());
        mapa.insert(k.clone(), Arc::clone(&n));
        n
    };

    rt.spawn(async move {
        retomar_vigias_do_workspace(&workspace).await;
        loop {
            let banc = workspace.clone();
            let proximo_res = tokio::task::spawn_blocking(move || -> db::Res<Option<RegistroTimer>> {
                let conn = conexao(&banc)?;
                proximo_timer_ativo_db(&conn)
            })
            .await;

            let proximo = match proximo_res {
                Ok(Ok(p)) => p,
                Ok(Err(_)) | Err(_) => {
                    tokio::select! {
                        _ = tokio::time::sleep(StdDuration::from_secs(2)) => {}
                        _ = notify.notified() => {}
                    }
                    continue;
                }
            };

            let Some(timer) = proximo else {
                notify.notified().await;
                continue;
            };

            let agora_ms = Utc::now().timestamp_millis();
            if timer.disparar_em > agora_ms {
                let delta_ms = (timer.disparar_em - agora_ms) as u64;
                let alvo = tokio::time::Instant::now() + StdDuration::from_millis(delta_ms);
                tokio::select! {
                    _ = tokio::time::sleep_until(alvo) => {}
                    _ = notify.notified() => continue,
                }
                // Reconfere o relógio caso o sistema tenha hibernado ou o timer tenha sido alterado
                continue;
            }

            if executar_timer_vencido_no_workspace(&workspace, timer).await.is_err() {
                tokio::select! {
                    _ = tokio::time::sleep(StdDuration::from_secs(2)) => {}
                    _ = notify.notified() => {}
                }
            }
        }
    });
}

async fn retomar_vigias_do_workspace(workspace: &str) {
    let banc = workspace.to_string();
    let pendentes = tokio::task::spawn_blocking(move || {
        let Ok(conn) = conexao(&banc) else { return Vec::new() };
        let local_dev = db::contexto_sync(&conn)
            .map(|(d, _)| d.device_id)
            .unwrap_or_default();
        let Ok(mut st) = conn.prepare(
            "SELECT id FROM conversas \
             WHERE arquivada = 0 AND aposentada_em IS NULL AND pai_id IS NULL",
        ) else {
            return Vec::new();
        };
        let ids: Vec<i64> = st
            .query_map([], |r| r.get(0))
            .ok()
            .map(|it| it.filter_map(Result::ok).collect())
            .unwrap_or_default();
        let mut achados = Vec::new();
        for cid in ids {
            let Ok(linha) = banco::ler(&conn, cid) else { continue };
            if !banco::eh_mandatario_local(&linha, &local_dev) {
                continue;
            }
            let Some(l) = linha.estado["esperas"].as_array() else { continue };
            for e in l {
                if !e["fim"].is_null() || e["vigiado"] == false || e["tipo"] == "timer" {
                    continue;
                }
                let Some(eid) = e["id"].as_u64() else { continue };
                let Some(link) = e["link"].as_str() else { continue };
                let Some(alvo) = AlvoVigia::de_url(link) else { continue };
                let o_que = e["o_que"].as_str().unwrap_or("").to_string();
                achados.push((cid, eid, o_que, link.to_string(), alvo));
            }
        }
        achados
    })
    .await
    .unwrap_or_default();

    for (cid, eid, o_que, link, alvo) in pendentes {
        iniciar_vigia(workspace, cid, eid, o_que, link, alvo);
    }
}

async fn executar_timer_vencido_no_workspace(workspace: &str, timer: RegistroTimer) -> Result<(), String> {
    let banc = workspace.to_string();
    let timer_clone = timer.clone();
    let conversa_viva = viva_se_houver(workspace, timer.conversa_id).is_some();
    let decisao = tokio::task::spawn_blocking(move || {
        let conn = conexao(&banc)?;
        let agora_ms = Utc::now().timestamp_millis();
        let agora_dt = Local::now().fixed_offset();
        // Quando a conversa está viva em `VIVAS`, o `Ator` é o único dono de `conversas.estado`.
        // Quando não está viva, apenas a expiração silenciosa (`> 15 min`) grava `conversas.estado`
        // na mesma transação SQLite; no disparo, `obter()` sobe o `Ator` e `processar_timer_vencido` grava.
        processar_vencimento_timer_db_com_opcoes(
            &conn,
            &timer_clone,
            agora_ms,
            agora_dt,
            !conversa_viva,
            false,
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;

    match decisao {
        DecisaoTimer::IgnoradoCancelado => {}
        DecisaoTimer::Expirado => {
            // Nunca acorda o agente nem sobe Ator; se já estiver viva, `cuidar_das_esperas` atualiza a tela.
            if let Some(viva) = viva_se_houver(workspace, timer.conversa_id) {
                let _ = viva.cmd.send(Cmd::Mudou);
            }
        }
        DecisaoTimer::Disparar {
            conversa_id,
            espera_id,
            motivo,
            mensagem,
            nota_atraso,
            vez_disparada,
            max_vezes,
            proximo,
        } => {
            let proxima_vez = match proximo {
                ProximoPassoTimer::Disparado => None,
                ProximoPassoTimer::Reagendado {
                    nova_vez,
                    novo_disparar_em,
                } => Some((nova_vez, novo_disparar_em)),
            };
            if let Ok(viva) = obter(workspace, conversa_id) {
                let _ = viva.cmd.send(Cmd::TimerVencido {
                    espera_id,
                    motivo,
                    mensagem,
                    nota_atraso,
                    vez_disparada,
                    max_vezes,
                    proxima_vez,
                });
            }
        }
    }
    Ok(())
}

/// Cancela todos os vigias de CI e todos os timers ativos de uma conversa (ao arquivar, apagar ou ceder bastão),
/// acordando o scheduler do workspace para recalcular o próximo vencimento.
#[allow(dead_code)]
pub fn cancelar_tudo_da_conversa(workspace: &str, conversa_id: i64) {
    cancelar_vigias_da_conversa(workspace, conversa_id);
    if let Ok(conn) = conexao(workspace) {
        let _ = cancelar_timers_da_conversa_db(&conn, conversa_id);
    }
    notificar_scheduler(workspace);
}

/// Cancela todos os vigias de CI e todos os timers ativos de uma árvore de conversas (ao ceder o Bastão).
#[allow(dead_code)]
pub fn cancelar_tudo_da_arvore(workspace: &str, arvore_ids: &[i64]) {
    cancelar_vigias_da_arvore(workspace, arvore_ids);
    if let Ok(conn) = conexao(workspace) {
        for &cid in arvore_ids {
            let _ = cancelar_timers_da_conversa_db(&conn, cid);
        }
    }
    notificar_scheduler(workspace);
}

// ---------- vigia ativo em segundo plano ----------

type ChaveVigia = (String, i64, u64);

struct VigiaAtivo {
    token: u64,
    handle: tokio::task::AbortHandle,
}

static VIGIAS: LazyLock<Mutex<HashMap<ChaveVigia, VigiaAtivo>>> = LazyLock::new(Default::default);
static VIGIA_SEQ: AtomicU64 = AtomicU64::new(1);

struct LimparVigia {
    chave: ChaveVigia,
    token: u64,
}

impl Drop for LimparVigia {
    fn drop(&mut self) {
        let mut mapa = VIGIAS.lock().unwrap_or_else(|e| e.into_inner());
        if mapa.get(&self.chave).is_some_and(|v| v.token == self.token) {
            mapa.remove(&self.chave);
        }
    }
}

/// Inicia (idempotente) o vigia Tokio desacoplado do `Ator` para `(workspace, conversa_id, espera_id)`.
pub(super) fn iniciar_vigia(
    workspace: &str,
    conversa_id: i64,
    espera_id: u64,
    _o_que: String,
    _link: String,
    alvo: AlvoVigia,
) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    let k: ChaveVigia = (chave(workspace), conversa_id, espera_id);
    let mut mapa = VIGIAS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existente) = mapa.get(&k) {
        if !existente.handle.is_finished() {
            return;
        }
        mapa.remove(&k);
    }
    let token = VIGIA_SEQ.fetch_add(1, Ordering::Relaxed);
    let workspace_str = workspace.to_string();
    let k_task = k.clone();
    let jh = rt.spawn(async move {
        let _guard = LimparVigia { chave: k_task, token };
        vigiar_alvo(workspace_str, conversa_id, espera_id, alvo).await;
    });
    mapa.insert(k, VigiaAtivo { token, handle: jh.abort_handle() });
}

/// Cancela o vigia de uma espera específica.
pub(super) fn cancelar_vigia(workspace: &str, conversa_id: i64, espera_id: u64) {
    let k: ChaveVigia = (chave(workspace), conversa_id, espera_id);
    if let Some(v) = VIGIAS.lock().unwrap_or_else(|e| e.into_inner()).remove(&k) {
        v.handle.abort();
    }
}

/// Cancela todos os vigias abertos de uma conversa (ao apagar a conversa, etc.).
pub(super) fn cancelar_vigias_da_conversa(workspace: &str, conversa_id: i64) {
    let b = chave(workspace);
    let mut mapa = VIGIAS.lock().unwrap_or_else(|e| e.into_inner());
    let chaves: Vec<ChaveVigia> = mapa
        .keys()
        .filter(|(kb, cid, _)| *kb == b && *cid == conversa_id)
        .cloned()
        .collect();
    for k in chaves {
        if let Some(v) = mapa.remove(&k) {
            v.handle.abort();
        }
    }
}

/// Cancela todos os vigias abertos de uma árvore de conversas (ao ceder o Bastão).
pub(super) fn cancelar_vigias_da_arvore(workspace: &str, arvore_ids: &[i64]) {
    let b = chave(workspace);
    let mut mapa = VIGIAS.lock().unwrap_or_else(|e| e.into_inner());
    let chaves: Vec<ChaveVigia> = mapa
        .keys()
        .filter(|(kb, cid, _)| *kb == b && arvore_ids.contains(cid))
        .cloned()
        .collect();
    for k in chaves {
        if let Some(v) = mapa.remove(&k) {
            v.handle.abort();
        }
    }
}

enum ErroGh {
    Ausente,
    Falha,
}

async fn rodar_gh(args: &[&str], timeout_segs: u64) -> Result<String, ErroGh> {
    let Some(gh) = agentes::achar("gh") else {
        return Err(ErroGh::Ausente);
    };
    let mut c = tokio::process::Command::new(gh);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::sistema::ambiente_limpo_tokio(&mut c);
    c.env("GH_PROMPT_DISABLED", "1");
    #[cfg(windows)]
    {
        let (k, v) = super::cross_os::env_hardening_windows();
        c.env(k, v);
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let saida = tokio::time::timeout(StdDuration::from_secs(timeout_segs), c.output())
        .await
        .map_err(|_| ErroGh::Falha)?
        .map_err(|_| ErroGh::Falha)?;
    if !saida.status.success() {
        return Err(ErroGh::Falha);
    }
    Ok(String::from_utf8_lossy(&saida.stdout).into_owned())
}

/// Verifica se a espera ainda está aberta na conversa (na memória se viva, ou no SQLite caso contrário).
pub(super) async fn espera_ainda_aberta(workspace: &str, conversa_id: i64, espera_id: u64) -> bool {
    let banc = workspace.to_string();
    // Sem o bastão deste dispositivo o vigia encerra: não grava fora dele.
    let local_dev = tokio::task::spawn_blocking(move || {
        conexao(&banc)
            .ok()
            .and_then(|c| db::contexto_sync(&c).ok())
            .map(|(d, _)| d.device_id)
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    if let Some(viva) = viva_se_houver(workspace, conversa_id) {
        let q = viva.quadro.lock().unwrap_or_else(|e| e.into_inner());
        return banco::eh_mandatario_local(&q.linha, &local_dev)
            && q.linha.estado["esperas"]
                .as_array()
                .and_then(|l| l.iter().find(|e| e["id"] == espera_id))
                .is_some_and(|e| e["fim"].is_null());
    }
    let banc = workspace.to_string();
    tokio::task::spawn_blocking(move || {
        let Ok(conn) = conexao(&banc) else { return false };
        let Ok(linha) = banco::ler(&conn, conversa_id) else { return false };
        banco::eh_mandatario_local(&linha, &local_dev)
            && linha.estado["esperas"]
                .as_array()
                .and_then(|l| l.iter().find(|e| e["id"] == espera_id))
                .is_some_and(|e| e["fim"].is_null())
    })
    .await
    .unwrap_or(false)
}

/// Propaga atualização de progresso ao `Ator` vivo ou persiste diretamente no banco se o `Ator` saiu da memória.
async fn publicar_atualizacao(
    workspace: &str,
    conversa_id: i64,
    espera_id: u64,
    vigiado: Option<bool>,
    status_externo: Option<String>,
    detalhe: Option<String>,
) {
    if let Some(viva) = viva_se_houver(workspace, conversa_id) {
        let _ = viva.cmd.send(Cmd::EsperaAtualizada {
            id: espera_id,
            vigiado,
            status_externo,
            detalhe,
        });
        return;
    }
    let banc = workspace.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(conn) = conexao(&banc) else { return };
        let Ok(mut linha) = banco::ler(&conn, conversa_id) else { return };
        let mut l = linha.estado["esperas"].as_array().cloned().unwrap_or_default();
        if aplicar_atualizacao(
            &mut l,
            espera_id,
            vigiado,
            status_externo.as_deref(),
            detalhe.as_deref(),
        ) {
            linha.estado["esperas"] = json!(l);
            let _ = banco::gravar(&conn, &linha);
        }
    })
    .await;
}

async fn vigiar_alvo(workspace: String, conversa_id: i64, espera_id: u64, alvo: AlvoVigia) {
    let AlvoVigia::GitHubActionsRun { owner, repo, run_id } = alvo;
    let rota_run = format!("repos/{owner}/{repo}/actions/runs/{run_id}");
    let rota_jobs = format!("repos/{owner}/{repo}/actions/runs/{run_id}/jobs?per_page=30");
    let repo_slug = format!("{owner}/{repo}");
    let run_id_str = run_id.to_string();

    tokio::time::sleep(StdDuration::from_secs(POLL_INICIAL_SEGS)).await;

    let mut falhas: u32 = 0;
    let mut ultimo_estado: Option<(String, String)> = None;

    loop {
        if !espera_ainda_aberta(&workspace, conversa_id, espera_id).await {
            return;
        }

        let resp_run = match rodar_gh(&["api", &rota_run], TIMEOUT_GH_SEGS).await {
            Ok(txt) => match serde_json::from_str::<Value>(&txt) {
                Ok(v) => {
                    falhas = 0;
                    v
                }
                Err(_) => {
                    falhas += 1;
                    if falhas >= MAX_FALHAS_SEGUIDAS {
                        publicar_atualizacao(&workspace, conversa_id, espera_id, Some(false), None, None).await;
                        return;
                    }
                    tokio::time::sleep(StdDuration::from_secs(POLL_INTERVALO_SEGS)).await;
                    continue;
                }
            },
            Err(ErroGh::Ausente) => {
                // degradação graciosa imediata: mantém a espera manual
                publicar_atualizacao(&workspace, conversa_id, espera_id, Some(false), None, None).await;
                return;
            }
            Err(ErroGh::Falha) => {
                falhas += 1;
                if falhas >= MAX_FALHAS_SEGUIDAS {
                    publicar_atualizacao(&workspace, conversa_id, espera_id, Some(false), None, None).await;
                    return;
                }
                tokio::time::sleep(StdDuration::from_secs(POLL_INTERVALO_SEGS)).await;
                continue;
            }
        };

        let status = resp_run["status"].as_str().unwrap_or("").to_string();
        let conclusao = resp_run["conclusion"].as_str().map(String::from);

        let jobs = if status == "in_progress" || status == "completed" {
            rodar_gh(&["api", &rota_jobs], TIMEOUT_GH_SEGS)
                .await
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .map(|v| resumir_jobs(&v))
        } else {
            None
        };

        let detalhe = texto_detalhe_run(&status, jobs.as_ref(), conclusao.as_deref());

        if status == "completed" {
            let fim = mapear_conclusao(conclusao.as_deref()).to_string();
            let mut partes_resumo: Vec<String> = Vec::new();
            if let Some(titulo_run) = resp_run["name"]
                .as_str()
                .or_else(|| resp_run["display_title"].as_str())
                .filter(|s| !s.trim().is_empty())
            {
                partes_resumo.push(format!("Workflow: {titulo_run}"));
            }
            if let Some(ref j) = jobs {
                if !j.linhas.is_empty() {
                    partes_resumo.push(format!("Jobs ({}/{}):\n{}", j.concluidos, j.total, j.linhas.join("\n")));
                }
            }
            if fim == "falhou" {
                if let Ok(log) = rodar_gh(
                    &["run", "view", &run_id_str, "--repo", &repo_slug, "--log-failed"],
                    TIMEOUT_GH_SEGS,
                )
                .await
                {
                    let trecho = recortar_log_falha(&log, LOG_FALHA_MAX_LINHAS, LOG_FALHA_MAX_BYTES);
                    if !trecho.is_empty() {
                        partes_resumo.push(format!("Trecho da falha:\n```\n{trecho}\n```"));
                    }
                }
            }
            let resumo = partes_resumo.join("\n\n");
            if let Ok(viva) = obter(&workspace, conversa_id) {
                let _ = viva.cmd.send(Cmd::EsperaConcluida {
                    id: espera_id,
                    fim,
                    resumo,
                    status_externo: Some(status),
                    conclusao,
                    detalhe: Some(detalhe),
                });
            }
            return;
        }

        let chave_estado = (status.clone(), detalhe.clone());
        if ultimo_estado.as_ref() != Some(&chave_estado) {
            ultimo_estado = Some(chave_estado);
            publicar_atualizacao(
                &workspace,
                conversa_id,
                espera_id,
                Some(true),
                Some(status),
                Some(detalhe),
            )
            .await;
        }

        tokio::time::sleep(StdDuration::from_secs(POLL_INTERVALO_SEGS)).await;
    }
}

impl Ator {
    /// Registra, encerra ou cancela uma espera/timer. Liberado para qualquer conversa-raiz
    /// (bloqueado apenas em tarefas filhas de orquestração).
    pub(super) fn esperando(&mut self, a: &Value) -> Result<Value, String> {
        let (estado, pai) = self.q(|q| (q.linha.estado.clone(), q.linha.pai_id));
        if pai.is_some() {
            return Err("quem registra esperas é a conversa principal: devolva no relato o que ficou pendente".into());
        }
        let mut l = estado["esperas"].as_array().cloned().unwrap_or_default();
        let mut n = estado["esperas_n"].as_u64().unwrap_or(0);
        let agora = Local::now().fixed_offset();
        vencer(&mut l, agora);
        let (r, acao) = anotar_com_acao(&mut l, &mut n, a, agora)?;
        if matches!(acao, AcaoAnotar::IniciarTimer { .. }) {
            self.verificar_mandatario_local()?;
        }
        match acao {
            AcaoAnotar::IniciarVigia { id, o_que, link, alvo } => {
                self.mudar_linha(|x| {
                    x.estado["esperas"] = json!(l);
                    x.estado["esperas_n"] = json!(n);
                });
                if self.verificar_mandatario_local().is_ok() {
                    iniciar_vigia(&self.workspace, self.id, id, o_que, link, alvo);
                }
            }
            AcaoAnotar::IniciarTimer {
                id,
                motivo,
                mensagem,
                disparar_em,
                repetir_cada_seg,
                max_vezes,
                criado_em,
            } => {
                criar_timer_db(
                    &self.conn,
                    self.id,
                    id,
                    &motivo,
                    &mensagem,
                    disparar_em,
                    repetir_cada_seg,
                    max_vezes,
                    &criado_em,
                )
                .map_err(|e| format!("não consegui gravar o timer: {e}"))?;
                self.mudar_linha(|x| {
                    x.estado["esperas"] = json!(l);
                    x.estado["esperas_n"] = json!(n);
                });
                self.gravar();
                notificar_scheduler(&self.workspace);
            }
            AcaoAnotar::Cancelar { id } => {
                self.mudar_linha(|x| {
                    x.estado["esperas"] = json!(l);
                    x.estado["esperas_n"] = json!(n);
                });
                cancelar_vigia(&self.workspace, self.id, id);
                let _ = cancelar_timer_db(&self.conn, self.id, id);
                notificar_scheduler(&self.workspace);
            }
            AcaoAnotar::Manual => {
                self.mudar_linha(|x| {
                    x.estado["esperas"] = json!(l);
                    x.estado["esperas_n"] = json!(n);
                });
            }
        }
        Ok(json!(r))
    }

    /// Cancela uma espera/timer a partir da tela (botão `×`), parando vigias e timers locais.
    #[allow(dead_code)]
    pub(super) fn cancelar_espera_pela_tela(&mut self, id: u64) -> Result<(), String> {
        self.verificar_mandatario_local()?;
        let Some(mut l) = self.q(|q| q.linha.estado["esperas"].as_array().cloned()) else {
            return Err(format!("não há espera {id}"));
        };
        let Some(e) = l.iter_mut().find(|e| e["id"] == id) else {
            return Err(format!("não há espera {id}"));
        };
        cancelar_vigia(&self.workspace, self.id, id);
        let _ = cancelar_timer_db(&self.conn, self.id, id);
        notificar_scheduler(&self.workspace);
        if !e["fim"].is_null() {
            return Ok(());
        }
        let agora = Local::now().fixed_offset();
        e["fim"] = json!("cancelado");
        e["terminou_em"] = escrita(agora);
        if e.get("vigiado").is_some() {
            e["vigiado"] = json!(false);
        }
        self.mudar_linha(|x| x.estado["esperas"] = json!(l));
        self.gravar();
        Ok(())
    }

    /// Processa um timer que venceu dentro da janela de tolerância, validando que o timer/espera
    /// não foi cancelado nem encerrado em corrida antes de atualizar o estado e acordar o agente.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn processar_timer_vencido(
        &mut self,
        id: u64,
        motivo: String,
        mensagem: String,
        nota_atraso: Option<String>,
        vez_disparada: i64,
        max_vezes: i64,
        proxima_vez: Option<(i64, i64)>,
    ) {
        if self.verificar_mandatario_local().is_err() {
            let _ = cancelar_timer_db(&self.conn, self.id, id);
            return;
        }
        // (a) Garante no SQLite que a linha em `conversa_timers` não foi cancelada/expirada em corrida.
        let estado_timer_db: Option<String> = self
            .conn
            .query_row(
                "SELECT estado FROM conversa_timers \
                 WHERE conversa_id = ?1 AND espera_id = ?2 \
                 ORDER BY id DESC LIMIT 1",
                params![self.id, id as i64],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None);
        if matches!(estado_timer_db.as_deref(), Some("cancelado" | "expirado")) {
            return;
        }

        // (b) Garante em RAM que a espera ainda existe e está aberta (`fim == null`).
        let Some(mut l) = self.q(|q| q.linha.estado["esperas"].as_array().cloned()) else {
            return;
        };
        let Some(e) = l.iter_mut().find(|e| e["id"] == id) else {
            let _ = cancelar_timer_db(&self.conn, self.id, id);
            return;
        };
        if !e["fim"].is_null() {
            let _ = cancelar_timer_db(&self.conn, self.id, id);
            return;
        }

        let agora = Local::now().fixed_offset();
        match proxima_vez {
            Some((nova_vez, novo_vence_em)) => {
                e["vez"] = json!(nova_vez);
                e["vence_em"] = json!(novo_vence_em);
            }
            None => {
                e["fim"] = json!("ok");
                e["terminou_em"] = escrita(agora);
            }
        }
        self.mudar_linha(|x| x.estado["esperas"] = json!(l));
        self.gravar();

        let msg = montar_mensagem_timer(
            id,
            &motivo,
            &mensagem,
            nota_atraso.as_deref(),
            vez_disparada,
            max_vezes,
            proxima_vez,
        );
        if self.q(|q| q.trabalhando || q.iniciando) {
            let entrada = json!({ "texto": msg, "oculto": true, "so_agente": true });
            self.q(|q| super::entrar_na_fila(&mut q.fila, &mut q.proximo_id, q.fila_passou, entrada, None));
            self.meta();
        } else {
            self.enviar(msg, vec![], true, None).await;
        }
    }

    /// Retoma vigias de esperas abertas com `AlvoVigia` quando o `Ator` sobe (idempotente em `VIGIAS`).
    pub(super) fn retomar_esperas_vigiadas(&self) {
        if self.pai.is_some() || self.verificar_mandatario_local().is_err() {
            return;
        }
        let Some(l) = self.q(|q| q.linha.estado["esperas"].as_array().cloned()) else { return };
        for e in l {
            if !e["fim"].is_null() || e["vigiado"] == false || e["tipo"] == "timer" {
                continue;
            }
            let Some(id) = e["id"].as_u64() else { continue };
            let Some(link) = e["link"].as_str() else { continue };
            let Some(alvo) = AlvoVigia::de_url(link) else { continue };
            let o_que = e["o_que"].as_str().unwrap_or("").to_string();
            iniciar_vigia(&self.workspace, self.id, id, o_que, link.to_string(), alvo);
        }
    }

    /// Atualiza progresso ao vivo de uma espera sem reordenar a lista de conversas.
    pub(super) fn atualizar_espera(
        &mut self,
        id: u64,
        vigiado: Option<bool>,
        status_externo: Option<String>,
        detalhe: Option<String>,
    ) {
        let Some(mut l) = self.q(|q| q.linha.estado["esperas"].as_array().cloned()) else { return };
        if aplicar_atualizacao(
            &mut l,
            id,
            vigiado,
            status_externo.as_deref(),
            detalhe.as_deref(),
        ) {
            self.q(|q| q.linha.estado["esperas"] = json!(l));
            self.linha_suja = true;
            self.meta();
        }
    }

    /// Encerra uma espera concluída pelo vigia e acorda o agente 1 única vez.
    pub(super) async fn concluir_espera(
        &mut self,
        id: u64,
        fim: String,
        resumo: String,
        status_externo: Option<String>,
        conclusao: Option<String>,
        detalhe: Option<String>,
    ) {
        // Sem o bastão deste dispositivo, nada é gravado nem enviado: o vigia se encerra.
        if self.verificar_mandatario_local().is_err() {
            cancelar_vigia(&self.workspace, self.id, id);
            return;
        }
        let Some(mut l) = self.q(|q| q.linha.estado["esperas"].as_array().cloned()) else { return };
        let agora = Local::now().fixed_offset();
        let Some((o_que, link)) = aplicar_conclusao(
            &mut l,
            id,
            &fim,
            status_externo.as_deref(),
            conclusao.as_deref(),
            detalhe.as_deref(),
            agora,
        ) else {
            return;
        };
        cancelar_vigia(&self.workspace, self.id, id);
        self.mudar_linha(|x| x.estado["esperas"] = json!(l));
        self.gravar();
        let msg = montar_mensagem_conclusao(
            id,
            &o_que,
            link.as_deref(),
            &fim,
            conclusao.as_deref(),
            &resumo,
        );
        // O cartão de Orquestração já mostra a conclusão. Mesmo na fila, o log só vai ao agente.
        if self.q(|q| q.trabalhando || q.iniciando) {
            let mensagem = json!({ "texto": msg, "oculto": true, "so_agente": true });
            self.q(|q| super::entrar_na_fila(&mut q.fila, &mut q.proximo_id, q.fila_passou, mensagem, None));
            self.meta();
        } else {
            self.enviar(msg, vec![], true, None).await;
        }
    }

    /// No relógio do ator. Não conta como a conversa ter mudado (a lista de conversas não troca de ordem).
    pub(super) fn cuidar_das_esperas(&mut self) {
        let Some(mut l) = self.q(|q| q.linha.estado["esperas"].as_array().filter(|l| !l.is_empty()).cloned()) else { return };
        let abertas_antes: Vec<u64> = l.iter().filter(|e| e["fim"].is_null()).filter_map(|e| e["id"].as_u64()).collect();
        if vencer(&mut l, Local::now().fixed_offset()) {
            let mut mudou_timer = false;
            for id in abertas_antes {
                let ainda_aberta = l.iter().any(|e| e["id"] == id && e["fim"].is_null());
                if !ainda_aberta {
                    cancelar_vigia(&self.workspace, self.id, id);
                    if marcar_timer_expirado_por_espera_db(&self.conn, self.id, id).unwrap_or(0) > 0 {
                        mudou_timer = true;
                    }
                }
            }
            if mudou_timer {
                notificar_scheduler(&self.workspace);
            }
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

    #[test]
    fn alvo_vigia_reconhece_urls_github_actions_e_ignora_outras() {
        assert_eq!(
            AlvoVigia::de_url("https://github.com/dunebuddy/atelier/actions/runs/1234567890"),
            Some(AlvoVigia::GitHubActionsRun {
                owner: "dunebuddy".into(),
                repo: "atelier".into(),
                run_id: 1234567890,
            })
        );
        assert_eq!(
            AlvoVigia::de_url("https://github.com/dunebuddy/atelier/actions/runs/98765/job/555444?pr=12#step:4:1"),
            Some(AlvoVigia::GitHubActionsRun {
                owner: "dunebuddy".into(),
                repo: "atelier".into(),
                run_id: 98765,
            })
        );
        assert_eq!(
            AlvoVigia::de_url("https://www.github.com/org-1/my.repo_2/actions/runs/42/"),
            Some(AlvoVigia::GitHubActionsRun {
                owner: "org-1".into(),
                repo: "my.repo_2".into(),
                run_id: 42,
            })
        );
        // URLs que não são runs do GitHub Actions -> None (espera segue manual)
        assert_eq!(AlvoVigia::de_url("https://github.com/dunebuddy/atelier/issues/123"), None);
        assert_eq!(AlvoVigia::de_url("https://github.com/dunebuddy/atelier/actions/workflows/ci.yml"), None);
        assert_eq!(AlvoVigia::de_url("https://github.com/dunebuddy/atelier/actions/runs/abc"), None);
        assert_eq!(AlvoVigia::de_url("https://gitlab.com/org/repo/actions/runs/123"), None);
        assert_eq!(AlvoVigia::de_url("https://exemplo.test/build/1"), None);
    }

    #[test]
    fn mapeia_conclusao_do_github_actions() {
        assert_eq!(mapear_conclusao(Some("success")), "ok");
        assert_eq!(mapear_conclusao(Some("SUCCESS")), "ok");
        assert_eq!(mapear_conclusao(Some("failure")), "falhou");
        assert_eq!(mapear_conclusao(Some("cancelled")), "falhou");
        assert_eq!(mapear_conclusao(Some("timed_out")), "falhou");
        assert_eq!(mapear_conclusao(Some("action_required")), "falhou");
        assert_eq!(mapear_conclusao(None), "falhou");
    }

    #[tokio::test]
    async fn log_da_espera_concluida_fica_apenas_na_fila_interna() {
        let (mut ator, _) = super::super::testes_issue_135::ator_de_teste(json!({
            "esperas": [{ "id": 1, "o_que": "CI da release", "fim": null }]
        }));
        ator.q(|q| q.trabalhando = true);

        ator.concluir_espera(1, "falhou".into(), "log bruto do CI".into(), None, None, None).await;

        ator.q(|q| {
            assert_eq!(q.linha.estado["esperas"][0]["fim"], "falhou");
            assert_eq!(q.fila.len(), 1);
            let interna = &q.fila[0];
            assert!(interna["texto"].as_str().unwrap().contains("log bruto do CI"));
            assert_eq!(interna["oculto"], true);
            assert!(interna["retorno"].is_null());
            assert_eq!(q.resumo()["fila"], json!([]));
            assert!(q.eventos.is_empty());
        });
    }

    #[test]
    fn espera_concluida_e_idempotente_e_registra_vigia() {
        let (mut l, mut n) = (vec![], 0);
        let (msg, acao) = anotar_com_acao(
            &mut l,
            &mut n,
            &json!({
                "o_que": "CI da release",
                "link": "https://github.com/dunebuddy/atelier/actions/runs/777",
                "tipico_min": 10
            }),
            h("10:00"),
        )
        .unwrap();
        assert!(msg.contains("vigiando"));
        assert!(matches!(acao, AcaoAnotar::IniciarVigia { id: 1, .. }));
        assert_eq!(l[0]["vigiado"], json!(true));

        // progresso ao vivo
        assert!(aplicar_atualizacao(&mut l, 1, Some(true), Some("in_progress"), Some("Rodando · 2/3 jobs")));
        assert_eq!(l[0]["status_externo"], json!("in_progress"));
        assert_eq!(l[0]["detalhe"], json!("Rodando · 2/3 jobs"));

        // primeira conclusão: aplica e retorna dados para acordar o agente
        let primeira = aplicar_conclusao(
            &mut l,
            1,
            "ok",
            Some("completed"),
            Some("success"),
            Some("Concluído · 3/3 jobs"),
            h("10:08"),
        );
        assert_eq!(
            primeira,
            Some(("CI da release".into(), Some("https://github.com/dunebuddy/atelier/actions/runs/777".into())))
        );
        assert_eq!(l[0]["fim"], json!("ok"));
        assert_eq!(l[0]["vigiado"], json!(false));

        // segunda conclusão repetida: idempotente -> None (não acorda de novo!)
        let segunda = aplicar_conclusao(
            &mut l,
            1,
            "falhou",
            Some("completed"),
            Some("failure"),
            Some("Falhou"),
            h("10:09"),
        );
        assert_eq!(segunda, None);
        assert_eq!(l[0]["fim"], json!("ok"), "não sobrescreve resultado já encerrado");
        assert!(!aplicar_atualizacao(&mut l, 1, Some(true), Some("in_progress"), Some("x")));
    }

    #[test]
    fn recortar_log_falha_respeita_linhas_e_bytes_utf8() {
        let grande = (1..=60).map(|i| format!("linha {i} — ação falhou")).collect::<Vec<_>>().join("\n");
        let r = recortar_log_falha(&grande, 10, 3072);
        assert_eq!(r.lines().count(), 10);
        assert!(r.contains("linha 60"));
        assert!(!r.contains("linha 50"));

        let r_curto = recortar_log_falha(&grande, 40, 80);
        assert!(r_curto.len() <= 90);
        assert!(r_curto.starts_with('…'));
    }

    #[test]
    fn timer_validacoes_de_limites_e_espelho_visual() {
        let (mut l, mut n) = (vec![], 0);
        let t0 = h("10:00");

        // Mutuamente exclusivos
        assert!(anotar_com_acao(&mut l, &mut n, &json!({
            "o_que": "Ambos", "acordar_em_seg": 30, "acordar_em_min": 1
        }), t0).unwrap_err().contains("apenas um"));

        // Limites acordar_em_seg: 10..=86400
        assert!(anotar_com_acao(&mut l, &mut n, &json!({ "o_que": "Curto", "acordar_em_seg": 9 }), t0).is_err());
        assert!(anotar_com_acao(&mut l, &mut n, &json!({ "o_que": "Longo", "acordar_em_seg": 86_401 }), t0).is_err());

        // Limites acordar_em_min: 10/60..=1440
        assert!(anotar_com_acao(&mut l, &mut n, &json!({ "o_que": "Curto min", "acordar_em_min": 0.1 }), t0).is_err());
        assert!(anotar_com_acao(&mut l, &mut n, &json!({ "o_que": "Longo min", "acordar_em_min": 1441 }), t0).is_err());

        // Limites max_vezes: 1..=12 (recusa > 12 para impedir loop infinito)
        assert!(anotar_com_acao(&mut l, &mut n, &json!({
            "o_que": "Loop", "acordar_em_min": 5, "repetir_cada_min": 5, "max_vezes": 13
        }), t0).unwrap_err().contains("12"));
        assert!(anotar_com_acao(&mut l, &mut n, &json!({
            "o_que": "Zero", "acordar_em_min": 5, "max_vezes": 0
        }), t0).is_err());

        // repetir_cada_min mínimo 1 min
        assert!(anotar_com_acao(&mut l, &mut n, &json!({
            "o_que": "Rep curto", "acordar_em_min": 2, "repetir_cada_min": 0.5, "max_vezes": 3
        }), t0).is_err());

        // Registro válido no limite inferior (10s) e mensagem padrão = o_que
        let (msg1, acao1) = anotar_com_acao(&mut l, &mut n, &json!({
            "o_que": "Checar build", "acordar_em_seg": 10
        }), t0).unwrap();
        assert!(msg1.contains("Timer 1 agendado"));
        match acao1 {
            AcaoAnotar::IniciarTimer { id, motivo, mensagem, disparar_em, repetir_cada_seg, max_vezes, .. } => {
                assert_eq!(id, 1);
                assert_eq!(motivo, "Checar build");
                assert_eq!(mensagem, "Checar build");
                assert_eq!(disparar_em, t0.timestamp_millis() + 10_000);
                assert_eq!(repetir_cada_seg, 0);
                assert_eq!(max_vezes, 1);
            }
            _ => panic!("esperava IniciarTimer"),
        }
        assert_eq!(l[0]["tipo"], json!("timer"));
        assert_eq!(l[0]["vence_em"], json!(t0.timestamp_millis() + 10_000));
        assert_eq!(l[0]["vez"], json!(1));
        assert_eq!(l[0]["max_vezes"], json!(1));

        // Registro válido no limite superior (24h = 1440 min) e repetição 1..=12
        let (_, acao2) = anotar_com_acao(&mut l, &mut n, &json!({
            "o_que": "Checar janela longa",
            "mensagem": "Conferir status final",
            "acordar_em_min": 1440,
            "repetir_cada_min": 10,
            "max_vezes": 12
        }), t0).unwrap();
        match acao2 {
            AcaoAnotar::IniciarTimer { id, mensagem, disparar_em, repetir_cada_seg, max_vezes, .. } => {
                assert_eq!(id, 2);
                assert_eq!(mensagem, "Conferir status final");
                assert_eq!(disparar_em, t0.timestamp_millis() + 86_400_000);
                assert_eq!(repetir_cada_seg, 600);
                assert_eq!(max_vezes, 12);
            }
            _ => panic!("esperava IniciarTimer"),
        }
        // vencer() não pode matar prematuramente um timer de 24h após 3h
        assert!(!vencer(&mut l, h("13:00")) || l.iter().any(|e| e["id"] == 2 && e["fim"].is_null()));
        assert!(l.iter().find(|e| e["id"] == 2).unwrap()["fim"].is_null());
    }

    #[test]
    fn esperando_permitido_fora_do_modo_orquestrar_e_recusado_em_tarefa_filha() {
        // Conversa raiz SEM orquestrar = true -> permitido!
        let (mut ator_raiz, cid) = super::super::testes_issue_135::ator_de_teste(json!({}));
        let res = ator_raiz
            .esperando(&json!({
                "o_que": "Esperar deploy",
                "acordar_em_min": 2,
                "mensagem": "Verificar logs do deploy"
            }))
            .unwrap();
        assert!(res.as_str().unwrap().contains("Timer 1 agendado"));
        let timer = proximo_timer_ativo_db(&ator_raiz.conn).unwrap().unwrap();
        assert_eq!(timer.conversa_id, cid);
        assert_eq!(timer.espera_id, 1);
        assert_eq!(timer.mensagem, "Verificar logs do deploy");

        // Cancelamento via acao: "cancelar"
        let res_canc = ator_raiz
            .esperando(&json!({ "id": 1, "acao": "cancelar" }))
            .unwrap();
        assert!(res_canc.as_str().unwrap().contains("cancelada"));
        assert!(proximo_timer_ativo_db(&ator_raiz.conn).unwrap().is_none());
        ator_raiz.q(|q| {
            assert_eq!(q.linha.estado["esperas"][0]["fim"], json!("cancelado"));
        });

        // Tarefa filha (pai_id = Some) -> recusado!
        let (mut ator_filha, _) = super::super::testes_issue_135::ator_de_teste(json!({}));
        ator_filha.q(|q| q.linha.pai_id = Some(cid));
        let err = ator_filha
            .esperando(&json!({ "o_que": "Não pode", "acordar_em_seg": 30 }))
            .unwrap_err();
        assert!(err.contains("conversa principal"));
    }

    #[test]
    fn timer_repeticao_vez_1_de_3_ate_disparado() {
        let conn = db::abrir_em_memoria();
        let t0 = h("10:00");
        let t0_ms = t0.timestamp_millis();
        let vence_1 = t0_ms + 60_000;
        let estado_inicial = json!({
            "esperas": [{
                "id": 1,
                "o_que": "Verificar pipeline",
                "desde": escrita(t0),
                "fim": null,
                "terminou_em": null,
                "tipo": "timer",
                "vence_em": vence_1,
                "vez": 1,
                "max_vezes": 3
            }],
            "esperas_n": 1
        });
        let cid = banco::criar(&conn, None, "claude", None, "Teste repetição", &estado_inicial).unwrap();
        criar_timer_db(&conn, cid, 1, "Verificar pipeline", "Checar status", vence_1, 60, 3, "2026-12-17T10:00:00-03:00").unwrap();

        // 1/3 -> reagenda para 2/3
        let r1 = proximo_timer_ativo_db(&conn).unwrap().unwrap();
        assert_eq!(r1.vez_atual, 1);
        let d1 = processar_vencimento_timer_db(&conn, &r1, vence_1 + 1000, h("10:01")).unwrap();
        let vence_2 = match d1 {
            DecisaoTimer::Disparar { vez_disparada, max_vezes, nota_atraso, proximo: ProximoPassoTimer::Reagendado { nova_vez, novo_disparar_em }, .. } => {
                assert_eq!((vez_disparada, max_vezes, nova_vez), (1, 3, 2));
                assert!(nota_atraso.is_none());
                novo_disparar_em
            }
            outro => panic!("esperava Reagendado 2/3, veio {outro:?}"),
        };
        let linha1 = banco::ler(&conn, cid).unwrap();
        assert!(linha1.estado["esperas"][0]["fim"].is_null());
        assert_eq!(linha1.estado["esperas"][0]["vez"], json!(2));
        assert_eq!(linha1.estado["esperas"][0]["vence_em"], json!(vence_2));

        // 2/3 -> reagenda para 3/3
        let r2 = proximo_timer_ativo_db(&conn).unwrap().unwrap();
        assert_eq!(r2.vez_atual, 2);
        let d2 = processar_vencimento_timer_db(&conn, &r2, vence_2 + 500, h("10:02")).unwrap();
        let vence_3 = match d2 {
            DecisaoTimer::Disparar { vez_disparada, proximo: ProximoPassoTimer::Reagendado { nova_vez, novo_disparar_em }, .. } => {
                assert_eq!((vez_disparada, nova_vez), (2, 3));
                novo_disparar_em
            }
            outro => panic!("esperava Reagendado 3/3, veio {outro:?}"),
        };

        // 3/3 -> disparado definitivamente
        let r3 = proximo_timer_ativo_db(&conn).unwrap().unwrap();
        assert_eq!(r3.vez_atual, 3);
        let d3 = processar_vencimento_timer_db(&conn, &r3, vence_3 + 500, h("10:03")).unwrap();
        match d3 {
            DecisaoTimer::Disparar { vez_disparada, max_vezes, proximo: ProximoPassoTimer::Disparado, .. } => {
                assert_eq!((vez_disparada, max_vezes), (3, 3));
            }
            outro => panic!("esperava Disparado final, veio {outro:?}"),
        }
        assert!(proximo_timer_ativo_db(&conn).unwrap().is_none(), "não deve sobrar timer ativo");
        let linha3 = banco::ler(&conn, cid).unwrap();
        assert_eq!(linha3.estado["esperas"][0]["fim"], json!("ok"));
    }

    #[test]
    fn timer_janela_de_tolerancia_15_min_dispara_com_nota_ou_expira_sem_acordar() {
        let conn = db::abrir_em_memoria();
        let t0 = h("10:00");
        let vence_a = t0.timestamp_millis() + 60_000;
        let vence_b = t0.timestamp_millis() + 60_000;

        // Caso A: atraso de 5 min (<= 15 min) -> dispara com nota de atraso
        let cid_a = banco::criar(&conn, None, "claude", None, "Atraso leve", &json!({
            "esperas": [{ "id": 1, "o_que": "Deploy", "desde": escrita(t0), "fim": null, "tipo": "timer", "vence_em": vence_a, "vez": 1, "max_vezes": 1 }]
        })).unwrap();
        criar_timer_db(&conn, cid_a, 1, "Deploy", "Verificar deploy", vence_a, 0, 1, "2026-12-17T10:00:00-03:00").unwrap();
        let ta = proximo_timer_ativo_db(&conn).unwrap().unwrap();
        let dec_a = processar_vencimento_timer_db(&conn, &ta, vence_a + 5 * 60 * 1000, h("10:06")).unwrap();
        match dec_a {
            DecisaoTimer::Disparar { nota_atraso, proximo: ProximoPassoTimer::Disparado, .. } => {
                let nota = nota_atraso.expect("deve incluir nota de atraso >= 60s");
                assert!(nota.contains("atrasado 5 min porque o atelier estava fechado"), "nota: {nota}");
            }
            outro => panic!("esperava Disparar com nota, veio {outro:?}"),
        }
        assert_eq!(banco::ler(&conn, cid_a).unwrap().estado["esperas"][0]["fim"], json!("ok"));

        // Caso B: atraso de 16 min (> 15 min) -> expira como sem_noticia SEM acordar
        let cid_b = banco::criar(&conn, None, "claude", None, "Atraso grande", &json!({
            "esperas": [{ "id": 1, "o_que": "Expirado", "desde": escrita(t0), "fim": null, "tipo": "timer", "vence_em": vence_b, "vez": 1, "max_vezes": 1 }]
        })).unwrap();
        let tid_b = criar_timer_db(&conn, cid_b, 1, "Expirado", "Não deve acordar", vence_b, 0, 1, "2026-12-17T10:00:00-03:00").unwrap();
        let tb = proximo_timer_ativo_db(&conn).unwrap().unwrap();
        let dec_b = processar_vencimento_timer_db(&conn, &tb, vence_b + 16 * 60 * 1000, h("10:17")).unwrap();
        assert_eq!(dec_b, DecisaoTimer::Expirado);
        let estado_db: String = conn
            .query_row("SELECT estado FROM conversa_timers WHERE id = ?1", [tid_b], |r| r.get(0))
            .unwrap();
        assert_eq!(estado_db, "expirado");
        assert_eq!(banco::ler(&conn, cid_b).unwrap().estado["esperas"][0]["fim"], json!("sem_noticia"));

        // Caso C: conversa aposentada ou arquivada -> cancela e não acorda
        let cid_c = banco::criar(&conn, None, "claude", None, "Aposentada", &json!({
            "esperas": [{ "id": 1, "o_que": "Ignorar", "desde": escrita(t0), "fim": null, "tipo": "timer", "vence_em": vence_b, "vez": 1, "max_vezes": 1 }]
        })).unwrap();
        conn.execute("UPDATE conversas SET aposentada_em = '2026-12-17T10:00:30-03:00' WHERE id = ?1", [cid_c]).unwrap();
        let tid_c = criar_timer_db(&conn, cid_c, 1, "Ignorar", "Msg", vence_b, 0, 1, "2026-12-17T10:00:00-03:00").unwrap();
        let tc = proximo_timer_ativo_db(&conn).unwrap().unwrap();
        assert_eq!(processar_vencimento_timer_db(&conn, &tc, vence_b + 1000, h("10:01")).unwrap(), DecisaoTimer::IgnoradoCancelado);
        let estado_c: String = conn
            .query_row("SELECT estado FROM conversa_timers WHERE id = ?1", [tid_c], |r| r.get(0))
            .unwrap();
        assert_eq!(estado_c, "cancelado");
    }

    #[tokio::test]
    async fn processar_timer_vencido_enfileira_e_cancelar_pela_tela_e_tudo_da_conversa() {
        // 1. Testar processar_timer_vencido com ator ocupado (enfileira oculto + so_agente e atualiza estado)
        let t0 = h("10:00");
        let vence = t0.timestamp_millis() + 60_000;
        let (mut ator, cid) = super::super::testes_issue_135::ator_de_teste(json!({
            "esperas": [{
                "id": 1, "o_que": "Build", "desde": escrita(t0), "fim": null,
                "tipo": "timer", "vence_em": vence, "vez": 1, "max_vezes": 2
            }]
        }));
        ator.q(|q| q.trabalhando = true);
        ator.processar_timer_vencido(
            1,
            "Build".into(),
            "Conferir artefatos".into(),
            Some("(atrasado 2 min porque o atelier estava fechado)".into()),
            1,
            2,
            Some((2, vence + 60_000)),
        )
        .await;
        ator.q(|q| {
            assert!(q.linha.estado["esperas"][0]["fim"].is_null());
            assert_eq!(q.linha.estado["esperas"][0]["vez"], json!(2));
            assert_eq!(q.fila.len(), 1);
            let txt = q.fila[0]["texto"].as_str().unwrap();
            assert!(txt.contains("Conferir artefatos"));
            assert!(txt.contains("atrasado 2 min"));
            assert_eq!(q.fila[0]["so_agente"], json!(true));
        });

        // 2. Testar cancelar_espera_pela_tela
        criar_timer_db(&ator.conn, cid, 1, "Build", "Msg", vence + 60_000, 60, 2, "2026-12-17T10:00:00-03:00").unwrap();
        ator.cancelar_espera_pela_tela(1).unwrap();
        assert!(proximo_timer_ativo_db(&ator.conn).unwrap().is_none());
        ator.q(|q| assert_eq!(q.linha.estado["esperas"][0]["fim"], json!("cancelado")));

        // 3. Testar cancelar_tudo_da_conversa num workspace em disco temporário
        let dir = std::env::temp_dir().join(format!("atelier-wt4-timer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = dir.to_string_lossy().to_string();
        let db_path = crate::workspace::banco_da(&ws);
        let dev = crate::sync::DeviceLocal::para_teste("dev-wt4-cancelar", "linux");
        let conn = db::abrir_com_device(&db_path, &dev).unwrap();
        let cid_disk = banco::criar(&conn, None, "claude", None, "Cancelar tudo", &json!({})).unwrap();
        criar_timer_db(&conn, cid_disk, 1, "A", "A", vence, 0, 1, "2026-12-17T10:00:00-03:00").unwrap();
        criar_timer_db(&conn, cid_disk, 2, "B", "B", vence + 5000, 0, 1, "2026-12-17T10:00:00-03:00").unwrap();
        assert!(proximo_timer_ativo_db(&conn).unwrap().is_some());
        drop(conn);

        cancelar_tudo_da_conversa(&ws, cid_disk);

        let conn2 = db::abrir_com_device(&db_path, &dev).unwrap();
        assert!(proximo_timer_ativo_db(&conn2).unwrap().is_none(), "todos os timers da conversa devem ser cancelados");
        drop(conn2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn corrida_cancelamento_timer_unico_e_recorrente_nao_ressuscita_nem_acorda() {
        let t0 = h("10:00");
        let vence = t0.timestamp_millis() + 60_000;
        let (mut ator, cid) = super::super::testes_issue_135::ator_de_teste(json!({
            "esperas": [
                {
                    "id": 1, "o_que": "Timer único", "desde": escrita(t0), "fim": null,
                    "tipo": "timer", "vence_em": vence, "vez": 1, "max_vezes": 1
                },
                {
                    "id": 2, "o_que": "Timer recorrente", "desde": escrita(t0), "fim": null,
                    "tipo": "timer", "vence_em": vence, "vez": 1, "max_vezes": 3
                }
            ],
            "esperas_n": 2
        }));
        criar_timer_db(&ator.conn, cid, 1, "Timer único", "Msg único", vence, 0, 1, "2026-12-17T10:00:00-03:00").unwrap();
        criar_timer_db(&ator.conn, cid, 2, "Timer recorrente", "Msg recorrente", vence, 60, 3, "2026-12-17T10:00:00-03:00").unwrap();

        // Marca ocupado para verificar facilmente que NADA entra na fila nem grava eventos
        ator.q(|q| q.trabalhando = true);
        let evs_antes = ator.q(|q| q.eventos.len());

        // Cancela ambos antes de `processar_timer_vencido` rodar
        ator.cancelar_espera_pela_tela(1).unwrap();
        ator.cancelar_espera_pela_tela(2).unwrap();

        // Caso 1: timer único cancelado -> processar_timer_vencido não ressuscita nem acorda
        ator.processar_timer_vencido(
            1,
            "Timer único".into(),
            "Msg único".into(),
            None,
            1,
            1,
            None,
        )
        .await;

        // Caso 2: timer recorrente cancelado -> processar_timer_vencido não ressuscita `fim = null` nem acorda
        ator.processar_timer_vencido(
            2,
            "Timer recorrente".into(),
            "Msg recorrente".into(),
            None,
            1,
            3,
            Some((2, vence + 60_000)),
        )
        .await;

        // Mesmo se a linha em `conversa_timers` já tivesse sido marcada `'disparado'` antes do cancelamento:
        ator.conn
            .execute(
                "UPDATE conversa_timers SET estado = 'disparado' WHERE conversa_id = ?1 AND espera_id = 1",
                [cid],
            )
            .unwrap();
        ator.processar_timer_vencido(
            1,
            "Timer único".into(),
            "Msg único".into(),
            None,
            1,
            1,
            None,
        )
        .await;

        ator.q(|q| {
            assert_eq!(q.linha.estado["esperas"][0]["fim"], json!("cancelado"));
            assert_eq!(q.linha.estado["esperas"][1]["fim"], json!("cancelado"));
            assert_eq!(q.linha.estado["esperas"][1]["vez"], json!(1));
            assert!(q.fila.is_empty(), "corrida de cancelamento não pode acordar/enfileirar o agente");
            assert_eq!(q.eventos.len(), evs_antes, "corrida de cancelamento não pode gravar eventos");
        });
    }
}
