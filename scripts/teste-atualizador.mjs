// Testes do atualizador do app (src/atualizador.ts): a oferta vem só do `check()` do Tauri, a checagem é uma só por vez e
// uma instalação em andamento não é apagada por outra checagem (issues #155) e a troca de canal Estável/RC (issue #152).
// Roda direto com Node/Bun (transpila via bun ou node --experimental-strip-types).
import assert from "node:assert/strict";
import { criarAtualizador, rotuloProgresso, ehPrerelease, CANAL_PADRAO, TTL_VERIFICACAO_MS, INTERVALO_REVERIFICACAO_MS, versaoEhMaisNova, releaseElegivelMaisNova } from "../src/atualizador.ts";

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

// ---- canais (issue #152) ----

/** Um servidor falso com um manifesto por canal: `release` só tem finais, `rc` tem RC e finais. */
function manifestos(porCanal) {
  const consultas = [];
  const checar = async (canal) => {
    consultas.push(canal);
    const v = porCanal[canal];
    return v ? atualizacaoFalsa(v) : null;
  };
  return { checar, consultas };
}

await teste("ehPrerelease: -rc.N é pré-lançamento; final, v e +build não", () => {
  for (const v of ["0.9.1-rc.1", "v0.9.1-rc.2", "1.0.0-beta.3", "0.9.1-rc.1+x"]) assert.equal(ehPrerelease(v), true, v);
  for (const v of ["0.9.0", "v0.9.1", "1.2.3+build-7", "", null, undefined, "-rc.1", "0.9.1-"]) assert.equal(ehPrerelease(v), false, String(v));
  assert.equal(CANAL_PADRAO, "release");
});

await teste("canal padrão é o Estável e a checagem pergunta por ele", async () => {
  const { checar, consultas } = manifestos({ release: "0.9.0", rc: "0.9.1-rc.1" });
  const { a } = montar(checar);
  assert.equal(a.estado().canal, "release");
  assert.equal(await a.verificar(), "0.9.0");
  assert.deepEqual(consultas, ["release"]);
  assert.equal(a.estado().prerelease, false, "no Estável a oferta não é RC");
});

await teste("o canal gravado é lido antes da primeira checagem", async () => {
  const { checar, consultas } = manifestos({ release: "0.9.0", rc: "0.9.1-rc.1" });
  const { a } = montar(checar, { lerCanal: async () => "rc" });
  assert.equal(await a.verificar(), "0.9.1-rc.1");
  assert.deepEqual(consultas, ["rc"], "nem chega a checar o Estável");
  assert.equal(a.estado().canal, "rc");
  assert.equal(a.estado().prerelease, true, "selo RC na oferta");
  // falha ao ler o canal: fica no padrão, sem derrubar a checagem
  const { a: b } = montar(manifestos({ release: "0.9.0" }).checar, { lerCanal: async () => { throw new Error("api fora"); } });
  assert.equal(await b.verificar(), "0.9.0");
  assert.equal(b.estado().canal, "release");
});

await teste("trocar de canal grava, apaga a oferta antiga e checa o novo na hora", async () => {
  const { checar, consultas } = manifestos({ release: "0.9.0", rc: "0.9.1-rc.2" });
  const gravados = [];
  const { a } = montar(checar, { gravarCanal: async (c) => { gravados.push(c); } });
  await a.verificar();
  assert.equal(a.estado().versao, "0.9.0");
  assert.equal(await a.trocarCanal("release"), "igual", "mesmo canal: nada a fazer");
  assert.deepEqual(gravados, []);

  assert.equal(await a.trocarCanal("rc"), "trocado");
  assert.deepEqual(gravados, ["rc"]);
  assert.equal(a.estado().canal, "rc");
  assert.equal(a.estado().versao, null, "a oferta do Estável some na hora");
  assert.equal(a.estado().verificando, true, "e o novo canal já está sendo checado");
  assert.equal(await a.verificar(), "0.9.1-rc.2");
  assert.deepEqual(consultas, ["release", "rc"]);
  assert.equal(a.estado().versao, "0.9.1-rc.2");
  assert.equal(a.estado().prerelease, true);
  assert.equal(a.estado().verificando, false);

  // e de volta ao Estável: o RC deixa de ser oferecido
  assert.equal(await a.trocarCanal("release"), "trocado");
  assert.equal(await a.verificar(), "0.9.0");
  assert.equal(a.estado().prerelease, false);
  assert.deepEqual(gravados, ["rc", "release"]);
});

