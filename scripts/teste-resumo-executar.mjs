// Testes unitários do resumo da ferramenta `executar` do MCP atelier (src/components/conversa/resumoExecutar.ts).
import assert from "node:assert/strict";
import { ehExecutarDoAtelier, resumoDoExecutar } from "../src/components/conversa/resumoExecutar.ts";

let passou = 0;
function teste(nome, fn) {
  fn();
  passou++;
  console.log(`  ok  ${nome}`);
}

console.log("teste-resumo-executar:");

teste("reconhece o executar do atelier e nada além", () => {
  for (const t of ["mcp__atelier__executar", "MCP Tool: atelier/executar", "atelier: executar", "atelier.executar", "atelier executar"]) {
    assert.ok(ehExecutarDoAtelier(t), t);
  }
  for (const t of ["mcp__atelier-conversa__executar", "mcp__atelier__buscar", "executar", "Bash", "mcp__outro__executar"]) {
    assert.ok(!ehExecutarDoAtelier(t), t);
  }
  assert.ok(ehExecutarDoAtelier("qualquer coisa", "mcp__atelier__executar"));
  assert.ok(!ehExecutarDoAtelier(undefined, undefined));
});

teste("resume operações e tempo", () => {
  assert.equal(resumoDoExecutar(JSON.stringify({ resultado: 1, operacoes: 3, log: [], ms: 12 })), "3 operações · 12 ms");
  assert.equal(resumoDoExecutar(JSON.stringify({ resultado: null, operacoes: 1, log: [], ms: 7.6 })), "1 operação · 8 ms");
  assert.equal(resumoDoExecutar(JSON.stringify({ resultado: 1, operacoes: 2, log: ["buscar → 2 docs", "anotar → ok"], ms: 2 })), "2 operações · 2 ms", "o log repete as operações: não entra");
  assert.equal(resumoDoExecutar(JSON.stringify({ resultado: 1, operacoes: 2, log: ["x", "y"] })), "2 operações");
});

teste("conta as linhas do console", () => {
  assert.equal(resumoDoExecutar(JSON.stringify({ resultado: 1, operacoes: 0, log: [], ms: 2, console: ["oi"] })), "0 operações · 2 ms · 1 linha no console");
  assert.equal(resumoDoExecutar(JSON.stringify({ resultado: 1, operacoes: 3, log: ["a", "b", "c"], ms: 9, console: ["a", "b", "c", "d"] })), "3 operações · 9 ms · 4 linhas no console");
  assert.equal(resumoDoExecutar(JSON.stringify({ resultado: 1, operacoes: 1, log: ["a"], console: ["x", "y"] })), "1 operação · 2 linhas no console");
  // console vazio ou num formato estranho não aparece
  for (const console_ of [[], "oi", 3, null, { a: 1 }]) {
    assert.equal(resumoDoExecutar(JSON.stringify({ resultado: 1, operacoes: 1, log: ["a"], ms: 1, console: console_ })), "1 operação · 1 ms", JSON.stringify(console_));
  }
});

teste("aceita o envelope de conteúdo do MCP", () => {
  const corpo = JSON.stringify({ resultado: "ok", operacoes: 4, log: [], ms: 30 });
  assert.equal(resumoDoExecutar(JSON.stringify([{ type: "text", text: corpo }])), "4 operações · 30 ms");
  assert.equal(resumoDoExecutar(JSON.stringify({ content: [{ type: "text", text: corpo }] })), "4 operações · 30 ms");
});

teste("devolve null para o que não é do executar (e não quebra)", () => {
  for (const s of [undefined, "", "texto qualquer", "{", "[]", "null", "42", JSON.stringify({ resultado: 1 }), JSON.stringify({ operacoes: 1 }), JSON.stringify({ operacoes: "3", log: [] }), JSON.stringify([{ type: "text", text: "não é json" }])]) {
    assert.equal(resumoDoExecutar(s), null, String(s));
  }
});

console.log(`${passou} testes passaram.`);
