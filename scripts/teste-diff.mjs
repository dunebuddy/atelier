// Testes do motor de diff consolidado (issue #86):
// consolidação de múltiplas edições, contagem líquida +N -M, hunks recolhidos,
// realce intra-linha, pareamento lado a lado e combinação com realce de sintaxe.
//   bun scripts/teste-diff.mjs
import assert from "node:assert/strict";
import {
  calcularDiffCompleto,
  consolidarEdicoes,
  contarLinhasDiff,
  parearLadoALado,
  realceIntraLinha,
  segmentarLinhas,
} from "../src/components/conversa/diff.ts";
import {
  combinarSintaxeEIntra,
  destacarLinhas,
  linguagemDoArquivo,
} from "../src/components/conversa/sintaxeDiff.ts";

let feitos = 0;
const caso = (nome, f) => {
  f();
  feitos++;
  console.log(`ok  ${nome}`);
};

caso("3+ edições sequenciais com reversão parcial geram diff único e contagem líquida correta", () => {
  const original = "const a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 4;\n";
  const edicoes = [
    // Edição 1: altera b e c
    { antes: original, depois: "const a = 1;\nconst b = 20;\nconst c = 30;\nconst d = 4;\n" },
    // Edição 2: adiciona uma linha nova depois de b
    { antes: "const b = 20;", depois: "const b = 20;\nconst extra = true;" },
    // Edição 3: desfaz a alteração em c (volta para const c = 3;)
    { antes: "const c = 30;", depois: "const c = 3;" },
    // Edição 4: ajusta valor de b para 25
    { antes: "const b = 20;", depois: "const b = 25;" },
  ];
  const r = consolidarEdicoes(edicoes);
  assert.equal(r.consolidado, true);
  assert.equal(r.antes, original);
  assert.equal(r.depois, "const a = 1;\nconst b = 25;\nconst extra = true;\nconst c = 3;\nconst d = 4;\n");
  // Líquido real: 1 linha removida (b = 2) e 2 adicionadas (b = 25, extra = true); c = 3 voltou ao original!
  assert.equal(r.mais, 2);
  assert.equal(r.menos, 1);
  // 4 edições -> 5 versões [v0, v1, v2, v3, v4]
  assert.equal(r.versoes.length, 5);
  assert.equal(r.versoes[0].rotulo, "Antes (v0)");
  assert.equal(r.versoes[4].rotulo, "Atual (v4)");
});

caso("reconstrução de trás para frente com arquivo atual une edições em trechos distantes", () => {
  const linhas = Array.from({ length: 30 }, (_, i) => `linha ${i + 1}`);
  const antesReal = linhas.join("\n") + "\n";
  const depoisReal = linhas
    .map((l, i) => (i === 2 ? "linha 3 alterada" : i === 25 ? "linha 26 alterada" : l))
    .join("\n") + "\n";

  // 3 edições em partes distantes, incluindo uma intermediária na linha 3
  const edicoes = [
    { antes: "linha 3", depois: "linha 3 rascunho" },
    { antes: "linha 26", depois: "linha 26 alterada" },
    { antes: "linha 3 rascunho", depois: "linha 3 alterada" },
  ];

  const r = consolidarEdicoes(edicoes, depoisReal);
  assert.equal(r.consolidado, true);
  assert.equal(r.antes, antesReal);
  assert.equal(r.depois, depoisReal);
  assert.equal(r.mais, 2);
  assert.equal(r.menos, 2);
  assert.equal(r.versoes.length, 4);

  const d = calcularDiffCompleto(r.antes, r.depois);
  assert.equal(d.blocos.length, 2);
  // Números de linha reais (linha 3 e linha 26)
  const primeiraMudanca = d.linhas[d.blocos[0].linhaInicio];
  const segundaMudanca = d.linhas[d.blocos[1].linhaInicio];
  assert.equal(primeiraMudanca.numAntes, 3);
  assert.equal(segundaMudanca.numAntes, 26);
});

caso("arquivo criado do zero e revisado depois não infla remoções nem adições", () => {
  const edicoes = [
    { antes: null, depois: "export function ola() {\n  return 'oi';\n}\n" },
    { antes: "return 'oi';", depois: "const msg = 'olá';\n  return msg;" },
    { antes: "'olá'", depois: "'olá mundo'" },
  ];
  const r = consolidarEdicoes(edicoes);
  assert.equal(r.consolidado, true);
  assert.equal(r.antes, null);
  assert.equal(r.depois, "export function ola() {\n  const msg = 'olá mundo';\n  return msg;\n}\n");
  // Arquivo final tem 4 linhas, criado do zero -> +4 -0 (jamais -2 nem +7!)
  assert.equal(r.mais, 4);
  assert.equal(r.menos, 0);
  assert.equal(r.versoes.length, 4);
});

