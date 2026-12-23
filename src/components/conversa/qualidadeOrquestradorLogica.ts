// Qualidade do orquestrador (#103): a lógica pura da tela (rótulos, formatos, filtro e ordem), sem React,
// para testar direto no Bun/Node (scripts/teste-qualidade-orquestrador.mjs).
import type { LinhaMatrizOrq, RegistroTarefaOrq, SugestaoCartelaOrq } from "../../api";

export const ROTULO_TIPO: Record<string, string> = {
  correcao: "Correção",
  funcionalidade: "Funcionalidade",
  tela: "Interface / Tela",
  teste: "Testes",
  revisao: "Revisão",
  pesquisa: "Pesquisa",
  documento: "Documento",
  edicao: "Edição mecânica",
  outro: "Outro",
};

/** O nome legível do tipo de trabalho; um tipo que o núcleo ainda não conhece aparece como veio. */
export const rotuloTipo = (tipo: string): string => ROTULO_TIPO[tipo] ?? tipo;

export const ROTULO_ACAO: Record<SugestaoCartelaOrq["acao"], string> = {
  subir: "Subir modelo",
  baixar: "Balizar para baixo",
  retestar: "Re-testar",
};

/** Dólar com duas casas. `null` é "desconhecido" (ou "—" no formato compacto), nunca "$0.00": agente sem tokens não custou zero. */
export function formatarUsd(v: number | null | undefined, compacto = false): string {
  if (v == null || !Number.isFinite(v)) return compacto ? "—" : "desconhecido";
  if (v > 0 && v < 0.005) return "<$0.01";
  return `$${v.toFixed(2)}`;
}

/** "42 s" abaixo de um minuto; "2m 15s" a partir dele; "—" sem medida. */
export function formatarDuracaoSeg(s: number | null | undefined): string {
  if (s == null || !Number.isFinite(s)) return "—";
  const total = Math.max(0, Math.round(s));
  if (total < 60) return `${total} s`;
  return `${Math.floor(total / 60)}m ${total % 60}s`;
}

function compactar(n: number): string {
  const curto = (x: number) => x.toFixed(1).replace(/\.0$/, "").replace(".", ",");
  if (n < 1000) return String(Math.round(n));
  if (n < 1_000_000) return `${curto(n / 1000)}k`;
  return `${curto(n / 1_000_000)}M`;
}

/** "18,2k in · 1,4k out · 14,5k cache"; "desconhecido" quando o agente não informou entrada nem saída. */
export function formatarTokens(r: Pick<RegistroTarefaOrq, "tokens_entrada" | "tokens_saida" | "tokens_cache_leitura">): string {
  if (r.tokens_entrada == null && r.tokens_saida == null) return "desconhecido";
  const partes: string[] = [];
  if (r.tokens_entrada != null) partes.push(`${compactar(r.tokens_entrada)} in`);
  if (r.tokens_saida != null) partes.push(`${compactar(r.tokens_saida)} out`);
  if (r.tokens_cache_leitura != null && r.tokens_cache_leitura > 0) partes.push(`${compactar(r.tokens_cache_leitura)} cache`);
  return partes.join(" · ");
}

export type OrdemMatriz = "custo_efetivo" | "tokens" | "taxa_primeira" | "nota" | "tempo" | "tarefas" | "voltas" | "tipo" | "modelo";
export type Direcao = "asc" | "desc";

/** O sentido que faz sentido de cara: barato, rápido e poucas voltas primeiro; acerto, nota e amostra maiores primeiro. */
export const DIRECAO_PADRAO: Record<OrdemMatriz, Direcao> = {
  custo_efetivo: "asc",
  tokens: "asc",
  taxa_primeira: "desc",
  nota: "desc",
  tempo: "asc",
  tarefas: "desc",
  voltas: "asc",
  tipo: "asc",
  modelo: "asc",
};

function valorDe(l: LinhaMatrizOrq, por: OrdemMatriz): number | string | null {
  switch (por) {
    case "custo_efetivo": return l.custo_efetivo_medio_usd;
    case "tokens": return l.tokens_entrada_medio == null && l.tokens_saida_medio == null ? null : (l.tokens_entrada_medio ?? 0) + (l.tokens_saida_medio ?? 0);
    case "taxa_primeira": return l.taxa_primeira_pct;
    case "nota": return l.nota_media;
    case "tempo": return l.tempo_mediano_seg;
    case "tarefas": return l.tarefas;
    case "voltas": return l.voltas_medias;
    case "tipo": return rotuloTipo(l.tipo);
    case "modelo": return l.nome_modelo;
  }
}

