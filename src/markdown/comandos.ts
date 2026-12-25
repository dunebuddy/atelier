// O menu do "/" e o autocomplete de caminho dentro de `![](`, `[](`, `/image `, `/link ` e `/file `:
// tudo escreve Markdown puro no texto, nada de formato próprio.
import { autocompletion, Completion, CompletionContext, CompletionResult, startCompletion } from "@codemirror/autocomplete";
import { Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { api, type Entrada } from "../api";
import { contexto, emCodigo, texto } from "./base";
import { barra as normalizarBarra, type DocComPasta, ehAbsoluto, juntarCaminho, linkDeArquivo, relativo } from "./links";

export type TipoArquivo = "image" | "link" | "file";

export interface ComandoBarra {
  id: string;
  nome: string;
  apelidos: string;
  prefixo?: string;
  bloco?: string;
  cursor?: number;
  inline?: () => string;
  arquivo?: TipoArquivo;
}

/** Data e hora atuais em pt-BR no mesmo formato do editor de documentos (`dd/mm/aaaa hh:mm `). */
export function formatarAgora(data: Date = new Date()): string {
  return data.toLocaleString("pt-BR", {
    day: "2-digit",
    month: "2-digit",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).replace(",", "") + " ";
}

export const CMDS: ComandoBarra[] = [
  { id: "h1", nome: "Título grande", apelidos: "titulo", prefixo: "# " },
  { id: "h2", nome: "Título médio", apelidos: "subtitulo", prefixo: "## " },
  { id: "h3", nome: "Título pequeno", apelidos: "", prefixo: "### " },
  { id: "lista", nome: "Lista", apelidos: "bullet list", prefixo: "- " },
  { id: "numerada", nome: "Lista numerada", apelidos: "numbered ol", prefixo: "1. " },
  { id: "tarefa", nome: "Tarefa", apelidos: "todo task checklist", prefixo: "- [ ] " },
  { id: "citacao", nome: "Citação", apelidos: "quote", prefixo: "> " },
  { id: "codigo", nome: "Bloco de código", apelidos: "code", bloco: "```\n\n```", cursor: 4 },
  { id: "tabela", nome: "Tabela", apelidos: "table", bloco: "| Coluna | Coluna |\n| --- | --- |\n|  |  |", cursor: 2 },
  { id: "divisor", nome: "Divisor", apelidos: "linha hr divider", bloco: "---\n", cursor: 4 },
  { id: "imagem", nome: "Imagem (de um arquivo)", apelidos: "image img foto figura", arquivo: "image" },
  { id: "link", nome: "Link para um arquivo", apelidos: "ligacao", arquivo: "link" },
  { id: "file", nome: "Arquivo (link que abre no programa)", apelidos: "arquivo anexo", arquivo: "file" },
  {
    id: "livelist",
    nome: "Lista ao vivo (documentos ligados a este)",
    apelidos: "listaaovivo aovivo consulta lista",
    bloco: "```atelier-lista\ntipos: \nrelacao: Pai\nordenar: Título\ncolunas: Status\n```",
    cursor: 24,
  },
  {
    id: "diagrama",
    nome: "Diagrama (Mermaid)",
    apelidos: "diagram mermaid fluxo",
    bloco: "```mermaid\nflowchart LR\n  A --> B\n```",
    cursor: 26,
  },
  { id: "now", nome: "Data e hora de agora", apelidos: "agora data hoje hora", inline: () => formatarAgora() },
  { id: "mention", nome: "Citar outro documento", apelidos: "mencao item citar documento doc", inline: () => "#" },
];

const DE_ARQUIVO = new Map<string, TipoArquivo>(
  CMDS.filter((c) => c.arquivo).flatMap((c) =>
    [c.id, ...c.apelidos.split(/\s+/).filter(Boolean)].map((n) => [n, c.arquivo!] as const),
  ),
);
const RE_CAMINHO_CMD = new RegExp(`(?:^|\\s)\\/(${[...DE_ARQUIVO.keys()].join("|")})\\s(\\S*)$`, "u");

/** Limite de subidas com `..` no autocomplete de caminho para evitar travessia sem fim. */
const MAX_SUBIR = 8;

const semAcento = (s: string) => s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase();
const codificarNome = (s: string) => encodeURI(s).replace(/\(/g, "%28").replace(/\)/g, "%29").replace(/#/g, "%23");
const codificarParens = (s: string) => s.replace(/\(/g, "%28").replace(/\)/g, "%29");
const normalizarDir = (d: string) => normalizarBarra(d).replace(/\/+$/, "") || "/";

/** Verifica se ainda é seguro subir um nível (`..`) a partir de `abs` sem ultrapassar a raiz nem o limite. */
export function podeSubirDiretorio(abs: string, subidas: number): boolean {
  if (!abs || subidas >= MAX_SUBIR) return false;
  return normalizarDir(juntarCaminho(abs, "..")) !== normalizarDir(abs);
}

/** Formata um arquivo escolhido como imagem `![nome](href)` ou link `[nome](href)` via `linkDeArquivo`. */
export function formatarMarkdownArquivo(tipo: TipoArquivo, caminho: string, pasta?: string): string {
  const nome = normalizarBarra(caminho).split("/").filter(Boolean).pop() ?? caminho;
  const href = codificarParens(linkDeArquivo(caminho, pasta));
  return tipo === "image" ? `![${nome}](${href})` : `[${nome}](${href})`;
}

/** Filtra os comandos do menu `/` pelo texto digitado (aceita IDs e apelidos em PT/EN). */
export function filtrarComandos(filtro: string): ComandoBarra[] {
  const f = semAcento(filtro);
  if (!f) return CMDS;
  return CMDS.filter((c) =>
    semAcento(`${c.id} ${c.nome} ${c.apelidos}`).split(/\s+/).some((p) => p.startsWith(f)),
  );
}

function aplicar(view: EditorView, c: ComandoBarra, de: number, ate: number) {
  if (c.arquivo) {
    const insercao = `/${c.id} `;
    view.dispatch({
      changes: { from: de, to: ate, insert: insercao },
      selection: { anchor: de + insercao.length },
      userEvent: "input.complete",
    });
    startCompletion(view);
    return;
  }
  if (c.inline) {
    const valor = c.inline();
    view.dispatch({
      changes: { from: de, to: ate, insert: valor },
      selection: { anchor: de + valor.length },
      userEvent: "input.complete",
    });
    return;
  }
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
  // os blocos pedem uma linha em branco antes (senão "---" viraria título)
  const temBranco = linha.number === 1 || !view.state.doc.line(linha.number - 1).text.trim();
  const pre = antes ? `${antes}\n\n` : temBranco ? "" : "\n";
  view.dispatch({
    changes: { from: linha.from, to: linha.to, insert: texto(pre + c.bloco!) },
    selection: { anchor: linha.from + pre.length + c.cursor! },
    userEvent: "input.complete",
  });
}

function barra(ctx: CompletionContext): CompletionResult | null {
  const m = ctx.matchBefore(/(^|\s)\/[\p{L}\d]*/u);
  if (!m || emCodigo(ctx.state, ctx.pos)) return null;
  const de = m.from + m.text.indexOf("/");
  const filtro = ctx.state.doc.sliceString(de + 1, ctx.pos);
  const options = filtrarComandos(filtro).map((c) => ({
    label: c.nome,
    detail: `/${c.id}`,
    apply: (v: EditorView, _o: Completion, a: number, b: number) => aplicar(v, c, a, b),
  }));
  return { from: de, filter: false, options };
}

// cache curto por função `relacionados` para não reconsultar o banco a cada tecla digitada no mesmo menu
const cacheRelacionados = new WeakMap<() => Promise<DocComPasta[]>, { em: number; lista: DocComPasta[] }>();
async function obterRelacionados(fn: () => Promise<DocComPasta[]>): Promise<DocComPasta[]> {
  const guardado = cacheRelacionados.get(fn);
  if (guardado && Date.now() - guardado.em < 5000) return guardado.lista;
  const lista = await fn().catch(() => []);
  cacheRelacionados.set(fn, { em: Date.now(), lista });
  return lista;
}

interface PedidoCaminho {
  modo: "markdown" | "comando";
  tipo: TipoArquivo;
  parcial: string;
  comandoInicio: number;
  inicioParcial: number;
  colchetesVazios: boolean;
}

function detectarPedidoCaminho(ctx: CompletionContext): PedidoCaminho | null {
  if (emCodigo(ctx.state, ctx.pos)) return null;

  const mMd = ctx.matchBefore(/!?\[[^\]\n]*\]\([^)\n]*/);
  if (mMd) {
    const idx = mMd.text.lastIndexOf("](");
    const parcial = mMd.text.slice(idx + 2);
    if (/^([a-z][a-z0-9+.-]*:|#)/i.test(parcial) || /\s/.test(parcial)) return null;
    const imagem = mMd.text.startsWith("!");
    const rotulo = mMd.text.slice(imagem ? 2 : 1, idx);
    return {
      modo: "markdown",
      tipo: imagem ? "image" : "link",
      parcial,
      comandoInicio: mMd.from,
      inicioParcial: mMd.from + idx + 2,
      colchetesVazios: rotulo.length === 0,
    };
  }

  const mCmd = ctx.matchBefore(RE_CAMINHO_CMD);
  if (mCmd) {
    const barraIdx = mCmd.text.indexOf("/");
    const espacoIdx = mCmd.text.indexOf(" ", barraIdx);
    const cmdNome = mCmd.text.slice(barraIdx + 1, espacoIdx);
    const tipo = DE_ARQUIVO.get(cmdNome);
    if (!tipo) return null;
    const parcial = mCmd.text.slice(espacoIdx + 1);
    return {
      modo: "comando",
      tipo,
      parcial,
      comandoInicio: mCmd.from + barraIdx,
      inicioParcial: mCmd.from + espacoIdx + 1,
      colchetesVazios: true,
    };
  }

  return null;
}

/** Dentro de `![](`, `[](` ou depois de `/image `, `/link `, `/file `: lista pastas, `..`, relacionados e diálogo. */
async function caminho(ctx: CompletionContext): Promise<CompletionResult | null> {
  const pedido = detectarPedidoCaminho(ctx);
  if (!pedido) return null;

  const { modo, tipo, parcial, comandoInicio, inicioParcial, colchetesVazios } = pedido;
  const corte = parcial.lastIndexOf("/") + 1;
  const dir = parcial.slice(0, corte);
  const filtro = semAcento(parcial.slice(corte));
  let dirDec = dir;
  try { dirDec = decodeURI(dir); } catch { /* % solto */ }

  const cfg = ctx.state.facet(contexto);
  const pasta = cfg.pasta;
  const subidas = dirDec.split("/").filter((p) => p === "..").length;
  const abs = ehAbsoluto(parcial) ? (dirDec || parcial) : pasta ? juntarCaminho(pasta, dirDec) : null;

  const options: Completion[] = [];

  if (abs) {
    const r = await api.explorar(abs).catch(() => null);
    if (r) {
      if (!filtro && podeSubirDiretorio(abs, subidas)) {
        options.push({
          label: "..",
          detail: "subir uma pasta",
          apply: (v: EditorView, _o: Completion, _a: number, b: number) => {
            const novo = `${dir}../`;
            v.dispatch({
              changes: { from: inicioParcial, to: b, insert: novo },
              selection: { anchor: inicioParcial + novo.length },
              userEvent: "input.complete",
            });
            startCompletion(v);
          },
        });
      }

      const entradas = r.entradas
        .filter((e: Entrada) => !filtro || semAcento(e.nome).startsWith(filtro) || (filtro.length > 1 && semAcento(e.nome).includes(filtro)))
        .filter((e: Entrada) => e.pasta || tipo !== "image" || e.especie === "imagem")
        .sort((a: Entrada, b: Entrada) => Number(b.pasta) - Number(a.pasta) || a.nome.localeCompare(b.nome));

      for (const e of entradas.slice(0, 60)) {
        if (e.pasta) {
          options.push({
            label: `${e.nome}/`,
            apply: (v: EditorView, _o: Completion, a: number, b: number) => {
              const novo = `${codificarNome(e.nome)}/`;
              v.dispatch({
                changes: { from: a, to: b, insert: novo },
                selection: { anchor: a + novo.length },
                userEvent: "input.complete",
              });
              startCompletion(v);
            },
          });
        } else {
          options.push({
            label: e.nome,
            apply: (v: EditorView, _o: Completion, a: number, b: number) => {
              if (modo === "comando") {
                const md = formatarMarkdownArquivo(tipo, `${dirDec}${e.nome}`, pasta) + (tipo === "image" ? "" : " ");
                v.dispatch({
                  changes: { from: comandoInicio, to: b, insert: md },
                  selection: { anchor: comandoInicio + md.length },
                  userEvent: "input.complete",
                });
                return;
              }
              // em modo markdown, se subiu fora da pasta com `..` ou caminho absoluto, normaliza via linkDeArquivo
              if (subidas > 0 || ehAbsoluto(dirDec)) {
                const href = codificarParens(linkDeArquivo(`${dirDec}${e.nome}`, pasta));
                v.dispatch({
                  changes: { from: inicioParcial, to: b, insert: href },
                  selection: { anchor: inicioParcial + href.length },
                  userEvent: "input.complete",
                });
                return;
              }
              const novo = codificarNome(e.nome);
              v.dispatch({
                changes: { from: a, to: b, insert: novo },
                selection: { anchor: a + novo.length },
                userEvent: "input.complete",
              });
            },
          });
        }
      }
    }
  }

  // na raiz: pastas dos documentos relacionados a este
  if (!dir && cfg.relacionados) {
    const docs = await obterRelacionados(cfg.relacionados);
    for (const d of docs) {
      if (filtro && !semAcento(`${d.codigo} ${d.titulo}`).includes(filtro)) continue;
      const destino = pasta ? relativo(pasta, d.pasta) : normalizarBarra(d.pasta);
      const completo = `${destino.replace(/\/+$/, "")}/`;
      options.push({
        label: `${d.icone ?? "📄"} #${d.codigo} ${d.titulo || "Sem título"}`,
        detail: "pasta dele",
        apply: (v: EditorView, _o: Completion, _a: number, b: number) => {
          v.dispatch({
            changes: { from: inicioParcial, to: b, insert: completo },
            selection: { anchor: inicioParcial + completo.length },
            userEvent: "input.complete",
          });
          startCompletion(v);
        },
      });
    }
  }

  // opção "Escolher arquivo…": abre diálogo do sistema, copia para insumos/ e insere markdown via linkDeArquivo
  if (cfg.aoEscolherArquivo) {
    const escolher = cfg.aoEscolherArquivo;
    options.push({
      label: "Escolher arquivo…",
      detail: "copia para insumos/",
      apply: (v: EditorView, _o: Completion, _a: number, b: number) => {
        const ateOriginal = b;
        escolher().then((caminhos) => {
          if (!caminhos.length || !v.dom.isConnected) return;
          const len = v.state.doc.length;
          if (modo === "comando" || colchetesVazios) {
            let ateFim = Math.min(ateOriginal, len);
            if (modo === "markdown" && v.state.sliceDoc(ateFim, ateFim + 1) === ")") ateFim += 1;
            const de = Math.min(comandoInicio, ateFim);
            const insercao = caminhos.map((c) => formatarMarkdownArquivo(tipo, c, pasta)).join(tipo === "image" ? "\n" : " ");
            v.focus();
            v.dispatch({
              changes: { from: de, to: ateFim, insert: texto(insercao) },
              selection: { anchor: de + insercao.length },
              userEvent: "input.complete",
            });
            return;
          }
          // `[texto](` já preenchido: primeiro arquivo completa o href e eventuais extras entram logo depois
          const primeiro = codificarParens(linkDeArquivo(caminhos[0], pasta));
          const de = Math.min(inicioParcial, len);
          let ateFim = Math.min(ateOriginal, len);
          const temFecha = v.state.sliceDoc(ateFim, ateFim + 1) === ")";
          if (temFecha) ateFim += 1;
          const extras = caminhos.slice(1).map((c) => formatarMarkdownArquivo(tipo, c, pasta));
          const sufixo = extras.length ? (tipo === "image" ? `\n${extras.join("\n")}` : ` ${extras.join(" ")}`) : "";
          const insercao = `${primeiro})${sufixo}`;
          v.focus();
          v.dispatch({
            changes: { from: de, to: ateFim, insert: texto(insercao) },
            selection: { anchor: de + insercao.length },
            userEvent: "input.complete",
          });
        }).catch(() => {});
      },
    });
  }

  return options.length ? { from: ctx.pos - (parcial.length - corte), filter: false, options } : null;
}

export const comandos: Extension = autocompletion({ override: [barra, caminho], icons: false });
