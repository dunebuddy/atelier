// Testes do atualizador do app (src/atualizador.ts): a oferta vem só do `check()` do Tauri, a checagem é uma só por vez e
// uma instalação em andamento não é apagada por outra checagem (issues #155).
// Roda direto com Node/Bun (transpila via bun ou node --experimental-strip-types).
import assert from "node:assert/strict";
import { criarAtualizador, rotuloProgresso } from "../src/atualizador.ts";

let passou = 0;
async function teste(nome, fn) {
  await fn();
  passou++;
  console.log(`  ok  ${nome}`);
}

/** Uma promessa que o teste resolve quando quiser. */
function porta() {
  let resolver, rejeitar;
  const promessa = new Promise((res, rej) => { resolver = res; rejeitar = rej; });
  return { promessa, resolver, rejeitar };
}

/** Um `Update` falso: guarda o callback de eventos e só termina quando o teste manda. */
function atualizacaoFalsa(versao) {
  const fim = porta();
  const u = {
    version: versao,
    aoEvento: null,
    chamadas: 0,
    downloadAndInstall(cb) {
      u.chamadas++;
      u.aoEvento = cb;
      return fim.promessa;
    },
    terminar: () => fim.resolver(),
    falhar: (e) => fim.rejeitar(e),
  };
  return u;
}

function montar(checar, extra = {}) {
  const reinicios = [];
  const falhas = [];
  const a = criarAtualizador({
    checar,
    reiniciar: async () => { reinicios.push(1); },
    aoFalharInstalacao: (e) => falhas.push(e),
    ...extra,
  });
  return { a, reinicios, falhas };
}

const solta = () => new Promise((r) => setTimeout(r, 0));

console.log("teste-atualizador:");

await teste("só oferece o que o check() do Tauri achou (a lista do GitHub não entra)", async () => {
  // o updater diz que não há nada para esta plataforma: mesmo que o GitHub liste a 0.7.4 ou uma release sem instalador
  const { a } = montar(async () => null);
  assert.equal(a.estado().versao, null, "antes de procurar não há oferta");
  assert.equal(await a.verificar(), null);
  assert.equal(a.estado().versao, null);
  assert.ok(a.estado().verificadoEm !== null);
  assert.equal(await a.atualizarAgora(), "em-dia");

  const u = atualizacaoFalsa("0.8.0");
  const { a: b } = montar(async () => u);
  assert.equal(await b.verificar(), "0.8.0");
  assert.equal(b.estado().versao, "0.8.0");
});

await teste("checagem é uma só por vez: quem chega no meio recebe a mesma promessa", async () => {
  const porta1 = porta();
  let chamadas = 0;
  const { a } = montar(() => { chamadas++; return porta1.promessa; });
  const p1 = a.verificar();
  const p2 = a.verificar();
  const p3 = a.verificarSeNecessario();
  assert.equal(p1, p2, "a seção e o cartão dividem a promessa");
  assert.equal(a.estado().verificando, true);
  porta1.resolver(atualizacaoFalsa("0.8.0"));
  assert.deepEqual(await Promise.all([p1, p2, p3]), ["0.8.0", "0.8.0", "0.8.0"]);
  assert.equal(chamadas, 1);
  assert.equal(a.estado().verificando, false);
  // já verificou: abrir a seção de novo não procura de novo
  await a.verificarSeNecessario();
  assert.equal(chamadas, 1);
  // mas o botão «Verificar agora» procura
  await a.verificar();
  assert.equal(chamadas, 2);
});

await teste("falha na checagem fica no estado e a próxima tentativa funciona", async () => {
  let n = 0;
  const { a } = montar(async () => {
    if (n++ === 0) throw new Error("sem rede");
    return null;
  });
  await assert.rejects(a.verificar(), /sem rede/);
  assert.equal(a.estado().erro, "sem rede");
  assert.equal(a.estado().verificando, false);
  await a.verificar();
  assert.equal(a.estado().erro, null);
});

