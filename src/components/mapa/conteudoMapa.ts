import { api, Resumo, urlDoArquivo } from "../../api";
import { WORKSPACE_DA_JANELA } from "../../janela";
import { ehCorHex, ehCorPaleta, ehMarkdownArquivo, extensaoDoArquivo, juntarCaminho } from "../../mapa";

export const LIMITE_MD = 102_400; // 100 KB para Markdown e Documento
export const LIMITE_TEXTO = 61_440; // 60 KB para outros arquivos de texto/código

const LIMITE_CACHE = 80;
const cacheArquivo = new Map<string, string>();
const cacheModArquivo = new Map<string, string>();
const cacheDoc = new Map<string, string>();
const cacheMermaid = new Map<string, string>();
const cacheDocStatus = new Map<string, "ok" | "ausente">();

function guardarEmCache(mapa: Map<string, string>, chave: string, valor: string) {
  if (mapa.has(chave)) mapa.delete(chave);
  else if (mapa.size >= LIMITE_CACHE) {
    const primeira = mapa.keys().next().value;
    if (primeira !== undefined) mapa.delete(primeira);
  }
  mapa.set(chave, valor);
}

export function ehSvgArquivo(caminho: string): boolean {
  return extensaoDoArquivo(caminho) === "svg";
}

export function chaveCacheDoc(codigo: string, resumo: Resumo | null): string {
  const atualizado = (resumo as (Resumo & { atualizado_em?: string }) | null)?.atualizado_em ?? "";
  const workspace = WORKSPACE_DA_JANELA ?? document.title;
  return `${workspace}|${codigo.toLowerCase()}|${atualizado}`;
}

export function obterVersaoArquivoEmCache(caminhoAbs: string): string | undefined {
  return cacheModArquivo.get(caminhoAbs);
}

export async function obterVersaoArquivo(caminhoAbs: string, revalidar = false): Promise<string | null> {
  if (!revalidar) {
    const mod = cacheModArquivo.get(caminhoAbs);
    if (mod !== undefined) return mod || null;
  }
  try {
    const info = await api.infoArquivo(caminhoAbs);
    const mod = info.modificado ?? "";
    guardarEmCache(cacheModArquivo, caminhoAbs, mod);
    return mod || null;
  } catch {
    return null;
  }
}

export function obterArquivoEmCache(caminhoAbs: string): string | undefined {
  const mod = cacheModArquivo.get(caminhoAbs);
  if (mod !== undefined) {
    const v = cacheArquivo.get(`${caminhoAbs}|${mod}`);
    if (v !== undefined) return v;
  }
  return cacheArquivo.get(`${caminhoAbs}|`);
}

export async function carregarTextoArquivo(
  caminhoAbs: string,
  caminhoOriginal: string,
  revalidar = false,
): Promise<string> {
  let mod = cacheModArquivo.get(caminhoAbs);
  if (revalidar || mod === undefined) {
    try {
      const info = await api.infoArquivo(caminhoAbs);
      mod = info.modificado ?? "";
      guardarEmCache(cacheModArquivo, caminhoAbs, mod);
    } catch {
      mod = mod ?? "";
    }
  }

  const chave = `${caminhoAbs}|${mod}`;
  const emCache = cacheArquivo.get(chave);
  if (emCache !== undefined) return emCache;

  const limite = ehMarkdownArquivo(caminhoOriginal) ? LIMITE_MD : LIMITE_TEXTO;
  const url = mod ? `${urlDoArquivo(caminhoAbs)}&v=${encodeURIComponent(mod)}` : urlDoArquivo(caminhoAbs);
  const r = await fetch(url, { cache: "no-store" });
  if (!r.ok) return "";
  const bruto = await r.text();
  const conteudo = bruto.length > limite
    ? `${bruto.slice(0, limite)}\n\n… (conteúdo truncado em ${Math.round(limite / 1024)} KB)`
    : bruto;
  guardarEmCache(cacheArquivo, chave, conteudo);
  return conteudo;
}

export function obterDocEmCache(chave: string): string | undefined {
  return cacheDoc.get(chave);
}

