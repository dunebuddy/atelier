// O texto em linhas, para o visualizador de texto: linhas muito compridas (ou a quebra ligada) viram vários pedaços, e
// cada pedaço é uma linha de altura fixa na lista.

export function partir(texto: string): string[] {
  const l = texto.split(/\r\n|\n|\r/);
  if (l.length > 1 && !l[l.length - 1]) l.pop();
  return l;
}

export interface Pedaco {
  /** índice da linha no texto (0 é a primeira) */
  linha: number;
  inicio: number;
  fim: number;
}

/** Corta as linhas com mais de `colunas` caracteres, de preferência num espaço. */
export function pedacos(linhas: string[], colunas: number): Pedaco[] {
  const saida: Pedaco[] = [];
  const max = Math.max(1, Math.floor(colunas));
  for (let linha = 0; linha < linhas.length; linha++) {
    const t = linhas[linha];
    let inicio = 0;
    do {
      let fim = Math.min(t.length, inicio + max);
      if (fim < t.length) {
        const espaco = t.lastIndexOf(" ", fim - 1);
        if (espaco > inicio + max / 3) fim = espaco + 1;
      }
      saida.push({ linha, inicio, fim });
      inicio = fim;
    } while (inicio < t.length);
  }
  return saida;
}

export interface NoTexto { linha: number; coluna: number }

export function acharNoTexto(linhas: string[], termo: string, limite = 5000): { achados: NoTexto[]; mais: boolean } {
  const t = termo.toLowerCase();
  const achados: NoTexto[] = [];
  if (!t) return { achados, mais: false };
  for (let linha = 0; linha < linhas.length; linha++) {
    const l = linhas[linha].toLowerCase();
    for (let c = l.indexOf(t); c >= 0; c = l.indexOf(t, c + t.length)) {
      if (achados.length === limite) return { achados, mais: true };
      achados.push({ linha, coluna: c });
    }
  }
  return { achados, mais: false };
}

/** O pedaço em que cai a posição (os pedaços vêm em ordem). */
export function pedacoDe(p: Pedaco[], n: NoTexto): number {
  let a = 0, b = p.length - 1;
  while (a < b) {
    const m = (a + b + 1) >> 1;
    if (p[m].linha < n.linha || (p[m].linha === n.linha && p[m].inicio <= n.coluna)) a = m;
    else b = m - 1;
  }
  return a;
}
