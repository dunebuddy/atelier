// Motor de diff do atelier: consolidação de múltiplas edições no mesmo arquivo, contagem líquida (+N -M),
// números de linha, realce intra-linha, recolhimento de trechos iguais e pareamento lado a lado.

export type LinhaDiff = { tipo: "+" | "-" | " " | "…"; texto: string };

export interface EdicaoDiff {
  antes?: string | null;
  depois: string;
  incerto?: boolean;
}

export interface VersaoDiff {
  rotulo: string;
  texto: string | null;
}

export interface DiffConsolidado {
  /** true quando reconstruímos uma única linha do tempo (antes → depois) */
  consolidado: boolean;
  /** aviso discreto quando não deu para reconstruir o arquivo inteiro */
  aviso?: string;
  /** par consolidado (v0 → vN) quando consolidado === true */
  antes: string | null;
  depois: string;
  /** cadeia [v0, v1, ..., vN] para o seletor de versões quando consolidado && edicoes.length > 1 */
  versoes: VersaoDiff[];
  /** trechos disponíveis (já fundindo os encadeáveis) quando consolidado === false */
  trechos: { antes: string | null; depois: string; incerto?: boolean }[];
  mais: number;
  menos: number;
}

export interface TrechoIntra {
  texto: string;
  mudou: boolean;
}

export interface LinhaCompleta {
  tipo: " " | "-" | "+";
  texto: string;
  numAntes: number | null;
  numDepois: number | null;
  /** índice do bloco de mudança (0..blocos.length-1), ou null se for contexto */
  bloco: number | null;
  /** realce intra-linha quando pareada com a contraparte */
  partes?: TrechoIntra[];
}

export interface BlocoMudanca {
  indice: number;
  linhaInicio: number;
  linhaFim: number;
}

export interface DiffCompleto {
  linhas: LinhaCompleta[];
  blocos: BlocoMudanca[];
  mais: number;
  menos: number;
  /** true quando ambos estão vazios (ex.: arquivo binário ou grande demais) */
  vazio: boolean;
}

export interface ParLadoALado {
  esq: LinhaCompleta | null;
  dir: LinhaCompleta | null;
  bloco: number | null;
}

export type SegmentoDiff =
  | { tipo: "linhas"; inicio: number; fim: number }
  | { tipo: "oculto"; inicio: number; fim: number; quantidade: number };

/** Divide texto em linhas, normalizando CRLF e ignorando a quebra final solitária para contagem fiel. */
export function dividirLinhas(texto: string): string[] {
  if (!texto) return [];
  const norm = texto.includes("\r") ? texto.replace(/\r\n/g, "\n").replace(/\r/g, "\n") : texto;
  const semFim = norm.endsWith("\n") ? norm.slice(0, -1) : norm;
  return semFim.split("\n");
}

function normalizarQuebras(s: string): string {
  return s.includes("\r") ? s.replace(/\r\n/g, "\n").replace(/\r/g, "\n") : s;
}

function igualFim(a: string, b: string): boolean {
  return normalizarQuebras(a).trimEnd() === normalizarQuebras(b).trimEnd();
}

function comFimDe(novo: string, modelo: string): string {
  const m = normalizarQuebras(modelo);
  const fim = m.slice(m.trimEnd().length);
  return normalizarQuebras(novo).trimEnd() + fim;
}

function contarOcorrencias(texto: string, trecho: string): number {
  if (!trecho) return 0;
  let n = 0;
  let pos = 0;
  while (true) {
    const i = texto.indexOf(trecho, pos);
    if (i === -1) return n;
    n++;
    if (n > 1) return n;
    pos = i + trecho.length;
  }
}

