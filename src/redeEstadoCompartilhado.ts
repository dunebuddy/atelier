// Store e coalescer compartilhado de `GET /api/rede/estado`.
// Evita tempestade de chamadas paralelas quando múltiplos componentes
// (IndicadorRede, ConfigRede, SecaoWorkspaces, abas de Conversa) reagem a eventos `atelier:rede`.
import { api, type EstadoRedeUi, type EventoRedeTela } from "./api";

const CACHE_MS = 1000;
const DEBOUNCE_PADRAO_MS = 400;
const TETO_THROTTLE_MS = 1200;
const DEBOUNCE_PAREAMENTO_MS = 100;
const REFRESH_PROGRESSO_MS = 2500;

type OuvinteEstadoRede = (estado: EstadoRedeUi | null) => void;
type TipoAgendamento = "nenhum" | "progresso" | "normal" | "pareamento";

let temSnapshot = false;
let ultimoEstado: EstadoRedeUi | null = null;
let atualizadoEm = 0;
let emVoo: Promise<EstadoRedeUi | null> | null = null;

const inscritos = new Set<OuvinteEstadoRede>();

let listenerAtivo = false;
let timerAgendado: number | null = null;
let tipoAgendado: TipoAgendamento = "nenhum";
let inicioRajada = 0;

function notificarInscritos(estado: EstadoRedeUi | null): void {
  for (const fn of inscritos) {
    try {
      fn(estado);
    } catch {
      // Um ouvinte com erro não impede os demais de receberem o snapshot
    }
  }
}

function cancelarAgendamento(): void {
  if (timerAgendado !== null) {
    window.clearTimeout(timerAgendado);
    timerAgendado = null;
  }
  tipoAgendado = "nenhum";
  inicioRajada = 0;
}

function executarAgendado(): void {
  timerAgendado = null;
  tipoAgendado = "nenhum";
  inicioRajada = 0;
  if (inscritos.size === 0) return;
  obterEstadoRede({ forcar: true }).catch(() => {
    // Atualizações disparadas por eventos em segundo plano são silenciosas
  });
}

function aoEventoRede(e: Event): void {
  if (inscritos.size === 0) return;
  const ev = (e as CustomEvent<EventoRedeTela>).detail;
  if (!ev) return;
  if (ev.acao && ev.acao !== "rede") return;

  const nome = ev.evento ?? "";
  // Streaming efêmero de conversa e eventos de sessão do Portal de Tela não alteram o estado global do Warp
  if (
    nome === "conversa_streaming" ||
    nome === "tela_sessao_aberta" ||
    nome === "tela_modo_mudou" ||
    nome === "tela_sessao_encerrada" ||
    nome === "tela_config_mudou"
  ) {
    return;
  }

  // Progresso de chunk em alta frequência: nunca martela `/api/rede/estado`
  if (nome === "arquivo_progresso") {
    if (timerAgendado !== null) return;
    tipoAgendado = "progresso";
    timerAgendado = window.setTimeout(executarAgendado, REFRESH_PROGRESSO_MS);
    return;
  }

  // Eventos interativos de pareamento precisam de resposta ágil para SAS/QR
  if (nome.startsWith("pareamento_")) {
    if (timerAgendado !== null) {
      window.clearTimeout(timerAgendado);
    }
    tipoAgendado = "pareamento";
    inicioRajada = 0;
    timerAgendado = window.setTimeout(executarAgendado, DEBOUNCE_PAREAMENTO_MS);
    return;
  }

  // Demais eventos (`sync_p1`, `arquivo_pronto`, `p1_em_dia`, `estado_mudou`, `config_mudou`, `par_*`, etc.)
  // Coalescidos com debounce de ~400 ms e teto máximo de throttle de ~1200 ms.
  if (tipoAgendado === "pareamento") return;

  const agora = Date.now();
  if (inicioRajada === 0) {
    inicioRajada = agora;
  }
  const restanteTeto = Math.max(0, TETO_THROTTLE_MS - (agora - inicioRajada));
  const espera = Math.min(DEBOUNCE_PADRAO_MS, restanteTeto);

  if (timerAgendado !== null) {
    window.clearTimeout(timerAgendado);
  }
  tipoAgendado = "normal";
  timerAgendado = window.setTimeout(executarAgendado, espera);
}

function garantirListener(): void {
  if (listenerAtivo || typeof window === "undefined") return;
  window.addEventListener("atelier:rede", aoEventoRede);
  listenerAtivo = true;
}

function soltarListenerSeSemInscritos(): void {
  if (!listenerAtivo || inscritos.size > 0 || typeof window === "undefined") return;
  window.removeEventListener("atelier:rede", aoEventoRede);
  listenerAtivo = false;
  cancelarAgendamento();
}

/** Lê de forma síncrona o último snapshot em memória, sem disparar requisição. */
export function obterSnapshotEstadoRede(): { carregado: boolean; estado: EstadoRedeUi | null } {
  return { carregado: temSnapshot, estado: ultimoEstado };
}

/**
 * Obtém o estado atual do Warp com single-flight (reaproveita requisição em andamento)
 * e cache curto (~1000 ms). Passe `{ forcar: true }` após mutações explícitas do usuário.
 */
export function obterEstadoRede(opcoes?: { forcar?: boolean }): Promise<EstadoRedeUi | null> {
  if (emVoo) return emVoo;

  if (!opcoes?.forcar && temSnapshot && Date.now() - atualizadoEm < CACHE_MS) {
    return Promise.resolve(ultimoEstado);
  }

  const promessa = api
    .redeEstado()
    .then((est) => {
      ultimoEstado = est;
      temSnapshot = true;
      atualizadoEm = Date.now();
      notificarInscritos(est);
      return est;
    })
    .finally(() => {
      if (emVoo === promessa) {
        emVoo = null;
      }
    });

  emVoo = promessa;
  return promessa;
}

/**
 * Publica imediatamente um snapshot recém-devolvido por uma mutação da API,
 * atualizando o cache e todos os componentes inscritos sem nova requisição GET.
 */
export function publicarEstadoRede(novoEstado: EstadoRedeUi | null): void {
  ultimoEstado = novoEstado;
  temSnapshot = true;
  atualizadoEm = Date.now();
  notificarInscritos(novoEstado);
}

/**
 * Inscreve um componente para receber snapshots atualizados do estado do Warp.
 * A assinatura global de `atelier:rede` é compartilhada entre todos os inscritos.
 */
export function assinarEstadoRede(ouvinte: OuvinteEstadoRede): () => void {
  inscritos.add(ouvinte);
  garantirListener();
  return () => {
    inscritos.delete(ouvinte);
    soltarListenerSeSemInscritos();
  };
}
