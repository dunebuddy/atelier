// A árvore de um dado: que linhas aparecem, o caminho de cada nó (na escrita do jq), tipo, tamanho e a busca.
// Nada aqui mexe no dado: o que está aberto é guardado à parte, e só o que está aberto vira linha.

export type Chave = string | number | null;

export interface No {
  pai: No | null;
  chave: Chave;
  /** o que está no dado; num texto com JSON aberto, o JSON já lido */
  valor: unknown;
  nivel: number;
  /** o valor no dado é um texto, aberto como JSON */
  deTexto?: boolean;
}

/** Abertos por padrão os nós acima de `nivel` (a raiz é o 0); `trocados` são os que contrariam o padrão. */
export interface Abertura { nivel: number; trocados: Set<object> }

/** Textos que a pessoa abriu como JSON: de cada objeto ou lista, a chave e o que o texto dela diz. */
export type Dentro = Map<object, Map<Chave, unknown>>;

export const ehRamo = (v: unknown): v is object => typeof v === "object" && v !== null;
export const aberto = (a: Abertura, v: object, nivel: number) => (nivel < a.nivel) !== a.trocados.has(v);

/** Abre ou fecha um nó, mudando `trocados`. */
export function definir(a: Abertura, v: object, nivel: number, abrir: boolean) {
  if (abrir === nivel < a.nivel) a.trocados.delete(v);
  else a.trocados.add(v);
}

export function tamanhoDe(v: object) {
  return Array.isArray(v) ? v.length : Object.keys(v).length;
}

/** "lista · 12", "objeto · 5 campos". */
export function rotulo(v: object) {
  const n = tamanhoDe(v);
  return Array.isArray(v) ? `lista · ${n}` : `objeto · ${n} ${n === 1 ? "campo" : "campos"}`;
}

export function tipoDe(v: unknown): "texto" | "numero" | "logico" | "nulo" | "objeto" | "lista" {
  if (v === null || v === undefined) return "nulo";
  if (Array.isArray(v)) return "lista";
  const t = typeof v;
  return t === "string" ? "texto" : t === "number" || t === "bigint" ? "numero" : t === "boolean" ? "logico" : "objeto";
}

/** O texto é um objeto ou uma lista em JSON? Devolve o que ele diz. */
export function jsonNoTexto(s: string): object | null {
  if (!/^\s*[[{]/.test(s) || !/[\]}]\s*$/.test(s)) return null;
  try {
    const v = JSON.parse(s);
    return ehRamo(v) ? v : null;
  } catch {
    return null;
  }
}

/** Os filhos de um objeto ou lista, na ordem do dado. */
function filhos(no: No, dentro: Dentro): No[] {
  const v = no.valor as object;
  const abertos = dentro.get(v);
  const nivel = no.nivel + 1;
  const um = (chave: string | number, valor: unknown): No => (abertos?.has(chave) ? { pai: no, chave, valor: abertos.get(chave), nivel, deTexto: true } : { pai: no, chave, valor, nivel });
  return Array.isArray(v) ? v.map((x, i) => um(i, x)) : Object.keys(v).map((k) => um(k, (v as Record<string, unknown>)[k]));
}

/** O nó já está entre os de cima dele (um YAML pode apontar para si mesmo). */
export function circular(no: No) {
  if (!ehRamo(no.valor)) return false;
  for (let p = no.pai; p; p = p.pai) if (p.valor === no.valor) return true;
  return false;
}

export const raizDe = (valor: unknown): No => ({ pai: null, chave: null, valor, nivel: 0 });

/** As linhas à vista, de cima para baixo. */
export function linhas(valor: unknown, a: Abertura, dentro: Dentro = new Map()): No[] {
  const saida: No[] = [];
  const pilha: No[] = [raizDe(valor)];
  while (pilha.length) {
    const no = pilha.pop()!;
    saida.push(no);
    const v = no.valor;
    if (!ehRamo(v) || !aberto(a, v, no.nivel) || circular(no)) continue;
    const f = filhos(no, dentro);
    for (let i = f.length - 1; i >= 0; i--) pilha.push(f[i]);
  }
  return saida;
}

const simples = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** O caminho do nó como o jq escreve: `.a.b[3]`, `.["com espaço"]`, `.a | fromjson | .b`. */
export function caminho(no: No): string {
  const cadeia: No[] = [];
  for (let n: No | null = no; n; n = n.pai) cadeia.push(n);
  cadeia.reverse();
  let s = "";
  /** o que já ficou para trás de um `fromjson` */
  let antes = "";
  for (const n of cadeia) {
    if (typeof n.chave === "number") s += s ? `[${n.chave}]` : `.[${n.chave}]`;
    else if (n.chave != null) s += simples.test(n.chave) ? `.${n.chave}` : `${s ? "" : "."}[${JSON.stringify(n.chave)}]`;
    if (n.deTexto && n !== cadeia[cadeia.length - 1]) {
      antes += `${s || "."} | fromjson | `;
      s = "";
    }
  }
  return antes + (s || ".");
}

/** O valor como texto para copiar: o texto cru, o resto em JSON recuado. */
export function paraCopiar(v: unknown): string {
  if (typeof v === "string") return v;
  try {
    return JSON.stringify(v, null, 2) ?? "null";
  } catch {
    return "(este valor aponta para si mesmo e não cabe em JSON)";
  }
}

export const LIMITE_DE_ACHADOS = 5000;

/** Procura em chaves e valores (sem ligar para maiúsculas), na ordem em que aparecem. */
export function buscar(valor: unknown, termo: string, dentro: Dentro = new Map(), limite = LIMITE_DE_ACHADOS): { achados: No[]; mais: boolean } {
  const t = termo.toLowerCase();
  const achados: No[] = [];
  if (!t) return { achados, mais: false };
  const pilha: No[] = [raizDe(valor)];
  while (pilha.length) {
    const no = pilha.pop()!;
    const v = no.valor;
    const naChave = typeof no.chave === "string" && no.chave.toLowerCase().includes(t);
    const noValor = !ehRamo(v) && String(v).toLowerCase().includes(t);
    if (naChave || noValor) {
      if (achados.length === limite) return { achados, mais: true };
      achados.push(no);
    }
    if (ehRamo(v) && !circular(no)) {
      const f = filhos(no, dentro);
      for (let i = f.length - 1; i >= 0; i--) pilha.push(f[i]);
    }
  }
  return { achados, mais: false };
}

/** Abre todos os ramos que levam aos achados. */
export function abrirAte(a: Abertura, achados: No[]) {
  for (const no of achados) for (let p = no.pai; p; p = p.pai) definir(a, p.valor as object, p.nivel, true);
}

/** Onde o nó está nas linhas à vista (os objetos das linhas são refeitos a cada abertura: compara pelo lugar). */
export function indiceDe(vistas: No[], no: No): number {
  return vistas.findIndex((x) => x.chave === no.chave && x.pai?.valor === no.pai?.valor);
}
