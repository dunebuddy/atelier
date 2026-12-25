//! Teste automatizado de teto de memória (issue #98), em binário de integração isolado para rodar sem ruído de outros
//! testes paralelos. Mede tanto o heap Rust exato (`#[global_allocator]` wrapper sobre `System`) quanto o RSS privado
//! do processo (`atelier_core::sistema::medir()["nucleo"]`), funcionando de forma determinística no Linux e no Windows.

mod apoio;

use apoio::*;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const MIB: u64 = 1024 * 1024;
const TETO_HEAP_DELTA: usize = (6 * MIB) as usize;
const TETO_RSS_DELTA: u64 = 48 * MIB;

/// Wrapper sobre o alocador do sistema que contabiliza bytes vivos e pico no heap Rust.
struct ContadorHeap;

static BYTES_VIVOS: AtomicUsize = AtomicUsize::new(0);
static PICO_BYTES: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn registrar_pico(atual: usize) {
    PICO_BYTES.fetch_max(atual, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for ContadorHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let novo = BYTES_VIVOS.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            registrar_pico(novo);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            let novo = BYTES_VIVOS.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            registrar_pico(novo);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        BYTES_VIVOS.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let novo_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !novo_ptr.is_null() {
            let antigo = layout.size();
            if new_size >= antigo {
                let diff = new_size - antigo;
                let novo = BYTES_VIVOS.fetch_add(diff, Ordering::Relaxed) + diff;
                registrar_pico(novo);
            } else {
                BYTES_VIVOS.fetch_sub(antigo - new_size, Ordering::Relaxed);
            }
        }
        novo_ptr
    }
}

#[global_allocator]
static ALOCADOR: ContadorHeap = ContadorHeap;

fn heap_vivo() -> usize {
    BYTES_VIVOS.load(Ordering::Relaxed)
}

fn medir_rss() -> u64 {
    atelier_core::sistema::medir()["nucleo"]
        .as_u64()
        .expect("medição de memória do núcleo indisponível")
}

fn em_mib(bytes: u64) -> f64 {
    bytes as f64 / MIB as f64
}

fn workspace_atual() -> String {
    pedir("GET", "/api/chat", Value::Null)["bancada"]
        .as_str()
        .expect("caminho do workspace em /api/chat")
        .to_string()
}

fn na_memoria(workspace: &str, id: i64) -> bool {
    atelier_core::conversa::na_memoria(workspace, id)
}

#[track_caller]
fn espera_sair(workspace: &str, id: i64) {
    esperar(&format!("a conversa {id} sair da memória"), || {
        (!na_memoria(workspace, id)).then_some(())
    });
}

