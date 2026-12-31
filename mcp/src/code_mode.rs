//! Code Mode: a ferramenta `executar` roda um script JavaScript (ES2023, QuickJS via `rquickjs`) num sandbox
//! efêmero, com o objeto global `atelier` cujas funções chamam as mesmas ferramentas do servidor clássico.
//!
//! Blindagem:
//! - Uma VM nova por execução (`Runtime` + `Context`), destruída no fim: nada passa de uma execução para outra.
//! - Só os builtins puros do ECMAScript: sem `std`/`os` do quickjs-libc, sem loader de módulos (`import` falha), sem
//!   `require`, `process`, `fs`, rede. `eval` e `Function` ficam `undefined`, e o `constructor` dos protótipos de
//!   função (normal, async, generator) vira uma função que lança erro.
//! - Tetos: memória (`set_memory_limit`), pilha (`set_max_stack_size`), tempo de JavaScript (`set_interrupt_handler`),
//!   tempo de parede total (contando as operações do atelier), número de operações (`em_lote` e `mapa` `aplicar`
//!   contam cada item da lista) e tamanho da saída, em bytes, também nos caminhos de erro.
//! - Allowlist explícita: só os nomes de [`crate::api_doc::OPERACOES`]; `segredo`/`segredos` nunca entram.
//! - `console.log` vai para o retorno, nunca para o `stdout` (que é o protocolo JSON-RPC do MCP).

use rquickjs::context::intrinsic;
use rquickjs::function::Opt;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Exception, Function, Object, Promise, Runtime, Value as JsValue};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Quem executa de verdade cada `atelier.<nome>(args)`: o dispatcher de ferramentas do servidor.
pub(crate) type Despachar = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

/// Os tetos de uma execução.
#[derive(Clone, Debug)]
pub(crate) struct Limites {
    pub memoria: usize,
    pub pilha: usize,
    /// Tempo de JavaScript (o que se passa dentro das operações do atelier não conta).
    pub tempo: Duration,
    /// Teto absoluto de tempo de parede da execução inteira, operações do atelier incluídas.
    pub tempo_total: Duration,
    pub max_ops: usize,
    /// Tamanho máximo do JSON devolvido (bytes).
    pub max_saida: usize,
}

impl Default for Limites {
    fn default() -> Self {
        Limites {
            memoria: 32 * 1024 * 1024,
            pilha: 1024 * 1024,
            tempo: Duration::from_millis(5_000),
            tempo_total: Duration::from_secs(60),
            max_ops: 200,
            max_saida: 256 * 1024,
        }
    }
}

/// Pilha da thread que hospeda a VM: folgada em relação ao teto de pilha do JS (no Windows a thread principal só tem
/// 1 MiB, e o QuickJS precisa de espaço para o próprio Rust/C além do que o script usa).
const PILHA_DA_THREAD: usize = 16 * 1024 * 1024;
const MAX_LINHAS_CONSOLE: usize = 200;
const MAX_CHARS_LINHA: usize = 1_000;
/// Uma linha de console também tem teto em bytes (UTF-8 multibyte passaria de 1 000 caracteres = 4 000 bytes).
const MAX_BYTES_LINHA: usize = 1_000;
const MAX_CHARS_LOG: usize = 160;
const MAX_BYTES_LOG: usize = 480;
/// Teto, em bytes, da mensagem de um erro do script (um `throw` de megabytes não volta inteiro).
const MAX_BYTES_ERRO: usize = 8 * 1024;

#[derive(Default)]
struct Estado {
    ops: usize,
    log: Vec<String>,
    console: Vec<String>,
    console_cortado: bool,
}

/// Prelúdio rodado antes do script: monta `console`, esconde `eval`/`Function` e congela `atelier`.
const PRELUDIO: &str = r#"(() => {
  "use strict";
  const enviar = globalThis.__console;
  delete globalThis.__console;
  const fmt = (v) => {
    if (typeof v === "string") return v;
    try { const j = JSON.stringify(v); return j === undefined ? String(v) : j; } catch (_) { return String(v); }
  };
  const linha = (prefixo) => (...a) => { enviar(prefixo + a.map(fmt).join(" ")); };
  const console = Object.freeze({ log: linha(""), info: linha(""), debug: linha(""), warn: linha("[aviso] "), error: linha("[erro] ") });
  Object.defineProperty(globalThis, "console", { value: console, writable: false, configurable: false, enumerable: false });
  const bloqueado = function () { throw new EvalError("Function/eval estão desabilitados no sandbox do atelier"); };
  const protos = [
    Object.getPrototypeOf(function () {}),
    Object.getPrototypeOf(async function () {}),
    Object.getPrototypeOf(function* () {}),
    Object.getPrototypeOf(async function* () {}),
  ];
  for (const p of protos) {
    Object.defineProperty(p, "constructor", { value: bloqueado, writable: false, configurable: false, enumerable: false });
  }
  for (const nome of ["eval", "Function"]) {
    Object.defineProperty(globalThis, nome, { value: undefined, writable: false, configurable: false, enumerable: false });
  }
  Object.freeze(globalThis.atelier);
  Object.defineProperty(globalThis, "atelier", { writable: false, configurable: false });
})();"#;