export async function carregarCorpoDoc(resumo: Resumo, chave: string): Promise<string> {
  const emCache = cacheDoc.get(chave);
  if (emCache !== undefined) return emCache;
  const it = await api.item(resumo.id);
  const bruto = it.corpo ?? "";
  const conteudo = bruto.length > LIMITE_MD
    ? `${bruto.slice(0, LIMITE_MD)}\n\n… (conteúdo truncado em 100 KB)`
    : bruto;
  guardarEmCache(cacheDoc, chave, conteudo);
  return conteudo;
}

export function obterStatusDoc(codigo: string): "ok" | "ausente" | undefined {
  const workspace = WORKSPACE_DA_JANELA ?? document.title;
  return cacheDocStatus.get(`${workspace}|${codigo.toLowerCase()}`);
}

export function marcarDocStatus(codigo: string, status: "ok" | "ausente") {
  const workspace = WORKSPACE_DA_JANELA ?? document.title;
  cacheDocStatus.set(`${workspace}|${codigo.toLowerCase()}`, status);
}

export async function verificarDocExiste(codigo: string): Promise<"ok" | "ausente"> {
  const cod = codigo.toLowerCase();
  try {
    const lista = await api.resumos([cod]);
    const achou = lista.some((x) => x.codigo.toLowerCase() === cod);
    const status = achou ? "ok" : "ausente";
    marcarDocStatus(cod, status);
    return status;
  } catch {
    return "ausente";
  }
}

export function obterMermaidEmCache(chave: string): string | undefined {
  return cacheMermaid.get(chave);
}

export function guardarMermaidEmCache(chave: string, html: string) {
  guardarEmCache(cacheMermaid, chave, html);
}

