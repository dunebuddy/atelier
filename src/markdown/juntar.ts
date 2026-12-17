// Diferença por linhas (Myers) e junção de três pontas: o que eu escrevi + o que foi gravado no disco por fora.

/** As linhas `de..ate` viram `novas`. */
export interface Troca { de: number; ate: number; novas: string[] }

export const linhasDe = (t: string) => t.match(/[^\n]*\n|[^\n]+$/g) ?? [];

export function diferencas(a: string[], b: string[]): Troca[] {
  let p = 0;
  while (p < a.length && p < b.length && a[p] === b[p]) p++;
  let s = 0;
  while (s < a.length - p && s < b.length - p && a[a.length - 1 - s] === b[b.length - 1 - s]) s++;
  const x = a.slice(p, a.length - s), y = b.slice(p, b.length - s);
  if (!x.length && !y.length) return [];
  const N = x.length, M = y.length, max = N + M;
  const passos: Int32Array[] = [];
  const v = new Int32Array(2 * max + 3), o = max + 1;
  let D = -1;
  for (let d = 0; d <= max && D < 0; d++) {
    if (d > 3000) return [{ de: p, ate: a.length - s, novas: y }]; // diferente demais: troca o miolo inteiro
    for (let k = -d; k <= d; k += 2) {
      let i = k === -d || (k !== d && v[o + k - 1] < v[o + k + 1]) ? v[o + k + 1] : v[o + k - 1] + 1;
      while (i < N && i - k < M && x[i] === y[i - k]) i++;
      v[o + k] = i;
      if (i >= N && i - k >= M) { D = d; break; }
    }
    passos.push(v.slice(o - d, o + d + 1));
  }
  // volta pelo caminho e junta os passos vizinhos numa troca só
  const ops: { i: number; j: number; tira: boolean }[] = [];
  let i = N, j = M;
  for (let d = D; d > 0; d--) {
    const k = i - j, ant = passos[d - 1];
    const em = (kk: number) => ant[kk + d - 1] ?? 0;
    const desce = k === -d || (k !== d && em(k - 1) < em(k + 1));
    const kk = desce ? k + 1 : k - 1;
    const pi = em(kk), pj = pi - kk;
    ops.push({ i: pi, j: pj, tira: !desce });
    i = pi;
    j = pj;
  }
  const trocas: (Troca & { fimJ: number })[] = [];
  for (const op of ops.reverse()) {
    const u = trocas[trocas.length - 1];
    if (u && u.ate === op.i + p && u.fimJ === op.j) {
      if (op.tira) u.ate++;
      else { u.novas.push(y[op.j]); u.fimJ++; }
    } else {
      trocas.push({ de: op.i + p, ate: op.i + p + (op.tira ? 1 : 0), novas: op.tira ? [] : [y[op.j]], fimJ: op.j + (op.tira ? 0 : 1) });
    }
  }
  return trocas.map(({ de, ate, novas }) => ({ de, ate, novas }));
}

/** Várias linhas trocadas uma por uma viram uma troca por linha: o conflito fica só na linha que os dois mexeram. */
export const porLinha = (ts: Troca[]) => ts.flatMap((t) =>
  t.ate - t.de === t.novas.length && t.novas.length > 1 ? t.novas.map((n, i) => ({ de: t.de + i, ate: t.de + i + 1, novas: [n] })) : [t]);

/** Um trecho em que os dois mexeram: `de..ate` (no texto juntado) ficou com o meu; `dele` é o do disco. */
export interface Conflito { de: number; ate: number; dele: string }
export interface Juncao { texto: string; conflitos: Conflito[] }

const tocam = (x: Troca, y: Troca) =>
  (x.de < y.ate && y.de < x.ate) || (x.de === x.ate && y.de === y.ate && x.de === y.de);

/**
 * Junta `meu` e `dele`, que saíram de `base`. O que só um mexeu entra; onde os dois mexeram fica o meu e vai para
 * `conflitos`. `protegida`: linha do meu texto que conta como mexida por mim mesmo sem diferença (a que estou
 * escrevendo e o auto-salvar já gravou). `quebra`: a do arquivo.
 */
