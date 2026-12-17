// Que tipo de dado é este texto? Vale para o resultado de uma ferramenta (que chega como texto, às vezes entre cercas de
// código, numerado, ou como JSON dentro de uma string) e para o que mais for aberto no visualizador.

export type Formato = "json" | "jsonl" | "yaml" | "toml" | "texto";

export interface Detectado {
  formato: Formato;
  /** o texto a analisar (já sem cerca, numeração e a string que o embrulhava) */
  texto: string;
}

export function formatoDoArquivo(nome: string): Exclude<Formato, "texto"> | null {
  const ext = nome.split(".").pop()?.toLowerCase();
  if (ext === "json" || ext === "har") return "json";
  if (ext === "jsonl" || ext === "ndjson") return "jsonl";
  if (ext === "yaml" || ext === "yml") return "yaml";
  if (ext === "toml") return "toml";
  return null;
}

/** Tira a cerca de código que embrulha o texto inteiro (```json … ```). */
function semCerca(s: string) {
  const m = /^\s*(```+)[\w.-]*[ \t]*\r?\n([\s\S]*?)\r?\n?\1\s*$/.exec(s);
  return m ? m[2] : s;
}

/** Tira a numeração de linhas da leitura de arquivo ("  12→…" ou "12\t…"), quando todas as linhas têm. */
function semNumeros(s: string) {
  const linhas = s.replace(/\r?\n$/, "").split("\n");
  if (!/^\s*1(→|\t)/.test(linhas[0]) || !linhas.every((l) => /^\s*\d+(→|\t)/.test(l))) return s;
  return linhas.map((l) => l.replace(/^\s*\d+(→|\t)/, "")).join("\n");
}

const tentar = (s: string): { v: unknown } | null => {
  try { return { v: JSON.parse(s) }; } catch { return null; }
};
const eRamo = (v: unknown) => typeof v === "object" && v !== null;
const pareceJson = (s: string) => /^\s*[[{"]/.test(s);

/** O conteúdo do MCP: [{"type":"text","text":"…"}]. */
function textosDoMcp(v: unknown): string | null {
  if (!Array.isArray(v) || !v.length) return null;
  return v.every((x) => x && x.type === "text" && typeof x.text === "string") ? v.map((x) => x.text).join("\n") : null;
}

/** YAML é quase qualquer texto; só conta o que tem cara de YAML: chaves sem espaço, listas e o resto recuado. */
export function pareceYaml(s: string) {
  const linhas = s.split(/\r?\n/).filter((l) => l.trim() && !/^\s*#/.test(l));
  if (linhas.length < (s.startsWith("---") ? 2 : 3)) return false;
  let chaves = 0;
  for (const l of linhas) {
    if (/^\s/.test(l)) continue;
    if (/^(---|\.\.\.)\s*$/.test(l)) continue;
    const chave = /^(- +)?("[^"]*"|'[^']*'|[\p{L}\p{N}_.$/-]+):(\s|$)/u.test(l);
    if (!chave && !/^-(\s|$)/.test(l)) return false;
    if (chave) chaves++;
  }
  return chaves > 0;
}

export function detectar(original: string, fundo = 0): Detectado {
  const limpo = semNumeros(semCerca(original.replace(/^﻿/, "")));
  const t = limpo.trim();
  if (pareceJson(t)) {
    let lido = tentar(t);
    let texto = t;
    // JSON guardado como string (uma ou mais vezes)
    for (let i = 0; lido && typeof lido.v === "string" && pareceJson(lido.v) && i < 3; i++) {
      texto = lido.v.trim();
      lido = tentar(texto);
    }
    if (lido && eRamo(lido.v)) {
      const mcp = textosDoMcp(lido.v);
      if (mcp != null && fundo < 2) return detectar(mcp, fundo + 1);
      return { formato: "json", texto };
    }
    const linhas = t.split("\n").filter((l) => l.trim());
    if (linhas.length > 1 && linhas.every((l) => /^\s*[[{]/.test(l) && tentar(l))) return { formato: "jsonl", texto: t };
  }
  if (pareceYaml(t)) return { formato: "yaml", texto: limpo };
  return { formato: "texto", texto: original };
}

/** O resultado de ferramenta guardado antes de o atelier passar a ficar com o texto inteiro. */
export const foiCortado = (s: string) => /\n… \(cortado: \d+ caracteres a mais\)$/.test(s);
