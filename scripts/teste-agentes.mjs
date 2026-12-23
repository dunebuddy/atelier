// Testes do status dos agentes (src/agentes.ts): o que o xterm manda sozinho não conta como a pessoa mexendo no agente
// (foco, mouse, respostas a consultas), e esquecerAgente limpa a sessão que acabou (o robô não fica laranja para sempre).
// Roda direto com Bun.
import assert from "node:assert/strict";

let eventos = 0;
globalThis.window = { dispatchEvent: () => { eventos++; return true; } };
const { ehEntradaDeUsuarioTerminal: ehEntrada, esquecerAgente, marcarAgente, estadoDaSessao, filaDeEspera, marcarNaoLida, desmarcarNaoLida, ehNaoLida, atualizarVisibilidade, atenderAutomatico, atender } = await import("../src/agentes.ts");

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

teste("marcar como não lida: volta para a fila, e o auto-visto só limpa depois de sair e voltar", () => {
  marcarAgente(20, "parado");
  marcarNaoLida(20);
  assert.equal(ehNaoLida(20), true);
  assert.ok(filaDeEspera().some((f) => f.sessao === 20));
  atualizarVisibilidade(() => true);
  atenderAutomatico([20]); // ainda olhando: não limpa
  assert.equal(ehNaoLida(20), true);
  atualizarVisibilidade(() => false); // saiu de perto: a proteção cai (o App não chama o auto-visto para quem não está à vista)
  atualizarVisibilidade(() => true); // voltou
  atenderAutomatico([20]);
  assert.equal(ehNaoLida(20), false);
  assert.equal(estadoDaSessao(20), "parado");
});

teste("atender explícito sempre limpa; desmarcarNaoLida também", () => {
  marcarNaoLida(21);
  atender([21]);
  assert.equal(ehNaoLida(21), false);
  marcarNaoLida(22);
  desmarcarNaoLida(22);
  assert.equal(ehNaoLida(22), false);
});

teste("não rebaixa quem trabalha ou espera", () => {
  marcarAgente(23, "trabalhando");
  marcarNaoLida(23);
  assert.equal(estadoDaSessao(23), "trabalhando");
  marcarAgente(24, "esperando");
  marcarNaoLida(24);
  assert.equal(estadoDaSessao(24), "esperando");
});

teste("esquecerAgente tira a marca de não lida", () => {
  marcarNaoLida(25);
  esquecerAgente(25);
  assert.equal(ehNaoLida(25), false);
  marcarNaoLida(25);
  atenderAutomatico([25]);
  assert.equal(ehNaoLida(25), true); // nova marca: protegida de novo
});

teste("marcarAgente com mudança de estado limpa a proteção de não lida (voltou a trabalhar e terminou à vista)", () => {
  marcarAgente(26, "parado");
  marcarNaoLida(26);
  assert.equal(ehNaoLida(26), true);
  marcarAgente(26, "terminou"); // o mesmo estado (terminou): a marca manual continua
  atenderAutomatico([26]);
  assert.equal(ehNaoLida(26), true);
  marcarAgente(26, "trabalhando"); // mudou de estado: a marca manual acabou
  marcarAgente(26, "terminou");
  atenderAutomatico([26]); // à vista: agora o auto-visto limpa, sem ficar preso como não lida
  assert.equal(ehNaoLida(26), false);
  assert.equal(estadoDaSessao(26), "parado");
});

console.log(`${passou} testes passaram`);
