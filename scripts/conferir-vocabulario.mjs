#!/usr/bin/env node
/**
 * Conferência do vocabulário congelado da fronteira de fio/disco do atelier (issue #138).
 *
 * A v0.8.0 troca "bancada" por "workspace" nos identificadores do código, mas os bytes que já
 * circulam entre máquinas, que estão no disco (`config.toml`, bancos) e no chaveiro do sistema
 * continuam os da v0.7.5. Este script impede que o rename mude o formato sem querer.
 *
 * Regras verificadas:
 *   a) Nos arquivos de contrato congelado (lista ARQUIVOS_CONTRATO), todo campo de struct e toda
 *      variante de enum (inclusive campos de variantes-struct) cujo nome tenha "bancada" ou
 *      "workspace", dentro de um tipo com `#[derive(... Serialize | Deserialize ...)]`, precisa de
 *      `#[serde(rename = "...")]` explícito. Assim o nome no fio não depende mais do identificador
 *      Rust. (O nome da struct/enum em si não vai para o fio e não é conferido.)
 *   b) As constantes de `contratos_v1.rs` (em `rede-protocolo` e em `core`) existem e guardam
 *      exatamente o valor literal da v0.7.5 (tabela CONSTANTES_CONGELADAS abaixo).
 *
 * Os módulos `#[cfg(test)]` são ignorados (o que vale é o código de produção).
 *
 * Uso: node scripts/conferir-vocabulario.mjs
 */

import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { execFileSync } from "node:child_process";

// Arquivos que formam a fronteira congelada.
const ARQUIVOS_CONTRATO = [
  { caminhos: ["rede-protocolo/src/rede.rs"] },
  { caminhos: ["rede-protocolo/src/rede/tipos.rs"] },
  { caminhos: ["rede-protocolo/src/rede/cripto.rs"] },
  { caminhos: ["rede-protocolo/src/rede/log_dispositivos.rs"] },
  { caminhos: ["rede-protocolo/src/rede/pareamento.rs"] },
  { caminhos: ["rede-protocolo/src/rede/transporte.rs"] },
  { caminhos: ["rede-protocolo/src/rede/vigencia.rs"] },
  { caminhos: ["core/src/workspace.rs"], v075: "core/src/bancada.rs" },
  { caminhos: ["core/src/rede/protocolo_p1.rs"] },
  { caminhos: ["core/src/rede/protocolo_carga.rs"] },
  { caminhos: ["core/src/rede/rpc.rs"] },
  { caminhos: ["core/src/rede/companion_rpc.rs"] },
  { caminhos: ["librarian/src/protocolo.rs"] },
];

// Valores literais da v0.7.5. Mudar qualquer um destes quebra a compatibilidade com dados e
// máquinas existentes: só com migração explícita e decisão registrada.
const CONSTANTES_CONGELADAS = {
  "rede-protocolo/src/rede/contratos_v1.rs": {
    ESCOPO_PREFIXO_WORKSPACE_WIRE: '"bancada:"',
    ESCOPO_PREFIXO_COFRE_WIRE: '"cofre:"',
    ESCOPO_PREFIXO_CANAL_WIRE: '"canal:"',
    TIPO_CHAVE_WORKSPACE_WIRE: '"bancada"',
  },
  "core/src/contratos_v1.rs": {
    CHAVEIRO_COFRE_SERVICO: '"atelier-cofre"',
    CHAVEIRO_COFRE_PREFIXO_CONTA: '"bancada:"',
    CHAVEIRO_REDE_SERVICO: '"atelier-rede"',
    CHAVEIRO_REDE_TIPO_WORKSPACE: '"b"',
    TABELA_SYNC_BANCADAS_WIRE: '"workspaces"',
    META_CHAVE_WORKSPACE_ID_SQL: '"bancada_id"',
    PREFIXO_CAMINHO_PORTATIL_WORKSPACE: '"@bancada"',
    TABELA_CHAT_WORKSPACES_WIRE: '"bancadas"',
    SENTINELAS_BANCADA_GERAL: '&["Bancada", "Workspace", "Geral"]',
    ROTULO_PADRAO_BANCADA_GERAL: '"Geral"',
  },
};