export function juntar(base: string, meu: string, dele: string, protegida?: number, quebra = "\n"): Juncao {
  // uma quebra a mais no fim dos três: acrescentar depois da última linha é inserir, não mexer nela
  const b = linhasDe(base + quebra);
  const a = porLinha(diferencas(b, linhasDe(meu + quebra)));
  const c = porLinha(diferencas(b, linhasDe(dele + quebra)));

  if (protegida != null) {
    let deslocamento = 0, mexida = false;
    for (const t of a) {
      const ini = t.de + deslocamento;
      if (protegida < ini) break;
      if (protegida < ini + t.novas.length) { mexida = true; break; }
      deslocamento += t.novas.length - (t.ate - t.de);
    }
    const i = protegida - deslocamento;
    if (!mexida && i >= 0 && i < b.length) {
      a.push({ de: i, ate: i + 1, novas: [b[i]] });
      a.sort((x, y) => x.de - y.de || x.ate - y.ate);
    }
  }

  const todas = [...a.map((t) => ({ t, minha: true })), ...c.map((t) => ({ t, minha: false }))]
    .sort((x, y) => x.t.de - y.t.de || x.t.ate - y.t.ate);
  const grupos: (typeof todas)[] = [];
  for (const item of todas) {
    const g = grupos[grupos.length - 1];
    if (g?.some((o) => o.minha !== item.minha && tocam(o.t, item.t))) g.push(item);
    else grupos.push([item]);
  }

  const saida: string[] = [];
  const conflitos: Conflito[] = [];
  let pos = 0, letras = 0;
  const por = (t: string) => { saida.push(t); letras += t.length; };
  for (const g of grupos) {
    const de = Math.min(...g.map((x) => x.t.de)), ate = Math.max(...g.map((x) => x.t.ate));
    por(b.slice(pos, de).join(""));
    const versao = (minha: boolean) => {
      const trecho = b.slice(de, ate);
      for (const { t } of g.filter((x) => x.minha === minha).sort((x, y) => y.t.de - x.t.de)) trecho.splice(t.de - de, t.ate - t.de, ...t.novas);
      return trecho.join("");
    };
    const minha = g.some((x) => x.minha), dela = g.some((x) => !x.minha);
    if (!dela) por(versao(true));
    else if (!minha) por(versao(false));
    else {
      const m = versao(true), d = versao(false);
      if (m !== d) conflitos.push({ de: letras, ate: letras + m.length, dele: d });
      por(m);
    }
    pos = ate;
  }
  por(b.slice(pos).join(""));

  const inteiro = saida.join("");
  const texto = inteiro.slice(0, inteiro.length - quebra.length);
  // o conflito que vai até o fim não leva a quebra acrescentada
  return {
    texto,
    conflitos: conflitos.map((k) => k.ate <= texto.length ? k : {
      de: Math.min(k.de, texto.length), ate: texto.length, dele: k.dele.endsWith(quebra) ? k.dele.slice(0, -quebra.length) : k.dele,
    }),
  };
}

/** As mudanças que levam `de` a `para`, em posições de letra (para o editor não perder o cursor). */
export function mudancas(de: string, para: string) {
  const a = linhasDe(de), pos = [0];
  for (const l of a) pos.push(pos[pos.length - 1] + l.length);
  return diferencas(a, linhasDe(para)).map((t) => {
    let from = pos[t.de], to = pos[t.ate], insert = t.novas.join("");
    let i = 0;
    while (i < insert.length && from + i < to && de[from + i] === insert[i]) i++;
    from += i;
    insert = insert.slice(i);
    let f = 0;
    while (f < insert.length && to - f > from && de[to - 1 - f] === insert[insert.length - 1 - f]) f++;
    return { from, to: to - f, insert: insert.slice(0, insert.length - f) };
  });
}