/// Executa `codigo` no sandbox. `Ok` traz `{ resultado, operacoes, log, ms }` (mais `console` se houve); `Err`, a
/// mensagem do erro seguida do que já tinha sido feito (as operações não se desfazem).
pub(crate) fn executar(codigo: &str, permitidas: &[&'static str], despachar: Despachar, lim: Limites) -> Result<Value, String> {
    let codigo = codigo.to_string();
    let permitidas: Vec<&'static str> = permitidas.to_vec();
    let h = std::thread::Builder::new()
        .name("atelier-code-mode".into())
        .stack_size(PILHA_DA_THREAD)
        .spawn(move || executar_na_thread(&codigo, &permitidas, despachar, &lim))
        .map_err(|e| format!("não consegui abrir a thread do sandbox: {e}"))?;
    h.join().map_err(|_| "o sandbox JavaScript caiu (pânico interno)".to_string())?
}

fn executar_na_thread(codigo: &str, permitidas: &[&'static str], despachar: Despachar, lim: &Limites) -> Result<Value, String> {
    let inicio = Instant::now();
    let rt = Runtime::new().map_err(|e| format!("não consegui criar a VM JavaScript: {e}"))?;
    rt.set_memory_limit(lim.memoria);
    rt.set_max_stack_size(lim.pilha);
    let estourou = Arc::new(AtomicBool::new(false));
    let estourou_total = Arc::new(AtomicBool::new(false));
    // o teto de tempo é do JavaScript: o tempo gasto dentro das operações do atelier (SQLite, API do app) não conta;
    // o teto total (de parede) conta tudo, para que operações lentas não segurem a execução para sempre
    let em_host = Arc::new(AtomicU64::new(0));
    {
        let estourou = estourou.clone();
        let estourou_total = estourou_total.clone();
        let em_host = em_host.clone();
        let tempo = lim.tempo;
        let tempo_total = lim.tempo_total;
        rt.set_interrupt_handler(Some(Box::new(move || {
            if inicio.elapsed() > tempo_total {
                estourou_total.store(true, Ordering::Relaxed);
                true
            } else if inicio.elapsed().saturating_sub(Duration::from_nanos(em_host.load(Ordering::Relaxed))) > tempo {
                estourou.store(true, Ordering::Relaxed);
                true
            } else {
                false
            }
        })));
    }
    // só builtins puros: sem Performance/DOMException; `Eval` fica porque é o que deixa o host compilar o script
    // (o `eval` e o `Function` do JS são removidos no prelúdio)
    type Intrinsecos = (
        intrinsic::Date,
        intrinsic::Eval,
        intrinsic::RegExpCompiler,
        intrinsic::RegExp,
        intrinsic::Json,
        intrinsic::Proxy,
        intrinsic::MapSet,
        intrinsic::TypedArrays,
        intrinsic::Promise,
        intrinsic::WeakRef,
    );
    let ctx = Context::custom::<Intrinsecos>(&rt).map_err(|e| format!("não consegui criar o contexto JavaScript: {e}"))?;
    let estado = Rc::new(RefCell::new(Estado::default()));
    let relogio = Relogio { inicio, em_host: em_host.clone(), estourou_total: estourou_total.clone() };
    let saida: Result<Value, String> = ctx.with(|ctx| rodar(&ctx, codigo, permitidas, despachar, lim, estado.clone(), relogio));
    drop(ctx);
    drop(rt);

    let ms = inicio.elapsed().as_millis() as u64;
    let est = estado.borrow();
    let mut console = est.console.clone();
    if est.console_cortado {
        console.push(format!("[console cortado: só as primeiras {MAX_LINHAS_CONSOLE} linhas]"));
    }
    let resumo = |v: &mut Value| {
        v["operacoes"] = json!(est.ops);
        v["log"] = json!(est.log);
        v["ms"] = json!(ms);
        if !console.is_empty() {
            v["console"] = json!(console);
        }
    };
    // o que vai num `Err` nunca passa de `max_saida`: sem o console se não couber, e por fim cortado em bytes
    let erro_com_resumo = |cabeca: String, rotulo: &str| -> String {
        let mut e = json!({});
        resumo(&mut e);
        let texto = format!("{cabeca}\n{rotulo}{e}");
        if texto.len() <= lim.max_saida {
            return texto;
        }
        if let Some(o) = e.as_object_mut() {
            o.remove("console");
        }
        let texto = format!("{cabeca}\n{rotulo}{e}\n[console omitido: não cabia no teto de {} KB]", lim.max_saida / 1024);
        cortar_bytes(&texto, lim.max_saida)
    };
    // estourado o teto total, a execução acaba em erro, mesmo que o script tenha engolido as recusas com try/catch
    let saida = if estourou_total.load(Ordering::Relaxed) { Err(msg_tempo_total(lim)) } else { saida };
    match saida {
        Ok(resultado) => {
            let mut v = json!({ "resultado": resultado });
            resumo(&mut v);
            let tamanho = v.to_string().len();
            if tamanho > lim.max_saida {
                return Err(erro_com_resumo(
                    format!(
                        "o resultado ficou grande demais ({} KB; o teto é {} KB) e não foi devolvido: retorne só o que precisa (ex.: .map(d => d.codigo), .slice(0, 20)). As operações abaixo já foram feitas.",
                        tamanho / 1024,
                        lim.max_saida / 1024,
                    ),
                    "",
                ));
            }
            Ok(v)
        }
        Err(msg) => {
            let msg = if estourou_total.load(Ordering::Relaxed) {
                msg_tempo_total(lim)
            } else if estourou.load(Ordering::Relaxed) {
                format!("tempo esgotado: o script passou de {} ms e foi interrompido", lim.tempo.as_millis())
            } else {
                cortar_bytes(&msg, MAX_BYTES_ERRO)
            };
            Err(erro_com_resumo(msg, "O que já tinha sido feito (não se desfaz): "))
        }
    }
}

/// O relógio de uma execução: quando começou, quanto ficou dentro das operações do atelier e se o teto total estourou.
#[derive(Clone)]
struct Relogio {
    inicio: Instant,
    em_host: Arc<AtomicU64>,
    estourou_total: Arc<AtomicBool>,
}

impl Relogio {
    /// Passou do teto de tempo de parede? Marca, para a mensagem final dizer o motivo certo.
    fn passou(&self, lim: &Limites) -> bool {
        let passou = self.inicio.elapsed() > lim.tempo_total;
        if passou {
            self.estourou_total.store(true, Ordering::Relaxed);
        }
        passou
    }
}

fn msg_tempo_total(lim: &Limites) -> String {
    format!(
        "tempo total esgotado: a execução passou de {} s (contando as operações do atelier) e foi interrompida",
        lim.tempo_total.as_secs_f64()
    )
}

/// Quanto uma chamada gasta do teto de operações: `em_lote` e `mapa` com `acao: "aplicar"` contam cada item da lista
/// `operacoes` (no mínimo 1); as demais, 1.
fn custo_da_operacao(nome: &str, args: &Value) -> usize {
    let em_lista = nome == "em_lote" || (nome == "mapa" && args.get("acao").and_then(Value::as_str) == Some("aplicar"));
    if !em_lista {
        return 1;
    }
    args.get("operacoes").and_then(Value::as_array).map(|l| l.len().max(1)).unwrap_or(1)
}

fn rodar<'js>(
    ctx: &Ctx<'js>,
    codigo: &str,
    permitidas: &[&'static str],
    despachar: Despachar,
    lim: &Limites,
    estado: Rc<RefCell<Estado>>,
    relogio: Relogio,
) -> Result<Value, String> {
    montar_globais(ctx, permitidas, despachar, lim, estado, relogio).map_err(|e| erro_js(ctx, e, lim))?;
    ctx.eval::<(), _>(PRELUDIO).map_err(|e| erro_js(ctx, e, lim))?;
    let fonte = format!("(function() {{\n\"use strict\";\n{codigo}\n}})()");
    let mut opcoes = rquickjs::context::EvalOptions::default();
    opcoes.filename = Some("executar.js".into());
    let v: JsValue<'js> = ctx.eval_with_options(fonte, opcoes).map_err(|e| erro_js(ctx, e, lim))?;
    // `async`/Promise: roda a fila de jobs até resolver (o tempo continua valendo)
    let v = if v.is_promise() {
        let p = Promise::from_value(v).map_err(|e| erro_js(ctx, e, lim))?;
        p.finish::<JsValue<'js>>().map_err(|e| match e {
            rquickjs::Error::WouldBlock => "a Promise devolvida pelo script nunca resolveu".to_string(),
            outro => erro_js(ctx, outro, lim),
        })?
    } else {
        v
    };
    para_json(ctx, v, lim.max_saida).map_err(|e| erro_js(ctx, e, lim))
}

