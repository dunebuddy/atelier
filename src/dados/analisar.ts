// Texto → valor, em qualquer dos formatos, com a linha do erro quando não dá.
import { parse as lerToml, TomlDate, TomlError } from "smol-toml";
import { parseAllDocuments } from "yaml";
import type { Formato } from "./detectar.ts";
import { erroJson, linhaColuna } from "./jsonErro.ts";

export type Analise =
  | { ok: true; valor: unknown }
  | { ok: false; erro: string; linha: number; coluna: number };

const falha = (erro: string, linha = 1, coluna = 1): Analise => ({ ok: false, erro, linha, coluna });

/** As datas do TOML viram o texto delas (atravessar para outra linha de execução perderia o formato). */
function semDatas(v: unknown): unknown {
  if (v instanceof TomlDate) return v.toISOString();
  if (Array.isArray(v)) return v.map(semDatas);
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, semDatas(x)]));
  return v;
}

function json(s: string): Analise {
  try {
    return { ok: true, valor: JSON.parse(s) };
  } catch (e) {
    const onde = erroJson(s);
    if (!onde) return falha(String(e));
    const { linha, coluna } = linhaColuna(s, onde.pos);
    return falha(onde.motivo, linha, coluna);
  }
}

export function analisar(texto: string, formato: Exclude<Formato, "texto">): Analise {
  const s = texto.replace(/^﻿/, "");
  if (formato !== "yaml" && formato !== "toml" && !s.trim()) return falha("o arquivo está vazio");
  if (formato === "json") return json(s);
  if (formato === "jsonl") {
    const valor: unknown[] = [];
    const linhas = s.split("\n");
    for (let i = 0; i < linhas.length; i++) {
      if (!linhas[i].trim()) continue;
      const r = json(linhas[i]);
      if (!r.ok) return falha(r.erro, i + 1, r.coluna);
      valor.push(r.valor);
    }
    return { ok: true, valor };
  }
  try {
    if (formato === "toml") return { ok: true, valor: semDatas(lerToml(s)) };
    const docs = parseAllDocuments(s);
    const lista = Array.isArray(docs) ? docs : [];
    const erro = lista.flatMap((d) => d.errors)[0];
    if (erro) {
      const p = erro.linePos?.[0];
      // a mensagem da biblioteca traz o trecho junto: fica a primeira linha
      return falha(erro.message.split("\n")[0].replace(/ at line \d+, column \d+:?$/, ""), p?.line ?? 1, p?.col ?? 1);
    }
    const valores = lista.map((d) => d.toJS({ maxAliasCount: 100 }) as unknown);
    return { ok: true, valor: valores.length > 1 ? valores : valores[0] ?? null };
  } catch (e) {
    if (e instanceof TomlError) return falha(e.message.split("\n")[0], e.line, e.column);
    return falha(e instanceof Error ? e.message : String(e));
  }
}

/** Número inteiro grande demais para o JavaScript (a árvore mostraria arredondado). */
export function temNumeroGrande(texto: string) {
  const r = /[:[,]\s*-?(\d{16,})(?=\s*[,\]}])/g;
  for (let m = r.exec(texto); m; m = r.exec(texto)) if (!Number.isSafeInteger(Number(m[1]))) return true;
  return false;
}
