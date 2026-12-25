// Testes da janela inicial e expansão sob demanda de eventos no Fio (issue #146).
//   bun scripts/teste-janela-eventos.mjs
import assert from "node:assert/strict";
import {
  calcularRecorteJanela,
  expandirJanela,
  expandirParaIncluir,
  janelaInicial,
  PASSO_JANELA_EVENTOS,
  TAMANHO_JANELA_EVENTOS,
} from "../src/components/conversa/janelaEventos.ts";

let feitos = 0;
const caso = (nome, f) => {
  f();
  feitos++;
  console.log(`ok  ${nome}`);
};

caso("conversa curta (<= 100 eventos) não oculta nada", () => {
  const j = janelaInicial();
  assert.equal(j.visiveis, TAMANHO_JANELA_EVENTOS);
  assert.deepEqual(calcularRecorteJanela(0, j.visiveis), { inicio: 0, ocultos: 0 });
  assert.deepEqual(calcularRecorteJanela(45, j.visiveis), { inicio: 0, ocultos: 0 });
  assert.deepEqual(calcularRecorteJanela(100, j.visiveis), { inicio: 0, ocultos: 0 });
});

caso("conversa longa renderiza os últimos 100 eventos e expande +100 por clique", () => {
  let j = janelaInicial();
  assert.deepEqual(calcularRecorteJanela(350, j.visiveis), { inicio: 250, ocultos: 250 });

  j = expandirJanela(j);
  assert.equal(j.visiveis, TAMANHO_JANELA_EVENTOS + PASSO_JANELA_EVENTOS);
  assert.deepEqual(calcularRecorteJanela(350, j.visiveis), { inicio: 150, ocultos: 150 });

  j = expandirJanela(j);
  assert.deepEqual(calcularRecorteJanela(350, j.visiveis), { inicio: 50, ocultos: 50 });

  j = expandirJanela(j);
  assert.deepEqual(calcularRecorteJanela(350, j.visiveis), { inicio: 0, ocultos: 0 });
});

caso("expandirParaIncluir não mexe quando alvo já está visível e expande com margem quando está oculto", () => {
  const j = janelaInicial(100);
  // 500 eventos -> visíveis [400..499]
  const igual = expandirParaIncluir(j, 500, 420);
  assert.equal(igual, j);

  // Salto para evento antigo #120 -> inclui a partir de 100 (margem de 20) -> visíveis = 400
  const expandida = expandirParaIncluir(j, 500, 120, 20);
  assert.equal(expandida.visiveis, 400);
  const recorte = calcularRecorteJanela(500, expandida.visiveis);
  assert.equal(recorte.inicio, 100);
  assert.equal(recorte.ocultos, 100);
  assert.ok(120 >= recorte.inicio);

  // Salto para evento #5 -> margem clampeada no índice 0
  const ateOInicio = expandirParaIncluir(j, 500, 5, 20);
  assert.equal(ateOInicio.visiveis, 500);
  assert.deepEqual(calcularRecorteJanela(500, ateOInicio.visiveis), { inicio: 0, ocultos: 0 });
});

caso("índices fora dos limites não alteram a janela", () => {
  const j = janelaInicial(100);
  assert.equal(expandirParaIncluir(j, 500, -1), j);
  assert.equal(expandirParaIncluir(j, 500, 500), j);
  assert.equal(expandirParaIncluir(j, 0, 0), j);
});

console.log(`\n${feitos} casos passaram.`);