await teste("checagem em voo do canal antigo não escreve no canal novo", async () => {
  const lenta = porta();
  const consultas = [];
  const { a } = montar((canal) => {
    consultas.push(canal);
    return canal === "release" ? lenta.promessa : Promise.resolve(atualizacaoFalsa("0.9.1-rc.1"));
  });
  const antiga = a.verificar(); // Estável, ainda sem resposta
  assert.equal(await a.trocarCanal("rc"), "trocado");
  assert.equal(await a.verificar(), "0.9.1-rc.1");
  assert.equal(a.estado().versao, "0.9.1-rc.1");
  // a resposta tardia do Estável chega depois: é descartada, sem apagar nem trocar a oferta do RC, nem mexer em `verificando`
  lenta.resolver(atualizacaoFalsa("0.9.0"));
  await antiga;
  assert.equal(a.estado().versao, "0.9.1-rc.1");
  assert.equal(a.estado().prerelease, true);
  assert.equal(a.estado().verificando, false);
  assert.deepEqual(consultas, ["release", "rc"]);
});

await teste("checagem antiga que falha depois da troca não suja o erro do canal novo", async () => {
  const lenta = porta();
  const { a } = montar((canal) => (canal === "release" ? lenta.promessa : Promise.resolve(null)));
  const antiga = a.verificar();
  await a.trocarCanal("rc");
  await a.verificar();
  lenta.rejeitar(new Error("sem rede"));
  await antiga; // não rejeita: ficou velha
  assert.equal(a.estado().erro, null);
});

await teste("falha ao gravar o canal: nada muda", async () => {
  const { checar, consultas } = manifestos({ release: "0.9.0", rc: "0.9.1-rc.1" });
  const { a } = montar(checar, { gravarCanal: async () => { throw new Error("config.toml travado"); } });
  await a.verificar();
  await assert.rejects(a.trocarCanal("rc"), /travado/);
  assert.equal(a.estado().canal, "release");
  assert.equal(a.estado().versao, "0.9.0", "a oferta continua");
  assert.deepEqual(consultas, ["release"]);
});

await teste("com instalação em andamento o canal não troca e a oferta fica fixa", async () => {
  const u = atualizacaoFalsa("0.9.0");
  const consultas = [];
  const gravados = [];
  const { a } = montar(async (canal) => { consultas.push(canal); return u; }, { gravarCanal: async (c) => { gravados.push(c); } });
  await a.verificar();
  const instalacao = a.instalar();
  u.aoEvento({ event: "Started", data: { contentLength: 100 } });
  u.aoEvento({ event: "Progress", data: { chunkLength: 40 } });
  assert.equal(await a.trocarCanal("rc"), "ocupado");
  assert.deepEqual(gravados, [], "nem grava");
  assert.equal(a.estado().canal, "release");
  assert.equal(a.estado().versao, "0.9.0");
  assert.equal(a.estado().progresso, 40);
  assert.deepEqual(consultas, ["release"]);
  u.terminar();
  await instalacao;
});

await teste("fluxo completo no RC: achar, instalar com progresso e reiniciar; o selo acompanha a oferta", async () => {
  const u = atualizacaoFalsa("0.9.1-rc.1");
  u.prerelease = true;
  const { a, reinicios } = montar(async (canal) => (canal === "rc" ? u : null), { lerCanal: async () => "rc" });
  assert.equal(await a.verificar(), "0.9.1-rc.1");
  assert.equal(a.estado().prerelease, true);
  assert.equal(await a.atualizarAgora(), "instalando");
  await solta();
  assert.equal(u.chamadas, 1);
  u.aoEvento({ event: "Started", data: { contentLength: 200 } });
  u.aoEvento({ event: "Progress", data: { chunkLength: 100 } });
  assert.equal(a.estado().progresso, 50);
  assert.equal(a.estado().prerelease, true, "o selo fica durante a instalação");
  u.aoEvento({ event: "Finished" });
  assert.equal(rotuloProgresso(a.estado().progresso, a.estado().indeterminado), "Instalando…");
  u.terminar();
  await solta();
  assert.equal(reinicios.length, 1);
});

await teste("sem o campo prerelease, o selo vem da própria versão", async () => {
  const { a } = montar(async () => atualizacaoFalsa("0.9.2-rc.3"));
  await a.verificar();
  assert.equal(a.estado().prerelease, true);
});

