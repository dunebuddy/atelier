// Muda a versão do Companion Android em companion-android/app/build.gradle.kts:
// atualiza versionName, incrementa versionCode (+1, sempre crescente) e opcionalmente atualiza VERSAO_REDE (--rede <v>).
// Uso: node scripts/versao-companion.mjs X.Y.Z [--rede v1] [--simular]
// Depois: commit, git push origin master, esperar o workflow "testes" passar e só então
// git tag companion-vX.Y.Z && git push origin companion-vX.Y.Z (o CI gera a release).
import { readFileSync, writeFileSync } from "node:fs";

const NUM = "(0|[1-9]\\d*)";
const RE_VERSAO_COMPANION = new RegExp(`^${NUM}\\.${NUM}\\.${NUM}(?:-(?:rc|beta|alpha)\\.([1-9]\\d*))?$`);
const GRADLE = "companion-android/app/build.gradle.kts";

const args = process.argv.slice(2);
const simular = args.includes("--simular");

let rede = null;
let nova = null;
for (let i = 0; i < args.length; i++) {
  const a = args[i];
  if (a === "--simular") continue;
  if (a === "--rede") {
    rede = args[++i] ?? "";
    continue;
  }
  if (a.startsWith("--rede=")) {
    rede = a.slice("--rede=".length);
    continue;
  }
  if (!a.startsWith("--") && nova === null) {
    nova = a;
    continue;
  }
  console.error(`argumento desconhecido: ${a}`);
  process.exit(1);
}

if (!nova || !RE_VERSAO_COMPANION.test(nova)) {
  console.error(
    "uso: node scripts/versao-companion.mjs 0.9.0-rc.1 [--rede v1] [--simular]  (versão X.Y.Z ou X.Y.Z-(rc|beta|alpha).N, sem zeros à esquerda)",
  );
  process.exit(1);
}
if (rede !== null && !/^v[1-9]\d*$/.test(rede)) {
  console.error(`--rede inválido: ${JSON.stringify(rede)} (esperado ex.: v1, v2)`);
  process.exit(1);
}

const original = readFileSync(GRADLE, "utf8");
const RE_CODIGO = /^([ \t]*)versionCode[ \t]*=[ \t]*(\d+)[ \t]*(?=\r?$)/m;
const RE_NOME = /^([ \t]*)versionName[ \t]*=[ \t]*"([^"]*)"/m;
const RE_REDE = /^([ \t]*buildConfigField\("String",[ \t]*"VERSAO_REDE",[ \t]*"\\")([^\\"]+)(\\""\)[ \t]*)(?=\r?$)/m;

const mCodigo = original.match(RE_CODIGO);
if (!mCodigo) throw new Error(`não achei um versionCode inteiro em ${GRADLE}`);
const mNome = original.match(RE_NOME);
if (!mNome) throw new Error(`não achei o versionName em ${GRADLE}`);

const codigoAtual = Number(mCodigo[2]);
const codigoNovo = codigoAtual + 1;

let atualizado = original
  .replace(RE_CODIGO, `$1versionCode = ${codigoNovo}`)
  .replace(RE_NOME, `$1versionName = "${nova}"`);

let redeAtual = null;
if (rede !== null) {
  const mRede = atualizado.match(RE_REDE);
  if (!mRede) throw new Error(`não achei buildConfigField VERSAO_REDE em ${GRADLE}`);
  redeAtual = mRede[2];
  atualizado = atualizado.replace(RE_REDE, `$1${rede}$3`);
}

if (simular) {
  const antes = original.split("\n");
  const depois = atualizado.split("\n");
  for (let i = 0; i < depois.length; i++) {
    if (antes[i] !== depois[i]) console.log(`${GRADLE}:${i + 1}: ${antes[i].trim()}  →  ${depois[i].trim()}`);
  }
  console.log(`(simulação: nada foi gravado; versionCode iria de ${codigoAtual} para ${codigoNovo})`);
  console.log(`(simulação) tag correspondente: git tag companion-v${nova}`);
  process.exit(0);
}

writeFileSync(GRADLE, atualizado);
console.log(
  `Companion Android atualizado em ${GRADLE}: versionName ${mNome[2]} → ${nova}, versionCode ${codigoAtual} → ${codigoNovo}` +
    (rede !== null ? `, VERSAO_REDE ${redeAtual} → ${rede}` : "") +
    ".",
);
console.log(
  `Agora: commit, git push origin master, esperar o workflow "testes" passar e só então:\n` +
    `  git tag companion-v${nova} && git push origin companion-v${nova}`,
);
