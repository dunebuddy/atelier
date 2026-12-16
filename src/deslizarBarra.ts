// Abrir e fechar a barra lateral. Animar a largura refazia a tela inteira a cada quadro (com uma conversa comprida, 2
// ou 3 quadros na animação toda). Aqui a tela muda de tamanho uma vez só e o resto é deslizar o que já está desenhado:
// a barra é uma camada por cima, que se descobre ou se recolhe, e cada parte da tela vai do lugar antigo ao novo.
import { useSyncExternalStore } from "react";
import { flushSync } from "react-dom";
import { TEMPO } from "./trocaDeWorkspace";
import { guardar, ler } from "./ui";

/** a coluna de ícones, que fica quando a barra fecha */
export const TRILHO = 48;

// fora do App: mudar isto redesenha a barra, e não a tela toda
let fechada = ler("sidebarFechada", false);
const ouvintes = new Set<() => void>();
const mudar = (f: boolean) => flushSync(() => { fechada = f; ouvintes.forEach((x) => x()); });
export const useBarraFechada = () => useSyncExternalStore((f) => { ouvintes.add(f); return () => ouvintes.delete(f); }, () => fechada);

/** para onde ela está indo (no meio da animação, `fechada` ainda pode ser o estado de antes) */
let alvo = fechada;
let terminar: (() => void) | null = null;

/** as partes da tela que podem andar: de fora para dentro, até um limite (o texto comprido anda inteiro) */
function partes(raiz: Element) {
  const l: { el: HTMLElement; pai: number; folha: boolean }[] = [];
  const por = (pai: Element, i: number) => {
    const f = [...pai.children].filter((x): x is HTMLElement => x instanceof HTMLElement && x.offsetWidth > 0);
    // texto corrido (filho em linha) não se divide: anda a caixa dele
    if (!f.length || f.length > 40 || l.length + f.length > 500 || f.some((x) => getComputedStyle(x).display === "inline")) { if (i >= 0) l[i].folha = true; return; }
    for (const el of f) l.push({ el, pai: i, folha: false });
  };
  por(raiz, -1);
  for (let i = 0; i < l.length; i++) por(l[i].el, i);
  return l;
}

export function mudarBarra(para: boolean | ((f: boolean) => boolean)) {
  const f = typeof para === "function" ? para(alvo) : para;
  if (f === alvo) return;
  // pediu de novo no meio do caminho: a de antes acaba na hora
  terminar?.();
  alvo = f;
  guardar("sidebarFechada", f);
  const barra = document.querySelector<HTMLElement>(".corpo-app > .sidebar");
  const tela = [...document.querySelectorAll<HTMLElement>(".corpo-app > .principal > .workspace")].find((x) => x.offsetWidth);
  if (!barra || !tela || matchMedia("(prefers-reduced-motion: reduce)").matches) { mudar(f); return; }

  // as janelas do painel têm o tamanho calculado: pede a conta agora, sem esperar o quadro
  const assentar = () => window.dispatchEvent(new Event("atelier:medir"));
  const l = partes(tela);
  const ler_ = () => l.map(({ el }) => { const r = el.getBoundingClientRect(); return { x: r.left, w: r.width }; });
  const antes = ler_();
  if (!f) mudar(false);
  const sobra = barra.offsetWidth - TRILHO;
  barra.style.zIndex = "3";
  // fechando, a barra continua inteira por cima da tela, que já ocupa o lugar dela
  if (f) barra.style.marginRight = `${-sobra}px`;
  assentar();
  const depois = ler_();

  const andou = new Set<number>(), anda: Animation[] = [], cortam: HTMLElement[] = [];
  // quanto a caixa em volta já anda: o que está dentro dela só anda a diferença
  const base: number[] = [];
  const andar = (el: HTMLElement, d: number) => { if (Math.abs(d) >= 1) anda.push(el.animate([{ translate: `${-d}px 0` }, { translate: "0 0" }], { ...TEMPO, fill: "both" })); };
  l.forEach(({ el, pai, folha }, i) => {
    if (andou.has(pai)) { andou.add(i); return; }
    const d = depois[i].x - antes[i].x, b = base[pai] ?? 0;
    base[i] = b;
    if (Math.abs(antes[i].w - depois[i].w) > 1 && !folha) {
      const c = getComputedStyle(el);
      // uma caixa com moldura (a de escrever) anda inteira, com o que tem dentro
      const moldura = parseFloat(c.borderTopLeftRadius) > 0 && parseFloat(c.borderTopWidth) > 0 && el.offsetHeight < tela.offsetHeight / 2;
      if (!moldura) {
        // mudou de largura e dá para dividir: quem anda são as partes dela. Abrindo, as partes saem de onde a barra vai
        // ficar, fora da tela já encolhida: quem corta deixa de cortar, e quem rola anda junto (não dá para não cortar)
        const rola = /auto|scroll/.test(c.overflowX + c.overflowY), cheia = el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1;
        if (!f && rola && cheia) { andar(el, d - b); base[i] = d; }
        else if (!f && (rola || /hidden|clip/.test(c.overflowX) || c.clipPath !== "none")) cortam.push(el);
        return;
      }
    }
    andou.add(i);
    andar(el, d - b);
  });
  if (!f) {
    tela.parentElement!.style.setProperty("--sobra", `${sobra}px`);
    tela.parentElement!.classList.add("barra-abrindo");
    for (const el of cortam) el.classList.add("sem-corte");
  }
  const corte = (n: number) => ({ clipPath: `inset(-1px ${n}px -1px -1px round 12px)` });
  const b = barra.animate(f ? [corte(-1), corte(sobra)] : [corte(sobra), corte(-1)], { ...TEMPO, fill: "both" });
  anda.push(b);
  const fim = () => {
    if (terminar !== fim) return;
    terminar = null;
    if (f) mudar(true);
    barra.style.marginRight = barra.style.zIndex = "";
    if (!f) {
      for (const el of cortam) el.classList.remove("sem-corte");
      tela.parentElement!.classList.remove("barra-abrindo");
    }
    for (const a of anda) a.cancel();
  };
  terminar = fim;
  b.onfinish = fim;
}
