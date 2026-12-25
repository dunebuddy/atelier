// Store leve em memória para alertas de atenção na tela remota (#150) e cliente HTTP
// de configuração do detector local (`/api/rede/tela/detector`).

export interface AlertaTelaRemota {
  device_id: string;
  device_nome: string;
  workspace_id?: string | null;
  conversa_uuid?: string | null;
  episodio_id: string;
  origem: string;
  resumo: string;
  ativo: boolean;
  ttl_segs: number;
  recebido_em: number;
}

export type EntradaAlertaTelaRemota = Omit<AlertaTelaRemota, "recebido_em"> & {
  recebido_em?: number;
};

export interface ResultadoRegistroAlertaTela {
  /** `true` quando o episódio é novo (ainda não visto) e está ativo — usado para deduplicar toasts. */
  novoEpisodio: boolean;
  /** Alerta registrado e ativo, ou `null` quando foi limpo (`ativo: false`) ou já chegou expirado. */
  alerta: AlertaTelaRemota | null;
}

export interface RegraDetectorTela {
  nome: string;
  titulo_contem?: string;
  app_contem?: string;
  executavel_contem?: string;
  so_durante_turno_ativo: boolean;
}

export interface ConfigDetectorTela {
  habilitado: boolean;
  silencio_agente_segs: number;
  detectar_urgencia_so: boolean;
  incluir_titulo_janela: boolean;
  regras: RegraDetectorTela[];
}

export const CONFIG_DETECTOR_TELA_PADRAO: ConfigDetectorTela = {
  habilitado: false,
  silencio_agente_segs: 25,
  detectar_urgencia_so: true,
  incluir_titulo_janela: false,
  regras: [],
};

const MAX_EPISODIOS_VISTOS = 500;

type OuvinteAlertasTela = () => void;

const alertasPorPeer = new Map<string, AlertaTelaRemota>();
const timersPorPeer = new Map<string, ReturnType<typeof setTimeout>>();
const episodiosVistos = new Set<string>();
const ouvintes = new Set<OuvinteAlertasTela>();

function notificarOuvintes(): void {
  for (const fn of ouvintes) {
    try {
      fn();
    } catch {
      // Um ouvinte com falha não deve impedir os demais.
    }
  }
}

function cancelarTimerPeer(deviceId: string): void {
  const timer = timersPorPeer.get(deviceId);
  if (timer !== undefined) {
    clearTimeout(timer);
    timersPorPeer.delete(deviceId);
  }
}

function expirou(alerta: AlertaTelaRemota, agora: number): boolean {
  const ttlMs = Math.max(0, alerta.ttl_segs) * 1000;
  return alerta.recebido_em + ttlMs <= agora;
}

function agendarExpiracao(alerta: AlertaTelaRemota, agora: number): void {
  cancelarTimerPeer(alerta.device_id);
  const restanteMs = alerta.recebido_em + Math.max(0, alerta.ttl_segs) * 1000 - agora;
  if (restanteMs <= 0) return;

  const timer = setTimeout(() => {
    timersPorPeer.delete(alerta.device_id);
    const atual = alertasPorPeer.get(alerta.device_id);
    if (atual && atual.episodio_id === alerta.episodio_id && expirou(atual, Date.now())) {
      alertasPorPeer.delete(alerta.device_id);
      notificarOuvintes();
    }
  }, restanteMs);

  // Evita prender o processo em testes CLI (Node/Bun) quando há timers pendentes.
  if (typeof timer === "object" && timer !== null && "unref" in timer && typeof timer.unref === "function") {
    timer.unref();
  }
  timersPorPeer.set(alerta.device_id, timer);
}

function marcarEpisodioVisto(episodioId: string): void {
  episodiosVistos.add(episodioId);
  if (episodiosVistos.size > MAX_EPISODIOS_VISTOS) {
    const maisAntigo = episodiosVistos.values().next().value;
    if (maisAntigo !== undefined) episodiosVistos.delete(maisAntigo);
  }
}

/**
 * Registra ou limpa um alerta de atenção na tela de um par remoto.
 * - `ativo: false` limpa o alerta correspondente ao `episodio_id` (ou do peer) sem disparar novo episódio.
 * - `ativo: true` deduplica o retorno `novoEpisodio` por `episodio_id` e agenda expiração por `ttl_segs`.
 */
