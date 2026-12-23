// Testes do status dos agentes (src/agentes.ts): o que o xterm manda sozinho não conta como a pessoa mexendo no agente
// (foco, mouse, respostas a consultas), e esquecerAgente limpa a sessão que acabou (o robô não fica laranja para sempre).
// Roda direto com Bun.
import assert from "node:assert/strict";

let eventos = 0;
globalThis.window = { dispatchEvent: () => { eventos++; return true; } };
const { ehEntradaDeUsuarioTerminal: ehEntrada, esquecerAgente, marcarAgente, estadoDaSessao, filaDeEspera } = await import("../src/agentes.ts");

let passou = 0;
function teste(nome, fn) {
  fn();
  passou++;
  console.log(`  ok  ${nome}`);
}

teste("foco, mouse e respostas do terminal não são tecla", () => {
  for (const d of ["", "\x1b[I", "\x1b[O", "\x1b[<0;10;5M", "\x1b[<35;120;40m", "\x1b[M #!", "\x1b[?1;2c", "\x1b[>0;276;0c", "\x1b[24;80R", "\x1b[0n",
    "\x1b]11;rgb:0000/0000/0000\x07", "\x1b]10;rgb:ffff/ffff/ffff\x1b\\"]) {
    assert.equal(ehEntrada(d), false, JSON.stringify(d));
  }
});

teste("teclas de verdade são entrada", () => {
  for (const d of ["a", "olá", "\r", "\x03", "\x1b", "\x1b[A", "\x1b[B", "\x1b[C", "\x1b[D", "\x7f", "\t", "\x1b[200~colado\x1b[201~", "\x1bb"]) {
    assert.equal(ehEntrada(d), true, JSON.stringify(d));
  }
});

teste("esquecerAgente limpa o estado e avisa a tela", () => {
  marcarAgente(7, "trabalhando");
  assert.equal(estadoDaSessao(7), "trabalhando");
  const antes = eventos;
  esquecerAgente(7);
  assert.equal(estadoDaSessao(7), undefined);
  assert.equal(eventos, antes + 1);
});

teste("esquecerAgente tira da fila de espera", () => {
  marcarAgente(8, "esperando");
  assert.ok(filaDeEspera().some((f) => f.sessao === 8));
  esquecerAgente(8);
  assert.ok(!filaDeEspera().some((f) => f.sessao === 8));
});

teste("esquecerAgente de sessão desconhecida não faz barulho", () => {
  const antes = eventos;
  esquecerAgente(999);
  assert.equal(eventos, antes);
});

console.log(`${passou} testes passaram`);
