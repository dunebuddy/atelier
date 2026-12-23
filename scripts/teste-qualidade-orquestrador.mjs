// Testes unitários da lógica pura da tela de Qualidade do orquestrador (#103):
// src/components/conversa/qualidadeOrquestradorLogica.ts. Roda direto com Bun.
import assert from "node:assert/strict";
import {
  filtrarEOrdenarMatriz, formatarDuracaoSeg, formatarTokens, formatarTokensMedios, formatarUsd, formatarUsdAprox,
  notaEfetiva, resumirCicloTrabalhos, rotuloTipo, ROTULO_TIPO, usoDaTarefa,
} from "../src/components/conversa/qualidadeOrquestradorLogica.ts";

let passou = 0;
function teste(nome, fn) {
  fn();
  passou++;
  console.log(`  ok  ${nome}`);
}

console.log("teste-qualidade-orquestrador:");

teste("rótulos dos 9 tipos em pt-BR", () => {
  const esperado = {
    correcao: "Correção", funcionalidade: "Funcionalidade", tela: "Interface / Tela", teste: "Testes",
    revisao: "Revisão", pesquisa: "Pesquisa", documento: "Documento", edicao: "Edição mecânica", outro: "Outro",
  };
  assert.deepEqual(ROTULO_TIPO, esperado);
  for (const [k, v] of Object.entries(esperado)) assert.equal(rotuloTipo(k), v);
  assert.equal(rotuloTipo("novo_tipo"), "novo_tipo");
});

teste("formatarUsd: null é desconhecido, nunca $0.00", () => {
  assert.equal(formatarUsd(null), "desconhecido");
  assert.equal(formatarUsd(undefined), "desconhecido");
  assert.notEqual(formatarUsd(null), "$0.00");
  assert.equal(formatarUsd(null, true), "—");
  assert.equal(formatarUsd(0.004), "<$0.01");
  assert.equal(formatarUsd(0.0001), "<$0.01");
  assert.equal(formatarUsd(0.08), "$0.08");
  assert.equal(formatarUsd(0.005), "$0.01");
  assert.equal(formatarUsd(12.3456), "$12.35");
  assert.equal(formatarUsd(0), "$0.00"); // zero medido é zero de verdade
});

teste("formatarUsdAprox: à moda da tela, sem valor não inventa", () => {
  assert.equal(formatarUsdAprox(0.04), "~$0,04");
  assert.equal(formatarUsdAprox(0.001), "~<$0,01");
  assert.equal(formatarUsdAprox(null), null);
});

teste("formatarDuracaoSeg", () => {
  assert.equal(formatarDuracaoSeg(null), "—");
  assert.equal(formatarDuracaoSeg(42), "42 s");
  assert.equal(formatarDuracaoSeg(59.4), "59 s");
  assert.equal(formatarDuracaoSeg(60), "1m 0s");
  assert.equal(formatarDuracaoSeg(135), "2m 15s");
});

teste("formatarTokens: desconhecido sem entrada e saída; resumo compacto com vírgula", () => {
  assert.equal(formatarTokens({ tokens_entrada: null, tokens_saida: null, tokens_cache_leitura: null }), "desconhecido");
  assert.equal(formatarTokens({ tokens_entrada: null, tokens_saida: null, tokens_cache_leitura: 5000 }), "desconhecido");
  assert.equal(formatarTokens({ tokens_entrada: 18200, tokens_saida: 1400, tokens_cache_leitura: 14500 }), "18,2k in · 1,4k out · 14,5k cache");
  assert.equal(formatarTokens({ tokens_entrada: 850, tokens_saida: 90, tokens_cache_leitura: null }), "850 in · 90 out");
  assert.equal(formatarTokens({ tokens_entrada: 1_200_000, tokens_saida: 0, tokens_cache_leitura: 0 }), "1,2M in · 0 out");
});

const linha = (o) => ({
  modelo: "m", provedor: "anthropic", nome_modelo: "M", gasto: 2, tipo: "tela", esforco_comum: null, tarefas: 1, avaliadas: 1,
  aceitas_primeira: 1, taxa_primeira_pct: 100, escalonadas: 0, retornos_depois: 0, voltas_medias: 0, tempo_mediano_seg: 10,
  nota_media: 4, custo_equiv_medio_usd: 0.1, custo_efetivo_medio_usd: 0.1, tarefas_com_tokens: 1, cota_delta_medio_pct: null, ...o,
});

teste("filtrarEOrdenarMatriz: filtro por tipo", () => {
  const m = [linha({ modelo: "a", tipo: "tela" }), linha({ modelo: "b", tipo: "teste" }), linha({ modelo: "c", tipo: "tela" })];
  assert.equal(filtrarEOrdenarMatriz(m, "todos", "tarefas").length, 3);
  assert.deepEqual(filtrarEOrdenarMatriz(m, "tela", "tarefas").map((l) => l.modelo), ["a", "c"]);
  assert.deepEqual(filtrarEOrdenarMatriz(m, "revisao", "tarefas"), []);
});

