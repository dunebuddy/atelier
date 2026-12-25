// "Edição ao vivo" sobre o CodeMirror: o documento É o texto do arquivo; o que muda é só o desenho (decorações), e
// por isso nada é reescrito. A marcação aparece nas linhas onde está o cursor, como no Obsidian.
import { EditorState, Extension, RangeSetBuilder, StateField } from "@codemirror/state";
import { Decoration, DecorationSet, EditorView, ViewPlugin, ViewUpdate } from "@codemirror/view";
import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import { searchPanelOpen } from "@codemirror/search";
import type { SyntaxNode, Tree } from "@lezer/common";
import { RE_MENCAO } from "../components/Mencoes";
import { arrastando, contexto, emCodigo, estados, fimDoCabecalho, revelado, seguir } from "./base";
import { codigoCor } from "./codigoCor";
import { Bolinha, Cabecalho, Caixa, DiagramaWidget, Figura, ListaDocumentoWidget, Regua, Rotulo, Tabela } from "./widgets";

const esconder = Decoration.replace({});
const linha = (c: string) => Decoration.line({ class: c });
const marca = (c: string, attrs?: Record<string, string>) => Decoration.mark({ class: c, attributes: attrs });
const link = (url: string) => marca("md-link", { "data-url": url, title: "Ctrl+clique para abrir" });

function linguagemDoBloco(state: EditorState, n: SyntaxNode): string {
  const info = n.getChild("CodeInfo");
  return info ? state.doc.sliceString(info.from, info.to).trim().split(/\s+/)[0]?.toLowerCase() ?? "" : "";
}

function conteudoDoBloco(state: EditorState, n: SyntaxNode): string {
  return n.getChildren("CodeText").map((p) => state.doc.sliceString(p.from, p.to)).join("");
}

