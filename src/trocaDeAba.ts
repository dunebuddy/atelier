// A troca de aba: a nova entra pelo lado em que está na fileira enquanto a de antes sai pelo outro, como a troca de
// workspace. As janelas são soltas no painel (sem uma caixa por grupo): o corte anda junto com cada uma, para ela não
// passar por cima do grupo vizinho.
import { useLayoutEffect, useRef, type RefObject } from "react";
import type { Metade } from "./painel";
import { TEMPO } from "./trocaDeWorkspace";

export function useTrocaDeAba(palco: RefObject<HTMLElement | null>, metades: Metade[], parado: boolean) {
  const antes = useRef<Map<string, { ativa: string | null; ids: string[] }> | null>(null);
  const andando = useRef(new Map<string, () => void>());
  const ativas = metades.map((m) => `${m.id}:${m.ativa}`).join("|");
  useLayoutEffect(() => {
    const de = antes.current;
    antes.current = new Map(metades.map((m) => [m.id ?? "", { ativa: m.ativa, ids: m.janelas.map((j) => j.id) }]));
    const el = palco.current;
    if (!de || !el) return;
    const janela = (id: string) => el.querySelector<HTMLElement>(`:scope > [data-janela="${CSS.escape(id)}"]`);
    for (const m of metades) {
      const a = de.get(m.id ?? "");
      if (!a || a.ativa === m.ativa) continue;
      // trocou no meio do caminho: a anterior acaba na hora
      andando.current.get(m.id ?? "")?.();
      const entra = m.ativa ? janela(m.ativa) : null;
      // o fim da troca de antes pode ter escondido justamente esta
      if (entra && m.modo === "abas") entra.style.display = "";
      // só entre abas que já estavam abertas neste grupo: abrir, fechar e arrastar não deslizam
      const ids = m.janelas.map((j) => j.id);
      if (parado || m.modo !== "abas" || !m.ativa || !a.ativa || !a.ids.includes(m.ativa) || !ids.includes(a.ativa)) continue;
      const sai = janela(a.ativa);
      if (!entra || !sai || matchMedia("(prefers-reduced-motion: reduce)").matches) continue;
      const lado = ids.indexOf(m.ativa) > ids.indexOf(a.ativa) ? 1 : -1;
      const fora = (l: number) => ({ transform: `translateX(${l * 100}%)`, clipPath: l > 0 ? "inset(0 100% 0 0)" : "inset(0 0 0 100%)" });
      const lugar = { transform: "none", clipPath: "inset(0)" };
      // a que sai continua desenhada até acabar (o React já a escondeu); o terminal se esconde por conta própria
      const term = sai.querySelector<HTMLElement>(".pt-term");
      const some = sai.style.display === "none";
      sai.style.display = "";
      if (term) term.style.display = "block";
      sai.classList.add("saindo");
      const anda = [entra.animate([fora(lado), lugar], TEMPO), sai.animate([lugar, fora(-lado)], { ...TEMPO, fill: "forwards" })];
      const acabar = () => {
        if (andando.current.get(m.id ?? "") !== acabar) return;
        andando.current.delete(m.id ?? "");
        if (some) sai.style.display = "none";
        if (term) term.style.display = "none";
        sai.classList.remove("saindo");
        for (const x of anda) x.cancel();
      };
      andando.current.set(m.id ?? "", acabar);
      anda[1].onfinish = acabar;
    }
  }, [ativas]); // eslint-disable-line react-hooks/exhaustive-deps
  useLayoutEffect(() => () => { for (const f of [...andando.current.values()]) f(); }, []);
}
