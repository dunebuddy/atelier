// Texto grande colado na conversa: em vez de entrar na caixa (onde trava a tela e explode o prompt),
// vira um arquivo anexo na pasta da conversa com extensão escolhida pelo conteúdo.
import { pareceYaml } from "./dados/detectar";

/**
 * Limites a partir dos quais um texto colado vira arquivo anexo em vez de entrar na caixa da conversa.
 * - 16.000 caracteres (~16 KB): acima de um e-mail ou trecho médio de código, e bem abaixo do ponto em que
 *   o <textarea> com auto-altura e o rascunho no localStorage começam a travar.
 * - 300 linhas: mesmo com linhas curtas (logs, JSON identado), 300+ linhas já pesam no layout e na leitura.
 */
export const LIMITE_CARACTERES_COLAR = 16_000;
export const LIMITE_LINHAS_COLAR = 300;

/** Limite de segurança para envio ao núcleo (mesmo teto do visualizador de dados). */
export const TAMANHO_MAXIMO_COLADO = 100 * 1024 * 1024;

/** Acima disto, evita JSON.parse completo na thread da tela e usa conferência rápida de formato. */
const LIMITE_PARSE_SINCRONO = 10 * 1024 * 1024;

export type ExtensaoColada = "har" | "json" | "jsonl" | "yaml" | "txt";

/** Conta as linhas do texto sem alocar array (mesma convenção do visualizador de texto: ignora quebra final solitária). */
export function contarLinhas(texto: string): number {
  if (!texto) return 0;
  let fim = texto.length;
  if (texto.endsWith("\r\n")) fim -= 2;
  else if (texto.endsWith("\n") || texto.endsWith("\r")) fim -= 1;
  let n = 1;
  for (let i = 0; i < fim; i++) {
    const c = texto.charCodeAt(i);
    if (c === 10) n++;
    else if (c === 13) {
      n++;
      if (i + 1 < fim && texto.charCodeAt(i + 1) === 10) i++;
    }
  }
  return n;
}

/** O texto colado deve virar arquivo anexo? Checagem rápida O(1) por tamanho e sem split por linhas. */
export function ehTextoGrande(texto: string): boolean {
  if (!texto) return false;
  if (texto.length >= LIMITE_CARACTERES_COLAR) return true;
  let linhas = 1;
  let fim = texto.length;
  if (texto.endsWith("\r\n")) fim -= 2;
  else if (texto.endsWith("\n") || texto.endsWith("\r")) fim -= 1;
  for (let i = 0; i < fim; i++) {
    const c = texto.charCodeAt(i);
    if (c === 10) {
      if (++linhas >= LIMITE_LINHAS_COLAR) return true;
    } else if (c === 13) {
      if (++linhas >= LIMITE_LINHAS_COLAR) return true;
      if (i + 1 < fim && texto.charCodeAt(i + 1) === 10) i++;
    }
  }
  return false;
}

function pareceHarObjeto(v: unknown): boolean {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return false;
  const log = (v as Record<string, unknown>).log;
  if (typeof log !== "object" || log === null || Array.isArray(log)) return false;
  const l = log as Record<string, unknown>;
  return Array.isArray(l.entries);
}

/** Primeiras N linhas não vazias sem dar split no texto inteiro. */
function primeirasLinhas(texto: string, maxLinhas: number, maxChars: number): string[] {
  const amostra = texto.slice(0, maxChars);
  const res: string[] = [];
  let ini = 0;
  while (ini < amostra.length && res.length < maxLinhas) {
    let fim = amostra.indexOf("\n", ini);
    if (fim === -1) fim = amostra.length;
    const linha = amostra.slice(ini, fim).replace(/\r$/, "");
    if (linha.trim()) res.push(linha);
    ini = fim + 1;
  }
  return res;
}

function pareceJsonlAmostra(texto: string): boolean {
  const linhas = primeirasLinhas(texto, 6, 65_536);
  // se a última linha da amostra foi cortada no limite de 64 KB, desconsidera ela
  if (texto.length > 65_536 && linhas.length > 2) linhas.pop();
  if (linhas.length < 2) return false;
  return linhas.every((l) => {
    const t = l.trim();
    if (!t.startsWith("{") && !t.startsWith("[")) return false;
    try {
      const v = JSON.parse(t);
      return typeof v === "object" && v !== null;
    } catch {
      return false;
    }
  });
}

/** Escolhe a extensão mais adequada para o texto colado: `.har`, `.json`, `.jsonl`, `.yaml` ou `.txt`. */
export function extensaoDoTexto(texto: string): ExtensaoColada {
  const semBom = texto.charCodeAt(0) === 0xfeff ? texto.slice(1) : texto;
  const comeco = semBom.slice(0, 4096).trimStart();
  if (!comeco) return "txt";

  if (comeco.startsWith("{") || comeco.startsWith("[")) {
    if (semBom.length <= LIMITE_PARSE_SINCRONO) {
      try {
        const v = JSON.parse(semBom);
        if (typeof v === "object" && v !== null) {
          return pareceHarObjeto(v) ? "har" : "json";
        }
      } catch {
        // pode ser JSONL (um objeto JSON por linha)
      }
    } else {
      const fim = semBom.slice(-4096).trimEnd();
      if (comeco.startsWith("{") && fim.endsWith("}")) {
        if (/"log"\s*:\s*\{/.test(comeco) && (/"entries"\s*:\s*\[/.test(comeco) || /"version"\s*:/.test(comeco) || /"creator"\s*:/.test(comeco))) {
          return "har";
        }
        return "json";
      }
      if (comeco.startsWith("[") && fim.endsWith("]")) return "json";
    }
    if (pareceJsonlAmostra(semBom)) return "jsonl";
  }

  // amostra inicial para YAML, evitando split() em textos enormes
  const amostraYaml = semBom.length > 16_384 ? semBom.slice(0, 16_384).replace(/\n[^\n]*$/, "") : semBom;
  if (pareceYaml(amostraYaml.trim())) return "yaml";

  return "txt";
}

/** Formata o tamanho em bytes para exibição no chip (ex.: `48 KB`, `1,2 MB`). */
export function formatarTamanho(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) {
    const kb = bytes / 1024;
    return `${kb.toLocaleString("pt-BR", { maximumFractionDigits: kb < 10 ? 1 : 0 })} KB`;
  }
  const mb = bytes / (1024 * 1024);
  return `${mb.toLocaleString("pt-BR", { maximumFractionDigits: 1 })} MB`;
}

/** Formata a contagem de linhas para exibição no chip (ex.: `12.400 linhas`). */
export function formatarLinhas(linhas: number): string {
  return `${linhas.toLocaleString("pt-BR")} ${linhas === 1 ? "linha" : "linhas"}`;
}