// Nomes de fio da v0.7.5 que têm "bancada"/"workspace", por arquivo (o que cada `#[serde(rename = "...")]` de campo de
// vocabulário pode usar). Gerado por `node scripts/conferir-vocabulario.mjs --gerar-v075` a partir da tag v0.7.5; só muda com
// migração explícita e decisão registrada.
const NOMES_FIO_V075 = {
  "rede-protocolo/src/rede/tipos.rs": ["bancada", "bancada_id"],
  "core/src/workspace.rs": ["bancadas", "bancadas_ocultas", "bancadas_sincronizadas"],
  "core/src/rede/protocolo_p1.rs": ["bancada_ausente", "bancada_id", "bancadas", "minhas_bancadas_ativas"],
  "core/src/rede/protocolo_carga.rs": ["bancada_id"],
  "core/src/rede/rpc.rs": ["bancada_id", "bancadas_autorizadas", "bancadas_solicitadas"],
  "core/src/rede/companion_rpc.rs": ["listar_workspace", "tem_workspace"],
};

const RE_VOCABULARIO = /bancada|workspace/i;
const RE_RENAME = /#\[\s*serde\s*\([^\]]*\brename\s*(=|\()/;

/** Tira comentários `//` fora de string (mantém o resto da linha). */
function semComentario(linha) {
  let dentro = false;
  for (let i = 0; i < linha.length; i++) {
    const c = linha[i];
    if (c === "\\" && dentro) {
      i++;
      continue;
    }
    if (c === '"') dentro = !dentro;
    if (!dentro && c === "/" && linha[i + 1] === "/") return linha.slice(0, i);
  }
  return linha;
}

/** Conta a variação de profundidade de chaves numa linha já sem comentário, ignorando strings e chars. */
function deltaChaves(linha) {
  let d = 0;
  let dentro = false;
  for (let i = 0; i < linha.length; i++) {
    const c = linha[i];
    if (c === "\\" && dentro) {
      i++;
      continue;
    }
    if (c === '"') {
      dentro = !dentro;
      continue;
    }
    if (dentro) continue;
    if (c === "'" && linha[i + 2] === "'") {
      i += 2;
      continue;
    }
    if (c === "{") d++;
    else if (c === "}") d--;
  }
  return d;
}

/**
 * Troca por linhas vazias os itens marcados com `#[cfg(test)]` (módulo, função, `use`...), até o fim do item. Só eles: o resto
 * do arquivo continua sendo varrido, mesmo depois do primeiro `mod testes`. As linhas viram "" (e não somem), para os números
 * de linha das mensagens continuarem os do arquivo.
 */
