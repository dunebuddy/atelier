// Testes dos canais de atualização (issue #152): semver das versões RC, `versao.mjs` com X.Y.Z-rc.N, a decisão de publicar o
// manifesto do canal RC e a forma do workflow de release. Roda direto com Node/Bun, sem rede.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { parse } from "yaml";
import { comparar, ehRc, versaoDoApp, versaoFinalDoRc } from "./semver.mjs";
import { conferirManifesto, decidirPublicacao } from "./publicar-canal-rc.mjs";
import { ARQUIVOS_DE_VERSAO, mudancasForaDaVersao } from "./promover-release.mjs";

const raiz = fileURLToPath(new URL("..", import.meta.url));
let passou = 0;
function teste(nome, fn) {
  fn();
  passou++;
  console.log(`  ok  ${nome}`);
}
const node = (...args) => spawnSync(process.execPath, args, { cwd: raiz, encoding: "utf8" });

console.log("teste-canais:");

teste("versões do app: X.Y.Z e X.Y.Z-rc.N estritos", () => {
  for (const v of ["0.9.1", "0.9.1-rc.1", "10.0.0", "1.20.300-rc.12"]) assert.equal(versaoDoApp(v), true, v);
  for (const v of ["00.9.1", "0.09.1", "0.9.01", "0.9.1-rc1", "0.9.1-rc.0", "0.9.1-rc.01", "0.9.1-beta.1", "0.9.1-rc", "0.9.1-rc.1.2", "v0.9.1", "0.9", "", undefined]) {
    assert.equal(versaoDoApp(v), false, String(v));
  }
  assert.equal(ehRc("0.9.1-rc.2"), true);
  assert.equal(ehRc("0.9.1"), false);
  assert.equal(versaoFinalDoRc("0.9.1-rc.2"), "0.9.1");
  assert.throws(() => versaoFinalDoRc("0.9.1"));
});

teste("precedência semver: 0.9.1 > 0.9.1-rc.2 > 0.9.1-rc.1 > 0.9.0", () => {
  const ordem = ["0.9.0", "0.9.1-rc.1", "0.9.1-rc.2", "0.9.1-rc.10", "0.9.1", "0.9.2-rc.1", "0.10.0", "1.0.0"];
  for (let i = 0; i < ordem.length; i++) {
    for (let j = 0; j < ordem.length; j++) assert.equal(comparar(ordem[i], ordem[j]), Math.sign(i - j), `${ordem[i]} vs ${ordem[j]}`);
  }
  assert.equal(comparar("v0.9.1", "0.9.1"), 0, "o v da tag não conta");
  assert.equal(comparar("0.9.1-rc.2", "0.9.1-rc.10"), -1, "rc.10 vem depois de rc.2 (compara número, não texto)");
  assert.throws(() => comparar("lixo", "0.9.1"));
});

teste("versao.mjs --simular: aceita final e RC, não altera o Companion Android e rejeita o resto", () => {
  const final = node("scripts/versao.mjs", "--simular", "99.9.9");
  assert.equal(final.status, 0, final.stderr);
  assert.match(final.stdout, /git tag v99\.9\.9 /);
  assert.ok(!final.stdout.includes("build.gradle.kts"), "versao.mjs não deve mais alterar o Companion Android");
  assert.match(final.stdout, /versao-companion\.mjs/);

  const rc = node("scripts/versao.mjs", "--simular", "99.9.9-rc.1");
  assert.equal(rc.status, 0, rc.stderr);
  assert.match(rc.stdout, /git tag v99\.9\.9-rc\.1 /);
  assert.match(rc.stdout, /"version": "99\.9\.9-rc\.1"/);
  assert.ok(!rc.stdout.includes("build.gradle.kts"), "versao.mjs não deve mais alterar o Companion Android");

  for (const ruim of ["00.9.1", "0.09.1", "0.9.1-rc1", "0.9.1-rc.0", "0.9.1-beta.1", "v0.9.1", ""]) {
    const r = node("scripts/versao.mjs", "--simular", ruim);
    assert.equal(r.status, 1, `${JSON.stringify(ruim)} deveria ser rejeitada`);
    assert.match(r.stderr, /uso: node scripts\/versao\.mjs/);
  }
});

