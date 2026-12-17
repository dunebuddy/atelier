// Cache LRU de conversas montadas dentro de uma mesma aba (issue #128).
// Separa a ordem de uso recente (`recentes`, usada no despejo LRU) da ordem de montagem no DOM (`montadas`, estável
// para o React não mover nós e zerar `scrollTop` ao alternar entre conversas já carregadas).

/** Quantas conversas recentes ficam montadas por aba mesmo paradas. */
export const LIMITE_CACHE_CONVERSAS = 6;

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

/** Conversa que não pode ser despejada do cache LRU enquanto estiver neste estado. */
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
  ativaId: number,
  atividades: ReadonlyMap<number, EstadoAtividade>,
  limite: number,
): EstadoCacheConversas {
  const mantidas = new Set<number>();
  const novasRecentes: number[] = [];
  for (let i = 0; i < recentes.length; i++) {
    const cid = recentes[i];
    if (i < limite || cid === ativaId || conversaProtegida(atividades.get(cid))) {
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

/** Reavalia o limite LRU quando alguma conversa muda de atividade (ex.: terminou um turno e já estava além das 6). */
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

/** Remove `id` do cache (ao encerrar uma conversa oculta, apagá-la ou quando outra aba assume a conversa). */
export function removerDoCache(estado: EstadoCacheConversas, id: number): EstadoCacheConversas {
  if (!estado.montadas.includes(id) && !estado.recentes.includes(id)) return estado;
  return {
    montadas: estado.montadas.filter((x) => x !== id),
    recentes: estado.recentes.filter((x) => x !== id),
  };
}
