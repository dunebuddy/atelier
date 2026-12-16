// A troca de workspace: o novo entra por um lado enquanto o de antes sai pelo outro, como telas lado a lado.
import { useLayoutEffect, useRef, type RefObject } from "react";
import type { Workspaces } from "./workspaces";

export const TEMPO = { duration: 260, easing: "cubic-bezier(.2, .8, .2, 1)" };
/** o vão entre os dois, igual ao que separa os cartões da tela */
const VAO = 8;

export function useTrocaDeWorkspace(palco: RefObject<HTMLElement | null>, ws: Workspaces | null) {
  const antes = useRef<{ ativo: string; i: number } | null>(null);
  const ativo = ws?.ativo;
  useLayoutEffect(() => {
    const el = palco.current;
    if (!ws || !ativo || !el) { antes.current = null; return; }
    const de = antes.current;
    antes.current = { ativo, i: ws.abertos.indexOf(ativo) };
    const tela = (k: string) => el.querySelector<HTMLElement>(`:scope > [data-ws="${CSS.escape(k)}"]`);
    const entra = tela(ativo), sai = de && de.ativo !== ativo ? tela(de.ativo) : null;
    // voltou no meio do caminho: o fim da troca anterior acabou de esconder justamente este
    if (entra) entra.style.display = "";
    if (!entra || !sai || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const lado = antes.current.i > de!.i ? 1 : -1;
    const fora = (l: number) => `translateX(calc(${l * 100}% + ${l * VAO}px))`;
    // o que sai continua desenhado, por cima do lugar dele, até acabar; o React já o marcou como escondido
    sai.style.display = "";
    sai.classList.add("saindo");
    el.classList.add("trocando");
    const anda = [
      entra.animate([{ transform: fora(lado) }, { transform: "none" }], TEMPO),
      sai.animate([{ transform: "none" }, { transform: fora(-lado) }], { ...TEMPO, fill: "forwards" }),
    ];
    let acabou = false;
    const acabar = () => {
      if (acabou) return;
      acabou = true;
      sai.style.display = "none";
      sai.classList.remove("saindo");
      el.classList.remove("trocando");
      for (const a of anda) a.cancel();
    };
    anda[1].onfinish = acabar;
    return acabar;
  }, [ativo]); // eslint-disable-line react-hooks/exhaustive-deps
}
