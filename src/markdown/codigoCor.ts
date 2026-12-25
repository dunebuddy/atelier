// Coloração de sintaxe em blocos de código cercados (```lang) via `lowlight`, só com decorações (zero mudança no
// texto do documento) e cache LRU por (linguagem, código).
import { Extension } from "@codemirror/state";
import { Decoration, DecorationSet, EditorView, ViewPlugin, ViewUpdate } from "@codemirror/view";
import { syntaxTree } from "@codemirror/language";
import { lowlight } from "../components/conversa/componentes/lowlightCompartilhado";
import { fimDoCabecalho } from "./base";

/** Um trecho colorido relativo ao início do texto do bloco de código. */
export interface TrechoCor {
  de: number;
  ate: number;
  classe: string;
}

interface NoHast {
  type: string;
  value?: string;
  children?: NoHast[];
  properties?: { className?: string[] | string };
}

/** Blocos especiais que viram widget próprio (não recebem highlight de código). */
const IGNORAR = new Set(["mermaid", "atelier-lista"]);
const MAX_CACHE = 64;
const cache = new Map<string, TrechoCor[]>();

function normalizarLinguagem(info: string): string {
  return info.trim().split(/\s+/)[0]?.toLowerCase() ?? "";
}

function percorrerHast(nos: NoHast[], pos: number, saida: TrechoCor[]): number {
  for (const no of nos) {
    if (no.type === "text") {
      pos += (no.value ?? "").length;
      continue;
    }
    const inicio = pos;
    if (no.children?.length) pos = percorrerHast(no.children, pos, saida);
    const bruto = no.properties?.className;
    const classe = Array.isArray(bruto) ? bruto.join(" ") : typeof bruto === "string" ? bruto : "";
    if (classe && pos > inicio) saida.push({ de: inicio, ate: pos, classe });
  }
  return pos;
}

/** Tokeniza um bloco de código com `lowlight` e devolve os intervalos `[de, ate)` com classes `hljs-*`.
 *  Linguagens desconhecidas, vazias, `mermaid` e `atelier-lista` devolvem lista vazia sem erro. */
export function destacarCodigo(linguagem: string, codigo: string): TrechoCor[] {
  const lang = normalizarLinguagem(linguagem);
  if (!lang || !codigo || IGNORAR.has(lang) || !lowlight.registered(lang)) return [];

  const chave = `${lang}\0${codigo}`;
  const guardado = cache.get(chave);
  if (guardado) {
    cache.delete(chave);
    cache.set(chave, guardado);
    return guardado;
  }

  let trechos: TrechoCor[] = [];
  try {
    const arvore = lowlight.highlight(lang, codigo) as unknown as NoHast;
    const saida: TrechoCor[] = [];
    percorrerHast(arvore.children ?? [], 0, saida);
    saida.sort((a, b) => a.de - b.de || b.ate - a.ate);
    trechos = saida;
  } catch {
    trechos = [];
  }

  if (cache.size >= MAX_CACHE) {
    const maisAntiga = cache.keys().next().value;
    if (maisAntiga !== undefined) cache.delete(maisAntiga);
  }
  cache.set(chave, trechos);
  return trechos;
}

/** Limpa o cache LRU interno (útil em testes). */
export function limparCacheCodigoCor(): void {
  cache.clear();
}

function colorirVisiveis(view: EditorView): DecorationSet {
  const { state } = view;
  const doc = state.doc;
  const fm = fimDoCabecalho(state);
  const vistos = new Set<number>();
  const decos: ReturnType<Decoration["range"]>[] = [];

  for (const vis of view.visibleRanges) {
    syntaxTree(state).iterate({
      from: vis.from,
      to: vis.to,
      enter(n) {
        if (n.name !== "FencedCode") return;
        if (n.from < fm || vistos.has(n.from)) return false;
        vistos.add(n.from);

        const info = n.node.getChild("CodeInfo");
        if (!info) return false;
        const lang = normalizarLinguagem(doc.sliceString(info.from, info.to));
        if (!lang || IGNORAR.has(lang)) return false;

        // Um FencedCode dentro de lista/citação pode ter vários nós CodeText (um por trecho sem prefixo)
        const partes = n.node.getChildren("CodeText");
        if (!partes.length) return false;

        const segmentos: { docFrom: number; ini: number; fim: number }[] = [];
        let codigo = "";
        for (const p of partes) {
          const texto = doc.sliceString(p.from, p.to);
          const ini = codigo.length;
          codigo += texto;
          segmentos.push({ docFrom: p.from, ini, fim: codigo.length });
        }

        const trechos = destacarCodigo(lang, codigo);
        if (!trechos.length) return false;

        for (const t of trechos) {
          for (const seg of segmentos) {
            if (seg.fim <= t.de) continue;
            if (seg.ini >= t.ate) break;
            const a = Math.max(t.de, seg.ini);
            const b = Math.min(t.ate, seg.fim);
            if (b > a) {
              decos.push(Decoration.mark({ class: t.classe }).range(seg.docFrom + (a - seg.ini), seg.docFrom + (b - seg.ini)));
            }
          }
        }
        return false;
      },
    });
  }

  return Decoration.set(decos, true);
}

/** Extensão CodeMirror 6 que colore blocos de código cercados visíveis usando `lowlight`. */
export function codigoCor(): Extension {
  return ViewPlugin.fromClass(
    class {
      decos: DecorationSet;
      constructor(view: EditorView) {
        this.decos = colorirVisiveis(view);
      }
      update(u: ViewUpdate) {
        if (
          u.docChanged
          || u.viewportChanged
          || u.transactions.some((t) => t.reconfigured)
          || syntaxTree(u.startState) !== syntaxTree(u.state)
        ) {
          this.decos = colorirVisiveis(u.view);
        }
      }
    },
    { decorations: (v) => v.decos },
  );
}