function substituirUnico(base: string, alvo: string, por: string): string | null {
  const b = normalizarQuebras(base);
  const a = normalizarQuebras(alvo);
  const p = normalizarQuebras(por);
  if (igualFim(b, a)) return comFimDe(p, b);
  if (!a) return null;
  if (contarOcorrencias(b, a) === 1) return b.replace(a, () => p);
  const aTrim = a.trimEnd();
  if (aTrim && aTrim !== a && contarOcorrencias(b, aTrim) === 1) {
    const pTrim = p.trimEnd();
    return b.replace(aTrim, () => pTrim);
  }
  return null;
}

/** Tenta aplicar uma sequência de edições para frente a partir da primeira. */
function tentarParaFrente(edicoes: EdicaoDiff[]): (string | null)[] | null {
  if (!edicoes.length) return [];
  const primeiro = edicoes[0];
  const v0 = primeiro.antes ?? null;
  let estado = normalizarQuebras(primeiro.depois);
  const cadeia: (string | null)[] = [v0 === null ? null : normalizarQuebras(v0), estado];
  for (let k = 1; k < edicoes.length; k++) {
    const e = edicoes[k];
    if (e.antes == null) {
      // recriação ou reescrita inteira do arquivo
      estado = normalizarQuebras(e.depois);
      cadeia.push(estado);
      continue;
    }
    const proximo = substituirUnico(estado, e.antes, e.depois);
    if (proximo === null) return null;
    estado = proximo;
    cadeia.push(estado);
  }
  return cadeia;
}

/** Tenta reconstruir de trás para frente a partir do conteúdo atual do arquivo no disco. */
function tentarDeTrasParaFrente(edicoes: EdicaoDiff[], atual: string): (string | null)[] | null {
  if (!edicoes.length) return [];
  let estado: string | null = normalizarQuebras(atual);
  const rev: (string | null)[] = [estado];
  for (let k = edicoes.length - 1; k >= 0; k--) {
    const e = edicoes[k];
    if (estado === null) return null;
    if (e.antes == null) {
      if (igualFim(estado, e.depois)) {
        estado = null;
        rev.push(null);
        continue;
      }
      return null;
    }
    const anterior = substituirUnico(estado, e.depois, e.antes);
    if (anterior === null) return null;
    estado = anterior;
    rev.push(estado);
  }
  return rev.reverse();
}

function rotularVersoes(cadeia: (string | null)[]): VersaoDiff[] {
  const n = cadeia.length - 1;
  return cadeia.map((texto, i) => ({
    rotulo: i === 0 ? "Antes (v0)" : i === n ? `Atual (v${n})` : `Edição ${i} (v${i})`,
    texto,
  }));
}

/** Funde edições consecutivas que conseguem se encadear, preservando ordem para o fallback parcial. */
function fundirConsecutivas(edicoes: EdicaoDiff[]): { antes: string | null; depois: string; incerto?: boolean }[] {
  const grupos: { antes: string | null; depois: string; incerto?: boolean }[] = [];
  for (const e of edicoes) {
    const ultimo = grupos[grupos.length - 1];
    if (ultimo && e.antes != null) {
      const aplicado = substituirUnico(ultimo.depois, e.antes, e.depois);
      if (aplicado !== null) {
        ultimo.depois = aplicado;
        ultimo.incerto = Boolean(ultimo.incerto || e.incerto);
        continue;
      }
    }
    grupos.push({ antes: e.antes ?? null, depois: e.depois, incerto: e.incerto });
  }
  return grupos;
}

/**
 * Consolida uma lista de edições sequenciais no mesmo arquivo em uma vista única (antes → depois),
 * com cadeia de versões intermediárias e contagem líquida real (+N −M).
 */
