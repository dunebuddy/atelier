#!/usr/bin/env node
/**
 * Conferência do padrão de nomes do atelier.
 *
 * Regras verificadas (documentadas em .agents/AGENTS.md):
 *   a) Dois caminhos no repositório nunca podem ser iguais a menos da maiúscula
 *      (inclui arquivos rastreados e novos arquivos ainda não commitados).
 *   b) Dois módulos nunca podem colidir a menos da maiúscula ignorando a
 *      extensão (.d.ts, .ts, .tsx, .js, .jsx, .mjs, .json) — ex.: Diff.tsx e diff.ts.
 *   c) Em src/ (exceto src/prototipo/ e exceções explícitas abaixo):
 *      - Pastas: minúsculas, sem hífen nem sublinhado (/^[a-z0-9]+$/).
 *      - .ts (inclusive *.worker.ts): camelCase.
 *      - .css: camelCase.
 *      - .tsx: PascalCase quando a exportação principal é componente React;
 *        camelCase nos demais módulos.
 *        Heurística para .tsx:
 *          1. Todo .tsx precisa ser estritamente PascalCase ou camelCase.
 *          2. Detectamos exportações de componente (`export default` ou
 *             `export function/const/class` com inicial maiúscula, ignorando
 *             constantes TUDO_MAIUSCULO) e exportações não-componente
 *             (`export [async] function/const/let` com inicial minúscula).
 *          3. Sem nenhum componente exportado → obrigatório ser camelCase.
 *          4. Só componentes exportados (ou `export default` de componente sem
 *             exportações utilitárias) → obrigatório ser PascalCase.
 *          5. Módulos mistos (componentes + funções/hooks utilitários, como
 *             menuContexto.tsx ou Valor.tsx) aceitam PascalCase ou camelCase.
 *   d) Arquivos .rs (fora de vendor/): snake_case.
 *      Arquivos em scripts/ (fora de exceções explícitas): kebab-case.
 *
 * Uso: node scripts/conferir-nomes.mjs
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const EXCECOES_ARQUIVOS = new Set([
  // Declaração padrão do Vite para tipos de ambiente
  "src/vite-env.d.ts",
  // Documentação da pasta scripts/vm (não é script executável)
  "scripts/vm/LEIAME.md",
]);

const PREFIXOS_IGNORADOS_SRC = [
  // Pasta local de protótipos, fora do git
  "src/prototipo/",
];

const PREFIXOS_IGNORADOS_RUST = [
  // Código de terceiros vendored (ex.: bindgen_3.14.0.rs)
  "vendor/",
];

const RE_PASTA_SRC = /^[a-z0-9]+$/;
const RE_CAMEL = /^[a-z][A-Za-z0-9]*$/;
const RE_PASCAL = /^[A-Z][A-Za-z0-9]*$/;
const RE_SNAKE = /^[a-z][a-z0-9_]*$/;
const RE_KEBAB = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const RE_EXT_MODULO = /\.(d\.ts|tsx?|jsx?|mjs|json)$/i;

function listarArquivos() {
  const saida = execFileSync(
    "git",
    ["ls-files", "--cached", "--others", "--exclude-standard", "-z"],
    { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 },
  );
  const vistos = new Set();
  const arquivos = [];
  for (const item of saida.split("\0")) {
    if (!item) continue;
    const norm = item.replaceAll("\\", "/");
    if (vistos.has(norm)) continue;
    // Ignora arquivos removidos no working tree mas ainda no index
    if (!fs.existsSync(norm)) continue;
    vistos.add(norm);
    arquivos.push(norm);
  }
  return arquivos.sort();
}

function classificarTsx(conteudo) {
  const temDefault = /^export\s+default\b/m.test(conteudo);

  const componentes = [];
  for (const m of conteudo.matchAll(
    /^export\s+(?:default\s+)?(?:function|const|class)\s+([A-Z][A-Za-z0-9_]*)\b/gm,
  )) {
    const nome = m[1];
    // Ignora constantes em UPPER_SNAKE_CASE (ex.: MODOS, IDS, AGENTES)
    if (/^[A-Z0-9_]+$/.test(nome)) continue;
    componentes.push(nome);
  }

  const utilitarios = [];
  for (const m of conteudo.matchAll(
    /^export\s+(?:async\s+)?(?:function|const|let)\s+([a-z][A-Za-z0-9_]*)\b/gm,
  )) {
    utilitarios.push(m[1]);
  }

  if (componentes.length === 0 && !temDefault) return "camel";
  if ((componentes.length > 0 || temDefault) && utilitarios.length === 0) return "pascal";
  return "misto";
}

function conferir() {
  const arquivos = listarArquivos();
  const erros = [];

  // a) Caminhos iguais a menos da maiúscula
  const porCaminhoMin = new Map();
  for (const arq of arquivos) {
    if (PREFIXOS_IGNORADOS_SRC.some((p) => arq.startsWith(p))) continue;
    const chave = arq.toLowerCase();
    const lista = porCaminhoMin.get(chave) ?? [];
    lista.push(arq);
    porCaminhoMin.set(chave, lista);
  }
  for (const [, lista] of porCaminhoMin) {
    if (lista.length > 1) {
      erros.push(
        `[colisão de caminho] Arquivos diferem apenas na maiúscula (quebra Windows/macOS): ${lista.join(" <-> ")}`,
      );
    }
  }

  // b) Módulos que só diferem na maiúscula ignorando a extensão
  const porModuloMin = new Map();
  for (const arq of arquivos) {
    if (PREFIXOS_IGNORADOS_SRC.some((p) => arq.startsWith(p))) continue;
    if (!RE_EXT_MODULO.test(arq)) continue;
    const semExt = arq.replace(RE_EXT_MODULO, "");
    const chave = semExt.toLowerCase();
    const lista = porModuloMin.get(chave) ?? [];
    lista.push({ arq, semExt });
    porModuloMin.set(chave, lista);
  }
  for (const [, lista] of porModuloMin) {
    const distintosSemExt = new Set(lista.map((x) => x.semExt));
    if (distintosSemExt.size > 1) {
      erros.push(
        `[colisão de módulo] Módulos diferem apenas na maiúscula (ignorando extensão): ${lista.map((x) => x.arq).join(" <-> ")}`,
      );
    }
  }

  // c) Padrões em src/
  const pastasSrcInvalidas = new Set();
  for (const arq of arquivos) {
    if (!arq.startsWith("src/")) continue;
    if (PREFIXOS_IGNORADOS_SRC.some((p) => arq.startsWith(p))) continue;

    // Pastas dentro de src/
    const partes = arq.split("/");
    for (let i = 1; i < partes.length - 1; i++) {
      const pasta = partes[i];
      if (!RE_PASTA_SRC.test(pasta)) {
        const caminhoPasta = partes.slice(0, i + 1).join("/");
        if (!pastasSrcInvalidas.has(caminhoPasta)) {
          pastasSrcInvalidas.add(caminhoPasta);
          erros.push(
            `[pasta em src/] ${caminhoPasta}: pastas em src/ devem ser minúsculas, sem hífen nem sublinhado.`,
          );
        }
      }
    }

    if (EXCECOES_ARQUIVOS.has(arq)) continue;

    const base = path.posix.basename(arq);

    if (base.endsWith(".css")) {
      const raiz = base.slice(0, -".css".length);
      if (!RE_CAMEL.test(raiz)) {
        erros.push(`[CSS] ${arq}: arquivos .css devem estar em camelCase (ex.: editorMarkdown.css).`);
      }
      continue;
    }

    if (base.endsWith(".ts")) {
      const raiz = base.replace(/(\.d|\.worker)?\.ts$/, "");
      if (!RE_CAMEL.test(raiz)) {
        erros.push(`[módulo .ts] ${arq}: arquivos .ts devem estar em camelCase (ex.: diff.ts, useTema.ts).`);
      }
      continue;
    }

    if (base.endsWith(".tsx")) {
      const raiz = base.slice(0, -".tsx".length);
      const ehPascal = RE_PASCAL.test(raiz);
      const ehCamel = RE_CAMEL.test(raiz);

      if (!ehPascal && !ehCamel) {
        erros.push(
          `[módulo .tsx] ${arq}: arquivos .tsx devem estar em PascalCase (componente) ou camelCase (demais módulos).`,
        );
        continue;
      }

      const conteudo = fs.readFileSync(arq, "utf8");
      const tipo = classificarTsx(conteudo);
      if (tipo === "pascal" && !ehPascal) {
        erros.push(
          `[componente .tsx] ${arq}: exporta apenas componente(s) React e deve estar em PascalCase (ex.: VistaDiff.tsx).`,
        );
      } else if (tipo === "camel" && !ehCamel) {
        erros.push(
          `[módulo .tsx] ${arq}: não exporta componente React e deve estar em camelCase (ex.: menuContexto.tsx).`,
        );
      }
    }
  }

  // d) .rs em snake_case e scripts/ em kebab-case
  for (const arq of arquivos) {
    if (EXCECOES_ARQUIVOS.has(arq)) continue;

    if (arq.endsWith(".rs")) {
      if (PREFIXOS_IGNORADOS_RUST.some((p) => arq.startsWith(p))) continue;
      const raiz = path.posix.basename(arq, ".rs");
      if (!RE_SNAKE.test(raiz)) {
        erros.push(`[Rust] ${arq}: arquivos .rs devem estar em snake_case (ex.: mcp_login.rs).`);
      }
      continue;
    }

    if (arq.startsWith("scripts/")) {
      const base = path.posix.basename(arq);
      const raiz = base.replace(/\.[^.]+$/, "");
      if (!RE_KEBAB.test(raiz)) {
        erros.push(`[scripts/] ${arq}: arquivos em scripts/ devem estar em kebab-case (ex.: teste-nomes.mjs).`);
      }
    }
  }

  if (erros.length > 0) {
    console.error("Foram encontrados nomes fora do padrão:\n");
    for (const e of erros) console.error(`  - ${e}`);
    console.error(`\nTotal: ${erros.length} problema(s). Consulte .agents/AGENTS.md (seção "Padrão de nomes").`);
    process.exit(1);
  }

  console.log(`OK: padrão de nomes conferido (${arquivos.length} arquivos).`);
}

conferir();