/// JS → `serde_json` (via `JSON.stringify`; `undefined` vira `null`). Acima de `max` bytes nem chega a ser lido.
fn para_json<'js>(ctx: &Ctx<'js>, v: JsValue<'js>, max: usize) -> rquickjs::Result<Value> {
    if v.is_undefined() {
        return Ok(Value::Null);
    }
    match ctx.json_stringify(v)? {
        Some(s) => {
            let s = s.to_string()?;
            if s.len() > max {
                return Err(Exception::throw_message(
                    ctx,
                    &format!(
                        "o valor ficou grande demais ({} KB; o teto é {} KB): retorne ou passe só o que precisa (ex.: .map(d => d.codigo), .slice(0, 20))",
                        s.len() / 1024,
                        max / 1024
                    ),
                ));
            }
            serde_json::from_str(&s).map_err(|e| Exception::throw_message(ctx, &format!("não consegui ler o valor como JSON: {e}")))
        }
        None => Ok(Value::Null),
    }
}

fn montar_globais<'js>(
    ctx: &Ctx<'js>,
    permitidas: &[&'static str],
    despachar: Despachar,
    lim: &Limites,
    estado: Rc<RefCell<Estado>>,
    relogio: Relogio,
) -> rquickjs::Result<()> {
    let globais = ctx.globals();
    let atelier = Object::new(ctx.clone())?;
    for &nome in permitidas {
        let despachar = despachar.clone();
        let estado = estado.clone();
        let relogio = relogio.clone();
        let lim = lim.clone();
        let f = Function::new(ctx.clone(), move |ctx: Ctx<'js>, arg: Opt<JsValue<'js>>| -> rquickjs::Result<JsValue<'js>> {
            let max_ops = lim.max_ops;
            if relogio.passou(&lim) {
                return Err(Exception::throw_message(&ctx, &msg_tempo_total(&lim)));
            }
            let args = match arg.0 {
                None => json!({}),
                Some(v) if v.is_undefined() || v.is_null() => json!({}),
                Some(v) if v.is_object() && !v.is_array() && !v.is_function() => para_json(&ctx, v, lim.max_saida)?,
                Some(_) => {
                    return Err(Exception::throw_message(&ctx, &format!("atelier.{nome}: passe um objeto com os argumentos, ex.: atelier.{nome}({{ ... }})")));
                }
            };
            // o custo é conferido antes de executar: um lote que não cabe nem começa
            let custo = custo_da_operacao(nome, &args);
            {
                let mut e = estado.borrow_mut();
                if e.ops.saturating_add(custo) > max_ops {
                    let detalhe = if custo > 1 { format!(", {custo} operações nesta chamada") } else { String::new() };
                    return Err(Exception::throw_message(&ctx, &format!("limite de {max_ops} operações por execução estourado (atelier.{nome}{detalhe}; já feitas: {}): divida o trabalho em mais de um executar", e.ops)));
                }
                e.ops += custo;
            }
            let t0 = Instant::now();
            let resposta = despachar(nome, &args);
            relogio.em_host.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
            let registrar = |linha: String| estado.borrow_mut().log.push(cortar(&linha, MAX_CHARS_LOG, MAX_BYTES_LOG));
            match resposta {
                Ok(r) => {
                    registrar(resumo_log(nome, &args, &r));
                    if relogio.passou(&lim) {
                        // a operação foi feita (está no log), mas o script não segue
                        return Err(Exception::throw_message(&ctx, &msg_tempo_total(&lim)));
                    }
                    let texto = serde_json::to_string(&r).map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                    ctx.json_parse(texto)
                }
                Err(msg) => {
                    registrar(format!("{} → erro: {msg}", alvo(nome, &args)));
                    if relogio.passou(&lim) {
                        return Err(Exception::throw_message(&ctx, &msg_tempo_total(&lim)));
                    }
                    Err(Exception::throw_message(&ctx, &cortar_bytes(&msg, MAX_BYTES_ERRO)))
                }
            }
        })?
        .with_name(nome)?;
        atelier.set(nome, f)?;
    }
    globais.set("atelier", atelier)?;
    let est = estado.clone();
    let console = Function::new(ctx.clone(), move |linha: String| {
        let mut e = est.borrow_mut();
        if e.console.len() >= MAX_LINHAS_CONSOLE {
            e.console_cortado = true;
        } else {
            e.console.push(cortar(&linha, MAX_CHARS_LINHA, MAX_BYTES_LINHA));
        }
    })?;
    globais.set("__console", console)?;
    Ok(())
}