/** As decorações de dentro das linhas, só do que está à vista. */
function desenhar(view: EditorView): DecorationSet {
  const { state } = view;
  const doc = state.doc;
  const fm = fimDoCabecalho(state);
  const todos: { from: number; to: number; d: Decoration }[] = [];
  const por = (from: number, to: number, d: Decoration) => todos.push({ from, to, d });
  const sumir = (from: number, to: number, d: Decoration = esconder) => {
    if (to > from && doc.lineAt(from).number === doc.lineAt(to).number) por(from, to, d);
  };
  const espaco = (p: number) => doc.sliceString(p, p + 1) === " ";

  for (const vis of view.visibleRanges) {
    const linhas = (de: number, ate: number, classe: (n: number, ini: number, fim: number) => string) => {
      const ini = doc.lineAt(de).number, fim = doc.lineAt(ate).number;
      for (let n = Math.max(ini, doc.lineAt(vis.from).number); n <= Math.min(fim, doc.lineAt(vis.to).number); n++) por(doc.line(n).from, doc.line(n).from, linha(classe(n, ini, fim)));
    };
    syntaxTree(state).iterate({
      from: vis.from,
      to: vis.to,
      enter(n) {
        const nome = n.name;
        if (nome === "Document") return;
        if (n.from < fm) return n.to > fm; // o cabeçalho YAML é desenhado à parte
        let h: RegExpMatchArray | null;
        if ((h = nome.match(/^(ATX|Setext)Heading(\d)$/))) {
          linhas(n.from, n.to, () => `md-h md-h${h![2]}`);
          return;
        }
        switch (nome) {
          case "HeaderMark": {
            const pai = n.node.parent!;
            if (revelado(state, pai.from, pai.to)) return;
            if (pai.name.startsWith("Setext")) { sumir(n.from, n.to); return; }
            if (n.from === pai.from) { if (espaco(n.to)) sumir(n.from, n.to + 1); } // "#" sozinho (ainda digitando) fica
            else sumir(espaco(n.from - 1) ? n.from - 1 : n.from, n.to);
            return;
          }
          case "Emphasis": por(n.from, n.to, marca("md-em")); return;
          case "StrongEmphasis": por(n.from, n.to, marca("md-forte")); return;
          case "Strikethrough": por(n.from, n.to, marca("md-risco")); return;
          case "InlineCode": por(n.from, n.to, marca("md-code")); return;
          case "EmphasisMark":
          case "StrikethroughMark":
            if (!revelado(state, n.from)) sumir(n.from, n.to);
            return;
          case "CodeMark":
            if (n.node.parent!.name === "InlineCode" && !revelado(state, n.from)) sumir(n.from, n.to);
            return;
          case "Escape":
            if (!revelado(state, n.from)) sumir(n.from, n.from + 1);
            return;
          case "Link": {
            const url = n.node.getChild("URL");
            if (!url) return; // [^1], [assim]: não é link com endereço, fica como está
            por(n.from, n.to, link(doc.sliceString(url.from, url.to).replace(/^<|>$/g, "")));
            if (revelado(state, n.from, n.to)) return false;
            const marcas = n.node.getChildren("LinkMark");
            if (marcas.length < 2) return;
            sumir(marcas[0].from, marcas[0].to);
            sumir(marcas[1].from, n.to); // "](endereço)"
            return;
          }
          case "Image": {
            const url = n.node.getChild("URL");
            if (!url) return false;
            const fonte = doc.sliceString(n.from, n.to);
            const figura = new Figura(doc.sliceString(url.from, url.to), fonte.slice(2, fonte.indexOf("]")));
            if (revelado(state, n.from, n.to)) por(n.to, n.to, Decoration.widget({ widget: figura, side: 1 }));
            else sumir(n.from, n.to, Decoration.replace({ widget: figura }));
            return false;
          }
          case "Autolink":
            if (!revelado(state, n.from)) for (const m of n.node.getChildren("LinkMark")) sumir(m.from, m.to);
            return;
          case "URL":
            if (!/^(Link|Image)$/.test(n.node.parent!.name)) por(n.from, n.to, link(doc.sliceString(n.from, n.to)));
            return;
          case "Blockquote":
            linhas(n.from, n.to, () => "md-citacao");
            return;
          case "QuoteMark":
            if (!revelado(state, n.from)) sumir(n.from, espaco(n.to) ? n.to + 1 : n.to);
            return;
          case "ListMark": {
            if (!espaco(n.to)) return;
            const item = n.node.parent!;
            if (item.parent!.name === "OrderedList") { por(n.from, n.to, marca("md-num")); return; }
            if (revelado(state, n.from)) return;
            if (item.getChild("Task")) sumir(n.from, n.to + 1);
            else sumir(n.from, n.to, Decoration.replace({ widget: new Bolinha() }));
            return;
          }
          case "TaskMarker": {
            const feita = /x/i.test(doc.sliceString(n.from, n.to));
            if (revelado(state, n.from)) return;
            sumir(n.from, n.to, Decoration.replace({ widget: new Caixa(feita) }));
            if (feita) por(n.to, doc.lineAt(n.to).to, marca("md-feita"));
            return;
          }
          case "HorizontalRule":
            if (!revelado(state, n.from)) sumir(n.from, n.to, Decoration.replace({ widget: new Regua() }));
            return;
          case "FencedCode":
          case "CodeBlock": {
            if (nome === "FencedCode" && n.node.parent?.name === "Document" && !revelado(state, n.from, n.to)) {
              const lang = linguagemDoBloco(state, n.node);
              if (lang === "mermaid" || lang === "atelier-lista") return false;
            }
            linhas(n.from, n.to, (l, ini, fim) => `md-bloco${l === ini ? " md-bloco-ini" : ""}${l === fim ? " md-bloco-fim" : ""}`);
            if (nome === "FencedCode" && !revelado(state, n.from, n.to)) {
              const info = n.node.getChild("CodeInfo");
              const ini = doc.lineAt(n.from), fim = doc.lineAt(n.to);
              if (ini.to > n.from) sumir(n.from, ini.to, Decoration.replace({ widget: new Rotulo(info ? doc.sliceString(info.from, info.to) : "") }));
              if (fim.number > ini.number && /^\s*(```|~~~)/.test(fim.text)) sumir(fim.from, n.to);
            }
            return false;
          }
          case "HTMLBlock":
          case "CommentBlock":
            linhas(n.from, n.to, () => "md-html");
            return false;
          case "HTMLTag":
          case "Comment":
            por(n.from, n.to, marca("md-html-tag"));
            return;
        }
      },
    });
    // o que o leitor de Markdown não conhece: notas de rodapé, `#código` de documento e atelier:// solto no texto
    for (let p = vis.from; p <= vis.to; ) {
      const l = doc.lineAt(p);
      if (l.from >= fm) {
        const achar = (re: RegExp, faz: (de: number, ate: number, m: RegExpMatchArray) => void, pulo: (m: RegExpMatchArray) => number = () => 0) => {
          for (const m of l.text.matchAll(re)) {
            const de = l.from + m.index! + pulo(m), ate = l.from + m.index! + m[0].length;
            if (!emCodigo(state, de)) faz(de, ate, m);
          }
        };
        if (/^\[\^[^\]\s]+\]:/.test(l.text)) por(l.from, l.from, linha("md-nota-def"));
        else achar(/\[\^[^\]\s]+\]/g, (de, ate) => por(de, ate, marca("md-nota")));
        achar(RE_MENCAO, (de, ate, m) => por(de, ate, marca("mencao", { "data-codigo": m[2].toLowerCase(), title: "Ctrl+clique para abrir o documento" })), (m) => m[1].length);
        achar(/atelier:\/\/[^\s)\]>"']+/g, (de, ate, m) => por(de, ate, link(m[0])));
      }
      p = l.to + 1;
    }
  }
  return Decoration.set(todos.map((x) => x.d.range(x.from, x.to)), true);
}

const mudouODesenho = (u: ViewUpdate) =>
  u.docChanged || u.viewportChanged || u.selectionSet || u.transactions.some((t) => t.effects.length || t.reconfigured) || syntaxTree(u.startState) !== syntaxTree(u.state);

const desenho = ViewPlugin.fromClass(
  class {
    decos: DecorationSet;
    constructor(view: EditorView) { this.decos = desenhar(view); }
    update(u: ViewUpdate) {
      if (u.state.field(arrastando) && !u.docChanged && !u.viewportChanged) return;
      if (mudouODesenho(u)) this.decos = desenhar(u.view);
    }
  },
  { decorations: (v) => v.decos },
);

// ---------------------------------------------------------------- blocos inteiros: cabeçalho YAML, tabela, diagrama e lista ao vivo

function blocos(state: EditorState): DecorationSet {
  const b = new RangeSetBuilder<Decoration>();
  const fm = fimDoCabecalho(state);
  if (fm && !revelado(state, 0, fm)) b.add(0, fm, Decoration.replace({ widget: new Cabecalho(state.doc.sliceString(0, fm)), block: true }));
  // só os blocos de primeiro nível (tabela/diagrama/lista dentro de lista ou citação aparece como texto)
  const arvore: Tree = ensureSyntaxTree(state, state.doc.length, 20) ?? syntaxTree(state);
  const docCodigo = state.facet(contexto).codigo;
  for (let n: SyntaxNode | null = arvore.topNode.firstChild; n; n = n.nextSibling) {
    if (n.from < fm || revelado(state, n.from, n.to)) continue;
    if (n.name === "Table") {
      const de = state.doc.lineAt(n.from).from, ate = state.doc.lineAt(n.to).to;
      b.add(de, ate, Decoration.replace({ widget: new Tabela(state.doc.sliceString(de, ate)), block: true }));
      continue;
    }
    if (n.name === "FencedCode") {
      const lang = linguagemDoBloco(state, n);
      if (lang === "mermaid") {
        const de = state.doc.lineAt(n.from).from, ate = state.doc.lineAt(n.to).to;
        b.add(de, ate, Decoration.replace({ widget: new DiagramaWidget(conteudoDoBloco(state, n)), block: true }));
      } else if (lang === "atelier-lista") {
        const de = state.doc.lineAt(n.from).from, ate = state.doc.lineAt(n.to).to;
        b.add(de, ate, Decoration.replace({ widget: new ListaDocumentoWidget(conteudoDoBloco(state, n), docCodigo), block: true }));
      }
    }
  }
  return b.finish();
}

const desenhoBlocos = StateField.define<DecorationSet>({
  create: blocos,
  update(v, tr) {
    if (tr.state.field(arrastando) && !tr.docChanged) return v;
    const linhaDe = (s: EditorState) => `${s.doc.lineAt(s.selection.main.from).number}:${s.doc.lineAt(s.selection.main.to).number}`;
    if (tr.docChanged || tr.effects.length || tr.reconfigured || searchPanelOpen(tr.startState) !== searchPanelOpen(tr.state) ||
      syntaxTree(tr.startState) !== syntaxTree(tr.state) || (tr.selection && linhaDe(tr.startState) !== linhaDe(tr.state))) return blocos(tr.state);
    return v;
  },
  provide: (f) => EditorView.decorations.from(f),
});

export const aoVivo: Extension = [
  estados,
  desenho,
  codigoCor(),
  desenhoBlocos,
  EditorView.domEventHandlers({ mousedown: (e, view) => seguir(view, e) }),
];