await teste("verificarSeNecessario: não re-checa dentro do TTL, re-checa depois dele e acha a versão nova", async () => {
  assert.equal(TTL_VERIFICACAO_MS, 60_000);
  assert.equal(INTERVALO_REVERIFICACAO_MS, 2 * 60 * 60 * 1000);
  let t = 1_000_000;
  let nova = null;
  let chamadas = 0;
  const { a } = montar(async () => { chamadas++; return nova; }, { agora: () => t });
  assert.equal(await a.verificarSeNecessario(), null);
  assert.equal(chamadas, 1, "nunca procurou: procura");
  nova = atualizacaoFalsa("0.9.1");
  t += 10_000;
  assert.equal(await a.verificarSeNecessario(), null);
  assert.equal(chamadas, 1, "10 s depois: dentro do TTL, não procura");
  t += 51_000;
  assert.equal(await a.verificarSeNecessario(), "0.9.1");
  assert.equal(chamadas, 2, "61 s depois: procura e acha");
  assert.equal(a.estado().versao, "0.9.1");
});

await teste("verificarSeNecessario: com oferta confirmada não re-checa, salvo forcar", async () => {
  let t = 0;
  let chamadas = 0;
  const { a } = montar(async () => { chamadas++; return atualizacaoFalsa("0.9.1"); }, { agora: () => t });
  await a.verificar();
  t += 10 * 60_000;
  assert.equal(await a.verificarSeNecessario(), "0.9.1");
  assert.equal(chamadas, 1);
  await a.verificarSeNecessario({ forcar: true });
  assert.equal(chamadas, 2);
});

await teste("verificarSeNecessario: forcar e ttlMs customizado", async () => {
  let t = 5_000;
  let chamadas = 0;
  const { a } = montar(async () => { chamadas++; return null; }, { agora: () => t });
  await a.verificar();
  t += 1_000;
  await a.verificarSeNecessario({ forcar: true });
  assert.equal(chamadas, 2);
  t += 1_000;
  await a.verificarSeNecessario({ ttlMs: 5_000 });
  assert.equal(chamadas, 2);
  await a.verificarSeNecessario({ ttlMs: 1_000 });
  assert.equal(chamadas, 3);
});

await teste("verificarSeNecessario: instalando nunca procura", async () => {
  const u = atualizacaoFalsa("0.9.1");
  let chamadas = 0;
  const { a } = montar(async () => { chamadas++; return u; });
  await a.verificar();
  const inst = a.instalar();
  assert.equal(await a.verificarSeNecessario({ forcar: true }), "0.9.1");
  assert.equal(chamadas, 1);
  u.terminar();
  await inst;
});

await teste("versaoEhMaisNova: semver com pré-lançamentos", async () => {
  assert.equal(versaoEhMaisNova("0.9.1", "0.9.0"), true);
  assert.equal(versaoEhMaisNova("v0.9.2", "0.9.2-rc.2"), true);
  assert.equal(versaoEhMaisNova("0.9.2-rc.2", "0.9.2-rc.1"), true);
  assert.equal(versaoEhMaisNova("0.9.2-rc.1", "0.9.1"), true);
  assert.equal(versaoEhMaisNova("0.9.2-rc.10", "0.9.2-rc.9"), true);
  assert.equal(versaoEhMaisNova("0.9.2-rc.1", "0.9.2"), false);
  assert.equal(versaoEhMaisNova("0.7.4", "0.7.5"), false);
  assert.equal(versaoEhMaisNova("0.7.5", "0.7.5"), false);
  assert.equal(versaoEhMaisNova("lixo", "0.7.5"), false);
});

await teste("releaseElegivelMaisNova: canal release ignora RC; canal rc aceita RC e final; nunca versão menor ou igual", async () => {
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.9.1" }, "0.9.0", "release"), true);
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.9.2-rc.1", prerelease: true }, "0.9.1", "release"), false);
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.9.2-rc.1" }, "0.9.1", "release"), false, "só pela tag também");
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.9.2-rc.1", prerelease: true }, "0.9.1", "rc"), true);
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.9.2" }, "0.9.2-rc.2", "rc"), true);
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.9.2" }, "0.9.2-rc.2", "release"), true);
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.9.2-rc.1", prerelease: true }, "0.9.2-rc.2", "rc"), false);
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.7.4" }, "0.7.5", "release"), false);
  assert.equal(releaseElegivelMaisNova({ tag_name: "v0.7.5" }, "0.7.5", "rc"), false);
});

console.log(`${passou} testes passaram`);
