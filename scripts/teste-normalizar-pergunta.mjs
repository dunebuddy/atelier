// Normalização das opções de `perguntar` (src/components/conversa/normalizarPergunta.ts).
//   bun scripts/teste-normalizar-pergunta.mjs
import assert from "node:assert/strict";
import { normalizarOpcoesPergunta as n } from "../src/components/conversa/normalizarPergunta.ts";

const t = (nome, fn) => { fn(); console.log(`  ok  ${nome}`); };

t("strings", () => assert.deepEqual(n(["Sim", "Não"]), [{ valor: "Sim", titulo: "Sim" }, { valor: "Não", titulo: "Não" }]));
t("vazio/nulo", () => { assert.deepEqual(n(null), []); assert.deepEqual(n(undefined), []); assert.deepEqual(n([{}, null, "  "]), []); });
t("{ rotulo, descricao }", () => assert.deepEqual(n([{ rotulo: "A", descricao: "x" }]), [{ valor: "A", titulo: "A", descricao: "x" }]));
t("{ label, description }", () => assert.deepEqual(n([{ label: "B", description: "y" }]), [{ valor: "B", titulo: "B", descricao: "y" }]));
t("{ texto } e { valor }", () => assert.deepEqual(n([{ texto: "C" }, { valor: "D" }]).map((o) => o.titulo), ["C", "D"]));
t("opcoes_descricoes alinhadas", () => assert.deepEqual(n(["A", "B"], ["a", null]), [{ valor: "A", titulo: "A", descricao: "a" }, { valor: "B", titulo: "B" }]));
t("misto + deduplicação mantém descrição", () => {
  const r = n(["A", { titulo: "A", detalhe: "dA" }, { rotulo: "B", descricao: "dB" }, "B"]);
  assert.deepEqual(r, [{ valor: "A", titulo: "A", descricao: "dA" }, { valor: "B", titulo: "B", descricao: "dB" }]);
});
t("nunca [object Object]", () => {
  const r = n([{ a: 1 }, { rotulo: { x: 1 } }, [1], { rotulo: "ok" }, 3]);
  assert.ok(!JSON.stringify(r).includes("[object Object]"));
  assert.deepEqual(r.map((o) => o.titulo), ["ok", "3"]);
});
console.log("normalizarPergunta: ok");
