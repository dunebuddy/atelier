// O @ do chat nunca chama o agente errado: as regras de src/components/chat/nomes.ts.
//   bun scripts/teste-nomes.mjs
import assert from "node:assert/strict";
import { comLinks, ler, nomear, rotuloPara } from "../src/components/chat/nomes.ts";

const de = (id, nome, caminho, papel, titulo) => ({ id, conversa: Number(id.split("/")[1]), agente: "claude", situacao: "parado", papel, titulo, bancada: { nome, caminho } });
const casa1 = de("casa/1", "Casa", "/p/casa", "Gerente", "Reforma da busca");
const oficina1 = de("oficina/1", "Oficina", "/p/oficina", "Gerente", "Estoque");
const fotos2 = de("casa/2", "Casa", "/p/casa", null, "Fotos");
const fotos3 = de("casa/3", "Casa", "/p/casa", null, "Fotos");
const revisor = de("casa/4", "Casa", "/p/casa", "Revisor", "Revisão");
const todos = [casa1, oficina1, fotos2, fotos3, revisor];
const nomes = nomear(todos);
const quem = (texto, escolhidos = {}, daqui = todos, n = nomes) => ler(texto, escolhidos, daqui, todos, n);
let feitos = 0;
const caso = (nome, f) => { f(); feitos++; console.log(`ok  ${nome}`); };

caso("iguais na mesma bancada mostram o número, os dois", () => {
  assert.deepEqual([nomes.nome("casa/2"), nomes.nome("casa/3"), nomes.nome("casa/1")], ["Fotos #2", "Fotos #3", "Gerente"]);
});
caso("o escolhido na lista vale sempre ele, e vai o endereço", () => {
  const r = rotuloPara(oficina1, nomes, {});
  const l = quem(`@${r} veja isto`, { [r]: "oficina/1" });
  assert.deepEqual([l.citados, l.texto, l.duvidas], [["oficina/1"], "@oficina/1 veja isto", []]);
});
caso("o escolhido continua ele mesmo que outro passe a se chamar assim", () => {
  const outro = nomear([{ ...casa1, papel: "Chefe" }, { ...revisor, papel: "Gerente" }, oficina1]);
  const l = ler("@Gerente (Casa) oi", { "Gerente (Casa)": "casa/1" }, [casa1, { ...revisor, papel: "Gerente" }], todos, outro);
  assert.deepEqual(l.citados, ["casa/1"]);
});
caso("o escolhido que saiu do canal não vira o outro de mesmo nome", () => {
  const l = ler("@Gerente (Casa) oi", { "Gerente (Casa)": "casa/1" }, [oficina1], todos, nomes);
  assert.deepEqual([l.citados, l.duvidas[0].fora.id, l.duvidas[0].opcoes], [[], "casa/1", []]);
});
caso("à mão, com dois Gerentes: ninguém é chamado, e os dois são oferecidos", () => {
  const l = quem("@gerente, pode olhar?");
  assert.deepEqual([l.citados, l.duvidas[0].opcoes.map((a) => a.id)], [[], ["casa/1", "oficina/1"]]);
});
caso("à mão, com a bancada: só um serve", () => {
  assert.deepEqual([quem("@gerente (oficina) oi").citados, quem("@GERENTE (Casa)").citados], [["oficina/1"], ["casa/1"]]);
});
caso("à mão, um só com o nome: vale ele", () => {
  assert.deepEqual([quem("oi @revisor?").citados, quem("@revisao").citados, quem("@gerente", {}, [casa1, revisor]).citados], [["casa/4"], ["casa/4"], ["casa/1"]]);
});
caso("dois títulos iguais na mesma bancada: pelo nome há dúvida, pelo número não", () => {
  assert.deepEqual(quem("@fotos").duvidas[0].opcoes.map((a) => a.id), ["casa/2", "casa/3"]);
  assert.deepEqual([quem("@Fotos #3 oi").citados, quem("@casa/2").citados], [["casa/3"], ["casa/2"]]);
});
caso("nome que não existe, pedaço de nome e quem não está no canal", () => {
  assert.deepEqual([quem("@fulano oi").duvidas[0].nome, quem("@geren").citados, quem("@revisores").citados], ["fulano", [], []]);
  assert.equal(quem("@revisor", {}, [casa1]).duvidas[0].fora.id, "casa/4");
});
caso("código, e-mail e @todos", () => {
  const l = quem("`@revisor` a@revisor.com @todos");
  assert.deepEqual([l.citados, l.duvidas, l.todos], [[], [], true]);
});
caso("duas bancadas de mesmo nome ganham a pasta", () => {
  const n = nomear([casa1, de("casa-ab12/1", "Casa", "/q/obras/casa", "Gerente", "X")]);
  assert.deepEqual([n.rotulo("casa/1"), n.rotulo("casa-ab12/1")], ["Gerente (Casa · p/casa)", "Gerente (Casa · obras/casa)"]);
  assert.equal(quem("@gerente (casa)", {}, [casa1, de("casa-ab12/1", "Casa", "/q/obras/casa", "Gerente", "X")], n).duvidas[0].opcoes.length, 2);
});
caso("o texto mostra o nome no lugar do endereço, menos dentro de código", () => {
  assert.equal(comLinks("@casa/4 rode `@casa/4`", nomes, true), "[@Revisor](atelier://agente/casa/4) rode `@casa/4`");
});
caso("@todos é todo mundo, mesmo com uma conversa chamada todos", () => {
  const t = de("casa/7", "Casa", "/p/casa", null, "todos"), la = [...todos, t];
  const le = (texto, escolhidos = {}) => { const l = ler(texto, escolhidos, la, la, nomear(la)); return [l.todos, l.citados]; };
  assert.deepEqual([le("@todos oi"), le("@Todos, oi")], [[true, []], [true, []]]);
  assert.deepEqual([le("@todos (Casa) oi"), le("@todos oi", { todos: "casa/7" })], [[false, ["casa/7"]], [false, ["casa/7"]]]);
});
caso("o endereço de quem herdou o número de uma apagada é outro", () => {
  const velha = { ...fotos2, conversa: null, situacao: "apagada" }, nova = { ...fotos2, id: "casa/2-2" }, la = [velha, nova], n = nomear(la);
  const l = ler("@Fotos (Casa) oi", { "Fotos (Casa)": "casa/2" }, [nova], la, n);
  assert.deepEqual([l.citados, l.duvidas[0].fora.situacao], [[], "apagada"]);
  assert.equal(comLinks("@casa/2-2 e @casa/2", n, true), "[@Fotos](atelier://agente/casa/2-2) e [@Fotos (apagada)](atelier://agente/casa/2)");
});
console.log(`${feitos} casos`);
