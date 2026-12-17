// O visualizador de dados: detectar o tipo, apontar a linha do erro, a árvore, o caminho de cada nó e a busca.
//   bun scripts/teste-dados.mjs
import assert from "node:assert/strict";
import { loadJq } from "jq-wasm";
import { detectar, formatoDoArquivo, foiCortado } from "../src/dados/detectar.ts";
import { analisar, temNumeroGrande } from "../src/dados/analisar.ts";
import { erroJson, linhaColuna } from "../src/dados/jsonErro.ts";
import { abrirAte, buscar, caminho, definir, indiceDe, linhas, paraCopiar, rotulo } from "../src/dados/arvore.ts";
import { acharNoTexto, partir, pedacoDe, pedacos } from "../src/dados/linhas.ts";

let feitos = 0;
const casos = [];
const caso = (nome, f) => casos.push([nome, f]);
const fmt = (t) => detectar(t).formato;
const ab = (nivel = 99) => ({ nivel, trocados: new Set() });

caso("o arquivo diz o formato pela extensão", () => {
  assert.deepEqual(["a.json", "a.JSONL", "a.yml", "a.yaml", "a.toml", "a.log", "json"].map(formatoDoArquivo), ["json", "jsonl", "yaml", "yaml", "toml", null, "json"]);
});
caso("JSON solto, entre cercas, numerado, em string e no conteúdo do MCP", () => {
  const doc = '{"a":[1,2]}';
  for (const t of [doc, `\`\`\`json\n${doc}\n\`\`\``, `\`\`\`\n${doc}\n\`\`\``, `     1\t{\n     2\t"a":[1,2]}`, JSON.stringify(doc), JSON.stringify(JSON.stringify(doc)),
    JSON.stringify([{ type: "text", text: doc }])]) {
    const d = detectar(t);
    assert.equal(d.formato, "json", t);
    assert.deepEqual(JSON.parse(d.texto), { a: [1, 2] }, t);
  }
});
caso("MCP com texto que não é dado vira o texto de dentro", () => {
  assert.deepEqual(detectar(JSON.stringify([{ type: "text", text: "feito" }])), { formato: "texto", texto: "feito" });
});
caso("uma linha de JSON por vez é JSONL", () => assert.equal(fmt('{"a":1}\n{"a":2}\n'), "jsonl"));
caso("YAML tem cara de YAML", () => {
  assert.equal(fmt("nome: atelier\nversao: 0.3\nitens:\n  - um\n  - dois\n"), "yaml");
  assert.equal(fmt("---\n- nome: a\n  n: 1\n"), "yaml");
});
caso("saída de comando e log continuam texto", () => {
  for (const t of ["total 8\ndrwxr-xr-x 2 eu eu 4096 .\n-rw-r--r-- 1 eu eu 10 a", "Error: falhou\n    at main (a.js:1:2)\nNode.js v26",
    "   Compiling a v0.1\nwarning: unused\n    Finished dev", "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b", "ok", "nome: atelier", "[1/3] baixando\n[2/3] montando", '"entre aspas" e mais']) {
    assert.equal(fmt(t), "texto", t);
  }
});
caso("o corte antigo é reconhecido", () => {
  assert.ok(foiCortado("abc\n… (cortado: 12 caracteres a mais)"));
  assert.ok(!foiCortado("abc"));
});
caso("JSON inválido diz a linha e a coluna", () => {
  const r = analisar('{\n  "a": 1,\n  "b": 2,\n}\n', "json");
  assert.deepEqual([r.ok, r.linha, r.coluna], [false, 4, 1]);
  const s = analisar('{\n  "a": [1 2]\n}', "json");
  assert.deepEqual([s.linha, s.coluna], [2, 11]);
  assert.equal(analisar("", "json").ok, false);
  assert.deepEqual(linhaColuna("a\nbc", 3), { linha: 2, coluna: 2 });
});
caso("o leitor de erros concorda com o JSON.parse sobre o que é válido", () => {
  const bons = ["1", '"a"', "[]", "{}", ' [1,{"a":[true,false,null,-1.5e+3,"\\u00e9\\n"]}] ', "[[[[]]]]"];
  const ruins = ["", "[", "{", "[1,]", '{"a"}', '{"a":}', "{a:1}", "01", "1 2", '"a', "[1]]", "tru", "'a'", '{"a":1,}', '"\\x"', "// x\n{}"];
  for (const t of bons) assert.equal(erroJson(t), null, t);
  for (const t of ruins) { assert.throws(() => JSON.parse(t), SyntaxError); assert.ok(erroJson(t), t); }
  assert.equal(erroJson("[".repeat(100_000)).motivo, "o texto acaba antes da hora");
});
caso("JSONL aponta a linha; YAML e TOML leem e apontam o erro", () => {
  assert.equal(analisar('{"a":1}\n\n{"a":}\n', "jsonl").linha, 3);
  assert.deepEqual(analisar("a: 1\nb: [x, y]\n", "yaml").valor, { a: 1, b: ["x", "y"] });
  assert.deepEqual(analisar("a: 1\n---\na: 2\n", "yaml").valor, [{ a: 1 }, { a: 2 }]);
  const y = analisar("a: 1\nb: [x\nc: 2\n", "yaml");
  assert.equal(y.ok, false);
  assert.ok(y.linha >= 2);
  assert.deepEqual(analisar('[s]\nn = 1\nd = 2026-01-02\n', "toml").valor, { s: { n: 1, d: "2026-01-02" } });
  assert.equal(analisar("a = 1\nb = \n", "toml").linha, 2);
});
caso("número inteiro grande demais é avisado", () => {
  assert.ok(temNumeroGrande('{"id": 12345678901234567890}'));
  assert.ok(!temNumeroGrande('{"id": "12345678901234567890", "n": 9007199254740991}'));
});
caso("o caminho é o do jq", () => {
  const v = { itens: [{ estado: "erro", "com espaço": 1, "0": 2 }], "a-b": [3] };
  const c = linhas(v, ab()).map(caminho);
  assert.deepEqual(c, [".", ".itens", ".itens[0]", '.itens[0]["0"]', ".itens[0].estado", '.itens[0]["com espaço"]', '.["a-b"]', '.["a-b"][0]']);
  assert.deepEqual(linhas([[1]], ab()).map(caminho), [".", ".[0]", ".[0][0]"]);
});
caso("o caminho atravessa o texto com JSON, e o jq entende", async () => {
  const doc = { r: '{"b":[10]}', "x y": [1] };
  const dentro = new Map([[doc, new Map([["r", JSON.parse(doc.r)]])]]);
  const l = linhas(doc, ab(), dentro);
  const jq = await loadJq();
  for (const no of l) assert.deepEqual(jq.json(doc, caminho(no))[0], no.deTexto ? doc.r : no.valor, caminho(no));
  assert.equal(caminho(l.at(2)), ".r | fromjson | .b");
});
caso("abrir por nível, fechar tudo e a troca de um nó", () => {
  const v = { a: { b: { c: 1 } }, d: [1] };
  assert.equal(linhas(v, ab(1)).length, 3);
  assert.equal(linhas(v, ab(2)).length, 5);
  assert.equal(linhas(v, ab(Infinity)).length, 6);
  const a = ab(1);
  definir(a, v.d, 1, true);
  assert.equal(linhas(v, a).length, 4);
  definir(a, v.d, 1, false);
  assert.equal(linhas(v, a).length, 3);
  assert.equal(a.trocados.size, 0);
});
caso("o que aponta para si mesmo não roda para sempre", () => {
  const v = [1];
  v.push(v);
  assert.equal(linhas(v, ab()).length, 3);
  assert.equal(buscar(v, "1").achados.length, 1);
  assert.match(paraCopiar(v), /aponta para si mesmo/);
});
caso("a busca acha em chaves e valores, na ordem, e abre os ramos", () => {
  const v = { um: { Erro: "x" }, dois: [{ msg: "deu ERRO" }], tres: 3 };
  const { achados, mais } = buscar(v, "erro");
  assert.deepEqual([achados.map(caminho), mais], [[".um.Erro", ".dois[0].msg"], false]);
  const a = ab(1);
  abrirAte(a, achados);
  const l = linhas(v, a);
  assert.deepEqual(achados.map((n) => caminho(l[indiceDe(l, n)])), [".um.Erro", ".dois[0].msg"]);
  assert.equal(buscar(v, "3").achados.length, 1);
  assert.deepEqual([buscar(v, "").achados.length, buscar(v, "o", new Map(), 1).mais], [0, true]);
});
caso("tipo e tamanho", () => assert.deepEqual([rotulo([1, 2]), rotulo({ a: 1 }), rotulo({})], ["lista · 2", "objeto · 1 campo", "objeto · 0 campos"]));
caso("o texto em linhas, com as compridas cortadas e a busca", () => {
  const l = partir("um dois tres quatro\r\n\r\nUM\n");
  assert.deepEqual(l, ["um dois tres quatro", "", "UM"]);
  const p = pedacos(l, 10);
  assert.deepEqual(p.map((x) => l[x.linha].slice(x.inicio, x.fim)), ["um dois ", "tres ", "quatro", "", "UM"]);
  const { achados } = acharNoTexto(l, "um");
  assert.deepEqual(achados, [{ linha: 0, coluna: 0 }, { linha: 2, coluna: 0 }]);
  assert.deepEqual([pedacoDe(p, { linha: 0, coluna: 9 }), pedacoDe(p, achados[1])], [1, 4]);
});
caso("20 MB: ler, abrir tudo e procurar sem demora", () => {
  const texto = JSON.stringify({ itens: Array.from({ length: 140_000 }, (_, i) => ({ id: i, estado: i % 997 ? "ok" : "erro", nome: `item ${i}`, etiquetas: ["a", "b"], texto: "x".repeat(65) })) });
  assert.ok(texto.length > 20e6, `${texto.length}`);
  const marcar = (nome, f) => { const t = performance.now(); const r = f(); console.log(`      ${nome}: ${(performance.now() - t).toFixed(0)} ms`); return r; };
  console.log(`      ${(texto.length / 1e6).toFixed(1)} MB`);
  const v = marcar("ler", () => analisar(texto, "json")).valor;
  assert.equal(marcar("linhas com 2 níveis", () => linhas(v, ab(2))).length, 140_002);
  const tudo = marcar("linhas com tudo aberto", () => linhas(v, ab(Infinity)));
  assert.equal(tudo.length, 2 + 140_000 * 8);
  assert.equal(marcar("procurar", () => buscar(v, "erro")).achados.length, 141);
});

for (const [nome, f] of casos) { await f(); feitos++; console.log(`ok  ${nome}`); }
console.log(`${feitos} casos`);
