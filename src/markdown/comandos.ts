// O menu do "/" e o caminho de arquivo dentro de `![](` e `[](`: tudo escreve Markdown no texto, nada de formato
// próprio.
import { autocompletion, Completion, CompletionContext, CompletionResult, startCompletion } from "@codemirror/autocomplete";
import { Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { api } from "../api";
import { contexto, emCodigo, texto } from "./base";

type Cmd = { id: string; nome: string; apelidos: string; prefixo?: string; bloco?: string; cursor?: number; arquivo?: boolean };
const CMDS: Cmd[] = [
  { id: "h1", nome: "Título grande", apelidos: "titulo", prefixo: "# " },
  { id: "h2", nome: "Título médio", apelidos: "subtitulo", prefixo: "## " },
  { id: "h3", nome: "Título pequeno", apelidos: "", prefixo: "### " },
  { id: "lista", nome: "Lista", apelidos: "bullet list", prefixo: "- " },
  { id: "numerada", nome: "Lista numerada", apelidos: "ol", prefixo: "1. " },
  { id: "tarefa", nome: "Tarefa", apelidos: "todo task checklist", prefixo: "- [ ] " },
  { id: "citacao", nome: "Citação", apelidos: "quote", prefixo: "> " },
  { id: "codigo", nome: "Bloco de código", apelidos: "code", bloco: "```\n\n```", cursor: 4 },
  { id: "tabela", nome: "Tabela", apelidos: "table", bloco: "| Coluna | Coluna |\n| --- | --- |\n|  |  |", cursor: 2 },
  { id: "divisor", nome: "Divisor", apelidos: "linha hr divider", bloco: "---\n", cursor: 4 },
  { id: "imagem", nome: "Imagem (de um arquivo)", apelidos: "image img foto figura", bloco: "![]()", cursor: 4, arquivo: true },
  { id: "link", nome: "Link para um arquivo", apelidos: "arquivo file ligacao anexo", bloco: "[]()", cursor: 3, arquivo: true },
  { id: "diagrama", nome: "Diagrama (Mermaid)", apelidos: "mermaid fluxo", bloco: "```mermaid\nflowchart LR\n  A --> B\n```", cursor: 26 },
];

const semAcento = (s: string) => s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase();

function aplicar(view: EditorView, c: Cmd, de: number, ate: number) {
  const linha = view.state.doc.lineAt(de);
  const resto = view.state.doc.sliceString(linha.from, de) + view.state.doc.sliceString(ate, linha.to);
  if (c.prefixo) {
    const limpo = resto.replace(/^(\s*)(#{1,6}\s+|[-*+]\s+(\[.\]\s+)?|\d+[.)]\s+|>\s?)?/, "$1").trimEnd();
    const rec = limpo.match(/^\s*/)![0];
    const novo = rec + c.prefixo + limpo.slice(rec.length);
    view.dispatch({ changes: { from: linha.from, to: linha.to, insert: novo }, selection: { anchor: linha.from + novo.length }, userEvent: "input.complete" });
    return;
  }
  const antes = resto.trimEnd();
  // imagem e link cabem no meio da frase; os blocos pedem uma linha em branco antes (senão "---" viraria título)
  const temBranco = linha.number === 1 || !view.state.doc.line(linha.number - 1).text.trim();
  const pre = c.arquivo ? (antes ? `${antes} ` : "") : antes ? `${antes}\n\n` : temBranco ? "" : "\n";
  view.dispatch({ changes: { from: linha.from, to: linha.to, insert: texto(pre + c.bloco) }, selection: { anchor: linha.from + pre.length + c.cursor! }, userEvent: "input.complete" });
  if (c.arquivo) startCompletion(view);
}

function barra(ctx: CompletionContext): CompletionResult | null {
  const m = ctx.matchBefore(/(^|\s)\/[\p{L}\d]*/u);
  if (!m || emCodigo(ctx.state, ctx.pos)) return null;
  const de = m.from + m.text.indexOf("/");
  const filtro = semAcento(ctx.state.doc.sliceString(de + 1, ctx.pos));
  const options = CMDS.filter((c) => semAcento(`${c.id} ${c.nome} ${c.apelidos}`).split(/\s+/).some((p) => p.startsWith(filtro)))
    .map((c) => ({ label: c.nome, detail: `/${c.id}`, apply: (v: EditorView, _o: Completion, a: number, b: number) => aplicar(v, c, a, b) }));
  return { from: de, filter: false, options };
}

/** Dentro dos parênteses de um link ou de uma imagem: os arquivos, a partir da pasta deste arquivo. */
async function caminho(ctx: CompletionContext): Promise<CompletionResult | null> {
  const m = ctx.matchBefore(/!?\[[^\]\n]*\]\([^)\n]*/);
  if (!m) return null;
  const imagem = m.text.startsWith("!");
  const parcial = m.text.slice(m.text.lastIndexOf("](") + 2);
  if (/^([a-z][a-z0-9+.-]*:|#|\/|\\)/i.test(parcial) || /\s/.test(parcial)) return null;
  const corte = parcial.lastIndexOf("/") + 1;
  const pasta = ctx.state.facet(contexto).pasta;
  let dentro = parcial.slice(0, corte);
  try { dentro = decodeURI(dentro); } catch { /* % solto */ }
  const r = await api.explorar(`${pasta}/${dentro}`).catch(() => null);
  if (!r) return null;
  const nome = (s: string) => encodeURI(s).replace(/\(/g, "%28").replace(/\)/g, "%29").replace(/#/g, "%23");
  const filtro = semAcento(parcial.slice(corte));
  const entradas = r.entradas.filter((e) => semAcento(e.nome).includes(filtro) && (e.pasta || !imagem || e.especie === "imagem"));
  const options: Completion[] = entradas.slice(0, 60).map((e) => ({
    label: e.pasta ? `${e.nome}/` : e.nome,
    apply: (v: EditorView, _o: Completion, a: number, b: number) => {
      const novo = nome(e.nome) + (e.pasta ? "/" : "");
      v.dispatch({ changes: { from: a, to: b, insert: novo }, selection: { anchor: a + novo.length }, userEvent: "input.complete" });
      if (e.pasta) startCompletion(v);
    },
  }));
  return options.length ? { from: ctx.pos - (parcial.length - corte), filter: false, options } : null;
}

export const comandos: Extension = autocompletion({ override: [barra, caminho], icons: false });
