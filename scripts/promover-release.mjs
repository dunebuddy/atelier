// Promove um Release Candidate já testado a versão final (issue #152): prepara o commit da versão X.Y.Z a partir da tag
// vX.Y.Z-rc.N, sem trocar o código que foi testado.
//
// Por que não "copiar" os instaladores da RC para o Estável: o app carrega a própria versão (`0.9.1-rc.1`) no binário e o
// atualizador compara essa versão com a do manifesto; um instalador da RC servido como "0.9.1" voltaria a se oferecer para
// sempre (0.9.1 > 0.9.1-rc.1), e a assinatura Minisign cobre os bytes do instalador, não o número que o manifesto declara.
// Então promover é: o MESMO código da RC, com a versão final, gerado pelo mesmo workflow (release.yml) numa tag nova `vX.Y.Z`.
//
// Garantia: só aceita a promoção se, desde a tag da RC, mudou apenas o que `versao.mjs` mexe (a versão). Qualquer outra
// mudança exige uma RC nova (ou --forcar, conscientemente).
//
// Uso: node scripts/promover-release.mjs v0.9.1-rc.2 [--simular] [--forcar]
//   1. confere que a tag da RC existe e que só os arquivos de versão mudaram desde ela;
//   2. roda `node scripts/versao.mjs 0.9.1` (ou só simula);
//   3. imprime o commit, o push e a tag finais. Quando a tag vX.Y.Z sobe, o release.yml publica o Estável (latest.json) e
//      também atualiza o canal RC (latest-rc.json), pois 0.9.1 > 0.9.1-rc.N.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { ehRc, versaoFinalDoRc } from "./semver.mjs";

/** Os arquivos que `versao.mjs` altera: a promoção só pode diferir da RC neles. */
export const ARQUIVOS_DE_VERSAO = [
  "package.json",
  "src-tauri/tauri.conf.json",
  "src-tauri/Cargo.toml",
  "core/Cargo.toml",
  "mcp/Cargo.toml",
  "rede-protocolo/Cargo.toml",
  "companion-ffi/Cargo.toml",
  "librarian/Cargo.toml",
  "Cargo.lock",
  "companion-android/app/build.gradle.kts",
];

/** Dos arquivos que mudaram desde a RC, os que não são de versão (vazio = promoção segura). */
export function mudancasForaDaVersao(arquivosMudados) {
  return arquivosMudados.filter((a) => !ARQUIVOS_DE_VERSAO.includes(a));
}

function git(...args) {
  return execFileSync("git", args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
}

function principal() {
  const args = process.argv.slice(2);
  const simular = args.includes("--simular");
  const forcar = args.includes("--forcar");
  const tag = args.find((a) => !a.startsWith("--"));
  const rc = (tag ?? "").replace(/^v/, "");
  if (!tag || !ehRc(rc)) {
    console.error("uso: node scripts/promover-release.mjs vX.Y.Z-rc.N [--simular] [--forcar]  (a tag da RC já testada, ex.: v0.9.1-rc.2)");
    process.exit(1);
  }
  const final = versaoFinalDoRc(rc);
  try {
    git("rev-parse", "--verify", `refs/tags/${tag}`);
  } catch {
    console.error(`a tag ${tag} não existe aqui (git fetch --tags?)`);
    process.exit(1);
  }
  const mudados = git("diff", "--name-only", tag, "HEAD").split("\n").filter(Boolean);
  const fora = mudancasForaDaVersao(mudados);
  if (fora.length && !forcar) {
    console.error(
      `desde ${tag} mudaram arquivos que não são de versão, então o que vai sair não é o que foi testado:\n  - ${fora.join("\n  - ")}\nFaça uma RC nova (versao.mjs ${final}-rc.N+1) ou use --forcar.`,
    );
    process.exit(1);
  }
  if (!simular && git("status", "--porcelain")) {
    console.error("a árvore tem mudanças não commitadas: commit ou guarde antes de promover");
    process.exit(1);
  }
  console.log(`promovendo ${tag} → v${final}: o código é o mesmo da RC${fora.length ? " (--forcar: há mudanças além da versão!)" : ""}`);
  execFileSync("node", [fileURLToPath(new URL("./versao.mjs", import.meta.url)), final, ...(simular ? ["--simular"] : [])], { stdio: "inherit" });
  if (simular) console.log("(simulação: nada foi gravado)");
  console.log(`Depois: commit "v${final}", git push origin master, esperar o workflow "testes" e só então git tag v${final} e git push origin v${final}.`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) principal();
