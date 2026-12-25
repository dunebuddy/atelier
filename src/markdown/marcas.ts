// Negrito, itálico, riscado, código, link, título, listas, citação, bloco de código e tabela: cada um muda só a
// marcação do trecho escolhido.
import { ChangeSpec, EditorSelection, EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import type { SyntaxNode } from "@lezer/common";
import { fimDoCabecalho, texto } from "./base";

export type Marca = "negrito" | "italico" | "riscado" | "codigo";
export type Bloco = "h1" | "h2" | "h3" | "lista" | "numerada" | "tarefa" | "citacao" | "codigoBloco" | "tabela";

const MARCAS: Record<Marca, { no: string; sinal: string }> = {
  negrito: { no: "StrongEmphasis", sinal: "**" },
  italico: { no: "Emphasis", sinal: "*" },
  riscado: { no: "Strikethrough", sinal: "~~" },
  codigo: { no: "InlineCode", sinal: "`" },
};

/** O que fica antes do texto numa linha: citação, título, marcador de lista e caixa de tarefa. */
const PREFIXO = /^\s*(?:>\s?)*\s*(?:#{1,6}\s+|(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?)?/;

const arvore = (state: EditorState) => ensureSyntaxTree(state, state.selection.main.to, 100) ?? syntaxTree(state);

/** O nó deste tipo que cobre o trecho inteiro. */
function cobrindo(state: EditorState, de: number, ate: number, no: string): SyntaxNode | null {
  for (let n: SyntaxNode | null = arvore(state).resolveInner(de, 1); n; n = n.parent) if (n.name === no && n.from <= de && n.to >= ate) return n;
  return null;
}

/** Os dois sinais de um nó (o que abre e o que fecha). */
function sinais(n: SyntaxNode) {
  const filhos: SyntaxNode[] = [];
  for (let f = n.firstChild; f; f = f.nextSibling) if (/^(EmphasisMark|StrikethroughMark|CodeMark)$/.test(f.name)) filhos.push(f);
  return filhos.length >= 2 ? [filhos[0], filhos[filhos.length - 1]] : null;
}

/** A seleção em pedaços de uma linha só, sem o que vem antes do texto, sem espaço nas pontas e sem as barras de
 *  tabela. */
function trechos(state: EditorState): { de: number; ate: number }[] {
  const { from, to } = state.selection.main;
  const saida: { de: number; ate: number }[] = [];
  for (let p = from; p <= to; ) {
    const l = state.doc.lineAt(p);
    p = l.to + 1;
    const ini = Math.max(from, l.from + l.text.match(PREFIXO)![0].length), fim = Math.min(to, l.to);
    if (fim <= ini) continue;
    const pedaco = l.text.slice(ini - l.from, fim - l.from);
    let base = ini;
    for (const parte of /^\s*\|/.test(l.text) ? pedaco.split(/(?<!\\)\|/) : [pedaco]) {
      const t = parte.trim();
      if (t && !/^:?-+:?$/.test(t)) {
        const de = base + parte.indexOf(t);
        saida.push({ de, ate: de + t.length });
      }
      base += parte.length + 1;
    }
  }
  return saida;
}

export function temMarca(state: EditorState, m: Marca): boolean {
  const ts = trechos(state);
  return ts.length > 0 && ts.every((t) => cobrindo(state, t.de, t.ate, MARCAS[m].no));
}

export function alternar(view: EditorView, m: Marca) {
  const { state } = view;
  const { no, sinal } = MARCAS[m];
  const sel = state.selection.main;
  if (sel.empty) {
    const n = cobrindo(state, sel.from, sel.from, no), s = n && sinais(n);
    if (s) view.dispatch({ changes: [{ from: s[0].from, to: s[0].to }, { from: s[1].from, to: s[1].to }], userEvent: "delete" });
    else view.dispatch({ changes: { from: sel.from, insert: sinal + sinal }, selection: { anchor: sel.from + sinal.length }, userEvent: "input" });
    return true;
  }
  const ts = trechos(state);
  if (!ts.length) return true;
  const tirar = temMarca(state, m);
  const mudancas: ChangeSpec[] = [];
  const pontas: number[] = [];
  const letras = (de: number, ate: number) => state.doc.sliceString(de, ate);
  for (let { de, ate } of ts) {
    if (tirar) {
      const n = cobrindo(state, de, ate, no)!, s = sinais(n);
      if (!s) continue;
      const [abre, fecha] = s;
      const a = Math.max(de, abre.to), b = Math.min(ate, fecha.from);
      const antes = letras(abre.to, a), depois = letras(b, fecha.from);
      // sobrou texto marcado de um lado: o sinal se fecha antes do trecho (ou reabre depois), fora dos espaços
      if (antes.trim()) mudancas.push({ from: abre.to + antes.trimEnd().length, insert: letras(fecha.from, fecha.to) });
      else mudancas.push({ from: abre.from, to: abre.to });
      if (depois.trim()) mudancas.push({ from: b + depois.length - depois.trimStart().length, insert: letras(abre.from, abre.to) });
      else mudancas.push({ from: fecha.from, to: fecha.to });
      pontas.push(a, b);
      continue;
    }
    // o trecho já tem pedaços com esta marca: eles saem e tudo vira uma só
    const dentro: SyntaxNode[] = [];
    arvore(state).iterate({ from: de, to: ate, enter: (n) => { if (n.name === no && n.to > de && n.from < ate) dentro.push(n.node); } });
    for (const n of dentro) { de = Math.min(de, n.from); ate = Math.max(ate, n.to); }
    mudancas.push({ from: de, insert: sinal });
    for (const n of dentro) for (const s of sinais(n) ?? []) mudancas.push({ from: s.from, to: s.to });
    mudancas.push({ from: ate, insert: sinal });
    pontas.push(de, ate);
  }
  if (!pontas.length) return true;
  const c = state.changes(mudancas);
  view.dispatch({ changes: c, selection: EditorSelection.range(c.mapPos(pontas[0], 1), c.mapPos(pontas[pontas.length - 1], -1)), userEvent: "input" });
  return true;
}

export const linkNaSelecao = (state: EditorState) => cobrindo(state, state.selection.main.from, state.selection.main.to, "Link");

export function tirarLink(view: EditorView) {
  const n = linkNaSelecao(view.state);
  const marcas = n?.getChildren("LinkMark");
  if (!n || !marcas || marcas.length < 2) return;
  view.dispatch({ changes: [{ from: n.from, to: marcas[0].to }, { from: marcas[1].from, to: n.to }], userEvent: "delete" });
}

export function porLink(view: EditorView, url: string) {
  const destino = /[\s()<>]/.test(url) ? `<${url.replace(/[<>]/g, encodeURIComponent)}>` : url;
  const sel = view.state.selection.main;
  if (sel.empty) {
    const existente = linkNaSelecao(view.state);
    const noUrl = existente?.getChild("URL");
    if (noUrl) {
      view.dispatch({ changes: { from: noUrl.from, to: noUrl.to, insert: destino }, userEvent: "input" });
    }
    return;
  }
  const t = trechos(view.state)[0];
  if (!t) return;
  const nome = view.state.doc.sliceString(t.de, t.ate);
  const novo = `[${nome}](${destino})`;
  view.dispatch({ changes: { from: t.de, to: t.ate, insert: novo }, selection: { anchor: t.de + novo.length }, userEvent: "input" });
}

/** As linhas que a seleção pega (a que só tem o cursor no começo dela fica de fora). */
function linhasEscolhidas(state: EditorState) {
  const { from, to } = state.selection.main;
  const ini = state.doc.lineAt(from).number;
  let fim = state.doc.lineAt(to).number;
  if (fim > ini && state.doc.line(fim).from === to) fim--;
  const l = Array.from({ length: fim - ini + 1 }, (_, i) => state.doc.line(ini + i));
  return l.filter((x) => x.text.trim() || l.length === 1);
}

type BlocoLinha = "h1" | "h2" | "h3" | "lista" | "numerada" | "tarefa";
const E_DE: Record<BlocoLinha, RegExp> = {
  h1: /^\s*(?:>\s?)*\s*#\s/,
  h2: /^\s*(?:>\s?)*\s*##\s/,
  h3: /^\s*(?:>\s?)*\s*###\s/,
  lista: /^\s*(?:>\s?)*\s*[-*+]\s+(?!\[[ xX]\])/,
  numerada: /^\s*(?:>\s?)*\s*\d+[.)]\s+/,
  tarefa: /^\s*(?:>\s?)*\s*[-*+]\s+\[[ xX]\]\s/,
};
const SINAL: Record<Exclude<BlocoLinha, "numerada">, string> = {
  h1: "# ",
  h2: "## ",
  h3: "### ",
  lista: "- ",
  tarefa: "- [ ] ",
};

const RE_CITACAO = /^\s*>\s?/;

function blocoCodigoNaSelecao(state: EditorState): SyntaxNode | null {
  const { from, to } = state.selection.main;
  return cobrindo(state, from, to, "FencedCode");
}

function tabelaNaSelecao(state: EditorState): SyntaxNode | null {
  const { from, to } = state.selection.main;
  return cobrindo(state, from, to, "Table");
}

/** Alterna o bloco de código cercado (` ``` `) ao redor das linhas selecionadas (ou insere um vazio). */
export function alternarCodigoBloco(view: EditorView) {
  const { state } = view;
  const existente = blocoCodigoNaSelecao(state);
  if (existente) {
    const ini = state.doc.lineAt(existente.from);
    const fim = state.doc.lineAt(existente.to);
    const temFecha = fim.number > ini.number && /^\s*(?:```|~~~)/.test(fim.text);
    if (temFecha && fim.number === ini.number + 1) {
      view.dispatch({ changes: { from: ini.from, to: fim.to }, userEvent: "delete" });
      return;
    }
    const mudancas: ChangeSpec[] = [];
    if (fim.number > ini.number) mudancas.push({ from: ini.from, to: ini.to + 1 });
    else mudancas.push({ from: ini.from, to: ini.to });
    if (temFecha) mudancas.push({ from: fim.from - 1, to: fim.to });
    view.dispatch({ changes: mudancas, userEvent: "delete" });
    return;
  }

  const sel = state.selection.main;
  const linhaAtual = state.doc.lineAt(sel.from);
  if (sel.empty && !linhaAtual.text.trim()) {
    view.dispatch({
      changes: { from: linhaAtual.from, to: linhaAtual.to, insert: texto("```\n\n```") },
      selection: { anchor: linhaAtual.from + 4 },
      userEvent: "input",
    });
    return;
  }

  const ls = linhasEscolhidas(state);
  if (!ls.length) return;
  const primeira = ls[0];
  const ultima = ls[ls.length - 1];
  const c = state.changes([
    { from: primeira.from, insert: texto("```\n") },
    { from: ultima.to, insert: texto("\n```") },
  ]);
  view.dispatch({
    changes: c,
    selection: EditorSelection.range(c.mapPos(sel.from, 1), c.mapPos(sel.to, -1)),
    userEvent: "input",
  });
}

/** Insere uma tabela Markdown na posição atual do cursor (padrão: 3 linhas × 2 colunas). */
export function inserirTabela(view: EditorView, linhas = 3, colunas = 2) {
  const cols = Math.max(1, colunas);
  const corpo = Math.max(1, linhas - 1);
  const cabecalho = `| ${Array.from({ length: cols }, (_, i) => `Coluna ${i + 1}`).join(" | ")} |`;
  const sep = `| ${Array.from({ length: cols }, () => "---").join(" | ")} |`;
  const linhaVazia = `| ${Array.from({ length: cols }, () => " ").join(" | ")} |`;
  const tabela = [cabecalho, sep, ...Array.from({ length: corpo }, () => linhaVazia)].join("\n");

  const { state } = view;
  const linha = state.doc.lineAt(state.selection.main.to);
  const temTexto = linha.text.trim().length > 0;
  const temBrancoAntes = linha.number === 1 || !state.doc.line(linha.number - 1).text.trim();
  const pre = temTexto ? "\n\n" : temBrancoAntes ? "" : "\n";
  const de = temTexto ? linha.to : linha.from;
  const ate = linha.to;
  const iniCelula = de + pre.length + 2;
  const fimCelula = iniCelula + "Coluna 1".length;

  view.dispatch({
    changes: { from: de, to: ate, insert: texto(pre + tabela) },
    selection: EditorSelection.range(iniCelula, fimCelula),
    userEvent: "input",
  });
}

export const temBloco = (state: EditorState, b: Bloco): boolean => {
  if (b === "codigoBloco") return !!blocoCodigoNaSelecao(state);
  if (b === "tabela") return !!tabelaNaSelecao(state);
  const l = linhasEscolhidas(state);
  if (!l.length) return false;
  if (b === "citacao") return l.every((x) => RE_CITACAO.test(x.text));
  return l.every((x) => E_DE[b].test(x.text));
};

export function alternarBloco(view: EditorView, b: Bloco) {
  if (b === "codigoBloco") {
    alternarCodigoBloco(view);
    return;
  }
  if (b === "tabela") {
    if (!temBloco(view.state, "tabela")) inserirTabela(view);
    return;
  }
  const { state } = view;
  const tirar = temBloco(state, b);
  if (b === "citacao") {
    const mudancas = linhasEscolhidas(state).map((l) => {
      if (tirar) {
        const m = l.text.match(/^(\s*)(>\s?)/)!;
        return { from: l.from + m[1].length, to: l.from + m[1].length + m[2].length, insert: "" };
      }
      const esp = l.text.match(/^\s*/)![0].length;
      return { from: l.from + esp, insert: "> " };
    });
    view.dispatch({ changes: mudancas, userEvent: "input" });
    return;
  }
  const mudancas = linhasEscolhidas(state).map((l, i) => {
    const recuo = l.text.match(/^\s*(?:>\s?)*\s*/)![0].length;
    const antigo = l.text.slice(recuo).match(/^(?:#{1,6}\s+|(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?)?/)![0].length;
    const novo = tirar ? "" : b === "numerada" ? `${i + 1}. ` : SINAL[b];
    return { from: l.from + recuo, to: l.from + recuo + antigo, insert: texto(novo) };
  });
  view.dispatch({ changes: mudancas, userEvent: "input" });
}

/** Onde o menu da seleção não faz sentido: código e cabeçalho YAML. */
export function formatavel(state: EditorState): boolean {
  const { from, to } = state.selection.main;
  if (from < fimDoCabecalho(state)) return false;
  for (let n: SyntaxNode | null = arvore(state).resolveInner(from, 1); n; n = n.parent) if (/^(FencedCode|CodeBlock)$/.test(n.name) && n.to >= to) return false;
  return true;
}
