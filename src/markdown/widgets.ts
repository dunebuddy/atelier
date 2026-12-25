// O que é desenhado no lugar da marcação: bolinha da lista, caixa de tarefa, imagem, tabela, cabeçalho YAML,
// diagrama Mermaid e lista ao vivo.
import { EditorView, WidgetType } from "@codemirror/view";
import { verImagem } from "../components/VerImagem";
import { RE_MENCAO } from "../components/Mencoes";
import { desenharMermaid } from "../mermaid";
import { contexto, seguir } from "./base";
import { srcDaImagem } from "./links";
export { ListaDocumentoWidget } from "./listaDocumento";

export class Bolinha extends WidgetType {
  eq() { return true; }
  toDOM() { const s = document.createElement("span"); s.className = "md-bolinha"; s.textContent = "•"; return s; }
}

export class Caixa extends WidgetType {
  constructor(readonly feita: boolean) { super(); }
  eq(o: Caixa) { return o.feita === this.feita; }
  toDOM(view: EditorView) {
    const c = document.createElement("input");
    c.type = "checkbox";
    c.checked = this.feita;
    c.className = "md-caixa";
    c.addEventListener("mousedown", (e) => e.preventDefault());
    c.addEventListener("click", (e) => {
      e.preventDefault();
      const p = view.posAtDOM(c); // começo do "[ ]"
      view.dispatch({ changes: { from: p + 1, to: p + 2, insert: this.feita ? " " : "x" }, userEvent: "input" });
    });
    return c;
  }
  ignoreEvent() { return true; }
}

export class Regua extends WidgetType {
  eq() { return true; }
  toDOM() { const s = document.createElement("span"); s.className = "md-hr"; return s; }
}

export class Rotulo extends WidgetType {
  constructor(readonly texto: string) { super(); }
  eq(o: Rotulo) { return o.texto === this.texto; }
  toDOM() { const s = document.createElement("span"); s.className = "md-lang"; s.textContent = this.texto; return s; }
}

export class Figura extends WidgetType {
  constructor(readonly src: string, readonly alt: string) { super(); }
  eq(o: Figura) { return o.src === this.src && o.alt === this.alt; }
  toDOM(view: EditorView) {
    const i = document.createElement("img");
    i.src = srcDaImagem(this.src.replace(/^<|>$/g, ""), view.state.facet(contexto).pasta);
    i.alt = this.alt;
    i.className = "md-img";
    i.onload = () => view.requestMeasure();
    // como nos documentos: clicar na imagem abre em tela cheia, com as outras do arquivo
    i.onmousedown = (e) => e.preventDefault();
    i.onclick = () => {
      const todas = [...view.contentDOM.querySelectorAll<HTMLImageElement>("img.md-img")];
      verImagem(todas.map((x) => ({ src: x.src, nome: x.alt || undefined })), Math.max(0, todas.indexOf(i)));
    };
    return i;
  }
  ignoreEvent() { return true; }
}

/** As células de uma linha de tabela. */
function celulas(linha: string): string[] {
  const partes = linha.split(/(?<!\\)\|/);
  if (/^\s*\|/.test(linha)) partes.shift();
  if (partes.length > 1 && !partes[partes.length - 1].trim()) partes.pop();
  return partes.map((p) => p.trim());
}

