//! As esperas do orquestrador: o que ele aguarda de fora (um build no GitHub, instaladores, um comando demorado), para o
//! Paulo ver no card Orquestração. Ficam no estado da conversa (`estado.esperas`), no máximo `MAXIMO`, e nenhuma para
//! sempre: a esquecida vira "sem notícia" e depois sai.
//!
//! Quando o `link` casa com um [`AlvoVigia`] conhecido (hoje, runs do GitHub Actions `/actions/runs/<id>`), uma task
//! Tokio desacoplada do `Ator` acompanha o status em segundo plano via `gh api`, atualiza a UI ao vivo e acorda o
//! orquestrador uma única vez ao concluir.

use crate::db;
use super::{agentes, banco, chave, conexao, obter, viva_se_houver, Ator, Cmd};
use chrono::{DateTime, Duration, FixedOffset, Local};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration as StdDuration;

const MAXIMO: usize = 10;
/// Sem o fim, vira "sem notícia" depois disto, em minutos (o dobro do tempo típico, se for mais).
const PRAZO: i64 = 2 * 60;
const PRAZO_MAXIMO: i64 = 24 * 60;
/// Quanto cada fim fica na tela, em minutos.
const RESULTADO: i64 = 10;
const SEM_NOTICIA: i64 = 30;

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
                if !c.eq_ignore_ascii_case("success") && !c.eq_ignore_ascii_case("skipped") && !c.eq_ignore_ascii_case("neutral") {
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

/// Vence as esquecidas e tira as que já ficaram o bastante na tela. Devolve se mudou.
fn vencer(l: &mut Vec<Value>, agora: DateTime<FixedOffset>) -> bool {
    let mut mudou = false;
    for e in l.iter_mut().filter(|e| e["fim"].is_null()) {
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

enum AcaoAnotar {
    Manual,
    IniciarVigia { id: u64, o_que: String, link: String, alvo: AlvoVigia },
    CancelarVigia { id: u64 },
}

/// Uma chamada de `esperando`: sem `id`, registra; com `id` e `fim`, encerra. `n`: o último número dado.
fn anotar_com_acao(l: &mut Vec<Value>, n: &mut u64, a: &Value, agora: DateTime<FixedOffset>) -> Result<(String, AcaoAnotar), String> {
    let texto = |k: &str, max: usize| a[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(max).collect::<String>());
    let fim = texto("fim", 20);
    if let Some(id) = a["id"].as_u64() {
        let fim = fim.filter(|f| f == "ok" || f == "falhou").ok_or("informe `fim`: ok ou falhou")?;
        let e = l.iter_mut().find(|e| e["id"] == id).ok_or(format!("não há espera {id} (ela já saiu da tela)"))?;
        e["fim"] = json!(fim);
        e["terminou_em"] = escrita(agora);
        if e.get("vigiado").is_some() {
            e["vigiado"] = json!(false);
        }
        return Ok((format!("Espera {id} encerrada ({fim})."), AcaoAnotar::CancelarVigia { id }));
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
    let alvo = link.as_deref().and_then(AlvoVigia::de_url);
    let mut item = json!({
        "id": *n,
        "o_que": o_que,
        "link": link,
        "tipico_min": tipico,
        "desde": escrita(agora),
        "fim": null,
        "terminou_em": null
    });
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
        return Ok((msg, AcaoAnotar::IniciarVigia { id: *n, o_que, link: link_str, alvo }));
    }
    l.push(item);
    Ok((
        format!("Espera {n} na tela do Paulo. Quando souber o resultado, encerre com `esperando` {{ \"id\": {n}, \"fim\": \"ok\" ou \"falhou\" }}.", n = *n),
        AcaoAnotar::Manual,
    ))
}

#[cfg(test)]
fn anotar(l: &mut Vec<Value>, n: &mut u64, a: &Value, agora: DateTime<FixedOffset>) -> Result<String, String> {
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
/// Se a espera não existir ou já tiver `fim` preenchido, retorna `None` (não acorda o orquestrador novamente).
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

/// Inicia (idempotente) o vigia Tokio desacoplado do `Ator` para `(bancada, conversa_id, espera_id)`.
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
        conexao(&banc).ok().and_then(|c| db::contexto_sync(&c).ok()).map(|(d, _)| d.device_id).unwrap_or_default()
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
        let (r, acao) = anotar_com_acao(&mut l, &mut n, a, agora)?;
        self.mudar_linha(|x| {
            x.estado["esperas"] = json!(l);
            x.estado["esperas_n"] = json!(n);
        });
        match acao {
            AcaoAnotar::IniciarVigia { id, o_que, link, alvo } => {
                if self.verificar_mandatario_local().is_ok() {
                    iniciar_vigia(&self.workspace, self.id, id, o_que, link, alvo);
                }
            }
            AcaoAnotar::CancelarVigia { id } => {
                cancelar_vigia(&self.workspace, self.id, id);
            }
            AcaoAnotar::Manual => {}
        }
        Ok(json!(r))
    }

    /// Retoma vigias de esperas abertas com `AlvoVigia` quando o `Ator` sobe (idempotente em `VIGIAS`).
    pub(super) fn retomar_esperas_vigiadas(&self) {
        if self.pai.is_some() || self.verificar_mandatario_local().is_err() {
            return;
        }
        let Some(l) = self.q(|q| q.linha.estado["esperas"].as_array().cloned()) else { return };
        for e in l {
            if !e["fim"].is_null() || e["vigiado"] == false {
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

    /// Encerra uma espera concluída pelo vigia e acorda o orquestrador 1 única vez (idempotente).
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
            for id in abertas_antes {
                let ainda_aberta = l.iter().any(|e| e["id"] == id && e["fim"].is_null());
                if !ainda_aberta {
                    cancelar_vigia(&self.workspace, self.id, id);
                }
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

        // primeira conclusão: aplica e retorna dados para acordar o orquestrador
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
}