await teste("checagem concorrente durante o download não apaga a instalação a 37%", async () => {
  const u = atualizacaoFalsa("0.8.0");
  let respostas = [u, null, null];
  let n = 0;
  const { a, reinicios } = montar(async () => respostas[n++] ?? null);
  await a.verificar();
  const instalacao = a.instalar();
  u.aoEvento({ event: "Started", data: { contentLength: 1000 } });
  u.aoEvento({ event: "Progress", data: { chunkLength: 370 } });
  assert.equal(a.estado().progresso, 37);
  assert.equal(a.estado().versao, "0.8.0");

  // uma checagem que volta null no meio do download (lenta, já em voo ou nova)
  assert.equal(await a.verificar(), "0.8.0", "durante a instalação devolve a versão fixa");
  assert.equal(a.estado().versao, "0.8.0");
  assert.equal(a.estado().progresso, 37);
  assert.equal(n, 1, "nem chama o check() de novo");
  assert.equal(await a.atualizarAgora(), "instalando");
  assert.equal(u.chamadas, 1, "o clique repetido não abre outro instalador");

  // uma que já estava em voo quando a instalação começou
  const u2 = atualizacaoFalsa("0.9.0");
  const lenta = porta();
  const { a: b } = montar(async () => (b_n++ === 0 ? u2 : lenta.promessa));
  let b_n = 0;
  await b.verificar();
  const emVoo = b.verificar(); // segunda checagem, ainda sem resposta
  const inst2 = b.instalar();
  u2.aoEvento({ event: "Started", data: { contentLength: 100 } });
  u2.aoEvento({ event: "Progress", data: { chunkLength: 37 } });
  lenta.resolver(null);
  await emVoo;
  assert.equal(b.estado().versao, "0.9.0");
  assert.equal(b.estado().progresso, 37);
  u2.terminar();
  await inst2;

  u.terminar();
  await instalacao;
  assert.equal(reinicios.length, 1, "reinicia no fim");
  assert.equal(a.estado().progresso, 100);
});

await teste("falha no download libera a instalação e mantém a oferta", async () => {
  const u = atualizacaoFalsa("0.8.0");
  const { a, falhas, reinicios } = montar(async () => u);
  await a.verificar();
  const instalacao = a.instalar();
  u.aoEvento({ event: "Started", data: { contentLength: 100 } });
  u.aoEvento({ event: "Progress", data: { chunkLength: 10 } });
  u.falhar(new Error("disco cheio"));
  await instalacao;
  assert.equal(falhas.length, 1);
  assert.equal(reinicios.length, 0);
  assert.equal(a.estado().progresso, null);
  assert.equal(a.estado().versao, "0.8.0", "continua oferecida para tentar de novo");
  assert.equal(a.instalando(), false);
});

await teste("download sem contentLength: progresso indeterminado, e Finished vira «Instalando…»", async () => {
  const u = atualizacaoFalsa("0.8.0");
  const { a, reinicios } = montar(async () => u);
  await a.verificar();
  const instalacao = a.instalar();
  u.aoEvento({ event: "Started", data: {} });
  assert.equal(a.estado().indeterminado, true, "não fica parado em 0%");
  assert.equal(a.estado().progresso, 0);
  assert.equal(rotuloProgresso(a.estado().progresso, a.estado().indeterminado), "Baixando…");
  u.aoEvento({ event: "Progress", data: { chunkLength: 5000 } });
  assert.equal(a.estado().indeterminado, true);
  assert.equal(a.estado().progresso, 0, "sem total não se inventa porcentagem");
  u.aoEvento({ event: "Finished" });
  assert.equal(a.estado().progresso, 100);
  assert.equal(a.estado().indeterminado, false);
  assert.equal(rotuloProgresso(a.estado().progresso, a.estado().indeterminado), "Instalando…");
  u.terminar();
  await instalacao;
  assert.equal(reinicios.length, 1);
});

await teste("com tamanho conhecido: porcentagem sobe até 99 e só o Finished chega a 100", async () => {
  const u = atualizacaoFalsa("0.8.0");
  const { a } = montar(async () => u);
  await a.verificar();
  const instalacao = a.instalar();
  u.aoEvento({ event: "Started", data: { contentLength: 200 } });
  assert.equal(rotuloProgresso(0, false), "Baixando… 0%");
  u.aoEvento({ event: "Progress", data: { chunkLength: 100 } });
  assert.equal(a.estado().progresso, 50);
  u.aoEvento({ event: "Progress", data: { chunkLength: 100 } });
  assert.equal(a.estado().progresso, 99);
  u.aoEvento({ event: "Finished" });
  assert.equal(a.estado().progresso, 100);
  u.terminar();
  await instalacao;
});

await teste("atualizarAgora sem achado procura primeiro e instala em seguida", async () => {
  const u = atualizacaoFalsa("0.8.0");
  const { a } = montar(async () => u);
  assert.equal(await a.atualizarAgora(), "instalando");
  await solta();
  assert.equal(u.chamadas, 1);
  assert.equal(a.instalando(), true);
  u.terminar();
});

console.log(`${passou} testes passaram`);
