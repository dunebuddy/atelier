// Referências na conversa (#81): apontar para uma mensagem, um trecho selecionado ou uma imagem
// ao escrever/ditar, manter a cópia preservada no balão e navegar de volta ao original.
import { createContext } from "react";
import { nomeDo } from "./agentes";
import { hora } from "./hora";

export type TipoReferencia = "mensagem" | "trecho" | "imagem" | (string & {});

export interface Referencia {
  tipo: TipoReferencia;
  /** Índice do evento original no fio da conversa (para rolar e destacar ao clicar). */
  evento?: number;
  /** Quem disse/mostrou: "usuario" ou id do agente ("claude", "codex", ...). */
  autor?: string;
  /** Data/hora ISO do evento original. */
  hora?: string;
  /** Cópia preservada do texto citado (trecho selecionado ou mensagem inteira). */
  texto?: string;
  /** Caminho do arquivo no disco (para tipo === "imagem"). */
  caminho?: string;
  /** Nome curto legível (ex.: nome do arquivo da imagem). */
  nome?: string;
}

/** Contexto opcional para qualquer imagem/bloco dentro da conversa acionar "Responder a isto". */
export interface AcoesReferencia {
  adicionar: (ref: Referencia) => void;
  irPara: (ref: Referencia) => boolean;
}

export const ReferenciaContext = createContext<AcoesReferencia | null>(null);

/** Contexto opcional para a imagem dentro do Markdown saber o evento/autor/hora de onde veio. */
export const OrigemMensagemContext = createContext<{ evento: number; autor: string; hora?: string } | null>(null);

export function mesmaReferencia(a: Referencia, b: Referencia): boolean {
  return (
    a.tipo === b.tipo &&
    a.evento === b.evento &&
    (a.caminho ?? "") === (b.caminho ?? "") &&
    (a.texto ?? "").trim() === (b.texto ?? "").trim()
  );
}

/** Adiciona uma referência sem duplicar idênticas; devolve a nova lista e se já existia. */
export function juntarReferencia(lista: Referencia[], nova: Referencia): { lista: Referencia[]; jaTinha: boolean } {
  const limpa: Referencia = {
    ...nova,
    texto: nova.texto?.trim() || undefined,
    caminho: nova.caminho?.trim() || undefined,
    nome: nova.nome?.trim() || undefined,
  };
  if (!limpa.texto && !limpa.caminho && !limpa.nome) {
    return { lista, jaTinha: true };
  }
  if (lista.some((x) => mesmaReferencia(x, limpa))) {
    return { lista, jaTinha: true };
  }
  return { lista: [...lista, limpa], jaTinha: false };
}

export function rotuloAutorReferencia(autor?: string): string {
  if (!autor) return "";
  if (autor === "usuario" || autor === "paulo") return "Você";
  return nomeDo(autor);
}

/** Primeira linha resumida de um texto citado (para exibir na etiqueta/chip). */
export function primeiraLinha(texto?: string, max = 72): string {
  if (!texto) return "";
  const linha = texto
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find(Boolean) ?? "";
  if (linha.length <= max) return linha;
  return `${linha.slice(0, max - 1).trimEnd()}…`;
}

export function tituloReferencia(r: Referencia): string {
  const quem = rotuloAutorReferencia(r.autor);
  const h = hora(r.hora);
  const cab = [
    r.tipo === "imagem" ? "Imagem" : r.tipo === "trecho" ? "Trecho" : "Mensagem",
    quem ? `de ${quem}` : "",
    h ? `às ${h}` : "",
  ].filter(Boolean).join(" ");
  if (r.tipo === "imagem") {
    return [cab, r.nome || r.caminho].filter(Boolean).join("\n");
  }
  return [cab, r.texto].filter(Boolean).join("\n\n");
}

/** Captura o texto selecionado atualmente se (e somente se) a seleção estiver dentro de `el`. */
export function selecaoDentroDe(el: Element | null): string {
  if (!el) return "";
  const s = window.getSelection();
  if (!s || s.isCollapsed || s.rangeCount === 0) return "";
  const texto = s.toString().trim();
  if (!texto) return "";
  const range = s.getRangeAt(0);
  const ancestral = range.commonAncestorContainer;
  const no = ancestral.nodeType === Node.ELEMENT_NODE ? (ancestral as Element) : ancestral.parentElement;
  if (!no || !el.contains(no)) return "";
  return texto;
}

const CHAVE_REFS = (id: number) => `atelier.conversa.refs.${id}`;

export function lerReferenciasGuardadas(id: number): Referencia[] {
  try {
    const bruto = localStorage.getItem(CHAVE_REFS(id));
    if (!bruto) return [];
    const l = JSON.parse(bruto);
    return Array.isArray(l) ? l : [];
  } catch {
    return [];
  }
}

export function guardarReferencias(id: number, lista: Referencia[]) {
  try {
    if (lista.length) localStorage.setItem(CHAVE_REFS(id), JSON.stringify(lista));
    else localStorage.removeItem(CHAVE_REFS(id));
  } catch {
    // armazenamento cheio: segue só em memória
  }
}