export function consolidarEdicoes(edicoes: EdicaoDiff[], atual?: string | null): DiffConsolidado {
  if (!edicoes.length) {
    return { consolidado: true, antes: "", depois: "", versoes: [], trechos: [], mais: 0, menos: 0 };
  }

  // 1) Se temos o conteúdo atual no disco, tentar de trás para frente primeiro: dá o arquivo inteiro com linhas reais.
  if (typeof atual === "string") {
    const cadeia = tentarDeTrasParaFrente(edicoes, atual);
    if (cadeia) {
      const antes = cadeia[0];
      const depois = cadeia[cadeia.length - 1] ?? "";
      const c = contarLinhasDiff(antes, depois);
      return {
        consolidado: true,
        antes,
        depois,
        versoes: edicoes.length > 1 ? rotularVersoes(cadeia) : [],
        trechos: [{ antes, depois }],
        mais: c.mais,
        menos: c.menos,
      };
    }
  }

  // 2) Tentar aplicar para frente (cobre arquivo criado do zero + edições, ou edições sobre o mesmo trecho).
  const frente = tentarParaFrente(edicoes);
  if (frente) {
    const antes = frente[0];
    const depois = frente[frente.length - 1] ?? "";
    const c = contarLinhasDiff(antes, depois);
    return {
      consolidado: true,
      antes,
      depois,
      versoes: edicoes.length > 1 ? rotularVersoes(frente) : [],
      trechos: [{ antes, depois }],
      mais: c.mais,
      menos: c.menos,
    };
  }

  // 3) Fallback elegante: não deu para reconstruir o arquivo inteiro (mudou fora da tarefa ou edição parcial/truncada).
  const trechos = fundirConsecutivas(edicoes);
  let mais = 0;
  let menos = 0;
  for (const t of trechos) {
    const c = contarLinhasDiff(t.antes, t.depois);
    mais += c.mais;
    menos += c.menos;
  }
  const teveIncerto = edicoes.some((e) => e.incerto);
  const aviso = teveIncerto
    ? "Uma edição de terminal foi parcial ou o arquivo mudou fora da tarefa — mostrando os trechos registrados."
    : "O arquivo mudou fora da tarefa ou tem edições em trechos separados sem o arquivo completo — mostrando os trechos registrados.";
  return {
    consolidado: false,
    aviso,
    antes: null,
    depois: "",
    versoes: [],
    trechos,
    mais,
    menos,
  };
}

