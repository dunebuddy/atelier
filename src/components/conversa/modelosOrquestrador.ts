// Os modelos que o orquestrador conhece: a diretiva de fábrica de cada um e o que cada provedor consegue fazer. A lista
// mora no núcleo (o agente lê a mesma); a pessoa pode mudar a diretiva em Configurações → Orquestrador, e a de lá é para
// onde "Voltar ao original" volta.
import catalogo from "../../../core/src/conversa/catalogo.json";
import type { AgenteId } from "./agentes";

export type ProvedorId = "anthropic" | "openai" | "google";
export interface ModeloOrq {
  id: string; nome: string;
  /** 1 (o mais leve e barato) a 4 (o mais forte e caro) */
  gasto: number;
  /** não vem marcado no Mix & match (ex.: pode cobrar crédito à parte) */
  desligado?: string;
  /** a primeira parte (até a linha em branco) é o resumo que aparece na lista */
  diretiva: string;
}
export type CapacidadeId = "ver_imagem" | "criar_imagem" | "editar_imagem" | "analisar_video" | "criar_video" | "ouvir_audio" | "criar_audio" | "ler_pdf" | "buscar_web" | "usar_navegador";
/** `como`: com o que faz (aparece embaixo da marca). `null`: não faz. Sem entrada: ainda não confirmado. */
export type Faz = { como?: string; melhor?: boolean } | null;
export interface ProvedorOrq { id: ProvedorId; nome: string; agente: AgenteId; faz: Partial<Record<CapacidadeId, Faz>>; modelos: ModeloOrq[] }

export const CAPACIDADES = catalogo.capacidades as { id: CapacidadeId; nome: string }[];
export const PROVEDORES = catalogo.provedores as unknown as ProvedorOrq[];
export const FAZ = Object.fromEntries(PROVEDORES.map((p) => [p.id, p.faz])) as Record<ProvedorId, ProvedorOrq["faz"]>;
