// Colar texto grande na conversa: limites, detecção de extensão, formatação e preservação do rascunho.
//   bun scripts/teste-colar.mjs
import assert from "node:assert/strict";
import {
  contarLinhas,
  ehTextoGrande,
  extensaoDoTexto,
  formatarLinhas,
  formatarTamanho,
  LIMITE_CARACTERES_COLAR,
  LIMITE_LINHAS_COLAR,
} from "../src/colarTexto.ts";
import { formatoDoArquivo } from "../src/dados/detectar.ts";

let feitos = 0;
const caso = (nome, f) => {
  f();
  feitos++;
  console.log(`ok  ${nome}`);
};

caso("texto curto cola normal na caixa (abaixo do limite de caracteres e linhas)", () => {
  assert.equal(ehTextoGrande(""), false);
  assert.equal(ehTextoGrande("oi, tudo bem?"), false);
  assert.equal(ehTextoGrande("a".repeat(LIMITE_CARACTERES_COLAR - 1)), false);
  assert.equal(ehTextoGrande(Array.from({ length: LIMITE_LINHAS_COLAR - 1 }, (_, i) => `l${i}`).join("\n")), false);
});

caso("texto grande por caracteres ou por linhas é interceptado", () => {
  assert.equal(ehTextoGrande("a".repeat(LIMITE_CARACTERES_COLAR)), true);
  assert.equal(ehTextoGrande(Array.from({ length: LIMITE_LINHAS_COLAR }, (_, i) => `l${i}`).join("\n")), true);
  // 500 linhas curtas (~3 KB) ainda assim é grande por linhas
  const linhas500 = Array.from({ length: 500 }, (_, i) => `L${i}`).join("\n");
  assert.ok(linhas500.length < LIMITE_CARACTERES_COLAR);
  assert.equal(ehTextoGrande(linhas500), true);
  assert.equal(contarLinhas(linhas500), 500);
  assert.equal(contarLinhas(`${linhas500}\n`), 500);
  assert.equal(contarLinhas("a\r\nb\r\n"), 2);
});

caso("extensão inteligente: HAR, JSON, JSONL, YAML e TXT", () => {
  const har = JSON.stringify({
    log: {
      version: "1.2",
      creator: { name: "Firefox", version: "130" },
      entries: Array.from({ length: 400 }, (_, i) => ({
        startedDateTime: "2026-12-17T10:00:00Z",
        request: { method: "GET", url: `https://exemplo.test/${i}` },
        response: { status: 200 },
      })),
    },
  }, null, 2);
  assert.ok(har.length > 50_000);
  assert.equal(ehTextoGrande(har), true);
  assert.equal(extensaoDoTexto(har), "har");
  // .har abre no visualizador estruturado de JSON
  assert.equal(formatoDoArquivo("colado-1.har"), "json");

  assert.equal(extensaoDoTexto('{"nome":"atelier","itens":[1,2,3]}'), "json");
  assert.equal(extensaoDoTexto('[1, 2, 3]'), "json");
  assert.equal(extensaoDoTexto('{"a":1}\n{"a":2}\n{"a":3}\n'), "jsonl");
  assert.equal(extensaoDoTexto("nome: atelier\nversao: 0.4\nitens:\n  - um\n  - dois\n"), "yaml");
  assert.equal(extensaoDoTexto("Error: falhou\n    at main (a.js:1:2)\nmais texto normal"), "txt");
});

caso("formatação de tamanho e linhas em pt-BR", () => {
  assert.equal(formatarTamanho(512), "512 B");
  assert.equal(formatarTamanho(48 * 1024), "48 KB");
  assert.equal(formatarTamanho(Math.round(1.2 * 1024 * 1024)), "1,2 MB");
  assert.equal(formatarLinhas(1), "1 linha");
  assert.equal(formatarLinhas(12400), "12.400 linhas");
});

caso("texto já digitado na caixa permanece intacto ao interceptar colar grande", () => {
  let rascunho = "Analise este HAR por favor: ";
  const anexos = [];
  const simularColar = (texto) => {
    let prevented = false;
    if (ehTextoGrande(texto)) {
      prevented = true;
      const ext = extensaoDoTexto(texto);
      anexos.push({
        nome: `colado-${anexos.length + 1}.${ext}`,
        tamanho: Buffer.byteLength(texto, "utf8"),
        linhas: contarLinhas(texto),
      });
    } else {
      rascunho += texto;
    }
    return prevented;
  };

  // colar curto entra no rascunho normalmente
  assert.equal(simularColar("ok! "), false);
  assert.equal(rascunho, "Analise este HAR por favor: ok! ");
  assert.equal(anexos.length, 0);

  // colar grande é interceptado e preserva o rascunho intacto
  const harGrande = JSON.stringify({ log: { entries: Array.from({ length: 500 }, (_, i) => ({ id: i, url: "https://a.test/x".repeat(5) })) } }, null, 2);
  assert.equal(simularColar(harGrande), true);
  assert.equal(rascunho, "Analise este HAR por favor: ok! ");
  assert.equal(anexos.length, 1);
  assert.equal(anexos[0].nome, "colado-1.har");
  assert.ok(anexos[0].tamanho > 50_000);
  assert.ok(anexos[0].linhas > 500);
});

console.log(`\n${feitos} casos passaram.`);
