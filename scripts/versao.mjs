// Muda a versão do app desktop em todos os lugares: package.json, tauri.conf.json, os Cargo.toml de todos os crates
// (src-tauri, core, mcp, rede-protocolo, companion-ffi, librarian) e as entradas deles no Cargo.lock.
// O Companion Android tem versionamento próprio via `node scripts/versao-companion.mjs <versao>`.
// Uso: node scripts/versao.mjs X.Y.Z [--simular]   → depois: commit, git push origin master, esperar o workflow
// "testes" passar e só então git tag vX.Y.Z e git push origin vX.Y.Z (o CI gera a release)
// Também aceita o pré-lançamento X.Y.Z-rc.N (ex.: 0.9.1-rc.1): a tag vX.Y.Z-rc.N publica no canal Release Candidate (RC) e não
// mexe no canal Estável (issue #152). Para promover um RC testado a final: node scripts/promover-release.mjs vX.Y.Z-rc.N
// --simular mostra o que mudaria, sem gravar nada.
import { readFileSync, writeFileSync } from "node:fs";
import { ehRc, versaoDoApp } from "./semver.mjs";

const args = process.argv.slice(2);
const simular = args.includes("--simular");
const nova = args.find((a) => !a.startsWith("--"));
// semver estrito: sem zero à esquerda (`00.8.0`, `0.08.0`); o único sufixo é `-rc.N` com N ≥ 1 (nada de `-rc1` nem `-rc.0`)
if (!versaoDoApp(nova)) {
  console.error("uso: node scripts/versao.mjs 0.2.0 [--simular]  (versão X.Y.Z ou X.Y.Z-rc.N, sem zeros à esquerda; ex.: 0.9.1 ou 0.9.1-rc.1)");
  process.exit(1);
}

// Lê e troca tudo antes de gravar: se algum arquivo não tiver a versão, nada é gravado.
const novos = new Map();
const ler = (arquivo) => novos.get(arquivo) ?? readFileSync(arquivo, "utf8");
const trocar = (arquivo, de, para) => {
  const s = ler(arquivo);
  if (!de.test(s)) throw new Error(`não achei a versão em ${arquivo}`);
  novos.set(arquivo, s.replace(de, para));
};

trocar("package.json", /"version": "[^"]+"/, `"version": "${nova}"`);
trocar("src-tauri/tauri.conf.json", /"version": "[^"]+"/, `"version": "${nova}"`);

const CRATES = [
  "src-tauri/Cargo.toml",
  "core/Cargo.toml",
  "mcp/Cargo.toml",
  "rede-protocolo/Cargo.toml",
  "companion-ffi/Cargo.toml",
  "librarian/Cargo.toml",
];
const nomes = [];
for (const c of CRATES) {
  const nome = ler(c).match(/^\[package\][^[]*?^name = "([^"]+)"/m)?.[1];
  if (!nome) throw new Error(`não achei o nome do pacote em ${c}`);
  nomes.push(nome);
  trocar(c, /^version = "[^"]+"/m, `version = "${nova}"`);
}

// Cargo.lock: só as entradas dos crates do próprio repositório (o CI roda com --locked)
for (const nome of nomes) {
  const esc = nome.replace(/[-]/g, "\\-");
  // `\r?\n`: o Cargo.lock também vem com CRLF no Windows
  trocar("Cargo.lock", new RegExp(`(\\[\\[package\\]\\]\\r?\\nname = "${esc}"\\r?\\nversion = )"[^"]+"`), `$1"${nova}"`);
}

if (simular) {
  for (const [arquivo, texto] of novos) {
    const antes = readFileSync(arquivo, "utf8").split("\n");
    const depois = texto.split("\n");
    for (let i = 0; i < depois.length; i++) {
      if (antes[i] !== depois[i]) console.log(`${arquivo}:${i + 1}: ${antes[i].trim()}  →  ${depois[i].trim()}`);
    }
  }
  console.log("(simulação: nada foi gravado; o Companion Android tem versionamento próprio via node scripts/versao-companion.mjs <versao>)");
  console.log(`(simulação) tag correspondente: git tag v${nova}${ehRc(nova) ? "  [pré-lançamento: canal RC]" : "  [versão final: canal Estável]"}`);
  process.exit(0);
}

for (const [arquivo, texto] of novos) writeFileSync(arquivo, texto);
console.log(
  `versão ${nova} em ${novos.size} arquivos (o Companion Android tem versionamento próprio via node scripts/versao-companion.mjs <versao>).`,
);
console.log(
  `Agora: commit, git push origin master, esperar o workflow "testes" passar e só então git tag v${nova} e git push origin v${nova}`,
);
if (ehRc(nova)) {
  console.log(
    `v${nova} é um pré-lançamento (RC): a release sai marcada como pré-lançamento e só o canal Release Candidate (RC) recebe; o canal Estável não muda. Para promover a final depois de testar: node scripts/promover-release.mjs v${nova}`,
  );
}
