// Texto-tampão depois de `perguntar` (src/components/conversa/tampaoAposPergunta.ts):
//   bun scripts/teste-tampao-pergunta.mjs
import assert from "node:assert/strict";
globalThis.location = { search: "" }; // CartaoChamado importa módulos que leem a URL da janela
const { tampaoAposPergunta, tevePerguntaAntes } = await import("../src/components/conversa/tampaoAposPergunta.ts");

const ev = (tipo, extra = {}) => ({ e: { tipo, ...extra }, i: 0 });
const oculto = (itens) => {
  const k = itens.length - 1;
  return itens[k].e.tipo === "texto" && tevePerguntaAntes(itens, k) && tampaoAposPergunta(itens[k].e.texto);
};
const pergunta = ev("pergunta");
const pilula = ev("ferramenta", { nome: "call_mcp_tool", titulo: "MCP Tool perguntar" });

assert.equal(oculto([pergunta, pilula, ev("texto", { texto: "\n\n[nada a dizer]" })]), true, "pergunta → ferramenta → tampão some");
assert.equal(oculto([pergunta, ev("texto", { texto: "\n\n[nada a dizer]" })]), true, "pergunta → tampão some");
assert.equal(oculto([pergunta, ev("pensamento"), pilula, ev("texto", { texto: "blank" })]), true, "com pensamento no meio");
assert.equal(oculto([pergunta, pilula, ev("texto", { texto: "Tudo certo" })]), false, "texto real fica");
assert.equal(oculto([ev("texto", { texto: "Oi" }), ev("texto", { texto: "[nada a dizer]" })]), false, "sem pergunta antes, fica");
assert.equal(oculto([ev("usuario"), pilula, ev("texto", { texto: "blank" })]), false, "ferramenta sem pergunta, fica");
assert.equal(oculto([pergunta, ev("texto", { texto: "ok" }), ev("texto", { texto: "." })]), false, "outro texto interrompe");
assert.equal(oculto([pergunta, ev("aviso"), ev("texto", { texto: "." })]), false, "aviso interrompe");
console.log("ok");