teste("versao-companion.mjs --simular: atualiza versionName, sobe versionCode e aceita --rede", () => {
  const gradle = readFileSync(join(raiz, "companion-android/app/build.gradle.kts"), "utf8");
  const atual = gradle.match(/^[ \t]*versionName[ \t]*=[ \t]*"([^"]*)"/m)?.[1];
  const codigoAtual = Number(gradle.match(/^[ \t]*versionCode[ \t]*=[ \t]*(\d+)/m)?.[1]);
  assert.ok(atual && Number.isInteger(codigoAtual), "versionName/versionCode no build.gradle.kts");

  const rc = node("scripts/versao-companion.mjs", "--simular", "99.9.9-rc.1");
  assert.equal(rc.status, 0, rc.stderr);
  assert.match(rc.stdout, /git tag companion-v99\.9\.9-rc\.1/);
  assert.ok(rc.stdout.includes(`versionName = "${atual}"  →  versionName = "99.9.9-rc.1"`), rc.stdout);
  assert.ok(rc.stdout.includes(`versionCode = ${codigoAtual}  →  versionCode = ${codigoAtual + 1}`), rc.stdout);

  const comRede = node("scripts/versao-companion.mjs", "--simular", "99.9.9", "--rede", "v2");
  assert.equal(comRede.status, 0, comRede.stderr);
  assert.match(comRede.stdout, /git tag companion-v99\.9\.9/);
  assert.ok(comRede.stdout.includes('versionName = "99.9.9"'), comRede.stdout);
  assert.ok(comRede.stdout.includes(`versionCode = ${codigoAtual + 1}`), comRede.stdout);
  assert.ok(comRede.stdout.includes('VERSAO_REDE", "\\"v2\\""'), comRede.stdout);

  for (const ruim of ["00.9.1", "0.09.1", "0.9.1-rc.0", "v0.9.1", ""]) {
    const r = node("scripts/versao-companion.mjs", "--simular", ruim);
    assert.equal(r.status, 1, `${JSON.stringify(ruim)} deveria ser rejeitada`);
    assert.match(r.stderr, /uso: node scripts\/versao-companion\.mjs/);
  }
  const redeRuim = node("scripts/versao-companion.mjs", "--simular", "99.9.9", "--rede", "v0");
  assert.equal(redeRuim.status, 1, "--rede v0 deveria ser rejeitado");
  assert.match(redeRuim.stderr, /--rede inválido/);
});

/** Um latest.json do Tauri com as duas plataformas. */
function manifesto(version, extra = {}) {
  const p = (arq) => ({ signature: "assinatura-minisign", url: `https://github.com/dunebuddy/atelier/releases/download/v${version}/${arq}` });
  return {
    version,
    notes: "",
    pub_date: "2026-12-23T00:00:00Z",
    platforms: {
      "windows-x86_64": p("atelier_x64-setup.exe"),
      "windows-x86_64-nsis": p("atelier_x64-setup.exe"),
      "linux-x86_64": p("atelier.AppImage"),
      "linux-x86_64-appimage": p("atelier.AppImage"),
    },
    ...extra,
  };
}

teste("canal RC publica quando a versão é >= à do canal (RC e finais promovidas)", () => {
  assert.equal(decidirPublicacao(manifesto("0.9.1-rc.1"), null).publicar, true, "primeira vez");
  assert.equal(decidirPublicacao(manifesto("0.9.1-rc.2"), manifesto("0.9.1-rc.1")).publicar, true);
  assert.equal(decidirPublicacao(manifesto("0.9.1"), manifesto("0.9.1-rc.2")).publicar, true, "a final promovida chega ao canal RC");
  assert.equal(decidirPublicacao(manifesto("0.9.1-rc.2"), manifesto("0.9.1-rc.2")).publicar, true, "reexecução da mesma tag");
  // uma tag mais velha não derruba o canal
  const velha = decidirPublicacao(manifesto("0.9.1-rc.1"), manifesto("0.9.1-rc.2"));
  assert.equal(velha.publicar, false);
  assert.match(velha.motivo, /mais velha/);
  assert.equal(decidirPublicacao(manifesto("0.9.1-rc.3"), manifesto("0.9.1")).publicar, false, "RC antiga não passa a final");
  assert.equal(decidirPublicacao(manifesto("0.9.0"), manifesto("0.9.1-rc.1")).publicar, false, "conserto da linha 0.9.0 não rebaixa o canal");
});

teste("manifesto incompleto ou de outra tag não vai para o canal", () => {
  assert.deepEqual(conferirManifesto(manifesto("0.9.1-rc.1"), "v0.9.1-rc.1"), []);
  assert.match(conferirManifesto(manifesto("0.9.1-rc.1"), "v0.9.1-rc.2").join(), /tag é v0\.9\.1-rc\.2/);
  const semLinux = manifesto("0.9.1-rc.1");
  delete semLinux.platforms["linux-x86_64"];
  delete semLinux.platforms["linux-x86_64-appimage"];
  assert.match(conferirManifesto(semLinux, "v0.9.1-rc.1").join(), /linux-x86_64/);
  const semSig = manifesto("0.9.1-rc.1");
  semSig.platforms["windows-x86_64"].signature = "";
  assert.match(conferirManifesto(semSig, "v0.9.1-rc.1").join(), /sem assinatura/);
  const http = manifesto("0.9.1-rc.1");
  http.platforms["windows-x86_64"].url = "http://x/y.exe";
  assert.match(conferirManifesto(http, "v0.9.1-rc.1").join(), /não é https/);
  assert.match(conferirManifesto({ version: "lixo", platforms: {} }, "vlixo").join(), /version inválida/);
});

