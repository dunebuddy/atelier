// O que os pedaços do editor de Markdown compartilham: a pasta do arquivo, o foco, o que está à mostra.
import { EditorState, Facet, StateEffect, StateField, Text } from "@codemirror/state";
import { EditorView, ViewPlugin } from "@codemirror/view";
import { syntaxTree } from "@codemirror/language";
import { searchPanelOpen } from "@codemirror/search";
import type { DocComPasta } from "./links";

export interface Contexto {
  /** pasta do arquivo: imagens e links relativos saem dela */
  pasta: string;
  abrirLink: (url: string) => void;
  abrirDocumento: (codigo: string) => void;
  /** código do documento atual (o "este" de ```atelier-lista e destino de guardarNoCofre) */
  codigo?: string;
  /** clique/Ctrl+clique em menção `#código` ou item da lista ao vivo (tem prioridade sobre `abrirDocumento`) */
  aoMencao?: (codigo: string) => void;
  /** "Escolher arquivo…" do autocomplete de caminho: abre o diálogo, traz para insumos/ e devolve caminhos relativos */
  aoEscolherArquivo?: () => Promise<string[]>;
  /** documentos ligados a este que têm pasta (oferecidos na raiz do autocomplete de caminho) */
  relacionados?: () => Promise<DocComPasta[]>;
}
export const contexto = Facet.define<Contexto, Contexto>({
  combine: (v) => v[0] ?? { pasta: "", abrirLink: () => {}, abrirDocumento: () => {} },
});

/** Vários trechos de várias linhas entram assim: texto com "\n" solto numa mudança ficaria dentro de uma linha só
 *  nos arquivos com quebra do Windows. */
export const texto = (s: string) => Text.of(s.split("\n"));

/** Ctrl+clique num link ou num `#código`. Devolve true se era um. */
export function seguir(view: EditorView, e: MouseEvent): boolean {
  if (e.button !== 0 || !(e.ctrlKey || e.metaKey)) return false;
  const alvo = (e.target as HTMLElement).closest<HTMLElement>("[data-url], [data-codigo]");
  if (!alvo) return false;
  e.preventDefault();
  const c = view.state.facet(contexto);
  if (alvo.dataset.codigo) {
    if (c.aoMencao) c.aoMencao(alvo.dataset.codigo);
    else c.abrirDocumento(alvo.dataset.codigo);
  } else {
    c.abrirLink(alvo.dataset.url!);
  }
  return true;
}

// ---------------------------------------------------------------- foco e arrasto

const focou = StateEffect.define<boolean>();
const comFoco = StateField.define<boolean>({
  create: () => false,
  update: (v, tr) => tr.effects.reduce((a, e) => (e.is(focou) ? e.value : a), v),
});

const arrastou = StateEffect.define<boolean>();
/** Com o botão do mouse apertado nada muda de lugar: a marcação que aparecesse empurraria o texto sob o ponteiro. */
export const arrastando = StateField.define<boolean>({
  create: () => false,
  update: (v, tr) => tr.effects.reduce((a, e) => (e.is(arrastou) ? e.value : a), v),
});

const soltar = ViewPlugin.fromClass(
  class {
    subir = () => { if (this.view.state.field(arrastando)) this.view.dispatch({ effects: arrastou.of(false) }); };
    constructor(readonly view: EditorView) { window.addEventListener("mouseup", this.subir); }
    destroy() { window.removeEventListener("mouseup", this.subir); }
  },
  { eventHandlers: { mousedown(e) { if (e.button === 0) this.view.dispatch({ effects: arrastou.of(true) }); } } },
);

export const estados = [
  comFoco,
  arrastando,
  soltar,
  EditorView.focusChangeEffect.of((_s, f) => focou.of(f)),
];

/** A marcação deste trecho aparece: o cursor (ou a seleção) passa por alguma linha dele, com o editor em uso. */
export function revelado(state: EditorState, de: number, ate: number = de): boolean {
  if (!state.field(comFoco) && !searchPanelOpen(state)) return false;
  const a = state.doc.lineAt(de).from, b = state.doc.lineAt(ate).to;
  return state.selection.ranges.some((r) => r.from <= b && r.to >= a);
}

/** Cabeçalho YAML no topo do arquivo: onde ele acaba (0 se não houver). */
export function fimDoCabecalho(state: EditorState): number {
  const d = state.doc;
  if (d.line(1).text.trimEnd() !== "---") return 0;
  for (let n = 2; n <= Math.min(d.lines, 200); n++) if (d.line(n).text.trimEnd() === "---") return d.line(n).to;
  return 0;
}

/** Dentro de código (bloco ou no meio da linha), onde `#` e `[` são só letras. */
export function emCodigo(state: EditorState, pos: number): boolean {
  for (let n = syntaxTree(state).resolveInner(pos, 1) as { name: string; parent: unknown } | null; n; n = n.parent as typeof n) {
    if (/^(FencedCode|CodeBlock|InlineCode)$/.test(n.name)) return true;
  }
  return false;
}
