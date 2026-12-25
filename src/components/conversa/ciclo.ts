// O ciclo atual do painel ao lado da conversa: começa quando começou a lista de tarefas de agora (o mesmo marco que manda
// a de antes para "Listas anteriores"). Sem lista, tudo é do ciclo atual.
import { ativa, type Espera, type Trabalho } from "./Trabalhos";
import { correspondeAoTrabalho } from "./tarefas";

export interface Ciclo {
  /** há lista de tarefas: só então existe um "antes" */
  temLista: boolean;
  /** índice em que começa, no fio da conversa */
  inicio: number;
  tarefa: (t: Trabalho) => boolean;
  espera: (e: Espera) => boolean;
}

interface Lista { itens: { texto: string }[]; inicio?: number | null; inicio_em?: string | null; evento?: number | null; desde?: string | null }
/** O que leva o relato de tarefas: um evento do fio, ou uma mensagem que espera a vez. */
interface ComRelato { tipo?: string; tarefas?: unknown; retorno?: unknown }

const relatadas = (l: unknown) => (Array.isArray(l) ? (l as { id: number }[]).map((t) => t.id) : []);

export function cicloDe(lista: Lista | null | undefined, eventos: (ComRelato | undefined)[], fila: ComRelato[], baseSeq = 0): Ciclo {
  if (!lista?.itens.length) return { temLista: false, inicio: 0, tarefa: () => true, espera: () => true };
  // lista gravada antes desta conta: a mensagem e a hora em que ela começou (seq absoluto)
  const inicio = lista.inicio ?? lista.evento ?? 0;
  const inicioLocal = Math.max(0, inicio - baseSeq);
  const em = Date.parse(lista.inicio_em ?? lista.desde ?? "") || 0;
  const depois = (quando?: string | null) => !!quando && Date.parse(quando) >= em;
  const itens = lista.itens.map((t) => t.texto);
  // o relato que o orquestrador ainda não leu, ou que leu neste ciclo
  const relatos = new Set([
    ...fila.flatMap((m) => relatadas(m.retorno)),
    ...eventos.slice(inicioLocal).flatMap((e) => (e?.tipo === "retorno" ? relatadas(e.tarefas) : [])),
  ]);
  return {
    temLista: true,
    inicio,
    tarefa: (t) => ativa(t) || itens.some((x) => correspondeAoTrabalho(t, x)) || relatos.has(t.id) || depois(t.terminou_em),
    espera: (e) => !e.fim || depois(e.terminou_em),
  };
}

/** [o que é do ciclo atual, o de antes], na ordem em que vieram. */
export function separar<T>(lista: T[], atual: (x: T) => boolean): [T[], T[]] {
  const agora: T[] = [], antes: T[] = [];
  for (const x of lista) (atual(x) ? agora : antes).push(x);
  return [agora, antes];
}
