// A telemetria local vista da tela: cronometra o que só a tela sabe (abrir documento, visão, conversa, ditado,
// travamentos de UI / Long Tasks) e manda ao núcleo em lote. Só nomes de etapa e números: nada do que está escrito
// vai junto. Desligada nas Configurações, o núcleo joga fora o que chegar.

import { BASE } from "./api";

interface Evento { etapa: string; duracao_ms: number; detalhe?: string }

const fila: Evento[] = [];
let marcado = false;

/** Só registra Long Tasks acima deste limiar (ms), evitando ruído de micro-tarefas. */
export const LIMIAR_LONG_TASK_MS = 100;
/** Janela de coalescing (ms) para agrupar rajadas de travamentos em um único evento. */
export const JANELA_COALESCING_LONG_TASK_MS = 2000;
/** Teto de eventos `ui.travamento` enviados por minuto para nunca gerar tempestade. */
export const TETO_LONG_TASKS_POR_MINUTO = 20;

function enviar() {
  marcado = false;
  const eventos = fila.splice(0);
  if (!eventos.length) return;
  fetch(`${BASE}/telemetria/eventos`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ eventos }) }).catch(() => {});
}

export function anotar(etapa: string, duracao_ms: number, detalhe?: string) {
  if (fila.length >= 100) return;
  fila.push({ etapa, duracao_ms: Math.round(duracao_ms * 10) / 10, detalhe });
  if (!marcado) {
    marcado = true;
    window.setTimeout(enviar, 1000);
  }
}

/** Começa a contar. A função devolvida encerra depois de a tela desenhar o resultado. O que começa ou termina com o app
 *  fora da tela (`aVista` falso, minimizado) não conta: o relógio de desenho para e o número não diz nada. */
export function cronometro(etapa: string, aVista = true) {
  const inicio = performance.now();
  let vale = aVista && !document.hidden;
  return (detalhe?: string) => {
    if (!vale) return;
    vale = false;
    requestAnimationFrame(() => window.setTimeout(() => {
      if (!document.hidden) anotar(etapa, performance.now() - inicio, detalhe);
    }, 0));
  };
}

export interface CoalescedorLongTasks {
  registrar: (duracaoMs: number, agoraMs?: number) => void;
  despejar: (agoraMs?: number) => void;
}

/** Agrupa rajadas de Long Tasks (> limiar) em eventos `ui.travamento`, respeitando o teto por minuto. */
export function criarCoalescedorLongTasks(
  aoEmitir: (duracaoMs: number, detalhe: string) => void,
  opcoes?: {
    limiarMs?: number;
    janelaMs?: number;
    tetoPorMinuto?: number;
    agendar?: (fn: () => void, ms: number) => void;
  },
): CoalescedorLongTasks {
  const limiar = opcoes?.limiarMs ?? LIMIAR_LONG_TASK_MS;
  const janela = opcoes?.janelaMs ?? JANELA_COALESCING_LONG_TASK_MS;
  const teto = opcoes?.tetoPorMinuto ?? TETO_LONG_TASKS_POR_MINUTO;
  const agendar = opcoes?.agendar ?? ((fn, ms) => { window.setTimeout(fn, ms); });

  let contagem = 0;
  let maxMs = 0;
  let somaMs = 0;
  let agendado = false;
  const enviosNoMinuto: number[] = [];

  const despejar = (agoraMs = Date.now()) => {
    agendado = false;
    if (contagem === 0) return;
    const n = contagem;
    const maior = maxMs;
    const total = somaMs;
    contagem = 0;
    maxMs = 0;
    somaMs = 0;

    // Remove timestamps com mais de 60 s e aplica teto
    const corte = agoraMs - 60_000;
    while (enviosNoMinuto.length > 0 && enviosNoMinuto[0] < corte) {
      enviosNoMinuto.shift();
    }
    if (enviosNoMinuto.length >= teto) return;
    enviosNoMinuto.push(agoraMs);

    const detalhe = n > 1 ? `n=${n} total=${Math.round(total)}ms` : "n=1";
    aoEmitir(maior, detalhe);
  };

  const registrar = (duracaoMs: number, agoraMs?: number) => {
    if (!Number.isFinite(duracaoMs) || duracaoMs <= limiar) return;
    contagem += 1;
    if (duracaoMs > maxMs) maxMs = duracaoMs;
    somaMs += duracaoMs;
    if (!agendado) {
      agendado = true;
      agendar(() => despejar(agoraMs != null ? agoraMs + janela : Date.now()), janela);
    }
  };

  return { registrar, despejar };
}

let observadorLongTasksLigado = false;

/** Liga o `PerformanceObserver` de `longtask` quando suportado pela WebView, com coalescing e proteção contra erros. */
export function iniciarObservadorLongTasks(): boolean {
  if (observadorLongTasksLigado) return true;
  if (typeof window === "undefined" || typeof PerformanceObserver === "undefined") return false;
  try {
    const suportados = PerformanceObserver.supportedEntryTypes;
    if (Array.isArray(suportados) && !suportados.includes("longtask")) {
      return false;
    }
    const coalescedor = criarCoalescedorLongTasks((duracaoMs, detalhe) => {
      anotar("ui.travamento", duracaoMs, detalhe);
    });
    const obs = new PerformanceObserver((lista) => {
      if (typeof document !== "undefined" && document.hidden) return;
      for (const entrada of lista.getEntries()) {
        coalescedor.registrar(entrada.duration);
      }
    });
    obs.observe({ entryTypes: ["longtask"] });
    observadorLongTasksLigado = true;
    return true;
  } catch {
    return false;
  }
}
