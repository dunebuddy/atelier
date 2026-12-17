// Troca instantânea de conversa na barra lateral (cache LRU, proteção de ativas, encerrar e deduplicação entre abas — #128).
//   bun scripts/teste-troca-conversa.mjs
import assert from "node:assert/strict";
import {
  acessarConversa,
  cacheInicial,
  conversaProtegida,
  LIMITE_CACHE_CONVERSAS,
  podarCache,
  removerDoCache,
} from "../src/components/conversa/cacheConversa.ts";
import * as P from "../src/painel.ts";

let feitos = 0;
const caso = (nome, f) => {
  f();
  feitos++;
  console.log(`ok  ${nome}`);
};

caso("trocar A → B → A mantém A montada na mesma posição do DOM (sem reordenar nós)", () => {
  const atividades = new Map();
  let c = cacheInicial(1);
  assert.deepEqual(c.montadas, [1]);
  assert.deepEqual(c.recentes, [1]);

  c = acessarConversa(c, 2, atividades);
  assert.deepEqual(c.montadas, [1, 2]);
  assert.deepEqual(c.recentes, [2, 1]);

  // voltar para A não muda a posição de 1 nem de 2 em `montadas` (evita reset de scrollTop)
  c = acessarConversa(c, 1, atividades);
  assert.deepEqual(c.montadas, [1, 2]);
  assert.deepEqual(c.recentes, [1, 2]);
});

caso("até 6 conversas paradas ficam montadas; a 7ª despeja a menos recente", () => {
  assert.equal(LIMITE_CACHE_CONVERSAS, 6);
  const atividades = new Map();
  let c = cacheInicial(1);
  for (const id of [2, 3, 4, 5, 6]) {
    c = acessarConversa(c, id, atividades);
  }
  assert.deepEqual(c.montadas, [1, 2, 3, 4, 5, 6]);
  assert.deepEqual(c.recentes, [6, 5, 4, 3, 2, 1]);

  // 7ª conversa parada despeja a 1 (menos recente)
  c = acessarConversa(c, 7, atividades);
  assert.equal(c.montadas.includes(1), false);
  assert.deepEqual(c.montadas, [2, 3, 4, 5, 6, 7]);
  assert.deepEqual(c.recentes, [7, 6, 5, 4, 3, 2]);
});

caso("conversa trabalhando, iniciando, com equipe ativa ou pendência não é despejada além de 6", () => {
  const atividades = new Map([
    [1, { trabalhando: true }],
    [2, { iniciando: true }],
    [3, { equipeAtiva: true }],
    [4, { pendencias: 2 }],
  ]);
  assert.equal(conversaProtegida(atividades.get(1)), true);
  assert.equal(conversaProtegida(atividades.get(2)), true);
  assert.equal(conversaProtegida(atividades.get(3)), true);
  assert.equal(conversaProtegida(atividades.get(4)), true);
  assert.equal(conversaProtegida({ trabalhando: false, iniciando: false, equipeAtiva: false, pendencias: 0 }), false);

  let c = cacheInicial(1);
  for (const id of [2, 3, 4, 5, 6, 7, 8, 9, 10]) {
    c = acessarConversa(c, id, atividades);
  }
  // 1..4 estão protegidas; 5..10 são as 6 mais recentes -> todas 10 ficam, mas 5 sairia se entrar 11
  assert.deepEqual(c.recentes, [10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);
  assert.equal(c.montadas.length, 10);

  // entra a 11: a 5 (parada, fora das 6 recentes) sai; 1..4 continuam protegidas
  c = acessarConversa(c, 11, atividades);
  assert.equal(c.montadas.includes(5), false);
  for (const protegida of [1, 2, 3, 4]) {
    assert.equal(c.montadas.includes(protegida), true);
  }
  assert.deepEqual(c.recentes, [11, 10, 9, 8, 7, 6, 4, 3, 2, 1]);
});

caso("conversa protegida é despejada assim que para e fica além do limite LRU", () => {
  const atividades = new Map([[1, { trabalhando: true }]]);
  let c = cacheInicial(1);
  for (const id of [2, 3, 4, 5, 6, 7]) {
    c = acessarConversa(c, id, atividades);
  }
  assert.equal(c.montadas.includes(1), true);

  // 1 terminou o turno e não tem pendências
  atividades.set(1, { trabalhando: false, iniciando: false, equipeAtiva: false, pendencias: 0 });
  c = podarCache(c, 7, atividades);
  assert.equal(c.montadas.includes(1), false);
  assert.deepEqual(c.montadas, [2, 3, 4, 5, 6, 7]);
});

caso("encerrar ou remover conversa oculta tira do cache preservando as demais", () => {
  const atividades = new Map();
  let c = cacheInicial(1);
  c = acessarConversa(c, 2, atividades);
  c = acessarConversa(c, 3, atividades);
  c = removerDoCache(c, 2);
  assert.deepEqual(c.montadas, [1, 3]);
  assert.deepEqual(c.recentes, [3, 1]);
});

caso("sem duplicar entre abas: clicar em conversa já aberta em outra aba foca aquela aba", () => {
  let e = P.inicial({ v: "conversa", id: 10 });
  const j1 = e.metades[0].janelas[0].id;
  e = P.abrirNova(e, { v: "conversa", id: 20 }, 0);
  const j2 = e.metades[0].ativa;
  assert.notEqual(j1, j2);

  // estando na aba j2 (conversa 20), irPara(10) encontra j1 e foca j1 em vez de duplicar 10 em j2
  const irPara = (s, abaId, id) => {
    const outra = P.janelaCom(s, { v: "conversa", id });
    if (outra && outra.j.id !== abaId) return P.ativar(s, outra.mi, outra.j.id);
    return P.substituir(s, abaId, { v: "conversa", id });
  };

  e = irPara(e, j2, 10);
  assert.equal(e.metades[0].ativa, j1);
  assert.equal(P.rotaDe(P.acharJanela(e, j1).j).id, 10);
  assert.equal(P.rotaDe(P.acharJanela(e, j2).j).id, 20);

  // estando em j1 (conversa 10), irPara(30) substitui j1 para 30 (mantendo j1 na mesma aba)
  e = irPara(e, j1, 30);
  assert.equal(e.metades[0].ativa, j1);
  assert.equal(P.rotaDe(P.acharJanela(e, j1).j).id, 30);
});

console.log(`\n${feitos} casos passaram.`);
