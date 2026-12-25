// Testes da janela inicial e expansão sob demanda de eventos no Fio (issue #146).
//   bun scripts/teste-janela-eventos.mjs
import assert from "node:assert/strict";
import {
  aplicarPaginaAnterior,
  calcularRecorteJanela,
  expandirAposPrepend,
  expandirJanela,
  expandirParaIncluir,
  expandirParaIncluirSeq,
  janelaInicial,
  localParaSeq,
  PASSO_JANELA_EVENTOS,
  seqParaLocal,
  TAMANHO_JANELA_EVENTOS,
  totalOcultosComServidor,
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

caso("conversão baseSeq <-> índice local e soma de ocultos locais + servidor", () => {
  assert.equal(seqParaLocal(150, 120), 30);
  assert.equal(localParaSeq(30, 120), 150);
  assert.equal(totalOcultosComServidor(20, 120, true), 140);
  assert.equal(totalOcultosComServidor(20, 120, false), 20);
  assert.equal(totalOcultosComServidor(0, 0, true), 0);
});

caso("aplicarPaginaAnterior faz prepend sem duplicação e atualiza baseSeq/temMaisServidor", () => {
  // Foto inicial do servidor trouxe cauda [200..319] (120 eventos, baseSeq = 200)
  const iniciais = Array.from({ length: 120 }, (_, i) => ({ seq: 200 + i }));
  let j = janelaInicial(100);
  // Janela local inicialmente oculta 20 locais + 200 no servidor = 220
  const rec0 = calcularRecorteJanela(iniciais.length, j.visiveis);
  assert.equal(rec0.ocultos, 20);
  assert.equal(totalOcultosComServidor(rec0.ocultos, 200, true), 220);

  // Primeiro clique expande os 20 locais (inicio = 0)
  j = expandirJanela(j);
  const rec1 = calcularRecorteJanela(iniciais.length, j.visiveis);
  assert.equal(rec1.inicio, 0);
  assert.equal(totalOcultosComServidor(rec1.ocultos, 200, true), 200);

  // Segundo clique busca página anterior [100..199] do servidor
  const pag1 = {
    eventos: Array.from({ length: 100 }, (_, i) => ({ seq: 100 + i })),
    primeiro_seq: 100,
    tem_mais: true,
  };
  const r1 = aplicarPaginaAnterior(iniciais, 200, pag1);
  assert.equal(r1.adicionados, 100);
  assert.equal(r1.baseSeq, 100);
  assert.equal(r1.temMaisServidor, true);
  assert.equal(r1.eventos.length, 220);
  assert.equal(r1.eventos[0].seq, 100);
  assert.equal(r1.eventos[99].seq, 199);
  assert.equal(r1.eventos[100].seq, 200);
  assert.equal(r1.eventos[219].seq, 319);

  // expandirAposPrepend exibe os recém-carregados mantendo inicio == 0
  j = expandirAposPrepend(j, r1.adicionados);
  assert.equal(calcularRecorteJanela(r1.eventos.length, j.visiveis).inicio, 0);

  // Página com sobreposição parcial [80..104] não duplica [100..104]
  const pagSobrep = {
    eventos: Array.from({ length: 25 }, (_, i) => ({ seq: 80 + i })),
    primeiro_seq: 80,
    tem_mais: true,
  };
  const r2 = aplicarPaginaAnterior(r1.eventos, r1.baseSeq, pagSobrep);
  assert.equal(r2.adicionados, 20);
  assert.equal(r2.baseSeq, 80);
  assert.equal(r2.eventos.length, 240);
  assert.equal(r2.eventos[0].seq, 80);
  assert.equal(r2.eventos[19].seq, 99);
  assert.equal(r2.eventos[20].seq, 100);

  // Última página [0..79] chega ao início
  const pagFinal = {
    eventos: Array.from({ length: 80 }, (_, i) => ({ seq: i })),
    primeiro_seq: 0,
    tem_mais: false,
  };
  const r3 = aplicarPaginaAnterior(r2.eventos, r2.baseSeq, pagFinal);
  assert.equal(r3.adicionados, 80);
  assert.equal(r3.baseSeq, 0);
  assert.equal(r3.temMaisServidor, false);
  assert.equal(r3.eventos.length, 320);
  assert.equal(r3.eventos[0].seq, 0);
  assert.equal(r3.eventos[319].seq, 319);
});

caso("expandirParaIncluirSeq converte seq absoluto usando baseSeq", () => {
  // 150 eventos locais correspondendo a seq [200..349]; janela inicial mostra [250..349]
  const j = janelaInicial(100);
  const igual = expandirParaIncluirSeq(j, 150, 200, 260);
  assert.equal(igual, j);

  // Salto para seq 215 (local 15): com margem 10 -> inicio local 5 -> visiveis = 145
  const exp = expandirParaIncluirSeq(j, 150, 200, 215, 10);
  assert.equal(exp.visiveis, 145);
  assert.equal(calcularRecorteJanela(150, exp.visiveis).inicio, 5);

  // seq anterior ao baseSeq (ainda no servidor) não altera a janela local antes do fetch
  assert.equal(expandirParaIncluirSeq(j, 150, 200, 150), j);
});

console.log(`\n${feitos} casos passaram.`);
