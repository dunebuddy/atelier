// Realce de sintaxe por linha para a VistaDiff usando o `lowlight` já presente no app,
// combinando cores de sintaxe com o realce intra-linha sem perder nenhum dos dois.
import { common, createLowlight } from "lowlight";
import type { TrechoIntra } from "./diff";

const lowlight = createLowlight(common);

interface NoHast {
  type: string;
  value?: string;
  children?: NoHast[];
  properties?: { className?: string[] };
}

export interface TokenSintaxe {
  texto: string;
  classe?: string;
}

export interface TrechoRender {
  texto: string;
  classe?: string;
  mudou: boolean;
}

const POR_EXTENSAO: Record<string, string> = {
  ts: "typescript", tsx: "typescript", mts: "typescript", cts: "typescript",
  js: "javascript", jsx: "javascript", mjs: "javascript", cjs: "javascript",
  rs: "rust",
  py: "python",
  json: "json", har: "json", jsonl: "json",
  css: "css", scss: "scss", less: "less",
  html: "xml", htm: "xml", xml: "xml", svg: "xml",
  md: "markdown", markdown: "markdown",
  sh: "bash", bash: "bash", zsh: "bash",
  yml: "yaml", yaml: "yaml",
  sql: "sql",
  go: "go",
  java: "java",
  c: "c", h: "c",
  cpp: "cpp", cc: "cpp", cxx: "cpp", hpp: "cpp",
  cs: "csharp",
  rb: "ruby",
  php: "php",
  swift: "swift",
  kt: "kotlin", kts: "kotlin",
  toml: "ini", ini: "ini",
  diff: "diff", patch: "diff",
  lua: "lua",
  r: "r",
};

/** Infere a linguagem registrada no `lowlight` a partir do caminho/nome do arquivo. */
export function linguagemDoArquivo(caminho?: string | null): string | null {
  if (!caminho) return null;
  const base = caminho.split(/[\\/]/).pop() ?? "";
  const lower = base.toLowerCase();
  if (lower === "makefile") return lowlight.registered("makefile") ? "makefile" : null;
  if (lower === "dockerfile") return lowlight.registered("dockerfile") ? "dockerfile" : null;
  const ponto = lower.lastIndexOf(".");
  if (ponto < 0) return null;
  const ext = lower.slice(ponto + 1);
  const lang = POR_EXTENSAO[ext];
  return lang && lowlight.registered(lang) ? lang : null;
}

function achatar(no: NoHast, classeAtual: string | undefined, saida: TokenSintaxe[]) {
  if (no.type === "text") {
    if (no.value) saida.push({ texto: no.value, classe: classeAtual });
    return;
  }
  const minha = no.properties?.className?.join(" ");
  const prox = minha ? (classeAtual ? `${classeAtual} ${minha}` : minha) : classeAtual;
  if (no.children) {
    for (const filho of no.children) achatar(filho, prox, saida);
  }
}

/**
 * Destaca um conjunto de linhas de uma vez (preservando comentários/strings multi-linha) e devolve
 * os tokens de sintaxe por linha. Retorna null se não houver linguagem ou se o texto for muito grande.
 */
export function destacarLinhas(linhas: string[], linguagem: string | null): TokenSintaxe[][] | null {
  if (!linguagem || !linhas.length) return null;
  const texto = linhas.join("\n");
  // evita travar a interface em arquivos gigantescos
  if (texto.length > 200_000) return null;
  try {
    const arvore = lowlight.highlight(linguagem, texto) as unknown as NoHast;
    const planos: TokenSintaxe[] = [];
    achatar(arvore, undefined, planos);
    const porLinha: TokenSintaxe[][] = [[]];
    for (const tok of planos) {
      if (!tok.texto.includes("\n")) {
        porLinha[porLinha.length - 1].push(tok);
        continue;
      }
      const pedacos = tok.texto.split("\n");
      for (let i = 0; i < pedacos.length; i++) {
        if (i > 0) porLinha.push([]);
        if (pedacos[i]) porLinha[porLinha.length - 1].push({ texto: pedacos[i], classe: tok.classe });
      }
    }
    return porLinha;
  } catch {
    return null;
  }
}

/** Combina tokens de sintaxe com o realce intra-linha mantendo ambos perfeitamente alinhados. */
export function combinarSintaxeEIntra(
  texto: string,
  sintaxe: TokenSintaxe[] | undefined,
  partes: TrechoIntra[] | undefined,
): TrechoRender[] {
  if (!partes?.length) {
    if (!sintaxe?.length) return texto ? [{ texto, mudou: false }] : [];
    return sintaxe.map((t) => ({ texto: t.texto, classe: t.classe, mudou: false }));
  }
  if (!sintaxe?.length) {
    return partes.map((p) => ({ texto: p.texto, mudou: p.mudou }));
  }

  const out: TrechoRender[] = [];
  let si = 0;
  let sOff = 0;
  let pi = 0;
  let pOff = 0;

  while (si < sintaxe.length && pi < partes.length) {
    const s = sintaxe[si];
    const p = partes[pi];
    const sRest = s.texto.length - sOff;
    const pRest = p.texto.length - pOff;
    const passo = Math.min(sRest, pRest);
    if (passo > 0) {
      out.push({
        texto: s.texto.slice(sOff, sOff + passo),
        classe: s.classe,
        mudou: p.mudou,
      });
    }
    sOff += passo;
    pOff += passo;
    if (sOff >= s.texto.length) {
      si++;
      sOff = 0;
    }
    if (pOff >= p.texto.length) {
      pi++;
      pOff = 0;
    }
  }
  return out;
}
