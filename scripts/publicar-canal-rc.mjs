// Publica o manifesto do canal Release Candidate (RC) depois que a release de uma tag v* ficou pronta (issue #152).
//
// O app no canal `rc` consulta SEMPRE `https://github.com/<repo>/releases/download/rc-latest/latest-rc.json` (catálogo em
// core/src/atualizacao.rs). Esse arquivo é uma cópia do `latest.json` da tag mais nova entre as RCs e as finais, então quem
// está no canal RC recebe RCs e também as versões finais mais novas; quem está no Estável continua lendo só o
// `releases/latest/download/latest.json`, que só as tags finais (release não marcada como pré-lançamento) alimentam.
//
// A cópia não mexe nos instaladores: as URLs e as assinaturas Minisign do `latest.json` seguem apontando para os arquivos da
// release da própria tag (`.../releases/download/vX.Y.Z-rc.N/...`).
//
// Regra: só publica se a versão da tag for >= à que já está no `latest-rc.json` (semver: 0.9.1 > 0.9.1-rc.2 > 0.9.1-rc.1).
// Uma tag antiga reexecutada ou um conserto 0.9.0.x depois de uma 0.9.1-rc.1 não derruba o canal.
//
// Uso (no CI, com GH_TOKEN): node scripts/publicar-canal-rc.mjs --tag v0.9.1-rc.1 --repo dunebuddy/atelier [--sha <commit>]
// Teste sem rede: node scripts/publicar-canal-rc.mjs --tag v0.9.1-rc.1 --nova latest.json [--atual latest-rc.json] --simular
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { analisar, comparar } from "./semver.mjs";

export const TAG_MANIFESTO_RC = "rc-latest";
export const ARQUIVO_MANIFESTO_RC = "latest-rc.json";
/** Plataformas que o instalador do atelier cobre: um `latest.json` sem alguma delas é de um build incompleto. */
export const PLATAFORMAS_EXIGIDAS = ["windows-x86_64", "linux-x86_64"];

/** O manifesto do Tauri é aceitável como oferta do canal? Devolve a lista de problemas (vazia = ok). */
export function conferirManifesto(manifesto, tag) {
  const erros = [];
  if (!manifesto || typeof manifesto !== "object") return ["manifesto não é um objeto JSON"];
  try {
    analisar(manifesto.version);
  } catch {
    erros.push(`version inválida no manifesto: ${JSON.stringify(manifesto.version)}`);
  }
  if (tag && manifesto.version !== tag.replace(/^v/, "")) {
    erros.push(`o manifesto é da versão ${manifesto.version}, mas a tag é ${tag}`);
  }
  const plataformas = manifesto.platforms && typeof manifesto.platforms === "object" ? manifesto.platforms : {};
  for (const alvo of PLATAFORMAS_EXIGIDAS) {
    const chaves = Object.keys(plataformas).filter((k) => k === alvo || k.startsWith(`${alvo}-`));
    if (chaves.length === 0) erros.push(`falta a plataforma ${alvo} (o build dela não terminou?)`);
  }
  for (const [nome, p] of Object.entries(plataformas)) {
    if (!p?.signature || typeof p.signature !== "string") erros.push(`${nome}: sem assinatura (.sig)`);
    if (!/^https:\/\//.test(p?.url ?? "")) erros.push(`${nome}: URL do instalador não é https`);
  }
  return erros;
}

/** Decide se o manifesto novo substitui o que está no canal: `{ publicar, motivo }`. */
export function decidirPublicacao(nova, atual) {
  if (!atual) return { publicar: true, motivo: `o canal ainda não tinha manifesto: publica ${nova.version}` };
  const c = comparar(nova.version, atual.version);
  if (c > 0) return { publicar: true, motivo: `${nova.version} é mais nova que a do canal (${atual.version})` };
  if (c === 0) return { publicar: true, motivo: `${nova.version} já é a do canal: publica de novo (idempotente)` };
  return { publicar: false, motivo: `${nova.version} é mais velha que a do canal (${atual.version}): o canal fica como está` };
}

function gh(args, opcoes = {}) {
  return execFileSync("gh", args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], ...opcoes });
}

