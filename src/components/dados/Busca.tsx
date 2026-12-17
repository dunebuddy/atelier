// A barra do Ctrl+F dos visualizadores (árvore e texto).
import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronUp, X } from "lucide-react";

/** O Ctrl+F vale para o visualizador que está à vista e com o teclado (ou o da janela ativa). */
export function useCtrlF(ref: React.RefObject<HTMLElement | null>, abrir: () => void) {
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "f") return;
      const eu = ref.current;
      const raiz = eu?.closest(".visor-raiz");
      if (!eu || !raiz || !eu.offsetParent) return;
      const alvo = e.target as Node;
      if (!raiz.contains(alvo) && !(alvo === document.body && raiz.closest(".janela.ativa"))) return;
      e.preventDefault();
      e.stopPropagation();
      abrir();
    };
    window.addEventListener("keydown", f, true);
    return () => window.removeEventListener("keydown", f, true);
  }, [ref, abrir]);
}

/** O que se digita e o que de fato é procurado (um instante depois, para arquivo grande não engasgar). */
export function useTermo() {
  const [digitado, setDigitado] = useState("");
  const [termo, setTermo] = useState("");
  useEffect(() => {
    const t = window.setTimeout(() => setTermo(digitado), 200);
    return () => window.clearTimeout(t);
  }, [digitado]);
  return { digitado, termo, setDigitado };
}

export function BarraBusca({ valor, mudar, atual, total, mais, ir, fechar, foco, onde }: {
  valor: string; mudar: (v: string) => void; atual: number; total: number; mais: boolean;
  ir: (passo: 1 | -1) => void; fechar: () => void; /** muda quando o Ctrl+F é apertado de novo */ foco: number; onde: string;
}) {
  const campo = useRef<HTMLInputElement>(null);
  useEffect(() => { campo.current?.focus({ preventScroll: true }); campo.current?.select(); }, [foco]);
  return (
    <div className="vd-busca">
      <input ref={campo} className="campo" placeholder={`Procurar ${onde}`} value={valor} onChange={(e) => mudar(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") { e.preventDefault(); ir(e.shiftKey ? -1 : 1); }
          if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); fechar(); }
        }} />
      <span className="vd-conta">{!valor ? "" : total ? `${atual + 1} de ${total}${mais ? "+" : ""}` : "nada"}</span>
      <button className="btn-icone" title="Anterior (Shift+Enter)" disabled={!total} onClick={() => ir(-1)}><ChevronUp size={15} /></button>
      <button className="btn-icone" title="Próximo (Enter)" disabled={!total} onClick={() => ir(1)}><ChevronDown size={15} /></button>
      <button className="btn-icone" title="Fechar (Esc)" onClick={fechar}><X size={15} /></button>
    </div>
  );
}

export function copiar(texto: string, aviso: (m: string) => void, erro: (e: unknown) => void, oque = "Copiado.") {
  navigator.clipboard.writeText(texto).then(() => aviso(oque)).catch(erro);
}