export function registrarAlertaTela(
  entrada: EntradaAlertaTelaRemota,
  agora = Date.now(),
): ResultadoRegistroAlertaTela {
  const deviceId = entrada.device_id?.trim();
  const episodioId = entrada.episodio_id?.trim();
  if (!deviceId || !episodioId) {
    return { novoEpisodio: false, alerta: null };
  }

  if (!entrada.ativo) {
    let mudou = false;
    for (const [peerId, atual] of alertasPorPeer.entries()) {
      if (atual.episodio_id === episodioId || (peerId === deviceId && atual.episodio_id === episodioId)) {
        alertasPorPeer.delete(peerId);
        cancelarTimerPeer(peerId);
        mudou = true;
      }
    }
    episodiosVistos.delete(episodioId);
    if (mudou) notificarOuvintes();
    return { novoEpisodio: false, alerta: null };
  }

  const ttlSegs = Number.isFinite(entrada.ttl_segs) && entrada.ttl_segs > 0 ? entrada.ttl_segs : 30;
  const recebidoEm = Number.isFinite(entrada.recebido_em) ? Number(entrada.recebido_em) : agora;

  const alerta: AlertaTelaRemota = {
    device_id: deviceId,
    device_nome: entrada.device_nome?.trim() || deviceId.slice(0, 8),
    workspace_id: entrada.workspace_id ?? null,
    conversa_uuid: entrada.conversa_uuid ?? null,
    episodio_id: episodioId,
    origem: entrada.origem || "janela",
    resumo: entrada.resumo || "",
    ativo: true,
    ttl_segs: ttlSegs,
    recebido_em: recebidoEm,
  };

  if (expirou(alerta, agora)) {
    const atual = alertasPorPeer.get(deviceId);
    if (atual && atual.episodio_id === episodioId) {
      alertasPorPeer.delete(deviceId);
      cancelarTimerPeer(deviceId);
      notificarOuvintes();
    }
    return { novoEpisodio: false, alerta: null };
  }

  const novoEpisodio = !episodiosVistos.has(episodioId);
  marcarEpisodioVisto(episodioId);

  alertasPorPeer.set(deviceId, alerta);
  agendarExpiracao(alerta, agora);
  notificarOuvintes();

  return { novoEpisodio, alerta };
}

/** Dispensa manualmente o alerta ativo de um peer (ex.: ao clicar em "Abrir tela"). */
export function dispensarAlertaPeer(deviceId: string | null | undefined): boolean {
  const id = deviceId?.trim();
  if (!id) return false;
  cancelarTimerPeer(id);
  const removeu = alertasPorPeer.delete(id);
  if (removeu) notificarOuvintes();
  return removeu;
}

/** Retorna o alerta ativo mais recente para o peer, ou `null` se não houver ou já tiver expirado. */
export function alertaAtivoParaPeer(
  deviceId: string | null | undefined,
  agora = Date.now(),
): AlertaTelaRemota | null {
  const id = deviceId?.trim();
  if (!id) return null;
  const alerta = alertasPorPeer.get(id);
  if (!alerta) return null;
  if (expirou(alerta, agora)) {
    alertasPorPeer.delete(id);
    cancelarTimerPeer(id);
    notificarOuvintes();
    return null;
  }
  return alerta;
}

/** Lista todos os alertas ativos no momento, podando qualquer item expirado. */
export function listarAlertasTelaAtivos(agora = Date.now()): AlertaTelaRemota[] {
  const ativos: AlertaTelaRemota[] = [];
  let podou = false;
  for (const [peerId, alerta] of alertasPorPeer.entries()) {
    if (expirou(alerta, agora)) {
      alertasPorPeer.delete(peerId);
      cancelarTimerPeer(peerId);
      podou = true;
    } else {
      ativos.push(alerta);
    }
  }
  if (podou) notificarOuvintes();
  return ativos;
}

/** Assina mudanças na store de alertas de tela. Retorna função de cancelamento. */
export function assinarAlertasTela(ouvinte: OuvinteAlertasTela): () => void {
  ouvintes.add(ouvinte);
  return () => {
    ouvintes.delete(ouvinte);
  };
}

/** Limpa toda a store (alertas, timers e episódios vistos). Útil para testes e reset de sessão. */
export function limparAlertasTela(): void {
  for (const peerId of timersPorPeer.keys()) {
    cancelarTimerPeer(peerId);
  }
  const tinha = alertasPorPeer.size > 0;
  alertasPorPeer.clear();
  episodiosVistos.clear();
  if (tinha) notificarOuvintes();
}

