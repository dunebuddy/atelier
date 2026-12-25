// Troca instantânea de conversa, cache LRU (limite 2), hibernação de conversas paradas,
// preservação de rolagem/rascunho e deduplicação entre abas (issues #98 e #128).
//   bun scripts/teste-troca-conversa.mjs
import assert from "node:assert/strict";
import {
  abaConversaProtegida,
  acessarConversa,
  assinarAtividadeConversas,
  cacheInicial,
  conversaProtegida,
  DORMIR_CONVERSA_MS,
  hibernarCache,
  lerEstadoHibernado,
  LIMITE_CACHE_CONVERSAS,
  limparEstadoHibernado,
  limparProtecaoAbaConversa,
  podarCache,
  registrarProtecaoAbaConversa,
  removerDoCache,
  salvarEstadoHibernado,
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

caso("até 2 conversas paradas ficam montadas; a 3ª despeja a menos recente", () => {
  assert.equal(LIMITE_CACHE_CONVERSAS, 2);
  assert.equal(DORMIR_CONVERSA_MS, 2 * 60_000);
  const atividades = new Map();
  let c = cacheInicial(1);
  c = acessarConversa(c, 2, atividades);
  assert.deepEqual(c.montadas, [1, 2]);
  assert.deepEqual(c.recentes, [2, 1]);

  // 3ª conversa parada despeja a 1 (menos recente)
  c = acessarConversa(c, 3, atividades);
  assert.equal(c.montadas.includes(1), false);
  assert.deepEqual(c.montadas, [2, 3]);
  assert.deepEqual(c.recentes, [3, 2]);
});

caso("conversa trabalhando, iniciando, com equipe ativa ou pendência não é despejada além de 2", () => {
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
  for (const id of [2, 3, 4, 5, 6]) {
    c = acessarConversa(c, id, atividades);
  }
  // 1..4 estão protegidas; 5 e 6 são as 2 mais recentes -> todas 6 ficam
  assert.deepEqual(c.recentes, [6, 5, 4, 3, 2, 1]);
  assert.equal(c.montadas.length, 6);

  // entra a 7: a 5 (parada, fora das 2 recentes) sai; 1..4 continuam protegidas
  c = acessarConversa(c, 7, atividades);
  assert.equal(c.montadas.includes(5), false);
  for (const protegida of [1, 2, 3, 4]) {
    assert.equal(c.montadas.includes(protegida), true);
  }
  assert.deepEqual(c.recentes, [7, 6, 4, 3, 2, 1]);
});

caso("conversa protegida é despejada assim que para e fica além do limite LRU", () => {
  const atividades = new Map([[1, { trabalhando: true }]]);
  let c = cacheInicial(1);
  c = acessarConversa(c, 2, atividades);
  c = acessarConversa(c, 3, atividades);
  assert.equal(c.montadas.includes(1), true);

  // 1 terminou o turno e não tem pendências
  atividades.set(1, { trabalhando: false, iniciando: false, equipeAtiva: false, pendencias: 0 });
  c = podarCache(c, 3, atividades);
  assert.equal(c.montadas.includes(1), false);
  assert.deepEqual(c.montadas, [2, 3]);
});

caso("hibernarCache desmonta todas as paradas (inclusive a ativa) mantendo apenas protegidas", () => {
  const atividades = new Map([
    [1, { trabalhando: true }],
    [2, { trabalhando: false }],
    [3, { pendencias: 1 }],
  ]);
  let c = cacheInicial(1);
  c = acessarConversa(c, 2, atividades);
  c = acessarConversa(c, 3, atividades);
  c = acessarConversa(c, 4, atividades);

  // Na bandeja ou após 2 min inativa: 4 (ativa parada) e 2 saem; 1 e 3 (protegidas) ficam
  const h = hibernarCache(c, atividades);
  assert.deepEqual(h.montadas, [1, 3]);
  assert.deepEqual(h.recentes, [3, 1]);

  // Se todas estiverem paradas, desmonta 100% (0 conversas montadas)
  const hVazio = hibernarCache(c, new Map());
  assert.deepEqual(hVazio.montadas, []);
  assert.deepEqual(hVazio.recentes, []);

  // Com manterId informado, mantém o manterId + protegidas
  const hComAtiva = hibernarCache(c, atividades, 4);
  assert.deepEqual(hComAtiva.montadas, [1, 3, 4]);
});

caso("estado hibernado preserva scrollTop, colado e rascunho fora do componente", () => {
  salvarEstadoHibernado(42, { scrollTop: 1280, colado: false, rascunho: "continuar refatoração" });
  assert.deepEqual(lerEstadoHibernado(42), { scrollTop: 1280, colado: false, rascunho: "continuar refatoração" });
  limparEstadoHibernado(42);
  assert.equal(lerEstadoHibernado(42), undefined);
});

caso("registro de proteção por aba notifica ouvintes ao mudar", () => {
  let mudancas = 0;
  const sair = assinarAtividadeConversas(() => { mudancas++; });
  assert.equal(abaConversaProtegida("aba-x"), false);
  registrarProtecaoAbaConversa("aba-x", true);
  assert.equal(abaConversaProtegida("aba-x"), true);
  assert.equal(mudancas, 1);
  // repetir mesmo valor não notifica
  registrarProtecaoAbaConversa("aba-x", true);
  assert.equal(mudancas, 1);
  limparProtecaoAbaConversa("aba-x");
  assert.equal(abaConversaProtegida("aba-x"), false);
  assert.equal(mudancas, 2);
  sair();
});

caso("encerrar ou remover conversa oculta tira do cache preservando as demais", () => {
  const atividades = new Map();
  let c = cacheInicial(1);
  c = acessarConversa(c, 2, atividades);
  c = removerDoCache(c, 2);
  assert.deepEqual(c.montadas, [1]);
  assert.deepEqual(c.recentes, [1]);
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
