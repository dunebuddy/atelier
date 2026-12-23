// Renomear aba de terminal (#158): tituloDoTerminal e renomearTerminal em src/painel.ts. Roda com Bun.
import assert from "node:assert/strict";
import * as P from "../src/painel.ts";

let passou = 0;
const teste = (nome, fn) => { fn(); passou++; console.log(`  ok  ${nome}`); };

const estado = () => ({
  metades: [{ janelas: [{ id: "j1", hist: [{ v: "terminal", sessao: 1, titulo: "bash", cwd: "/tmp" }], pos: 0, largura: 2, titulo: "bash" }], ativa: "j1", modo: "abas", proporcao: 0.5 }],
  foco: 0,
});
const jan = (e) => e.metades[0].janelas[0];

teste("tituloDoTerminal", () => {
  assert.equal(P.tituloDoTerminal("bash"), "bash");
  assert.equal(P.tituloDoTerminal("bash", "  "), "bash");
  assert.equal(P.tituloDoTerminal("bash", " prod "), "bash — prod");
  assert.equal(P.tituloDoTerminal("bash", "bash — prod"), "bash — prod");
  assert.equal(P.tituloDoTerminal("bash", "bash - prod"), "bash - prod");
});

teste("renomear bash → bash — prod e persistir na rota", () => {
  const e = P.renomearTerminal(estado(), "j1", "prod");
  assert.equal(jan(e).titulo, "bash — prod");
  assert.equal(P.rotaDe(jan(e)).apelido, "prod");
  assert.equal(P.rotaDe(jan(e)).titulo, "bash");
  assert.equal(JSON.parse(JSON.stringify(e)).metades[0].janelas[0].hist[0].apelido, "prod");
});

teste("não duplica o prefixo e limpar volta para bash", () => {
  let e = P.renomearTerminal(estado(), "j1", "bash — prod");
  assert.equal(jan(e).titulo, "bash — prod");
  e = P.renomearTerminal(e, "j1", "   ");
  assert.equal(jan(e).titulo, "bash");
  assert.equal("apelido" in P.rotaDe(jan(e)), false);
});

teste("o rótulo automático preserva o apelido", () => {
  const e = P.renomearTerminal(estado(), "j1", "prod");
  const r = P.rotaDe(jan(e));
  assert.equal(P.tituloDoTerminal(r.titulo, r.apelido), "bash — prod");
});

teste("janela que não é terminal fica como está", () => {
  const e = estado();
  e.metades[0].janelas[0].hist = [{ v: "lixeira" }];
  assert.deepEqual(P.renomearTerminal(e, "j1", "x"), e);
});

console.log(`\n${passou} testes ok`);
