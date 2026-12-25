// Janela inicial de eventos renderizados no Fio de conversas longas (issue #146).
// Mantém no DOM apenas os últimos eventos recentes por padrão e expande sob demanda
// (ou automaticamente ao saltar para uma referência, pendência ou arquivo antigo).
// Estruturado para a Onda 2 conectar `GET /api/conversas/{id}/eventos?antes_de=...`.

/** Quantidade inicial de eventos exibidos a partir do fim da conversa. */
export const TAMANHO_JANELA_EVENTOS = 100;

/** Quantidade de eventos adicionados a cada clique em "Carregar anteriores". */
export const PASSO_JANELA_EVENTOS = 100;

export interface EstadoJanelaEventos {
  /** Quantos eventos a partir do fim do array local `eventos` estão incluídos na janela. */
  visiveis: number;
  /** Reservado para a Onda 2: eventos mais antigos ainda não carregados do núcleo (`antes_de`). */
  maisNoServidor?: number;
}

export interface RecorteJanelaEventos {
  /** Primeiro índice incluído na janela (0 quando toda a lista local está visível). */
  inicio: number;
  /** Quantidade de eventos locais ocultos antes de `inicio`. */
  ocultos: number;
}

export function janelaInicial(tamanho = TAMANHO_JANELA_EVENTOS): EstadoJanelaEventos {
  return { visiveis: Math.max(1, tamanho) };
}

export function calcularRecorteJanela(totalEventos: number, visiveis: number): RecorteJanelaEventos {
  if (totalEventos <= 0) return { inicio: 0, ocultos: 0 };
  const inicio = Math.max(0, totalEventos - Math.max(1, visiveis));
  return { inicio, ocultos: inicio };
}

/** Expande a janela local em mais `passo` eventos anteriores. */
export function expandirJanela(
  estado: EstadoJanelaEventos,
  passo = PASSO_JANELA_EVENTOS,
): EstadoJanelaEventos {
  return {
    ...estado,
    visiveis: estado.visiveis + Math.max(1, passo),
  };
}

/** Garante que `indiceAlvo` (ex.: salto para referência, pendência ou diff) esteja dentro da janela. */
export function expandirParaIncluir(
  estado: EstadoJanelaEventos,
  totalEventos: number,
  indiceAlvo: number,
  margem = 20,
): EstadoJanelaEventos {
  if (totalEventos <= 0 || indiceAlvo < 0 || indiceAlvo >= totalEventos) return estado;
  const inicioAtual = Math.max(0, totalEventos - Math.max(1, estado.visiveis));
  if (indiceAlvo >= inicioAtual) return estado;
  const inicioDesejado = Math.max(0, indiceAlvo - Math.max(0, margem));
  const novosVisiveis = totalEventos - inicioDesejado;
  if (novosVisiveis <= estado.visiveis) return estado;
  return {
    ...estado,
    visiveis: novosVisiveis,
  };
}