/// No máximo `max_chars` caracteres **e** `max_bytes` bytes (com `…` no fim quando corta).
fn cortar(s: &str, max_chars: usize, max_bytes: usize) -> String {
    let por_chars = if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut c: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        c.push('…');
        c
    };
    cortar_bytes(&por_chars, max_bytes)
}

/// No máximo `max` bytes, cortando numa fronteira de caractere UTF-8 (com `…` no fim quando corta).
fn cortar_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    const RETICENCIAS: &str = "…";
    let mut fim = max.saturating_sub(RETICENCIAS.len());
    while fim > 0 && !s.is_char_boundary(fim) {
        fim -= 1;
    }
    let mut c = s[..fim].to_string();
    if c.len() + RETICENCIAS.len() <= max {
        c.push_str(RETICENCIAS);
    }
    c
}

/// `nome` ou `nome(id)`, para o log.
fn alvo(nome: &str, args: &Value) -> String {
    match args.get("id") {
        Some(Value::String(s)) => format!("{nome}({})", s.trim_start_matches('#')),
        Some(Value::Number(n)) => format!("{nome}({n})"),
        _ => match args.get("acao").and_then(|a| a.as_str()) {
            Some(a) => format!("{nome}({a})"),
            None => nome.to_string(),
        },
    }
}

/// Uma linha curta do que a operação fez: "buscar → 12 docs", "criar_documento → f1a2b3c", "anotar(f1a2b3c) → ok".
fn resumo_log(nome: &str, args: &Value, r: &Value) -> String {
    let quem = alvo(nome, args);
    let o_que = if let Some(n) = r.get("encontrados").and_then(|v| v.as_u64()) {
        format!("{n} docs")
    } else if nome.starts_with("criar_documento") || nome == "restaurar_documento" {
        r.get("codigo").and_then(|c| c.as_str()).map(String::from).unwrap_or_else(|| "ok".into())
    } else if let Some(l) = r.get("linhas").and_then(|v| v.as_array()) {
        format!("{} linhas", l.len())
    } else if let Some(l) = r.as_array() {
        format!("{} itens", l.len())
    } else if r.get("ok") == Some(&Value::Bool(false)) {
        r.get("erro").and_then(|e| e.as_str()).map(|e| format!("falhou: {e}")).unwrap_or_else(|| "falhou".into())
    } else {
        "ok".into()
    };
    format!("{quem} → {o_que}")
}

