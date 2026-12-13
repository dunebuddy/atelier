// Comentários no PDF: o pdf.js põe por cima de cada página uma camada de texto (transparente, selecionável). Aqui,
// achar o trecho selecionado no texto da página (com um pouco de texto em volta, como o comentar.js do HTML e do
// Markdown) e grifar os comentários nessa camada. O arquivo de comentários é o mesmo (`x.pdf.comentarios.json`).

export const CONTEXTO = 40;

export interface Grifavel {
  id: number | string;
  trecho: string;
  antes?: string;
  depois?: string;
  resolvido?: boolean | object | null;
  /** o texto do comentário: aparece ao passar o mouse no grifo */
  comentario?: string;
}

interface Textos { l: { n: Text; i: number }[]; texto: string }

/** Os textos da camada, em ordem, com a posição de cada um no texto inteiro da página. */
export function textosDe(raiz: HTMLElement): Textos {
  const w = document.createTreeWalker(raiz, NodeFilter.SHOW_TEXT);
  const l: Textos["l"] = [];
  const partes: string[] = [];
  let i = 0;
  let n: Node | null;
  while ((n = w.nextNode())) {
    const t = n as Text;
    l.push({ n: t, i });
    partes.push(t.nodeValue ?? "");
    i += (t.nodeValue ?? "").length;
  }
  return { l, texto: partes.join("") };
}

/** A posição no texto da página de um ponto da seleção. */
export function posicao(T: Textos, no: Node, off: number): number {
  if (no.nodeType === 3) {
    const e = T.l.find((x) => x.n === no);
    if (e) return e.i + off;
  }
  const r = document.createRange();
  r.setStart(no, off);
  r.collapse(true);
  for (const e of T.l) if (r.comparePoint(e.n, 0) >= 0) return e.i;
  return T.texto.length;
}

/** Onde o trecho está no texto (o que tem o texto em volta mais parecido), ou -1. */
export function acharTrecho(texto: string, c: Grifavel): number {
  let melhor = -1, nota = -1, i = texto.indexOf(c.trecho);
  const a = c.antes ?? "", d = c.depois ?? "";
  while (i >= 0) {
    let n = 0;
    for (let k = 1; k <= a.length && texto[i - k] === a[a.length - k]; k++) n++;
    for (let m = 0; m < d.length && texto[i + c.trecho.length + m] === d[m]; m++) n++;
    if (n > nota) { nota = n; melhor = i; }
    i = texto.indexOf(c.trecho, i + 1);
  }
  return melhor;
}

/** Embrulha o trecho em <mark> na camada de texto da página. */
export function grifar(raiz: HTMLElement, c: Grifavel, classe = "") {
  if (!c.trecho) return;
  const T = textosDe(raiz);
  const ini = acharTrecho(T.texto, c);
  if (ini < 0) return;
  const fim = ini + c.trecho.length;
  for (const e of T.l) {
    const tam = e.n.nodeValue?.length ?? 0;
    if (e.i + tam <= ini || e.i >= fim) continue;
    const s = Math.max(ini, e.i) - e.i, f = Math.min(fim, e.i + tam) - e.i;
    if (s >= f || !(e.n.nodeValue ?? "").slice(s, f).trim()) continue;
    let meio = e.n;
    if (f < tam) meio.splitText(f);
    if (s > 0) meio = meio.splitText(s);
    const mk = document.createElement("mark");
    mk.className = `atelier-c${c.resolvido ? " resolvido" : ""}${classe ? ` ${classe}` : ""}`;
    mk.dataset.c = String(c.id);
    if (c.comentario) mk.title = c.comentario;
    meio.parentNode!.insertBefore(mk, meio);
    mk.appendChild(meio);
  }
}

/** Tira os grifos (todos, ou só os de uma classe) da camada. */
export function limparGrifos(raiz: HTMLElement, classe?: string) {
  raiz.querySelectorAll<HTMLElement>(`mark.atelier-c${classe ? `.${classe}` : ""}`).forEach((mk) => {
    const pai = mk.parentNode;
    if (!pai) return;
    while (mk.firstChild) pai.insertBefore(mk.firstChild, mk);
    pai.removeChild(mk);
    pai.normalize();
  });
}