teste("publicar-canal-rc.mjs --simular de ponta a ponta (sem rede)", () => {
  const dir = mkdtempSync(join(tmpdir(), "teste-canais-"));
  try {
    const nova = join(dir, "latest.json");
    const atual = join(dir, "latest-rc.json");
    writeFileSync(nova, JSON.stringify(manifesto("0.9.1-rc.2")));
    writeFileSync(atual, JSON.stringify(manifesto("0.9.1-rc.1")));
    let r = node("scripts/publicar-canal-rc.mjs", "--tag", "v0.9.1-rc.2", "--nova", nova, "--atual", atual, "--simular");
    assert.equal(r.status, 0, r.stderr);
    assert.match(r.stdout, /mais nova que a do canal \(0\.9\.1-rc\.1\)/);
    assert.match(r.stdout, /publicaria latest-rc\.json/);

    writeFileSync(atual, JSON.stringify(manifesto("0.9.1")));
    r = node("scripts/publicar-canal-rc.mjs", "--tag", "v0.9.1-rc.2", "--nova", nova, "--atual", atual, "--simular");
    assert.equal(r.status, 0, r.stderr);
    assert.match(r.stdout, /o canal fica como está/);
    assert.doesNotMatch(r.stdout, /publicaria/);

    r = node("scripts/publicar-canal-rc.mjs", "--tag", "v0.9.1-rc.3", "--nova", nova, "--simular");
    assert.equal(r.status, 1, "manifesto da tag errada");
    assert.match(r.stderr, /não serve para o canal RC/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

teste("promover-release: só a versão pode mudar desde a RC", () => {
  assert.deepEqual(mudancasForaDaVersao(["package.json", "Cargo.lock", "companion-android/app/build.gradle.kts"]), []);
  assert.deepEqual(mudancasForaDaVersao(["package.json", "core/src/api.rs"]), ["core/src/api.rs"]);
  // a lista tem de ser a mesma que o versao.mjs mexe
  const versao = readFileSync(join(raiz, "scripts/versao.mjs"), "utf8");
  for (const a of ARQUIVOS_DE_VERSAO.filter((x) => x.endsWith(".toml"))) assert.ok(versao.includes(`"${a}"`), `${a} não está no versao.mjs`);
  const r = node("scripts/promover-release.mjs", "v0.9.1");
  assert.equal(r.status, 1, "só aceita tag de RC");
  assert.match(r.stderr, /uso: node scripts\/promover-release\.mjs/);
});

teste("release.yml: YAML válido, RC como pré-lançamento e job do manifesto do canal RC", () => {
  const texto = readFileSync(join(raiz, ".github/workflows/release.yml"), "utf8");
  const wf = parse(texto);
  assert.deepEqual(Object.keys(wf.jobs), ["testes", "build", "publicar-canal-rc"]);
  const passos = wf.jobs.build.steps;
  const canal = passos.find((p) => p.id === "canal");
  assert.ok(canal, "passo que detecta o canal da tag");
  assert.match(canal.run, /-rc\\\.\[1-9\]\[0-9\]\*\$/, "reconhece vX.Y.Z-rc.N");
  const tauri = passos.find((p) => String(p.uses ?? "").startsWith("tauri-apps/tauri-action"));
  assert.equal(tauri.with.prerelease, "${{ steps.canal.outputs.prerelease == 'true' }}", "RC sai como pré-lançamento, final não");
  assert.ok(passos.indexOf(canal) < passos.indexOf(tauri));
  const job = wf.jobs["publicar-canal-rc"];
  assert.equal(job.needs, "build");
  assert.equal(job.if, "startsWith(github.ref, 'refs/tags/v')");
  assert.equal(job.concurrency["cancel-in-progress"], false);
  assert.match(job.steps.map((s) => s.run ?? "").join("\n"), /publicar-canal-rc\.mjs --tag/);
});

teste("o catálogo do núcleo e o script do canal RC apontam para o mesmo manifesto", () => {
  const rs = readFileSync(join(raiz, "core/src/atualizacao.rs"), "utf8");
  assert.ok(rs.includes("releases/download/rc-latest/latest-rc.json"));
  assert.ok(rs.includes("releases/latest/download/latest.json"));
  const js = readFileSync(join(raiz, "scripts/publicar-canal-rc.mjs"), "utf8");
  assert.ok(js.includes('TAG_MANIFESTO_RC = "rc-latest"') && js.includes('ARQUIVO_MANIFESTO_RC = "latest-rc.json"'));
  const conf = JSON.parse(readFileSync(join(raiz, "src-tauri/tauri.conf.json"), "utf8"));
  assert.deepEqual(conf.plugins.updater.endpoints, ["https://github.com/dunebuddy/atelier/releases/latest/download/latest.json"], "o padrão do plugin é o Estável");
});

console.log(`${passou} testes passaram.`);