/// Um erro do rquickjs (com a exceção JS pendente, se houver) em texto claro.
fn erro_js<'js>(ctx: &Ctx<'js>, e: rquickjs::Error, lim: &Limites) -> String {
    let bruto = match e {
        rquickjs::Error::Exception => {
            let r: rquickjs::Result<()> = Err(rquickjs::Error::Exception);
            match r.catch(ctx) {
                Err(CaughtError::Exception(x)) => {
                    let msg = x.message().unwrap_or_default();
                    let nome: String = x.get::<_, Option<String>>("name").ok().flatten().unwrap_or_else(|| "Error".into());
                    let pilha = x.stack().unwrap_or_default();
                    let linha = pilha.lines().map(str::trim).find(|l| l.contains("executar.js")).map(|l| format!(" ({l})")).unwrap_or_default();
                    format!("{nome}: {msg}{linha}")
                }
                // direto do `JSON.stringify`, sem ler como JSON: um `throw` de megabytes só é cortado
                Err(CaughtError::Value(v)) => match ctx.json_stringify(v).ok().flatten().and_then(|s| s.to_string().ok()) {
                    Some(j) => format!("o script lançou um valor: {}", cortar_bytes(&j, MAX_BYTES_ERRO)),
                    None => "o script lançou um valor que não vira texto".into(),
                },
                Err(CaughtError::Error(outro)) => outro.to_string(),
                Ok(()) => "erro desconhecido no script".into(),
            }
        }
        rquickjs::Error::Allocation => "out of memory".into(),
        outro => outro.to_string(),
    };
    let bruto = cortar_bytes(&bruto, MAX_BYTES_ERRO);
    let baixo = bruto.to_lowercase();
    if baixo.contains("out of memory") {
        format!("memória esgotada: o script passou do teto de {} MiB e foi interrompido", lim.memoria / (1024 * 1024))
    } else if baixo.contains("stack overflow") || baixo.contains("maximum call stack") {
        format!("pilha esgotada: recursão profunda demais (teto de {} KiB) ({bruto})", lim.pilha / 1024)
    } else if baixo.contains("interrupted") {
        format!("tempo esgotado: o script passou de {} ms e foi interrompido", lim.tempo.as_millis())
    } else {
        cortar_bytes(&format!("erro no script: {bruto}"), MAX_BYTES_ERRO)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Um dispatcher de mentira: sem banco, para testar só o sandbox.
    fn falso() -> Despachar {
        Arc::new(|nome: &str, a: &Value| match nome {
            "buscar" => Ok(json!({ "encontrados": 2, "itens": [{ "codigo": "aaaaaaa" }, { "codigo": "bbbbbbb" }] })),
            "ler_documento" => Err(format!("documento {} não existe", a["id"].as_str().unwrap_or("?"))),
            "criar_documento" => Ok(json!({ "codigo": "f1a2b3c", "titulo": a["titulo"] })),
            _ => Ok(json!({ "ok": true, "nome": nome })),
        })
    }

    fn rapido() -> Limites {
        Limites { tempo: Duration::from_millis(150), ..Default::default() }
    }

    fn rodar(c: &str) -> Result<Value, String> {
        executar(c, &crate::api_doc::nomes(), falso(), rapido())
    }

    #[test]
    fn devolve_resultado_operacoes_log_e_ms() {
        let r = rodar("const b = atelier.buscar({ texto: 'x' }); const d = atelier.criar_documento({ titulo: 'T' }); atelier.anotar({ id: d.codigo, texto: 'n' }); return { n: b.encontrados, c: d.codigo };").unwrap();
        assert_eq!(r["resultado"], json!({ "n": 2, "c": "f1a2b3c" }));
        assert_eq!(r["operacoes"], 3);
        assert_eq!(r["log"], json!(["buscar → 2 docs", "criar_documento → f1a2b3c", "anotar(f1a2b3c) → ok"]));
        assert!(r["ms"].is_u64());
        assert!(r.get("console").is_none());
    }

    #[test]
    fn sem_return_e_args_omitidos() {
        let r = rodar("atelier.esquema(); atelier.consultas(undefined); atelier.visoes(null);").unwrap();
        assert_eq!(r["resultado"], Value::Null);
        assert_eq!(r["operacoes"], 3);
        let e = rodar("atelier.buscar('texto solto')").unwrap_err();
        assert!(e.contains("passe um objeto"), "{e}");
    }

    #[test]
    fn try_catch_captura_erro_da_operacao_sem_abortar() {
        let r = rodar("let m; try { atelier.ler_documento({ id: 'fffffff' }); } catch (e) { m = e.message; } return [m, atelier.buscar().encontrados];").unwrap();
        assert_eq!(r["resultado"], json!(["documento fffffff não existe", 2]));
        assert_eq!(r["log"][0], "ler_documento(fffffff) → erro: documento fffffff não existe");
        // sem try/catch, o erro sobe com o que já foi feito
        let e = rodar("atelier.buscar(); atelier.ler_documento({ id: 'fffffff' }); return 1;").unwrap_err();
        assert!(e.contains("documento fffffff não existe") && e.contains("\"operacoes\":2") && e.contains("buscar → 2 docs"), "{e}");
    }

    #[test]
    fn console_vai_para_o_retorno() {
        let r = rodar("console.log('oi', { a: 1 }, 3); console.error('ruim'); return 1;").unwrap();
        assert_eq!(r["console"], json!(["oi {\"a\":1} 3", "[erro] ruim"]));
        let r = rodar("for (let i = 0; i < 300; i++) console.log(i); return 1;").unwrap();
        let c = r["console"].as_array().unwrap();
        assert_eq!(c.len(), MAX_LINHAS_CONSOLE + 1);
        assert!(c.last().unwrap().as_str().unwrap().contains("console cortado"));
    }

    /// O `stdout` do servidor é o protocolo: roda o próprio binário de teste como filho e confere que o console não
    /// aparece na saída padrão dele.
    #[test]
    fn console_log_nao_vaza_para_o_stdout() {
        if std::env::var("ATELIER_TESTE_FILHO_CONSOLE").is_ok() {
            let r = rodar("console.log('MARCA-' + 'VAZOU'); console.info('MARCA-' + 'VAZOU'); return 1;").unwrap();
            eprintln!("RESULTADO={r}");
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "code_mode::testes::console_log_nao_vaza_para_o_stdout", "--nocapture", "--test-threads=1"])
            .env("ATELIER_TESTE_FILHO_CONSOLE", "1")
            .output()
            .unwrap();
        let so = String::from_utf8_lossy(&out.stdout);
        let se = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "stdout: {so}\nstderr: {se}");
        assert!(so.contains("1 passed"), "o filho não rodou o teste: {so}");
        assert!(!so.contains("MARCA-VAZOU"), "console vazou para o stdout: {so}");
        assert!(se.contains("RESULTADO=") && se.contains("MARCA-VAZOU"), "o console devia estar no retorno: {se}");
    }

    #[test]
    fn segredos_nao_existem_no_atelier() {
        let r = rodar("return [typeof atelier.segredo, typeof atelier.segredos, Object.keys(atelier).length, Object.isFrozen(atelier)];").unwrap();
        assert_eq!(r["resultado"], json!(["undefined", "undefined", 39, true]));
        // nem dá para pendurar uma função nova no objeto
        let r = rodar("try { atelier.segredo = () => 1; } catch (e) { return e.name; } return 'pendurou';").unwrap();
        assert_eq!(r["resultado"], "TypeError");
    }

    #[test]
    fn globais_perigosos_estao_bloqueados() {
        let r = rodar("return [typeof process, typeof require, typeof fs, typeof os, typeof std, typeof eval, typeof Function, typeof globalThis.eval, typeof module, typeof fetch, typeof XMLHttpRequest];").unwrap();
        assert!(r["resultado"].as_array().unwrap().iter().all(|v| v == "undefined"), "{r}");
        // o constructor dos protótipos de função (normal, async, generator) não compila código
        let r = rodar(
            "const tenta = (f) => { try { f(); return 'compilou'; } catch (e) { return e.name; } };
             return [
               tenta(() => (function () {}).constructor('return 1')()),
               tenta(() => new ((function () {}).constructor)('return 1')),
               tenta(() => Object.getPrototypeOf(async function () {}).constructor('return 1')),
               tenta(() => Object.getPrototypeOf(function* () {}).constructor('yield 1')),
               tenta(() => Object.getPrototypeOf(async function* () {}).constructor('yield 1')),
               tenta(() => { globalThis.eval = (x) => x; }),
               tenta(() => Reflect.construct(Object.getPrototypeOf(() => 0).constructor, ['return 1'])),
             ];",
        )
        .unwrap();
        let l = r["resultado"].as_array().unwrap();
        assert!(l.iter().all(|v| v != "compilou"), "{r}");
        assert_eq!(l[0], "EvalError");
        // `import()` dinâmico não acha nada (sem loader de módulos)
        let r = rodar("return (async () => { try { await import('os'); return 'carregou'; } catch (e) { return 'bloqueado'; } })();").unwrap();
        assert_eq!(r["resultado"], "bloqueado");
    }

    #[test]
    fn loop_infinito_e_interrompido_pelo_tempo() {
        let t = Instant::now();
        let e = rodar("while (true) {}").unwrap_err();
        assert!(e.contains("tempo esgotado") && e.contains("150 ms"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(3), "demorou {:?}", t.elapsed());
        // try/catch não segura a interrupção
        let e = rodar("try { while (true) {} } catch (e) { return 'segurou'; }").unwrap_err();
        assert!(e.contains("tempo esgotado"), "{e}");
    }

    #[test]
    fn o_tempo_dentro_das_operacoes_nao_conta() {
        let lento: Despachar = Arc::new(|_: &str, _: &Value| {
            std::thread::sleep(Duration::from_millis(100));
            Ok(json!({ "ok": true }))
        });
        let r = executar("for (let i = 0; i < 4; i++) atelier.esquema(); return 'ok';", &crate::api_doc::nomes(), lento, rapido()).unwrap();
        assert_eq!(r["resultado"], "ok");
        assert!(r["ms"].as_u64().unwrap() >= 400);
    }

    #[test]
    fn recursao_infinita_da_erro_limpo() {
        let e = rodar("function f() { return f(); } return f();").unwrap_err();
        assert!(e.contains("pilha esgotada"), "{e}");
        // e o processo segue vivo: a próxima execução funciona
        assert_eq!(rodar("return 1 + 1;").unwrap()["resultado"], 2);
    }

    #[test]
    fn memoria_acima_do_teto_da_erro_limpo() {
        let lim = Limites { tempo: Duration::from_secs(30), ..Default::default() };
        let e = executar("let a = []; while (true) a.push('x'.repeat(1024 * 1024) + a.length);", &crate::api_doc::nomes(), falso(), lim).unwrap_err();
        assert!(e.contains("memória esgotada") && e.contains("32 MiB"), "{e}");
        assert_eq!(rodar("return 'vivo';").unwrap()["resultado"], "vivo");
    }

    #[test]
    fn estouro_de_max_ops_da_erro_limpo() {
        let e = rodar("for (let i = 0; i < 201; i++) atelier.esquema(); return 'passou';").unwrap_err();
        assert!(e.contains("limite de 200 operações") && e.contains("atelier.esquema"), "{e}");
        // 200 cabem
        let r = rodar("for (let i = 0; i < 200; i++) atelier.esquema(); return 'ok';").unwrap();
        assert_eq!(r["operacoes"], 200);
    }

    #[test]
    fn execucoes_sao_isoladas() {
        rodar("Object.prototype.hacked = 1; Array.prototype.push = null; globalThis.sobrou = 2; return 1;").unwrap();
        let r = rodar("const a = []; a.push(1); return [({}).hacked === undefined, typeof sobrou, a.length];").unwrap();
        assert_eq!(r["resultado"], json!([true, "undefined", 1]));
    }

    #[test]
    fn async_e_promise_sao_resolvidos() {
        let r = rodar("return (async () => { const b = await Promise.resolve(atelier.buscar()); return b.encontrados * 10; })();").unwrap();
        assert_eq!(r["resultado"], 20);
        let e = rodar("return Promise.reject(new Error('não deu'));").unwrap_err();
        assert!(e.contains("não deu"), "{e}");
        let e = rodar("return new Promise(() => {});").unwrap_err();
        assert!(e.contains("nunca resolveu"), "{e}");
    }

    #[test]
    fn erros_de_sintaxe_e_throw_viram_texto_claro() {
        let e = rodar("return (;").unwrap_err();
        assert!(e.starts_with("erro no script: SyntaxError"), "{e}");
        let e = rodar("throw { codigo: 7 };").unwrap_err();
        assert!(e.contains("lançou um valor") && e.contains("\"codigo\":7"), "{e}");
        let e = rodar("null.x").unwrap_err();
        assert!(e.contains("TypeError"), "{e}");
    }

    #[test]
    fn resultado_grande_demais_vira_erro_claro() {
        let e = rodar("atelier.esquema(); return 'x'.repeat(300 * 1024);").unwrap_err();
        assert!(e.contains("grande demais") && e.contains("256 KB") && e.contains("\"operacoes\":1"), "{e}");
    }

    #[test]
    fn log_corta_entradas_longas() {
        assert_eq!(cortar("abc", 5, 100), "abc");
        assert_eq!(cortar("abcdefgh", 5, 100), "abcd…");
        // o teto em bytes também vale, sem partir um caractere multibyte
        let c = cortar(&"á".repeat(100), 1_000, 11);
        assert!(c.len() <= 11 && c.ends_with('…'), "{c:?}");
        assert_eq!(cortar_bytes("ááá", 4), "…");
        assert_eq!(cortar_bytes("ááá", 6), "ááá");
        let r = rodar(&format!("try {{ atelier.ler_documento({{ id: '{}' }}); }} catch (e) {{}} return 1;", "f".repeat(400))).unwrap();
        assert_eq!(r["log"][0].as_str().unwrap().chars().count(), MAX_CHARS_LOG);
    }

    /// Dispatcher que conta quantas vezes foi chamado (e com que nomes).
    fn contador() -> (Despachar, Arc<std::sync::Mutex<Vec<String>>>) {
        let chamados = Arc::new(std::sync::Mutex::new(Vec::new()));
        let c = chamados.clone();
        let d: Despachar = Arc::new(move |nome: &str, _: &Value| {
            c.lock().unwrap().push(nome.to_string());
            Ok(json!({ "ok": true }))
        });
        (d, chamados)
    }

    #[test]
    fn em_lote_e_mapa_aplicar_contam_cada_operacao_no_teto() {
        assert_eq!(custo_da_operacao("em_lote", &json!({ "operacoes": [1, 2, 3] })), 3);
        assert_eq!(custo_da_operacao("em_lote", &json!({ "operacoes": [] })), 1);
        assert_eq!(custo_da_operacao("em_lote", &json!({})), 1);
        assert_eq!(custo_da_operacao("mapa", &json!({ "acao": "aplicar", "operacoes": [1, 2] })), 2);
        assert_eq!(custo_da_operacao("mapa", &json!({ "acao": "formato", "operacoes": [1, 2] })), 1);
        assert_eq!(custo_da_operacao("buscar", &json!({ "operacoes": [1, 2] })), 1);

        // um lote com mais de 200 operações é recusado antes de rodar
        let (d, chamados) = contador();
        let e = executar(
            "atelier.em_lote({ operacoes: Array.from({ length: 201 }, () => ({ nome: 'anotar' })) }); return 'passou';",
            &crate::api_doc::nomes(),
            d,
            rapido(),
        )
        .unwrap_err();
        assert!(e.contains("limite de 200 operações") && e.contains("201 operações nesta chamada"), "{e}");
        assert!(chamados.lock().unwrap().is_empty(), "o despachante não pode ter sido chamado");
        assert!(e.contains("\"operacoes\":0"), "{e}");

        // a soma: 150 no lote + 3 no mapa + 47 avulsas = 200 cabem; a próxima, não
        let (d, chamados) = contador();
        let r = executar(
            "atelier.em_lote({ operacoes: Array.from({ length: 150 }, () => ({})) });
             atelier.mapa({ acao: 'aplicar', operacoes: [{}, {}, {}] });
             for (let i = 0; i < 47; i++) atelier.esquema();
             let m; try { atelier.esquema(); } catch (e) { m = e.message; }
             return m;",
            &crate::api_doc::nomes(),
            d,
            rapido(),
        )
        .unwrap();
        assert_eq!(r["operacoes"], 200);
        assert!(r["resultado"].as_str().unwrap().contains("limite de 200 operações"), "{r}");
        assert_eq!(chamados.lock().unwrap().len(), 1 + 1 + 47, "a recusada não chegou ao despachante");
    }

    #[test]
    fn tempo_total_conta_as_operacoes_lentas() {
        let lento: Despachar = Arc::new(|_: &str, _: &Value| {
            std::thread::sleep(Duration::from_millis(100));
            Ok(json!({ "ok": true }))
        });
        let lim = Limites { tempo_total: Duration::from_millis(350), ..rapido() };
        let t = Instant::now();
        let e = executar(
            "for (let i = 0; i < 50; i++) { try { atelier.esquema(); } catch (e) {} } return 'passou';",
            &crate::api_doc::nomes(),
            lento,
            lim,
        )
        .unwrap_err();
        assert!(e.contains("tempo total esgotado") && e.contains("0.35 s"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(2), "demorou {:?}", t.elapsed());
        // fez algumas, não as 50
        let ops: usize = e.split("\"operacoes\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap();
        assert!((1..10).contains(&ops), "{e}");
    }

    #[test]
    fn erros_gigantes_nao_passam_do_teto_de_saida() {
        let lim = Limites { tempo: Duration::from_secs(20), ..Default::default() };
        let teto = lim.max_saida;
        let roda = |c: &str| executar(c, &crate::api_doc::nomes(), falso(), lim.clone());

        let e = roda("throw 'x'.repeat(5_000_000);").unwrap_err();
        assert!(e.len() <= teto && e.len() <= MAX_BYTES_ERRO + 1024, "{} bytes", e.len());
        assert!(e.contains("lançou um valor"), "{}", &e[..200]);

        let e = roda("throw new Error('x'.repeat(5_000_000));").unwrap_err();
        assert!(e.len() <= teto && e.len() <= MAX_BYTES_ERRO + 1024, "{} bytes", e.len());

        let e = roda("throw new Error('á'.repeat(500_000));").unwrap_err();
        assert!(e.len() <= teto && e.len() <= MAX_BYTES_ERRO + 1024, "{} bytes", e.len());
        assert!(e.contains("áá"), "o corte respeita o UTF-8");

        // console multibyte gigante e um erro no fim: o Err inteiro cabe no teto
        let e = roda("const l = '€'.repeat(400_000); for (let i = 0; i < 300; i++) console.log(l); atelier.buscar(); throw new Error('fim');").unwrap_err();
        assert!(e.len() <= teto, "{} bytes", e.len());
        assert!(e.contains("Error: fim") && e.contains("\"operacoes\":1"), "{}", &e[..300]);

        // o mesmo console num `Ok` grande demais (o ramo que vira erro) também cabe
        let e = roda("const l = '€'.repeat(400_000); for (let i = 0; i < 300; i++) console.log(l); return 'x'.repeat(200 * 1024);").unwrap_err();
        assert!(e.len() <= teto, "{} bytes", e.len());
        assert!(e.contains("grande demais"), "{}", &e[..300]);

        // cada linha do console tem teto em bytes
        let r = roda("console.log('€'.repeat(5_000)); return 1;").unwrap();
        assert!(r["console"][0].as_str().unwrap().len() <= MAX_BYTES_LINHA);
    }

    #[test]
    fn argumento_gigante_e_recusado_antes_de_virar_json() {
        let (d, chamados) = contador();
        let e = executar("atelier.anotar({ id: 'f1a2b3c', texto: 'x'.repeat(300 * 1024) });", &crate::api_doc::nomes(), d, rapido()).unwrap_err();
        assert!(e.contains("grande demais"), "{e}");
        assert!(chamados.lock().unwrap().is_empty());
    }
}