/// Popula `conversas` com `eventos_por_conversa` eventos realistas (texto longo + diffs simulados)
/// direto no SQLite do workspace, somando ~22 MiB de JSON cru em `conversa_eventos`.
fn popular_conversas_longas(workspace: &str, ids: &[i64], eventos_por_conversa: usize) -> usize {
    let banco = Path::new(workspace).join("atelier.db");
    let mut conn = Connection::open(&banco).expect("abrir atelier.db do workspace de teste");

    // Blocos determinísticos de texto e diff para atingir ~11 KiB médios por evento (~22 MiB em 5 x 400 eventos).
    let paragrafo_usuario = "Preciso revisar o módulo de sincronização e reduzir a retenção de memória ao trocar de conversa longa. ".repeat(10);
    let paragrafo_texto = concat!(
        "## Análise detalhada do trecho\n\n",
        "Quando várias conversas longas ficam abertas e depois fechadas, o histórico precisa ser despejado ",
        "sem reter strings gigantes de diffs nem buffers temporários no heap do núcleo.\n\n",
        "```rust\n",
        "pub fn processar_lote(itens: &[String]) -> usize {\n",
        "    itens.iter().map(|s| s.len()).sum()\n",
        "}\n",
        "```\n\n"
    )
    .repeat(32);
    let bloco_diff_antes = "fn calcular_estado_anterior(valor: usize) -> usize { valor.saturating_mul(3) + 1 }\n".repeat(160);
    let bloco_diff_depois = "fn calcular_estado_atualizado(valor: usize) -> usize { valor.saturating_mul(4) + 2 }\n".repeat(160);
    let resumo_turno = "Alteração concluída e verificada nos testes locais sem regressão aparente. ".repeat(40);

    let mut bytes_json_inseridos = 0usize;
    let tx = conn.transaction().expect("iniciar transação de carga");
    {
        let mut st = tx
            .prepare(
                "INSERT INTO conversa_eventos (conversa_id, seq, tipo, dados, hora) VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .expect("preparar insert em conversa_eventos");

        for &id in ids {
            for seq in 0..eventos_por_conversa {
                let hora = format!("2026-12-25T12:{:02}:{:02}Z", (seq / 60) % 60, seq % 60);
                let (tipo, ev) = match seq % 4 {
                    0 => (
                        "usuario",
                        json!({
                            "tipo": "usuario",
                            "hora": hora,
                            "texto": format!("[conv {id} #{seq}] {paragrafo_usuario}"),
                        }),
                    ),
                    1 => (
                        "texto",
                        json!({
                            "tipo": "texto",
                            "hora": hora,
                            "texto": format!("Resposta #{seq} da conversa {id}\n\n{paragrafo_texto}"),
                        }),
                    ),
                    2 => (
                        "ferramenta",
                        json!({
                            "tipo": "ferramenta",
                            "hora": hora,
                            "nome": "Edit",
                            "estado": "ok",
                            "resumo": format!("core/src/modulo_{}.rs", seq % 10),
                            "diffs": [{
                                "caminho": format!("core/src/modulo_{}.rs", seq % 10),
                                "antes": bloco_diff_antes,
                                "depois": bloco_diff_depois,
                            }],
                        }),
                    ),
                    _ => (
                        "texto",
                        json!({
                            "tipo": "texto",
                            "hora": hora,
                            "texto": format!("Fechamento #{seq}: {resumo_turno}"),
                        }),
                    ),
                };
                let dados = ev.to_string();
                bytes_json_inseridos += dados.len();
                st.execute(params![id, seq as i64, tipo, dados, hora])
                    .expect("inserir evento de conversa longa");
            }
        }
    }
    tx.commit().expect("confirmar transação de carga");
    drop(conn);
    bytes_json_inseridos
}

/// Abre WebSockets nas conversas informadas, valida `op == "tudo"` com eventos não vazios
/// (compatível com envio completo ou paginado pela cauda) e devolve as abas abertas.
fn abrir_e_validar_abas(conversas: &[Conversa]) -> Vec<Aba> {
    let mut abas = Vec::with_capacity(conversas.len());
    for c in conversas {
        let mut aba = c.aba();
        let foto = aba.espera("a foto inicial", |m| m["op"] == "tudo");
        assert_eq!(foto["op"], "tudo");
        let eventos = foto["eventos"]
            .as_array()
            .expect("foto inicial deve conter array de eventos");
        assert!(
            !eventos.is_empty(),
            "conversa longa {} deveria trazer eventos em op=tudo",
            c.id
        );
        abas.push(aba);
    }
    abas
}

#[test]
fn teto_de_memoria_apos_carga_e_despejo() {
    let inicio = Instant::now();

    // 1. Configurar prazo curto de despejo e política de arenas antes de subir o servidor/runtime.
    atelier_core::sistema::poupar_memoria();
    unsafe { std::env::set_var("ATELIER_SOLTA_CONVERSA", "2") };

    // 2. Aquecimento: 1 conversa curta, 1 turno, fechar aba, aguardar despejo e estabilizar LazyLock/Tokio/SQLite/sysinfo.
    let aquecimento = Conversa::nova();
    let workspace = workspace_atual();
    {
        let mut aba = aquecimento.aba();
        aba.manda(json!({ "op": "enviar", "texto": "aquecimento {{diz pronto}}" }));
        aba.espera("fim do aquecimento", |m| m["op"] == "fim");
    }
    espera_sair(&workspace, aquecimento.id);
    let _ = medir_rss(); // inicializa o estado interno de sysinfo antes do baseline
    atelier_core::sistema::devolver_memoria();
    std::thread::sleep(Duration::from_millis(200));

    // 3. Medir baseline (heap Rust exato + RSS privado do processo).
    let rss_base = medir_rss();
    let heap_base = heap_vivo();
    PICO_BYTES.store(heap_base, Ordering::Relaxed);
    let mut rss_pico = rss_base;

    // 4. Carga pesada determinística: 5 conversas longas (~22 MiB de JSON cru no SQLite).
    let longas: Vec<Conversa> = (0..5).map(|_| Conversa::nova()).collect();
    let ids_longas: Vec<i64> = longas.iter().map(|c| c.id).collect();
    for &id in &ids_longas {
        assert!(!na_memoria(&workspace, id), "conversa recém-criada {id} não deve estar em memória");
    }
    let bytes_json = popular_conversas_longas(&workspace, &ids_longas, 400);
    assert!(
        bytes_json >= (18 * MIB) as usize,
        "carga SQLite pequena demais: {:.2} MiB",
        em_mib(bytes_json as u64)
    );

    // Rodada 1: abrir WebSocket nas 5 conversas longas simultaneamente, validar op=tudo e fechar.
    {
        let _abas = abrir_e_validar_abas(&longas);
        rss_pico = rss_pico.max(medir_rss());
    }

    // Exercer modo Orquestrar com 2 tarefas filhas no agente falso.
    let orq = Conversa::nova();
    let filhas: Vec<i64>;
    {
        let mut aba_orq = orq.aba();
        aba_orq.manda(json!({ "op": "modo", "modo": "orquestrar" }));
        aba_orq.espera("modo orquestrar", |m| m["estado"]["orquestrar"] == true);
        orq.ferramenta(
            "despachar",
            json!({
                "titulo": "Tarefa A",
                "modelo": "claude-haiku-5-5",
                "pedido": "{{diz resultado A}}",
                "escreve": false,
            }),
        );
        orq.ferramenta(
            "despachar",
            json!({
                "titulo": "Tarefa B",
                "modelo": "claude-haiku-5-5",
                "pedido": "{{diz resultado B}}",
                "escreve": false,
            }),
        );
        let msg_equipe = aba_orq.espera("as 2 tarefas filhas na equipe", |m| {
            m["equipe"]
                .as_array()
                .is_some_and(|eq| eq.len() >= 2 && eq.iter().all(|t| t["conversa"].is_i64()))
        });
        filhas = msg_equipe["equipe"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["conversa"].as_i64())
            .collect();
        assert_eq!(filhas.len(), 2, "esperava 2 tarefas filhas despachadas");
        orq.espera_prompt("resultado A");
        orq.espera_prompt("resultado B");
        rss_pico = rss_pico.max(medir_rss());
    }

    // Rodada 2: abrir/fechar WebSocket novamente nas 5 conversas longas para exercer re-alocação/liberação.
    {
        let _abas = abrir_e_validar_abas(&longas);
        rss_pico = rss_pico.max(medir_rss());
    }

    // 5. Aguardar despejo completo de todas as conversas e tarefas filhas.
    for &id in ids_longas.iter().chain(filhas.iter()).chain(std::iter::once(&orq.id)) {
        espera_sair(&workspace, id);
    }
    atelier_core::sistema::devolver_memoria();
    std::thread::sleep(Duration::from_millis(300));

    let heap_pico = PICO_BYTES.load(Ordering::Relaxed);
    let heap_depois = heap_vivo();
    let rss_depois = medir_rss();
    let heap_delta = heap_depois.saturating_sub(heap_base);
    let rss_delta = rss_depois.saturating_sub(rss_base);

    println!(
        "[teto_memoria] duração={:.2}s | json_inserido={:.2} MiB",
        inicio.elapsed().as_secs_f64(),
        em_mib(bytes_json as u64)
    );
    println!(
        "[teto_memoria] heap Rust: base={:.2} MiB | pico={:.2} MiB | depois={:.2} MiB | delta={:.2} MiB (teto {:.2} MiB)",
        em_mib(heap_base as u64),
        em_mib(heap_pico as u64),
        em_mib(heap_depois as u64),
        em_mib(heap_delta as u64),
        em_mib(TETO_HEAP_DELTA as u64),
    );
    println!(
        "[teto_memoria] RSS núcleo: base={:.2} MiB | pico={:.2} MiB | depois={:.2} MiB | delta={:.2} MiB (teto {:.2} MiB)",
        em_mib(rss_base),
        em_mib(rss_pico),
        em_mib(rss_depois),
        em_mib(rss_delta),
        em_mib(TETO_RSS_DELTA),
    );

    // 6. Asserções de teto.
    assert!(
        heap_pico > heap_base,
        "o roteiro não exercitou memória: heap_pico ({:.2} MiB) <= heap_base ({:.2} MiB)",
        em_mib(heap_pico as u64),
        em_mib(heap_base as u64),
    );
    assert!(
        heap_delta <= TETO_HEAP_DELTA,
        "vazamento no heap Rust acima do teto: delta={:.2} MiB > {:.2} MiB (base={:.2}, pico={:.2}, depois={:.2})",
        em_mib(heap_delta as u64),
        em_mib(TETO_HEAP_DELTA as u64),
        em_mib(heap_base as u64),
        em_mib(heap_pico as u64),
        em_mib(heap_depois as u64),
    );
    assert!(
        rss_delta <= TETO_RSS_DELTA,
        "RSS retido acima do teto: delta={:.2} MiB > {:.2} MiB (base={:.2}, pico={:.2}, depois={:.2})",
        em_mib(rss_delta),
        em_mib(TETO_RSS_DELTA),
        em_mib(rss_base),
        em_mib(rss_pico),
        em_mib(rss_depois),
    );
}