// ---------- Cliente HTTP `/api/rede/tela/detector` ----------

const BASE_API: string =
  (import.meta as { env?: Record<string, string | undefined> }).env?.VITE_ATELIER_API ??
  "http://127.0.0.1:7477/api";

let tokenRedeCache: string | null = null;
let tokenRedePromessa: Promise<string | null> | null = null;

/** Obtém e mantém somente em RAM o token de sessão da janela (IPC Tauri `token_rede_janela`). */
async function obterTokenRede(): Promise<string | null> {
  if (tokenRedeCache) return tokenRedeCache;
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return null;
  if (!tokenRedePromessa) {
    tokenRedePromessa = import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke<string>("token_rede_janela"))
      .then((tok) => {
        tokenRedeCache = tok;
        return tok;
      })
      .catch((err) => {
        tokenRedePromessa = null;
        throw err;
      });
  }
  return tokenRedePromessa;
}

function normalizarRegra(r: Partial<RegraDetectorTela>): RegraDetectorTela {
  const regra: RegraDetectorTela = {
    nome: (r.nome ?? "").trim(),
    so_durante_turno_ativo: Boolean(r.so_durante_turno_ativo),
  };
  if (r.titulo_contem?.trim()) regra.titulo_contem = r.titulo_contem.trim();
  if (r.app_contem?.trim()) regra.app_contem = r.app_contem.trim();
  if (r.executavel_contem?.trim()) regra.executavel_contem = r.executavel_contem.trim();
  return regra;
}

function normalizarConfigDetector(raw: unknown): ConfigDetectorTela {
  const d = (raw && typeof raw === "object" ? raw : {}) as Partial<ConfigDetectorTela>;
  const silencio = Number(d.silencio_agente_segs);
  return {
    habilitado: Boolean(d.habilitado),
    silencio_agente_segs: Number.isFinite(silencio)
      ? Math.max(5, Math.min(120, Math.round(silencio)))
      : CONFIG_DETECTOR_TELA_PADRAO.silencio_agente_segs,
    detectar_urgencia_so:
      typeof d.detectar_urgencia_so === "boolean"
        ? d.detectar_urgencia_so
        : CONFIG_DETECTOR_TELA_PADRAO.detectar_urgencia_so,
    incluir_titulo_janela: Boolean(d.incluir_titulo_janela),
    regras: Array.isArray(d.regras) ? d.regras.map((r) => normalizarRegra(r)) : [],
  };
}

/**
 * Lê a configuração local do detector de atenção na tela (`GET /api/rede/tela/detector`).
 * Retorna `null` se o núcleo ainda devolver 404 (rota indisponível nesta versão).
 */
export async function obterConfigDetectorTela(signal?: AbortSignal): Promise<ConfigDetectorTela | null> {
  const token = await obterTokenRede();
  const headers: Record<string, string> = {};
  if (token) headers["x-atelier-rede-token"] = token;

  const r = await fetch(`${BASE_API}/rede/tela/detector`, {
    method: "GET",
    signal,
    headers,
  });
  if (r.status === 404) return null;
  const dados = await r.json().catch(() => ({}));
  if (!r.ok) {
    throw new Error((dados as { erro?: string }).erro ?? `erro ${r.status}`);
  }
  return normalizarConfigDetector(dados);
}

/**
 * Salva a configuração local do detector de atenção na tela (`PUT /api/rede/tela/detector`).
 */
export async function salvarConfigDetectorTela(
  cfg: ConfigDetectorTela,
  signal?: AbortSignal,
): Promise<ConfigDetectorTela> {
  const token = await obterTokenRede();
  const headers: Record<string, string> = { "Content-Type": "application/json" };
  if (token) headers["x-atelier-rede-token"] = token;

  const corpo = normalizarConfigDetector(cfg);
  const r = await fetch(`${BASE_API}/rede/tela/detector`, {
    method: "PUT",
    signal,
    headers,
    body: JSON.stringify(corpo),
  });
  const dados = await r.json().catch(() => ({}));
  if (!r.ok) {
    throw new Error((dados as { erro?: string }).erro ?? `erro ${r.status}`);
  }
  return normalizarConfigDetector(dados);
}