function semTestes(linhas) {
  const saida = [...linhas];
  for (let i = 0; i < saida.length; i++) {
    if (!/^\s*#\[\s*cfg\s*\(\s*test\s*\)\s*\]/.test(saida[i])) continue;
    let fim = i;
    let profundidade = 0;
    let abriu = false;
    let acabou = false;
    for (let j = i; j < saida.length && !acabou; j++) {
      // a primeira linha começa pelo atributo: o item pode vir na mesma linha
      const l = j === i ? saida[j].replace(/^\s*#\[\s*cfg\s*\(\s*test\s*\)\s*\]/, "") : saida[j];
      if (!abriu && /^\s*#\[/.test(l) && !l.includes("{")) {
        fim = j;
        continue; // outro atributo empilhado (`#[allow(...)]`)
      }
      const d = deltaChaves(l);
      if (l.includes("{")) abriu = true;
      profundidade += d;
      fim = j;
      if (abriu && profundidade <= 0) acabou = true;
      else if (!abriu && /;\s*$/.test(l.trim())) acabou = true;
    }
    for (let j = i; j <= fim; j++) saida[j] = "";
    i = fim;
  }
  return saida;
}

/** Lê os atributos `#[...]` do começo de `texto` (podem ter `]` dentro de string ou ser vários); devolve o resto. */
function tirarAtributos(texto) {
  const attrs = [];
  let resto = texto.trimStart();
  while (resto.startsWith("#[")) {
    let prof = 0;
    let dentro = false;
    let fim = -1;
    for (let i = 1; i < resto.length; i++) {
      const c = resto[i];
      if (c === "\\" && dentro) {
        i++;
        continue;
      }
      if (c === '"') dentro = !dentro;
      if (dentro) continue;
      if (c === "[") prof++;
      else if (c === "]") {
        prof--;
        if (prof === 0) {
          fim = i;
          break;
        }
      }
    }
    if (fim < 0) break;
    attrs.push(resto.slice(0, fim + 1));
    resto = resto.slice(fim + 1).trimStart();
  }
  return { attrs, resto };
}

/**
 * Quebra o corpo de um struct/enum nas vírgulas de nível 0 (fora de `{}`, `()`, `[]`, `<>` e strings): cada pedaço é um
 * campo ou uma variante, com a posição onde começa (para o número da linha). Funciona igual para corpo de várias linhas e
 * para struct/enum de uma linha só.
 */
function dividirCorpo(corpo) {
  const pedacos = [];
  let prof = 0;
  let dentro = false;
  let ini = 0;
  const fechar = (fim) => {
    const bruto = corpo.slice(ini, fim);
    if (bruto.trim()) pedacos.push({ texto: bruto, pos: ini + (bruto.length - bruto.trimStart().length), inicio: ini });
  };
  for (let i = 0; i < corpo.length; i++) {
    const c = corpo[i];
    if (c === "\\" && dentro) {
      i++;
      continue;
    }
    if (c === '"') {
      dentro = !dentro;
      continue;
    }
    if (dentro) continue;
    if (c === "'" && (corpo[i + 2] === "'" || (corpo[i + 1] === "\\" && corpo[i + 3] === "'"))) {
      i += corpo[i + 1] === "\\" ? 3 : 2;
      continue;
    }
    if (c === "{" || c === "(" || c === "[" || c === "<") prof++;
    else if (c === "}" || c === ")" || c === "]") prof--;
    else if (c === ">" && corpo[i - 1] !== "-" && corpo[i - 1] !== "=") prof--;
    else if (c === "," && prof === 0) {
      fechar(i);
      ini = i + 1;
    }
  }
  fechar(corpo.length);
  return pedacos;
}

/** Acha o corpo `{ ... }` de um struct/enum que começa em `texto[inicio]`. null: tupla ou unidade (sem nomes no fio). */
function acharCorpo(texto, inicio) {
  let prof = 0;
  let dentro = false;
  let angulo = 0;
  let abre = -1;
  for (let i = inicio; i < texto.length; i++) {
    const c = texto[i];
    if (c === "\\" && dentro) {
      i++;
      continue;
    }
    if (c === '"') {
      dentro = !dentro;
      continue;
    }
    if (dentro) continue;
    if (abre < 0) {
      if (c === "<") angulo++;
      else if (c === ">" && texto[i - 1] !== "-") angulo--;
      else if (angulo === 0 && (c === ";" || c === "(")) return null;
      else if (angulo === 0 && c === "{") {
        abre = i;
        prof = 1;
      }
      continue;
    }
    if (c === "'" && texto[i + 2] === "'") {
      i += 2;
      continue;
    }
    if (c === "{") prof++;
    else if (c === "}") {
      prof--;
      if (prof === 0) return { abre, fecha: i };
    }
  }
  return null;
}

const RE_NOME_CAMPO = /^(pub(\([^)]*\))?\s+)?(r#)?([a-z_][a-z0-9_]*)\s*:/;
const RE_NOME_VARIANTE = /^([A-Z][A-Za-z0-9_]*)/;

/**
 * Lê os structs e enums de um arquivo Rust (já sem comentários e sem `#[cfg(test)]`): para cada um, se deriva
 * Serialize/Deserialize e os itens (campos, variantes e campos de variantes-struct) com os atributos e a linha de cada um.
 */
function lerTipos(linhas) {
  const tipos = [];
  const texto = linhas.join("\n");
  const inicioDaLinha = [];
  let acc = 0;
  for (const l of linhas) {
    inicioDaLinha.push(acc);
    acc += l.length + 1;
  }
  // linha (1-based) em que está a posição `pos` do texto
  const linhaDe = (pos) => {
    let lo = 0;
    let hi = inicioDaLinha.length - 1;
    while (lo < hi) {
      const meio = (lo + hi + 1) >> 1;
      if (inicioDaLinha[meio] <= pos) lo = meio;
      else hi = meio - 1;
    }
    return lo + 1;
  };

  /** Itens de um corpo `{ ... }` (`ini`..`fim` no texto): variantes de enum, campos de struct ou campos de variante-struct. */
  const lerCorpo = (ini, fim, modo, itens) => {
    for (const { texto: bruto, pos: p0, inicio } of dividirCorpo(texto.slice(ini, fim))) {
      const { attrs, resto: sem } = tirarAtributos(bruto);
      const linha = linhaDe(ini + p0);
      if (modo === "variantes") {
        const mv = sem.match(RE_NOME_VARIANTE);
        if (!mv) continue;
        itens.push({ nome: mv[1], especie: "variante", attrs, linha });
        // variante-struct: `Nome { campo: T, ... }`, inclusive de uma linha só
        if (sem.slice(mv[0].length).trimStart().startsWith("{")) {
          const posAbre = ini + inicio + (bruto.length - sem.length) + sem.indexOf("{");
          const c2 = acharCorpo(texto, posAbre);
          if (c2) lerCorpo(c2.abre + 1, c2.fecha, "campos de variante", itens);
        }
      } else {
        const mc = sem.match(RE_NOME_CAMPO);
        if (mc) itens.push({ nome: mc[4], especie: modo === "campos" ? "campo" : "campo de variante", attrs, linha });
      }
    }
  };

  let attrsPendentes = [];
  let i = 0;
  while (i < linhas.length) {
    if (!linhas[i].trim()) {
      i++;
      continue;
    }
    // atributos (de uma ou várias linhas); a declaração pode vir na mesma linha, depois deles
    let bloco = linhas[i];
    let j = i;
    let lido = tirarAtributos(bloco);
    while (lido.resto.startsWith("#[") && j + 1 < linhas.length) {
      bloco += "\n" + linhas[++j];
      lido = tirarAtributos(bloco);
    }
    attrsPendentes.push(...lido.attrs);
    if (!lido.resto) {
      i = j + 1;
      continue;
    }
    const m = lido.resto.match(/^(pub(?:\([^)]*\))?\s+)?(struct|enum)\s+([A-Za-z0-9_]+)/);
    if (!m) {
      attrsPendentes = [];
      i = j + 1;
      continue;
    }
    const attrsTipo = attrsPendentes;
    const deriva = attrsPendentes.some((a) => /derive\s*\([^)]*\b(Serialize|Deserialize)\b/.test(a));
    attrsPendentes = [];
    const posResto = inicioDaLinha[i] + (bloco.length - lido.resto.length);
    const corpo = acharCorpo(texto, posResto + m[0].length);
    if (!corpo) {
      i = j + 1;
      continue;
    }
    const itens = [];
    lerCorpo(corpo.abre + 1, corpo.fecha, m[2] === "enum" ? "variantes" : "campos", itens);
    tipos.push({ tipo: m[2], nome: m[3], deriva, itens, renameAll: renameAllDe(attrsTipo) });
    i = Math.max(j + 1, linhaDe(corpo.fecha));
  }
  return tipos;
}

/** O `#[serde(rename_all = "...")]` do struct/enum, ou null. */
function renameAllDe(attrs) {
  const serde = attrs.filter((a) => /^#\[\s*serde\b/.test(a)).join(" ");
  const m = serde.match(/\brename_all\s*=\s*"([^"]*)"/);
  return m ? m[1] : null;
}

/** O nome que o serde dá a um item sem `rename` próprio, conforme o `rename_all` do tipo. */
function aplicarRenameAll(nome, regra) {
  if (!regra) return nome;
  const palavras = nome.includes("_") ? nome.split("_") : nome.match(/[A-Z]?[a-z0-9]+|[A-Z]+(?![a-z])/g) ?? [nome];
  const min = palavras.map((p) => p.toLowerCase());
  const cap = (p) => p.charAt(0).toUpperCase() + p.slice(1);
  switch (regra) {
    case "lowercase": return min.join("");
    case "UPPERCASE": return min.join("").toUpperCase();
    case "snake_case": return min.join("_");
    case "SCREAMING_SNAKE_CASE": return min.join("_").toUpperCase();
    case "kebab-case": return min.join("-");
    case "SCREAMING-KEBAB-CASE": return min.join("-").toUpperCase();
    case "camelCase": return min[0] + min.slice(1).map(cap).join("");
    case "PascalCase": return min.map(cap).join("");
    default: return nome;
  }
}

/** O item é pulado pelo serde (`skip`, ou `skip_serializing` + `skip_deserializing`): não vai para o fio. */
function pulaOSerde(attrs) {
  const serde = attrs.filter((a) => /^#\[\s*serde\b/.test(a)).join(" ");
  return /\bskip\b/.test(serde) || (/\bskip_serializing\b/.test(serde) && /\bskip_deserializing\b/.test(serde));
}

/** Os nomes literais que o serde usa no fio para o item: todos os `rename = "..."` (inclui `rename(serialize = .., deserialize = ..)`). */
function nomesNoFio(attrs) {
  const serde = attrs.filter((a) => /^#\[\s*serde\b/.test(a)).join(" ");
  const nomes = [];
  for (const m of serde.matchAll(/\brename\s*=\s*"([^"]*)"/g)) nomes.push(m[1]);
  for (const bloco of serde.matchAll(/\brename\s*\(([^)]*)\)/g)) {
    for (const m of bloco[1].matchAll(/\b(?:serialize|deserialize)\s*=\s*"([^"]*)"/g)) nomes.push(m[1]);
  }
  return nomes;
}

function linhasLimpas(texto) {
  return semTestes(texto.split(/\r?\n/).map(semComentario));
}

function conferirSerde(arquivo, erros) {
  return conferirTexto(fs.readFileSync(arquivo, "utf8"), arquivo, erros, NOMES_FIO_V075[arquivo]);
}

/** Confere o texto de um arquivo de contrato; `aceitos` são os nomes de fio da v0.7.5 que o `rename` pode usar. */
export function conferirTexto(fonte, arquivo, erros, aceitos) {
  let conferidos = 0;
  for (const t of lerTipos(linhasLimpas(fonte))) {
    if (!t.deriva) continue;
    for (const it of t.itens) {
      if (pulaOSerde(it.attrs)) continue;
      conferidos++;
      if (!RE_VOCABULARIO.test(it.nome)) continue;
      const nomes = nomesNoFio(it.attrs);
      if (nomes.length === 0) {
        erros.push(
          `[serde sem rename] ${arquivo}:${it.linha}: ${it.especie} \`${it.nome}\` de \`${t.nome}\` precisa de #[serde(rename = "...")] explícito (fronteira congelada da v0.7.5).`,
        );
        continue;
      }
      for (const n of nomes) {
        if (!aceitos || !aceitos.includes(n)) {
          erros.push(
            `[serde rename errado] ${arquivo}:${it.linha}: ${it.especie} \`${it.nome}\` de \`${t.nome}\` usa rename "${n}", que não é um nome do fio da v0.7.5 neste arquivo (esperado um de: ${(aceitos ?? []).join(", ") || "nenhum"}). Se o nome é novo de propósito, registre-o em NOMES_FIO_V075 com a decisão.`,
          );
        }
      }
    }
  }
  return conferidos;
}

/**
 * Modo `--gerar-v075`: lê os arquivos de contrato como estavam na tag v0.7.5 (`git show`) e imprime, por arquivo, os nomes
 * de fio que têm "bancada"/"workspace". É daqui que sai a tabela NOMES_FIO_V075 (colar no script).
 */
function gerarNomesV075() {
  const saida = {};
  for (const { caminhos, v075 } of ARQUIVOS_CONTRATO) {
    const novo = caminhos[0];
    const antigo = v075 ?? novo;
    const fonte = execFileSync("git", ["show", `v0.7.5:${antigo}`], { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
    const nomes = new Set();
    for (const t of lerTipos(linhasLimpas(fonte))) {
      if (!t.deriva) continue;
      for (const it of t.itens) {
        if (pulaOSerde(it.attrs)) continue;
        const fio = nomesNoFio(it.attrs);
        for (const n of fio.length ? fio : [aplicarRenameAll(it.nome, t.renameAll)]) if (RE_VOCABULARIO.test(n)) nomes.add(n);
      }
    }
    saida[novo] = [...nomes].sort();
  }
  console.log(JSON.stringify(saida, null, 2));
}

function conferirConstantes(erros) {
  for (const [arquivo, esperadas] of Object.entries(CONSTANTES_CONGELADAS)) {
    if (!fs.existsSync(arquivo)) {
      erros.push(`[constantes] ${arquivo} não existe (módulo de contratos congelados da v0.7.5).`);
      continue;
    }
    const texto = linhasLimpas(fs.readFileSync(arquivo, "utf8")).join("\n");
    for (const [nome, valor] of Object.entries(esperadas)) {
      const re = new RegExp(`pub\\s+const\\s+${nome}\\s*:\\s*[^=]+=\\s*([^;]+);`);
      const m = texto.match(re);
      if (!m) {
        erros.push(`[constantes] ${arquivo}: falta \`pub const ${nome}\`.`);
        continue;
      }
      const achado = m[1].replace(/\s+/g, " ").trim().replace(/,\s*\]$/, "]");
      if (achado !== valor) {
        erros.push(
          `[constantes] ${arquivo}: \`${nome}\` vale ${achado}, mas o valor congelado da v0.7.5 é ${valor}.`,
        );
      }
    }
  }
}

function conferir() {
  const erros = [];
  let arquivos = 0;
  let itens = 0;
  for (const { caminhos } of ARQUIVOS_CONTRATO) {
    const existentes = caminhos.filter((c) => fs.existsSync(c));
    if (existentes.length === 0) {
      erros.push(`[contrato] nenhum de ${caminhos.join(" / ")} existe: atualize ARQUIVOS_CONTRATO.`);
      continue;
    }
    for (const c of existentes) {
      arquivos++;
      itens += conferirSerde(c, erros);
    }
  }
  conferirConstantes(erros);

  if (erros.length > 0) {
    console.error("Vocabulário congelado da v0.7.5 violado:\n");
    for (const e of erros) console.error(`  - ${e}`);
    console.error(`\nTotal: ${erros.length} problema(s). Veja scripts/conferir-vocabulario.mjs e a issue #138.`);
    process.exit(1);
  }
  console.log(
    `OK: vocabulário congelado conferido (${arquivos} arquivos de contrato, ${itens} campos/variantes serde, constantes da v0.7.5).`,
  );
}

// só roda quando é chamado como script (o teste `scripts/teste-vocabulario.mjs` importa as funções)
if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  if (process.argv.includes("--gerar-v075")) gerarNomesV075();
  else conferir();
}