caso("fallback elegante quando o arquivo mudou fora da tarefa ou teve edição truncada", () => {
  const edicoes = [
    { antes: "foo()", depois: "bar()", incerto: true },
    { antes: "bar()", depois: "baz()", incerto: true },
    { antes: "outraRegiao()", depois: "outraRegiaoV2()", incerto: true },
  ];
  const r = consolidarEdicoes(edicoes, "conteudo completamente diferente editado fora\n");
  assert.equal(r.consolidado, false);
  assert.ok(r.aviso && r.aviso.length > 10);
  // As duas primeiras edições ainda foram fundidas em 1 trecho (foo -> baz), mantendo 2 trechos em vez de 3
  assert.equal(r.trechos.length, 2);
  assert.equal(r.trechos[0].antes, "foo()");
  assert.equal(r.trechos[0].depois, "baz()");
  assert.equal(r.mais, 2);
  assert.equal(r.menos, 2);
});

caso("trechos iguais longos são recolhidos com contexto de 3 linhas e expandem sob demanda", () => {
  const a = Array.from({ length: 40 }, (_, i) => `l${i + 1}`).join("\n");
  const b = Array.from({ length: 40 }, (_, i) => (i === 1 ? "l2-mod" : i === 35 ? "l36-mod" : `l${i + 1}`)).join("\n");
  const d = calcularDiffCompleto(a, b);
  const segs = segmentarLinhas(d.linhas, 3);
  const ocultos = segs.filter((s) => s.tipo === "oculto");
  assert.ok(ocultos.length >= 1, "deve haver pelo menos um trecho oculto no meio");
  const meio = ocultos[0];
  assert.ok(meio.quantidade > 20);

  // Ao expandir aquele início, ele vira bloco visível
  const expandidos = new Set([meio.inicio]);
  const segsExp = segmentarLinhas(d.linhas, 3, expandidos);
  assert.equal(segsExp.filter((s) => s.tipo === "oculto").length, ocultos.length - 1);
});

caso("realce intra-linha destaca exatamente a palavra alterada (com acentos)", () => {
  const res = realceIntraLinha("const saudação = 'bom dia';", "const saudação = 'boa tarde';");
  assert.ok(res);
  const [pa, pb] = res;
  assert.deepEqual(pa.filter((p) => p.mudou).map((p) => p.texto), ["bom", "dia"]);
  assert.deepEqual(pb.filter((p) => p.mudou).map((p) => p.texto), ["boa", "tarde"]);
  assert.ok(pa.some((p) => !p.mudou && p.texto.includes("saudação")));

  // Linhas totalmente diferentes não recebem realce intra-linha
  assert.equal(realceIntraLinha("aaaaaaaaaaaa", "123456789012"), null);
});

caso("pareamento lado a lado alinha blocos desbalanceados e combina sintaxe + intra-linha", () => {
  const antes = "function soma(a: number, b: number) {\n  return a + b;\n}\n";
  const depois = "function soma(a: number, b: number, c = 0) {\n  const total = a + b + c;\n  return total;\n}\n";
  const d = calcularDiffCompleto(antes, depois);
  const pares = parearLadoALado(d.linhas);
  // Linha 1 mudou (1-1), linha 2 virou 2 linhas (1-2 -> gera 1 par com esq=null), linha 3 igual
  assert.ok(pares.some((p) => p.esq === null && p.dir?.tipo === "+"));
  assert.equal(linguagemDoArquivo("src/calc.ts"), "typescript");

  const sintaxeDepois = destacarLinhas(depois.trimEnd().split("\n"), "typescript");
  assert.ok(sintaxeDepois && sintaxeDepois.length === 4);
  const linhaAssinatura = d.linhas.find((l) => l.tipo === "+" && l.numDepois === 1);
  assert.ok(linhaAssinatura);
  const combinados = combinarSintaxeEIntra(linhaAssinatura.texto, sintaxeDepois[0], linhaAssinatura.partes);
  assert.equal(combinados.map((x) => x.texto).join(""), linhaAssinatura.texto);
  assert.ok(combinados.some((x) => x.mudou && x.texto.includes("c")));
  assert.ok(combinados.some((x) => x.classe && x.classe.includes("hljs-")));
});

caso("contarLinhasDiff coincide exatamente com calcularDiffCompleto sem alocar linhas nem intra-linha", () => {
  const pares = [
    [null, ""],
    ["", ""],
    [null, "linha 1\nlinha 2\nlinha 3\n"],
    ["linha 1\nlinha 2\n", ""],
    ["igual\nigual\n", "igual\nigual\n"],
    ["a\nb\nc\nd\n", "a\nx\nc\ny\nz\n"],
    ["a\r\nb\r\nc\r\n", "a\nb2\nc\n"],
    [
      Array.from({ length: 120 }, (_, i) => `l${i}`).join("\n"),
      Array.from({ length: 130 }, (_, i) => (i % 17 === 0 ? `mod-${i}` : `l${i}`)).join("\n"),
    ],
    // caso em que `antes` é maior que `depois` (testa swap da dimensão menor no DP)
    [
      Array.from({ length: 80 }, (_, i) => `linha-${i}`).join("\n"),
      Array.from({ length: 25 }, (_, i) => (i % 5 === 0 ? `alt-${i}` : `linha-${i * 3}`)).join("\n"),
    ],
  ];
  for (const [antes, depois] of pares) {
    const leve = contarLinhasDiff(antes, depois);
    const completo = calcularDiffCompleto(antes, depois);
    assert.deepEqual(leve, { mais: completo.mais, menos: completo.menos });
  }
});

console.log(`\n${feitos} casos passaram.`);