/** Filtra por tipo (`"todos"` ou um tipo) e ordena; quem não tem o valor fica sempre por último, em qualquer sentido. */
export function filtrarEOrdenarMatriz(
  matriz: LinhaMatrizOrq[],
  filtroTipo: string,
  ordenarPor: OrdemMatriz,
  direcao: Direcao = DIRECAO_PADRAO[ordenarPor],
): LinhaMatrizOrq[] {
  const sinal = direcao === "asc" ? 1 : -1;
  return matriz
    .filter((l) => filtroTipo === "todos" || l.tipo === filtroTipo)
    .map((l, i) => ({ l, i, v: valorDe(l, ordenarPor) }))
    .sort((a, b) => {
      if (a.v == null && b.v == null) return a.i - b.i;
      if (a.v == null) return 1;
      if (b.v == null) return -1;
      const c = typeof a.v === "string" || typeof b.v === "string"
        ? String(a.v).localeCompare(String(b.v), "pt-BR")
        : a.v - b.v;
      return c !== 0 ? c * sinal : a.i - b.i;
    })
    .map((x) => x.l);
}

/** A nota que vale: a do Paulo prevalece sobre a do orquestrador. */
export const notaEfetiva = (r: Pick<RegistroTarefaOrq, "nota_paulo" | "nota_orquestrador">): number | null =>
  r.nota_paulo ?? r.nota_orquestrador;

/** O consumo médio de tokens de uma linha da matriz, no mesmo formato de uma tarefa. */
export const formatarTokensMedios = (l: Pick<LinhaMatrizOrq, "tokens_entrada_medio" | "tokens_saida_medio" | "tokens_cache_medio">): string =>
  formatarTokens({
    tokens_entrada: l.tokens_entrada_medio ?? null,
    tokens_saida: l.tokens_saida_medio ?? null,
    tokens_cache_leitura: l.tokens_cache_medio ?? null,
  });

/** Dólar aproximado para a equipe ao vivo, à moda da tela ("~$0,04"). Sem valor: `null`, nunca "$0". */
export function formatarUsdAprox(v: number | null | undefined): string | null {
  if (v == null || !Number.isFinite(v)) return null;
  return `~${formatarUsd(v).replace(".", ",")}`;
}

/** O que uma tarefa da equipe tem de medida (a forma que o núcleo manda em cada trabalho). */
export interface UsoDeTrabalho {
  estado: string;
  tokens_entrada?: number | null;
  tokens_saida?: number | null;
  tokens_cache_leitura?: number | null;
  tokens_cache_escrita?: number | null;
  custo_equiv_usd?: number | null;
}

const EM_ANDAMENTO = new Set(["fila", "rodando", "esperando"]);
const temTokens = (t: UsoDeTrabalho) => t.tokens_entrada != null || t.tokens_saida != null;

/** "18,2k in · 1,4k out · ~$0,04" na linha da tarefa; "tokens desc." se terminou sem informar; nada enquanto não há o que mostrar. */
export function usoDaTarefa(t: UsoDeTrabalho): string | null {
  if (!temTokens(t)) return EM_ANDAMENTO.has(t.estado) ? null : "tokens desc.";
  const custo = formatarUsdAprox(t.custo_equiv_usd);
  return [formatarTokens({ tokens_entrada: t.tokens_entrada ?? null, tokens_saida: t.tokens_saida ?? null, tokens_cache_leitura: t.tokens_cache_leitura ?? null }), custo].filter(Boolean).join(" · ");
}

export interface ResumoCiclo {
  tarefas: number;
  tokens: number;
  custo: number | null;
  semTokens: number;
  texto: string;
}

/** O resumo do ciclo: quantas tarefas, os tokens conhecidos (entrada + saída), o custo equivalente e quantas terminaram sem informar. */
export function resumirCicloTrabalhos(lista: UsoDeTrabalho[]): ResumoCiclo | null {
  if (!lista.length) return null;
  let tokens = 0;
  let custo: number | null = null;
  let semTokens = 0;
  for (const t of lista) {
    if (temTokens(t)) tokens += (t.tokens_entrada ?? 0) + (t.tokens_saida ?? 0);
    else if (!EM_ANDAMENTO.has(t.estado)) semTokens++;
    if (t.custo_equiv_usd != null) custo = (custo ?? 0) + t.custo_equiv_usd;
  }
  const partes = [`${lista.length} ${lista.length === 1 ? "tarefa" : "tarefas"}`];
  if (tokens > 0) partes.push(`${compactar(tokens)} tokens`);
  const c = formatarUsdAprox(custo);
  if (c) partes.push(`${c} equiv.`);
  if (semTokens > 0) partes.push(`+${semTokens} sem tokens`);
  return { tarefas: lista.length, tokens, custo, semTokens, texto: `Ciclo: ${partes.join(" · ")}` };
}