/** Normaliza texto para comparação de títulos (sem acentos, minúsculas, espaços colapsados). */
function normalizarTitulo(texto: string): string {
  return texto
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/\.markdown$/i, "")
    .replace(/\.md$/i, "")
    .replace(/^#+\s*/, "")
    .replace(/\s+#+$/, "")
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim()
    .toLowerCase();
}

/**
 * Remove o primeiro `# H1` do Markdown caso coincida com o título do cartão/modal
 * (evitando títulos repetidos em cartões `.md` e documentos).
 */
export function removerH1Duplicado(markdown: string, titulo: string): string {
  const alvo = normalizarTitulo(titulo);
  if (!alvo || !markdown.trim()) return markdown;

  const linhas = markdown.split(/\r?\n/);
  let i = 0;
  while (i < linhas.length && !linhas[i].trim()) i++;
  if (i >= linhas.length) return markdown;

  const m = linhas[i].match(/^\s*#\s+(.+?)\s*#*\s*$/);
  if (!m) return markdown;

  if (normalizarTitulo(m[1]) !== alvo) return markdown;

  let prox = i + 1;
  while (prox < linhas.length && !linhas[prox].trim()) prox++;
  return linhas.slice(prox).join("\n");
}

/** Sanitiza HTML gerado de Markdown: sem scripts, iframes ou eventos inline; imagens relativas resolvidas. */
export function limparHtml(html: string, pasta: string): string {
  const doc = new DOMParser().parseFromString(`<div>${html}</div>`, "text/html");
  doc.querySelectorAll("img").forEach((img) => {
    const src = img.getAttribute("src") ?? "";
    if (src && !/^(https?:|data:|blob:)/i.test(src)) {
      const abs = src.startsWith("file:///") ? decodeURI(src.slice(8)) : juntarCaminho(pasta, decodeURI(src));
      img.setAttribute("src", urlDoArquivo(abs));
    }
  });
  doc.querySelectorAll("script, style, iframe, object, embed, link, meta, form, base, area").forEach((el) => el.remove());
  doc.querySelectorAll("*").forEach((el) => {
    for (const at of [...el.attributes]) {
      if (at.name.startsWith("on") || (/^(href|src)$/.test(at.name) && /^\s*javascript:/i.test(at.value))) {
        el.removeAttribute(at.name);
      }
    }
  });
  return doc.body.firstElementChild?.innerHTML ?? "";
}

// ---------- Contraste WCAG 2.1 (≥ 4,5:1) para formas com fundo sólido ----------

const TOKENS_PALETA: Record<string, { cssVar: string; fallback: string }> = {
  "1": { cssVar: "--t-red", fallback: "#d58189" },
  "2": { cssVar: "--t-orange", fallback: "#e3a089" },
  "3": { cssVar: "--t-yellow", fallback: "#ebcb8b" },
  "4": { cssVar: "--t-green", fallback: "#a3be8c" },
  "5": { cssVar: "--t-blue", fallback: "#88c0d0" },
  "6": { cssVar: "--t-purple", fallback: "#c2a3c0" },
};

function parsearRgb(valor: string): [number, number, number] | null {
  const limpo = valor.trim();
  const mHex = limpo.match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (mHex) {
    const raw = mHex[1];
    const full = raw.length === 3 ? raw.split("").map((c) => c + c).join("") : raw;
    return [
      parseInt(full.slice(0, 2), 16),
      parseInt(full.slice(2, 4), 16),
      parseInt(full.slice(4, 6), 16),
    ];
  }
  const mRgb = limpo.match(/^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/i);
  if (mRgb) {
    return [Number(mRgb[1]), Number(mRgb[2]), Number(mRgb[3])];
  }
  return null;
}

function resolverCorComputada(exprCss: string): [number, number, number] | null {
  const direto = parsearRgb(exprCss);
  if (direto) return direto;
  if (typeof document === "undefined") return null;

  // Tenta ler diretamente da variável CSS no :root quando possível
  const mVar = exprCss.match(/^var\(\s*(--[^,)]+)/);
  if (mVar) {
    const computado = getComputedStyle(document.documentElement).getPropertyValue(mVar[1]).trim();
    const rgb = parsearRgb(computado);
    if (rgb) return rgb;
  }

  // Fallback para color-mix() ou expressões CSS compostas via canvas/DOM
  try {
    const el = document.createElement("span");
    el.style.color = exprCss;
    el.style.position = "fixed";
    el.style.visibility = "hidden";
    el.style.pointerEvents = "none";
    document.body.appendChild(el);
    const comp = getComputedStyle(el).color;
    el.remove();
    return parsearRgb(comp);
  } catch {
    return null;
  }
}

function luminanciaRelativa([r, g, b]: [number, number, number]): number {
  const lin = (c: number) => {
    const v = c / 255;
    return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

function razaoContraste(l1: number, l2: number): number {
  const maior = Math.max(l1, l2);
  const menor = Math.min(l1, l2);
  return (maior + 0.05) / (menor + 0.05);
}

const LUM_ESCURO = luminanciaRelativa([0x18, 0x1c, 0x24]); // #181c24
const LUM_CLARO = luminanciaRelativa([0xf8, 0xfa, 0xfc]);  // #f8fafc

/**
 * Escolhe `#181c24` ou `#f8fafc` garantindo contraste WCAG ≥ 4,5:1 sobre qualquer cor
 * (`#hex`, paleta `"1"`..`"6"`, ou `"--acento"` quando sem cor).
 */
export function corTextoContraste(corOuPaleta?: string): string {
  let expr = "var(--acento)";
  if (ehCorHex(corOuPaleta)) {
    expr = corOuPaleta!.trim();
  } else if (ehCorPaleta(corOuPaleta)) {
    const tok = TOKENS_PALETA[corOuPaleta!];
    expr = tok ? `var(${tok.cssVar}, ${tok.fallback})` : "var(--acento)";
  } else if (corOuPaleta?.trim()) {
    expr = corOuPaleta.trim();
  }

  const rgb = resolverCorComputada(expr);
  if (!rgb) return "#f8fafc";
  const lum = luminanciaRelativa(rgb);
  const cEscuro = razaoContraste(lum, LUM_ESCURO);
  const cClaro = razaoContraste(lum, LUM_CLARO);
  return cEscuro >= cClaro ? "#181c24" : "#f8fafc";
}

/** Alias mantido para compatibilidade com código existente. */
export function corTextoSobreHex(hex: string): string {
  return corTextoContraste(hex);
}