teste("filtrarEOrdenarMatriz: ordena e deixa null sempre por último", () => {
  const m = [
    linha({ modelo: "sem", custo_efetivo_medio_usd: null, taxa_primeira_pct: null, nota_media: null, tempo_mediano_seg: null }),
    linha({ modelo: "caro", custo_efetivo_medio_usd: 0.9, taxa_primeira_pct: 90, nota_media: 4.5, tempo_mediano_seg: 300, tarefas: 5 }),
    linha({ modelo: "barato", custo_efetivo_medio_usd: 0.02, taxa_primeira_pct: 60, nota_media: 3, tempo_mediano_seg: 20, tarefas: 9 }),
  ];
  const ids = (por, dir) => filtrarEOrdenarMatriz(m, "todos", por, dir).map((l) => l.modelo);
  assert.deepEqual(ids("custo_efetivo"), ["barato", "caro", "sem"]);
  assert.deepEqual(ids("custo_efetivo", "desc"), ["caro", "barato", "sem"]);
  assert.deepEqual(ids("taxa_primeira"), ["caro", "barato", "sem"]);
  assert.deepEqual(ids("nota"), ["caro", "barato", "sem"]);
  assert.deepEqual(ids("tempo"), ["barato", "caro", "sem"]);
  assert.deepEqual(ids("tempo", "desc"), ["caro", "barato", "sem"]);
  assert.deepEqual(ids("tarefas"), ["barato", "caro", "sem"]);
  const original = m.map((l) => l.modelo);
  filtrarEOrdenarMatriz(m, "todos", "nota");
  assert.deepEqual(m.map((l) => l.modelo), original, "não muda a lista de entrada");
});

teste("tokens médios da matriz: desconhecido quando faltam; ordena por tokens com null no fim", () => {
  assert.equal(formatarTokensMedios({}), "desconhecido");
  assert.equal(formatarTokensMedios({ tokens_entrada_medio: null, tokens_saida_medio: null, tokens_cache_medio: null }), "desconhecido");
  assert.equal(formatarTokensMedios({ tokens_entrada_medio: 18200, tokens_saida_medio: 1400, tokens_cache_medio: 14500 }), "18,2k in · 1,4k out · 14,5k cache");
  const m = [
    linha({ modelo: "sem" }),
    linha({ modelo: "gordo", tokens_entrada_medio: 90000, tokens_saida_medio: 5000 }),
    linha({ modelo: "magro", tokens_entrada_medio: 3000, tokens_saida_medio: 500 }),
  ];
  assert.deepEqual(filtrarEOrdenarMatriz(m, "todos", "tokens").map((l) => l.modelo), ["magro", "gordo", "sem"]);
  assert.deepEqual(filtrarEOrdenarMatriz(m, "todos", "tokens", "desc").map((l) => l.modelo), ["gordo", "magro", "sem"]);
});

teste("notaEfetiva: a nota do Paulo prevalece sobre a do orquestrador", () => {
  assert.equal(notaEfetiva({ nota_paulo: 2, nota_orquestrador: 5 }), 2);
  assert.equal(notaEfetiva({ nota_paulo: null, nota_orquestrador: 4 }), 4);
  assert.equal(notaEfetiva({ nota_paulo: null, nota_orquestrador: null }), null);
  assert.equal(notaEfetiva({ nota_paulo: 1, nota_orquestrador: null }), 1);
});

teste("usoDaTarefa: tokens e custo na linha; 'tokens desc.' só se terminou sem informar", () => {
  assert.equal(usoDaTarefa({ estado: "pronta", tokens_entrada: 18200, tokens_saida: 1400, custo_equiv_usd: 0.04 }), "18,2k in · 1,4k out · ~$0,04");
  assert.equal(usoDaTarefa({ estado: "pronta", tokens_entrada: 18200, tokens_saida: 1400 }), "18,2k in · 1,4k out");
  assert.equal(usoDaTarefa({ estado: "pronta" }), "tokens desc.");
  assert.equal(usoDaTarefa({ estado: "falhou", tokens_entrada: null, tokens_saida: null }), "tokens desc.");
  assert.equal(usoDaTarefa({ estado: "rodando" }), null);
  assert.equal(usoDaTarefa({ estado: "fila" }), null);
});

teste("resumirCicloTrabalhos: tarefas, tokens conhecidos, custo acumulado e as sem tokens", () => {
  assert.equal(resumirCicloTrabalhos([]), null);
  const r = resumirCicloTrabalhos([
    { estado: "pronta", tokens_entrada: 60000, tokens_saida: 12000, custo_equiv_usd: 0.15 },
    { estado: "pronta", tokens_entrada: 15000, tokens_saida: 5000, custo_equiv_usd: 0.06 },
    { estado: "pronta" },
    { estado: "rodando" },
  ]);
  assert.equal(r.tarefas, 4);
  assert.equal(r.tokens, 92000);
  assert.ok(Math.abs(r.custo - 0.21) < 1e-9);
  assert.equal(r.semTokens, 1);
  assert.equal(r.texto, "Ciclo: 4 tarefas · 92k tokens · ~$0,21 equiv. · +1 sem tokens");
  assert.equal(resumirCicloTrabalhos([{ estado: "pronta" }]).texto, "Ciclo: 1 tarefa · +1 sem tokens");
  assert.equal(resumirCicloTrabalhos([{ estado: "rodando" }, { estado: "fila" }]).texto, "Ciclo: 2 tarefas");
});

console.log(`${passou} testes passaram.`);
