// O que a tela de desempenho lê do núcleo e como escreve os números e os nomes das etapas.

import { BASE } from "../../api";

export interface Numeros { contagem: number; mediana: number; p95: number }
export interface Etapa extends Numeros { etapa: string; pior: number; antes: Numeros | null; mudou: number | null }
export interface PontoDeRecurso {
  t: number;
  memoria?: number; memoria_pico?: number; memoria_total?: number; memoria_total_pico?: number;
  cpu?: number; cpu_pico?: number; cpu_total?: number; cpu_total_pico?: number;
}
export interface Geral {
  de: number; ate: number;
  etapas: Etapa[];
  comparado_com: { versao?: string; de?: number; ate?: number } | null;
  versoes: string[]; maquinas: string[];
  recursos: PontoDeRecurso[];
  ativa: boolean; retencao_dias: number; max_mb: number; pasta: string; bytes: number; dias_gravados: number; perdidos: number;
}
export interface Caso { quando: number; etapa: string; duracao_ms: number; detalhe: string | null; versao: string; maquina: string }
export interface Serie { serie: (Numeros & { t: number })[]; piores: Caso[] }
export interface Volta { junto: Caso[]; recursos: { memoria?: number; memoria_total?: number; cpu?: number; cpu_total?: number } }

export interface Filtro { dias: number; versao: string; maquina: string }
export type Grao = "hora" | "dia" | "semana";

async function ler<T>(caminho: string, q: Record<string, string>): Promise<T> {
  const r = await fetch(`${BASE}/telemetria${caminho}?${new URLSearchParams(q)}`);
  const d = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(d.erro ?? `erro ${r.status}`);
  return d as T;
}

const doFiltro = (f: Filtro) => ({ dias: String(f.dias), versao: f.versao, maquina: f.maquina });

export const lerGeral = (f: Filtro) => ler<Geral>("", doFiltro(f));
export const lerEtapa = (f: Filtro, etapa: string, grao: Grao) => ler<Serie>("/etapa", { ...doFiltro(f), etapa, grao });
export const lerVolta = (c: Caso) => ler<Volta>("/caso", { quando: String(c.quando), duracao: String(c.duracao_ms) });

export type Grupo = "app" | "agente" | "nucleo";

const NOMES: Record<string, string> = {
  "abrir.app": "Abrir o app até ficar pronto",
  "abrir.tela": "Carregar a tela",
  "abrir.documento": "Abrir um documento",
  "abrir.visao": "Abrir uma visão",
  "abrir.conversa": "Abrir uma conversa",
  "ditado.transcrever": "Ditado: transcrever ao terminar",
  "agente.abrir": "Ligar o agente",
  "agente.primeira_resposta": "Primeira resposta do agente",
  "agente.turno": "Resposta inteira do agente",
  "sqlite.lenta": "Consulta lenta no banco",
};

export const nomeDaEtapa = (e: string) => NOMES[e] ?? (e.startsWith("api ") ? e.slice(4).replace("/api", "") : e);

export const grupoDaEtapa = (e: string): Grupo =>
  e.startsWith("api ") || e.startsWith("sqlite.") ? "nucleo" : e.startsWith("agente.") ? "agente" : "app";

const n = (v: number, casas: number) => v.toLocaleString("pt-BR", { maximumFractionDigits: casas });

export function tempo(ms: number) {
  if (ms < 10) return `${n(ms, 1)} ms`;
  if (ms < 1000) return `${n(ms, 0)} ms`;
  if (ms < 60_000) return `${n(ms / 1000, ms < 10_000 ? 2 : 1)} s`;
  return `${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`;
}

export const megas = (v: number) => (v >= 1024 ? `${n(v / 1024, 2)} GB` : `${n(v, 0)} MB`);
export const porcento = (v: number) => `${n(v, v < 10 ? 1 : 0)}%`;
export const vezes = (v: number) => v.toLocaleString("pt-BR");

/** Data curta e hora, para eixos, dicas e listas. */
export function quandoFoi(t: number, jeito: "hora" | "dia" | "completo" = "completo") {
  const d = new Date(t);
  const dia = d.toLocaleDateString("pt-BR", { day: "2-digit", month: "2-digit" });
  const hora = d.toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
  return jeito === "dia" ? dia : jeito === "hora" ? hora : `${dia} ${hora}:${String(d.getSeconds()).padStart(2, "0")}`;
}
