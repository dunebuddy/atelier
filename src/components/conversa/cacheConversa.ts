// Cache LRU e hibernação de conversas montadas dentro de uma mesma aba (issues #98 e #128).
// Separa a ordem de uso recente (`recentes`, usada no despejo LRU) da ordem de montagem no DOM (`montadas`, estável
// para o React não mover nós e zerar `scrollTop` ao alternar entre conversas já carregadas).

/** Quantas conversas recentes ficam montadas por aba mesmo paradas (com a aba visível). */
export const LIMITE_CACHE_CONVERSAS = 2;

/** Tempo com a aba/bancada inativa antes de desmontar conversas paradas (preservando rolagem e rascunho). */
export const DORMIR_CONVERSA_MS = 2 * 60_000;

export interface EstadoAtividade {
  trabalhando?: boolean;
  iniciando?: boolean;
  equipeAtiva?: boolean;
  pendencias?: number;
}

export interface EstadoCacheConversas {
  /** IDs montados em ordem estável de entrada no DOM (nunca reordena nós já montados). */
  montadas: number[];
  /** IDs ordenados do mais recente (índice 0) para o menos recente. */
  recentes: number[];
}

export interface EstadoHibernadoConversa {
  scrollTop: number;
  colado: boolean;
  rascunho?: string;
}

const estadosHibernados = new Map<number, EstadoHibernadoConversa>();
const protecaoPorAba = new Map<string, boolean>();
const ouvintesAtividade = new Set<() => void>();

/** Salva rolagem e rascunho em memória leve antes de ocultar (`display: none`) ou desmontar uma conversa. */
export function salvarEstadoHibernado(id: number, estado: EstadoHibernadoConversa): void {
  estadosHibernados.set(id, estado);
}

/** Lê o último estado salvo de uma conversa hibernada/oculta. */
export function lerEstadoHibernado(id: number): EstadoHibernadoConversa | undefined {
  return estadosHibernados.get(id);
}

/** Remove o estado hibernado de uma conversa (ex.: ao apagá-la). */
export function limparEstadoHibernado(id: number): void {
  estadosHibernados.delete(id);
}

/** Registra se uma aba de conversa possui alguma conversa protegida (trabalhando/iniciando/equipe/pendência). */
export function registrarProtecaoAbaConversa(abaId: string, protegida: boolean): void {
  const anterior = protecaoPorAba.get(abaId);
  if (anterior === protegida) return;
  protecaoPorAba.set(abaId, protegida);
  for (const f of ouvintesAtividade) f();
}

/** Limpa o registro de proteção ao desmontar uma aba de conversa. */
export function limparProtecaoAbaConversa(abaId: string): void {
  if (!protecaoPorAba.delete(abaId)) return;
  for (const f of ouvintesAtividade) f();
}

/** Informa se a aba de conversa `abaId` tem alguma conversa protegida em execução. */
export function abaConversaProtegida(abaId: string): boolean {
  return protecaoPorAba.get(abaId) === true;
}

/** Permite ao Painel reavaliar a hibernação quando uma conversa protegida termina de trabalhar. */
export function assinarAtividadeConversas(ouvinte: () => void): () => void {
  ouvintesAtividade.add(ouvinte);
  return () => {
    ouvintesAtividade.delete(ouvinte);
  };
}

/** Conversa que não pode ser despejada/hibernada enquanto estiver neste estado. */
export function conversaProtegida(e: EstadoAtividade | undefined): boolean {
  if (!e) return false;
  return Boolean(e.trabalhando || e.iniciando || e.equipeAtiva || (e.pendencias ?? 0) > 0);
}

export function cacheInicial(id: number): EstadoCacheConversas {
  return { montadas: [id], recentes: [id] };
}

function mesmaLista(a: number[], b: number[]): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

function aplicarLimite(
  montadas: number[],
  recentes: number[],
  ativaId: number | null,
  atividades: ReadonlyMap<number, EstadoAtividade>,
  limite: number,
): EstadoCacheConversas {
  const mantidas = new Set<number>();
  const novasRecentes: number[] = [];
  for (let i = 0; i < recentes.length; i++) {
    const cid = recentes[i];
    if (i < limite || (ativaId != null && cid === ativaId) || conversaProtegida(atividades.get(cid))) {
      mantidas.add(cid);
      novasRecentes.push(cid);
    }
  }
  const novasMontadas = montadas.filter((cid) => mantidas.has(cid));
  for (const cid of novasRecentes) {
    if (!novasMontadas.includes(cid)) novasMontadas.push(cid);
  }
  return { montadas: novasMontadas, recentes: novasRecentes };
}

/** Marca `id` como conversa ativa/mais recente e despeja conversas paradas além do limite LRU. */
export function acessarConversa(
  estado: EstadoCacheConversas,
  id: number,
  atividades: ReadonlyMap<number, EstadoAtividade>,
  limite = LIMITE_CACHE_CONVERSAS,
): EstadoCacheConversas {
  const recentes = [id, ...estado.recentes.filter((x) => x !== id)];
  const montadas = estado.montadas.includes(id) ? estado.montadas : [...estado.montadas, id];
  const proximo = aplicarLimite(montadas, recentes, id, atividades, limite);
  if (mesmaLista(estado.montadas, proximo.montadas) && mesmaLista(estado.recentes, proximo.recentes)) {
    return estado;
  }
  return proximo;
}

/** Reavalia o limite LRU quando alguma conversa muda de atividade (ex.: terminou um turno e já estava além do limite). */
export function podarCache(
  estado: EstadoCacheConversas,
  ativaId: number,
  atividades: ReadonlyMap<number, EstadoAtividade>,
  limite = LIMITE_CACHE_CONVERSAS,
): EstadoCacheConversas {
  const recentes = estado.recentes.includes(ativaId) ? estado.recentes : [ativaId, ...estado.recentes];
  const montadas = estado.montadas.includes(ativaId) ? estado.montadas : [...estado.montadas, ativaId];
  const proximo = aplicarLimite(montadas, recentes, ativaId, atividades, limite);
  if (mesmaLista(estado.montadas, proximo.montadas) && mesmaLista(estado.recentes, proximo.recentes)) {
    return estado;
  }
  return proximo;
}

/** Desmonta todas as conversas paradas do cache (usado após 2 min de inatividade ou ao ir para a bandeja).
 *  Mantém apenas conversas protegidas (trabalhando/iniciando/equipe ativa/pendências) e, opcionalmente, `manterId`. */
export function hibernarCache(
  estado: EstadoCacheConversas,
  atividades: ReadonlyMap<number, EstadoAtividade>,
  manterId: number | null = null,
): EstadoCacheConversas {
  const proximo = aplicarLimite(estado.montadas, estado.recentes, manterId, atividades, 0);
  if (mesmaLista(estado.montadas, proximo.montadas) && mesmaLista(estado.recentes, proximo.recentes)) {
    return estado;
  }
  return proximo;
}

/** Remove `id` do cache (ao encerrar uma conversa oculta, apagá-la ou quando outra aba assume a conversa). */
export function removerDoCache(estado: EstadoCacheConversas, id: number): EstadoCacheConversas {
  if (!estado.montadas.includes(id) && !estado.recentes.includes(id)) return estado;
  return {
    montadas: estado.montadas.filter((x) => x !== id),
    recentes: estado.recentes.filter((x) => x !== id),
  };
}