/** Realce intra-linha entre duas linhas pareadas (uma removida e uma adicionada). */
export function realceIntraLinha(a: string, b: string): [TrechoIntra[], TrechoIntra[]] | null {
  if (a === b) return null;
  if (!a || !b) return null;

  const re = /[\p{L}\p{N}_]+|\s+|[^\p{L}\p{N}_\s]/gu;
  const ta = a.match(re) ?? [];
  const tb = b.match(re) ?? [];
  if (!ta.length || !tb.length) return null;

  // Tira prefixo e sufixo de tokens iguais
  let ini = 0;
  while (ini < ta.length && ini < tb.length && ta[ini] === tb[ini]) ini++;
  let fa = ta.length;
  let fb = tb.length;
  while (fa > ini && fb > ini && ta[fa - 1] === tb[fb - 1]) {
    fa--;
    fb--;
  }

  const ma = ta.slice(ini, fa);
  const mb = tb.slice(ini, fb);

  const pa: TrechoIntra[] = [];
  const pb: TrechoIntra[] = [];
  const empurrar = (lista: TrechoIntra[], texto: string, mudou: boolean) => {
    if (!texto) return;
    const ultimo = lista[lista.length - 1];
    if (ultimo && ultimo.mudou === mudou) ultimo.texto += texto;
    else lista.push({ texto, mudou });
  };

  let comuns = 0;
  for (let i = 0; i < ini; i++) {
    empurrar(pa, ta[i], false);
    empurrar(pb, tb[i], false);
    comuns += ta[i].length;
  }

  if (ma.length * mb.length <= 40_000 && ma.length > 0 && mb.length > 0) {
    const n = ma.length;
    const m = mb.length;
    const t = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) {
        t[i][j] = ma[i] === mb[j] ? t[i + 1][j + 1] + 1 : Math.max(t[i + 1][j], t[i][j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (ma[i] === mb[j]) {
        empurrar(pa, ma[i], false);
        empurrar(pb, mb[j], false);
        comuns += ma[i].length;
        i++;
        j++;
      } else if (t[i + 1][j] >= t[i][j + 1]) {
        empurrar(pa, ma[i++], true);
      } else {
        empurrar(pb, mb[j++], true);
      }
    }
    while (i < n) empurrar(pa, ma[i++], true);
    while (j < m) empurrar(pb, mb[j++], true);
  } else {
    for (const x of ma) empurrar(pa, x, true);
    for (const x of mb) empurrar(pb, x, true);
  }

  for (let i = fa; i < ta.length; i++) {
    empurrar(pa, ta[i], false);
    empurrar(pb, ta[i], false);
    comuns += ta[i].length;
  }

  // Se as linhas são quase totalmente diferentes (<20% em comum), não poluir com marcação na linha inteira
  const maxLen = Math.max(a.length, b.length);
  if (maxLen > 0 && comuns / maxLen < 0.2) return null;

  return [pa, pb];
}

/**
 * Conta apenas linhas adicionadas (`mais`) e removidas (`menos`) sem montar `LinhaCompleta[]`,
 * blocos de mudança nem realce intra-linha, usando O(min(n, m)) de memória.
 * Ideal para cartões de ferramenta recolhidos e resumos `+N −M`.
 */
export function contarLinhasDiff(antes: string | null | undefined, depois: string): { mais: number; menos: number } {
  if ((antes == null || antes === "") && !depois) {
    return { mais: 0, menos: 0 };
  }
  const b = dividirLinhas(depois);
  if (antes == null) {
    return { mais: b.length, menos: 0 };
  }
  const a = dividirLinhas(antes);

  let ini = 0;
  while (ini < a.length && ini < b.length && a[ini] === b[ini]) ini++;
  let fa = a.length;
  let fb = b.length;
  while (fa > ini && fb > ini && a[fa - 1] === b[fb - 1]) {
    fa--;
    fb--;
  }

  const n = fa - ini;
  const m = fb - ini;
  if (n === 0 || m === 0 || n * m > 4_000_000) {
    return { mais: m, menos: n };
  }

  // Usa o menor lado como largura da linha DP para manter a memória em O(min(n, m))
  let seq1 = a;
  let ini1 = ini;
  let n1 = n;
  let seq2 = b;
  let ini2 = ini;
  let n2 = m;
  if (n2 > n1) {
    seq1 = b;
    ini1 = ini;
    n1 = m;
    seq2 = a;
    ini2 = ini;
    n2 = n;
  }

  let prev = new Uint32Array(n2 + 1);
  let curr = new Uint32Array(n2 + 1);
  for (let i = n1 - 1; i >= 0; i--) {
    const linha1 = seq1[ini1 + i];
    curr[n2] = 0;
    for (let j = n2 - 1; j >= 0; j--) {
      if (linha1 === seq2[ini2 + j]) {
        curr[j] = prev[j + 1] + 1;
      } else {
        const baixo = prev[j];
        const dir = curr[j + 1];
        curr[j] = baixo >= dir ? baixo : dir;
      }
    }
    const tmp = prev;
    prev = curr;
    curr = tmp;
  }

  const lcs = prev[0];
  return { mais: m - lcs, menos: n - lcs };
}

/** Calcula o diff completo por linha com números de linha, blocos de mudança e realce intra-linha. */
export function calcularDiffCompleto(antes: string | null | undefined, depois: string): DiffCompleto {
  if ((antes == null || antes === "") && !depois) {
    return { linhas: [], blocos: [], mais: 0, menos: 0, vazio: true };
  }

  const b = dividirLinhas(depois);
  if (antes == null) {
    const linhas: LinhaCompleta[] = b.map((texto, idx) => ({
      tipo: "+",
      texto,
      numAntes: null,
      numDepois: idx + 1,
      bloco: b.length ? 0 : null,
    }));
    const blocos: BlocoMudanca[] = b.length ? [{ indice: 0, linhaInicio: 0, linhaFim: b.length }] : [];
    return { linhas, blocos, mais: b.length, menos: 0, vazio: false };
  }

  const a = dividirLinhas(antes);

  let ini = 0;
  while (ini < a.length && ini < b.length && a[ini] === b[ini]) ini++;
  let fa = a.length;
  let fb = b.length;
  while (fa > ini && fb > ini && a[fa - 1] === b[fb - 1]) {
    fa--;
    fb--;
  }

  const ma = a.slice(ini, fa);
  const mb = b.slice(ini, fb);

  const cru: { tipo: " " | "-" | "+"; texto: string }[] = [];
  for (let i = 0; i < ini; i++) cru.push({ tipo: " ", texto: a[i] });

  if (ma.length * mb.length > 4_000_000) {
    for (const texto of ma) cru.push({ tipo: "-", texto });
    for (const texto of mb) cru.push({ tipo: "+", texto });
  } else {
    const n = ma.length;
    const m = mb.length;
    const t = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) {
        t[i][j] = ma[i] === mb[j] ? t[i + 1][j + 1] + 1 : Math.max(t[i + 1][j], t[i][j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (ma[i] === mb[j]) {
        cru.push({ tipo: " ", texto: ma[i] });
        i++;
        j++;
      } else if (t[i + 1][j] >= t[i][j + 1]) {
        cru.push({ tipo: "-", texto: ma[i++] });
      } else {
        cru.push({ tipo: "+", texto: mb[j++] });
      }
    }
    while (i < n) cru.push({ tipo: "-", texto: ma[i++] });
    while (j < m) cru.push({ tipo: "+", texto: mb[j++] });
  }

  for (let i = fa; i < a.length; i++) cru.push({ tipo: " ", texto: a[i] });

  // Atribui números de linha e identifica blocos de mudança
  const linhas: LinhaCompleta[] = [];
  const blocos: BlocoMudanca[] = [];
  let nA = 1;
  let nB = 1;
  let mais = 0;
  let menos = 0;
  let blocoAtual: BlocoMudanca | null = null;

  for (let idx = 0; idx < cru.length; idx++) {
    const item = cru[idx];
    if (item.tipo === " ") {
      if (blocoAtual) {
        blocoAtual.linhaFim = idx;
        blocos.push(blocoAtual);
        blocoAtual = null;
      }
      linhas.push({ tipo: " ", texto: item.texto, numAntes: nA++, numDepois: nB++, bloco: null });
    } else {
      if (!blocoAtual) {
        blocoAtual = { indice: blocos.length, linhaInicio: idx, linhaFim: idx + 1 };
      }
      if (item.tipo === "-") {
        menos++;
        linhas.push({ tipo: "-", texto: item.texto, numAntes: nA++, numDepois: null, bloco: blocoAtual.indice });
      } else {
        mais++;
        linhas.push({ tipo: "+", texto: item.texto, numAntes: null, numDepois: nB++, bloco: blocoAtual.indice });
      }
    }
  }
  if (blocoAtual) {
    blocoAtual.linhaFim = cru.length;
    blocos.push(blocoAtual);
  }

  // Realce intra-linha nos pares (- / +) dentro de cada bloco
  for (const bl of blocos) {
    let i = bl.linhaInicio;
    while (i < bl.linhaFim) {
      const remStart = i;
      while (i < bl.linhaFim && linhas[i].tipo === "-") i++;
      const remEnd = i;
      const addStart = i;
      while (i < bl.linhaFim && linhas[i].tipo === "+") i++;
      const addEnd = i;
      const pares = Math.min(remEnd - remStart, addEnd - addStart);
      for (let p = 0; p < pares; p++) {
        const lA = linhas[remStart + p];
        const lB = linhas[addStart + p];
        const intra = realceIntraLinha(lA.texto, lB.texto);
        if (intra) {
          lA.partes = intra[0];
          lB.partes = intra[1];
        }
      }
    }
  }

  return { linhas, blocos, mais, menos, vazio: false };
}

/** Segmenta as linhas em blocos visíveis (com `contexto` linhas ao redor das mudanças) e trechos ocultos recolhíveis. */
export function segmentarLinhas(
  linhas: LinhaCompleta[],
  contexto = 3,
  expandidos?: ReadonlySet<number>,
): SegmentoDiff[] {
  if (!linhas.length) return [];
  const perto = new Uint8Array(linhas.length);
  let temMudanca = false;
  for (let k = 0; k < linhas.length; k++) {
    if (linhas[k].tipo !== " ") {
      temMudanca = true;
      const ini = Math.max(0, k - contexto);
      const fim = Math.min(linhas.length - 1, k + contexto);
      for (let d = ini; d <= fim; d++) perto[d] = 1;
    }
  }
  if (!temMudanca) {
    return [{ tipo: "linhas", inicio: 0, fim: linhas.length }];
  }

  const segs: SegmentoDiff[] = [];
  let i = 0;
  while (i < linhas.length) {
    if (perto[i]) {
      const ini = i;
      while (i < linhas.length && perto[i]) i++;
      const ultimo = segs[segs.length - 1];
      if (ultimo && ultimo.tipo === "linhas" && ultimo.fim === ini) ultimo.fim = i;
      else segs.push({ tipo: "linhas", inicio: ini, fim: i });
    } else {
      const ini = i;
      while (i < linhas.length && !perto[i]) i++;
      const qtd = i - ini;
      // 1 ou 2 linhas ocultas não justificam botão de expandir
      if (qtd <= 2 || expandidos?.has(ini)) {
        const ultimo = segs[segs.length - 1];
        if (ultimo && ultimo.tipo === "linhas" && ultimo.fim === ini) ultimo.fim = i;
        else segs.push({ tipo: "linhas", inicio: ini, fim: i });
      } else {
        segs.push({ tipo: "oculto", inicio: ini, fim: i, quantidade: qtd });
      }
    }
  }
  return segs;
}

/** Pareia um trecho contínuo de linhas para exibição lado a lado (antes à esquerda, depois à direita). */
export function parearLadoALado(linhas: LinhaCompleta[]): ParLadoALado[] {
  const pares: ParLadoALado[] = [];
  let i = 0;
  while (i < linhas.length) {
    const l = linhas[i];
    if (l.tipo === " ") {
      pares.push({ esq: l, dir: l, bloco: null });
      i++;
      continue;
    }
    const rem: LinhaCompleta[] = [];
    const add: LinhaCompleta[] = [];
    const bloco = l.bloco;
    while (i < linhas.length && linhas[i].tipo === "-") rem.push(linhas[i++]);
    while (i < linhas.length && linhas[i].tipo === "+") add.push(linhas[i++]);
    const total = Math.max(rem.length, add.length);
    for (let k = 0; k < total; k++) {
      pares.push({ esq: rem[k] ?? null, dir: add[k] ?? null, bloco });
    }
  }
  return pares;
}

/** Compatibilidade: diff compacto por linha com contexto de 3 linhas. */
export function diffLinhas(antes: string | null | undefined, depois: string): LinhaDiff[] {
  const d = calcularDiffCompleto(antes, depois);
  if (d.vazio) return [];
  const segs = segmentarLinhas(d.linhas, 3);
  const r: LinhaDiff[] = [];
  for (const s of segs) {
    if (s.tipo === "oculto") r.push({ tipo: "…", texto: "" });
    else for (let i = s.inicio; i < s.fim; i++) r.push({ tipo: d.linhas[i].tipo, texto: d.linhas[i].texto });
  }
  return r;
}

export function contar(l: LinhaDiff[]) {
  let mais = 0;
  let menos = 0;
  for (const x of l) {
    if (x.tipo === "+") mais++;
    else if (x.tipo === "-") menos++;
  }
  return { mais, menos };
}