const escapar = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const emLinha = (s: string) =>
  escapar(s).replace(/\\\|/g, "|").replace(/`([^`]+)`/g, "<code>$1</code>").replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
    .replace(/\*([^*]+)\*/g, "<em>$1</em>").replace(/~~([^~]+)~~/g, "<s>$1</s>")
    .replace(/\[([^\]]+)\]\(([^)\s]*)[^)]*\)/g, '<span class="md-link" data-url="$2" title="Ctrl+clique para abrir">$1</span>')
    .replace(RE_MENCAO, '$1<span class="mencao" data-codigo="$2" title="Ctrl+clique para abrir o documento">#$2</span>');

/** Tabela desenhada: um clique mostra o texto dela, na linha clicada. */
export class Tabela extends WidgetType {
  constructor(readonly fonte: string) { super(); }
  eq(o: Tabela) { return o.fonte === this.fonte; }
  toDOM(view: EditorView) {
    const linhas = this.fonte.split("\n");
    const alinhar = celulas(linhas[1] ?? "").map((c) => (/^:-+:$/.test(c) ? "center" : /-+:$/.test(c) ? "right" : "left"));
    const caixa = document.createElement("div");
    caixa.className = "md-tabela";
    const t = caixa.appendChild(document.createElement("table"));
    linhas.forEach((linha, l) => {
      if (l === 1) return;
      const tr = t.insertRow();
      celulas(linha).forEach((c, i) => {
        const td = tr.appendChild(document.createElement(l === 0 ? "th" : "td"));
        td.style.textAlign = alinhar[i] ?? "left";
        td.innerHTML = emLinha(c);
        td.dataset.l = String(l);
      });
    });
    caixa.onmousedown = (e) => {
      if (seguir(view, e) || e.button !== 0) return;
      e.preventDefault();
      const l = Number((e.target as HTMLElement).closest<HTMLElement>("[data-l]")?.dataset.l ?? 0);
      const primeira = view.state.doc.lineAt(view.posAtDOM(caixa)).number;
      view.focus();
      view.dispatch({ selection: { anchor: view.state.doc.line(Math.min(primeira + l, view.state.doc.lines)).to } });
    };
    return caixa;
  }
  ignoreEvent() { return true; }
}

/** O cabeçalho YAML como uma lista de propriedades; um clique mostra o texto. */
export class Cabecalho extends WidgetType {
  constructor(readonly fonte: string) { super(); }
  eq(o: Cabecalho) { return o.fonte === this.fonte; }
  toDOM(view: EditorView) {
    const caixa = document.createElement("div");
    caixa.className = "md-cabecalho";
    caixa.title = "Cabeçalho do arquivo (YAML): clique para ver o texto";
    for (const l of this.fonte.split("\n").slice(1, -1)) {
      const m = l.match(/^([^\s:#-][^:]*):\s*(.*)$/);
      const d = caixa.appendChild(document.createElement("div"));
      if (m) {
        d.appendChild(document.createElement("span")).textContent = m[1];
        d.appendChild(document.createElement("b")).textContent = m[2];
      } else d.textContent = l;
    }
    caixa.onmousedown = (e) => {
      e.preventDefault();
      view.focus();
      view.dispatch({ selection: { anchor: view.state.doc.line(Math.min(2, view.state.doc.lines)).to } });
    };
    return caixa;
  }
  ignoreEvent() { return true; }
}

const limpezaDiagramas = new WeakMap<HTMLElement, () => void>();

/** Bloco ```mermaid desenhado como SVG; o botão "Editar o código" posiciona o cursor dentro do bloco. */
export class DiagramaWidget extends WidgetType {
  constructor(readonly fonte: string) { super(); }
  eq(o: DiagramaWidget) { return o.fonte === this.fonte; }
  toDOM(view: EditorView) {
    const caixa = document.createElement("div");
    caixa.className = "diagrama md-diagrama";
    caixa.contentEditable = "false";

    const corpo = document.createElement("div");
    const status = document.createElement("div");
    status.className = "diagrama-erro";
    status.textContent = "Desenhando…";
    corpo.appendChild(status);

    const botao = document.createElement("button");
    botao.type = "button";
    botao.className = "btn diagrama-botao";
    botao.textContent = "Editar o código";
    botao.addEventListener("mousedown", (e) => {
      e.preventDefault();
      e.stopPropagation();
    });
    botao.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const pos = view.posAtDOM(caixa);
      const primeira = view.state.doc.lineAt(pos).number;
      const alvo = view.state.doc.line(Math.min(primeira + 1, view.state.doc.lines));
      view.focus();
      view.dispatch({ selection: { anchor: alvo.from }, scrollIntoView: true });
    });

    caixa.append(corpo, botao);

    let vivo = true;
    const timer = window.setTimeout(async () => {
      try {
        const svg = await desenharMermaid(this.fonte);
        if (!vivo) return;
        const wrap = document.createElement("div");
        wrap.className = "diagrama-svg";
        wrap.innerHTML = svg;
        corpo.replaceChildren(wrap);
      } catch (err) {
        if (!vivo) return;
        const msg = document.createElement("div");
        msg.className = "diagrama-erro";
        msg.textContent = `Diagrama com erro: ${err instanceof Error ? err.message : String(err)}`;
        corpo.replaceChildren(msg);
      }
      if (vivo && caixa.isConnected) view.requestMeasure();
    }, 50);

    limpezaDiagramas.set(caixa, () => {
      vivo = false;
      window.clearTimeout(timer);
    });
    return caixa;
  }
  destroy(dom: HTMLElement) {
    const parar = limpezaDiagramas.get(dom);
    if (parar) {
      limpezaDiagramas.delete(dom);
      parar();
    }
  }
  ignoreEvent() { return true; }
}
