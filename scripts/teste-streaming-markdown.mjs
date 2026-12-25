// Testes do particionamento incremental de Markdown em streaming e do coalescedor de Long Tasks (issue #146).
//   bun scripts/teste-streaming-markdown.mjs
import assert from "node:assert/strict";
import { particionarMarkdown } from "../src/components/conversa/componentes/blocosMarkdown.ts";

// `telemetria.ts` importa `BASE` de `api.ts` → `janela.ts`, que lê `location.search` no carregamento do módulo
globalThis.location ??= { search: "" };
const { criarCoalescedorLongTasks } = await import("../src/telemetria.ts");

let feitos = 0;
const caso = (nome, f) => {
  f();
  feitos++;
  console.log(`ok  ${nome}`);
};

caso("texto vazio e parágrafo único retornam blocos esperados", () => {
  assert.deepEqual(particionarMarkdown(""), []);
  assert.deepEqual(particionarMarkdown("Olá mundo"), [{ texto: "Olá mundo", emCodigoAberto: false }]);
});

caso("parágrafos separados por linha em branco viram blocos independentes com prefixo estável", () => {
  const b1 = particionarMarkdown("Primeiro parágrafo.\n\nSegundo parágrafo em andamento");
  assert.equal(b1.length, 2);
  assert.equal(b1[0].texto, "Primeiro parágrafo.");
  assert.equal(b1[0].emCodigoAberto, false);
  assert.equal(b1[1].texto, "Segundo parágrafo em andamento");

  // Chega mais texto no segundo parágrafo: o primeiro bloco permanece idêntico (cache memo hit)
  const b2 = particionarMarkdown("Primeiro parágrafo.\n\nSegundo parágrafo em andamento com mais texto");
  assert.equal(b2.length, 2);
  assert.equal(b2[0].texto, b1[0].texto);
  assert.equal(b2[1].texto, "Segundo parágrafo em andamento com mais texto");
});

caso("code fence com linhas em branco internas nunca é quebrada no meio", () => {
  const md = [
    "Introdução.",
    "",
    "```ts",
    "function a() {",
    "  return 1;",
    "}",
    "",
    "function b() {",
    "  return 2;",
    "}",
    "```",
    "",
    "Conclusão.",
  ].join("\n");

  const blocos = particionarMarkdown(md);
  assert.equal(blocos.length, 3);
  assert.equal(blocos[0].texto, "Introdução.");
  assert.equal(blocos[1].emCodigoAberto, false);
  assert.ok(blocos[1].texto.startsWith("```ts\n"));
  assert.ok(blocos[1].texto.endsWith("\n```"));
  assert.ok(blocos[1].texto.includes("\n\nfunction b()"));
  assert.equal(blocos[2].texto, "Conclusão.");
});

caso("code fence aberta durante streaming marca emCodigoAberto = true", () => {
  const parcial = "Veja o código:\n\n```rust\nfn main() {\n\n  println!(\"oi\");";
  const blocos = particionarMarkdown(parcial);
  assert.equal(blocos.length, 2);
  assert.equal(blocos[0].texto, "Veja o código:");
  assert.equal(blocos[0].emCodigoAberto, false);
  assert.equal(blocos[1].emCodigoAberto, true);

  // Ao fechar a fence, emCodigoAberto vira false
  const fechado = parcial + "\n}\n```";
  const blocosFechados = particionarMarkdown(fechado);
  assert.equal(blocosFechados.length, 2);
  assert.equal(blocosFechados[1].emCodigoAberto, false);
});

caso("code fence com ~~~ não fecha com ``` interno", () => {
  const md = "~~~markdown\n```js\nconst x = 1;\n```\n\nAinda dentro da tilde fence\n~~~";
  const blocos = particionarMarkdown(md);
  assert.equal(blocos.length, 1);
  assert.equal(blocos[0].emCodigoAberto, false);
  assert.ok(blocos[0].texto.includes("Ainda dentro da tilde fence"));
});

caso("continuação indentada após linha em branco permanece no mesmo bloco", () => {
  const md = "- Item 1\n\n  Segundo parágrafo do item 1\n\nParágrafo fora da lista";
  const blocos = particionarMarkdown(md);
  assert.equal(blocos.length, 2);
  assert.equal(blocos[0].texto, "- Item 1\n\n  Segundo parágrafo do item 1");
  assert.equal(blocos[1].texto, "Parágrafo fora da lista");
});

caso("tabela GFM permanece íntegra num único bloco", () => {
  const md = "Resumo:\n\n| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\nFim.";
  const blocos = particionarMarkdown(md);
  assert.equal(blocos.length, 3);
  assert.ok(blocos[1].texto.includes("| Col A | Col B |"));
  assert.ok(blocos[1].texto.includes("| 3 | 4 |"));
});

caso("coalescedor de Long Tasks filtra <= 100ms, agrupa rajadas e respeita teto por minuto", () => {
  const emitidos = [];
  const pendentes = [];
  const c = criarCoalescedorLongTasks(
    (duracaoMs, detalhe) => emitidos.push({ duracaoMs, detalhe }),
    { limiarMs: 100, janelaMs: 2000, tetoPorMinuto: 2, agendar: (fn) => pendentes.push(fn) },
  );

  // Abaixo ou igual ao limiar: ignorados
  c.registrar(50, 1000);
  c.registrar(100, 1000);
  assert.equal(pendentes.length, 0);

  // Rajada de 3 travamentos na mesma janela: agrupa em 1 evento com a maior duração
  c.registrar(120, 1000);
  c.registrar(250, 1200);
  c.registrar(130, 1500);
  assert.equal(pendentes.length, 1);
  pendentes.shift()();
  assert.deepEqual(emitidos, [{ duracaoMs: 250, detalhe: "n=3 total=500ms" }]);

  // 2º envio dentro do minuto passa; 3º dentro do mesmo minuto é cortado pelo teto (2)
  c.registrar(180, 10_000);
  pendentes.shift()();
  assert.equal(emitidos.length, 2);
  assert.deepEqual(emitidos[1], { duracaoMs: 180, detalhe: "n=1" });

  c.registrar(300, 20_000);
  pendentes.shift()();
  assert.equal(emitidos.length, 2);

  // Após passar 60s da primeira emissão, volta a emitir
  c.registrar(190, 70_000);
  pendentes.shift()();
  assert.equal(emitidos.length, 3);
  assert.equal(emitidos[2].duracaoMs, 190);
});

console.log(`\n${feitos} casos passaram.`);