function lerJson(arquivo) {
  return JSON.parse(readFileSync(arquivo, "utf8"));
}

function principal() {
  const args = process.argv.slice(2);
  const valor = (nome) => {
    const i = args.indexOf(nome);
    return i >= 0 ? args[i + 1] : undefined;
  };
  const tag = valor("--tag");
  const repo = valor("--repo");
  const sha = valor("--sha");
  const simular = args.includes("--simular");
  const arquivoNova = valor("--nova");
  const arquivoAtual = valor("--atual");
  if (!tag || !/^v\d+\.\d+\.\d+(-rc\.\d+)?$/.test(tag) || (!arquivoNova && !repo)) {
    console.error("uso: node scripts/publicar-canal-rc.mjs --tag vX.Y.Z[-rc.N] --repo dono/repo [--sha commit] | --nova latest.json [--atual latest-rc.json] --simular");
    process.exit(1);
  }
  const tmp = mkdtempSync(join(tmpdir(), "canal-rc-"));
  try {
    // 1. o manifesto recém-publicado da tag
    let caminhoNova = arquivoNova;
    if (!caminhoNova) {
      gh(["release", "download", tag, "--repo", repo, "--pattern", "latest.json", "--dir", join(tmp, "nova")]);
      caminhoNova = join(tmp, "nova", "latest.json");
    }
    const nova = lerJson(caminhoNova);
    const erros = conferirManifesto(nova, tag);
    if (erros.length) {
      console.error(`manifesto da ${tag} não serve para o canal RC:\n  - ${erros.join("\n  - ")}`);
      process.exit(1);
    }

    // 2. o que o canal já tem (nada, na primeira vez)
    let atual = null;
    if (arquivoAtual) {
      if (existsSync(arquivoAtual)) atual = lerJson(arquivoAtual);
    } else {
      let existe = true;
      try {
        gh(["release", "view", TAG_MANIFESTO_RC, "--repo", repo, "--json", "tagName"]);
      } catch (e) {
        if (/release not found|not found/i.test(String(e.stderr ?? e.message))) existe = false;
        else throw e;
      }
      if (existe) {
        try {
          gh(["release", "download", TAG_MANIFESTO_RC, "--repo", repo, "--pattern", ARQUIVO_MANIFESTO_RC, "--dir", join(tmp, "atual")]);
          atual = lerJson(join(tmp, "atual", ARQUIVO_MANIFESTO_RC));
        } catch (e) {
          // a release existe mas sem o manifesto (ainda): trata como primeira publicação
          if (!/no assets match|not found/i.test(String(e.stderr ?? e.message))) throw e;
        }
      }
    }

    const { publicar, motivo } = decidirPublicacao(nova, atual);
    console.log(`canal RC: ${motivo}`);
    if (!publicar) return;
    if (simular) {
      console.log(`(simulação) publicaria ${ARQUIVO_MANIFESTO_RC} na release ${TAG_MANIFESTO_RC} com a versão ${nova.version}`);
      return;
    }

    // 3. publica (a release `rc-latest` é sempre pré-lançamento: nunca vira o "latest" do Estável)
    const destino = join(tmp, ARQUIVO_MANIFESTO_RC);
    writeFileSync(destino, JSON.stringify(nova, null, 2) + "\n");
    try {
      gh(["release", "view", TAG_MANIFESTO_RC, "--repo", repo, "--json", "tagName"]);
    } catch {
      gh([
        "release", "create", TAG_MANIFESTO_RC, "--repo", repo, "--prerelease",
        "--title", "atelier: manifesto do canal RC",
        "--notes", "Release técnica do canal Release Candidate (RC): guarda só o latest-rc.json, que o app consulta quando o canal RC está ligado em Configurações → Atualizações. Não apague. Os instaladores ficam nas releases de cada versão.",
        ...(sha ? ["--target", sha] : []),
      ]);
    }
    gh(["release", "upload", TAG_MANIFESTO_RC, destino, "--repo", repo, "--clobber"]);
    console.log(`canal RC: ${ARQUIVO_MANIFESTO_RC} agora é a versão ${nova.version}`);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) principal();
