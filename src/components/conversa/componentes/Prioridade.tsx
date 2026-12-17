// Uma lista para o Paulo pôr em ordem: arrastando, pelas setas ou pelo teclado.
import { useRef, useState } from "react";
import { ChevronDown, ChevronUp, GripVertical } from "lucide-react";
import { Entrada } from "./Entrada";

export function Prioridade({ quem, itens, titulo, feito, guardada, aoEnviar }: {
  quem: string; itens: string[]; titulo?: string; feito?: string; guardada?: string[]; aoEnviar: (ordem: string[]) => void;
}) {
  // a ordem é de posições, para dois itens de mesmo texto não se confundirem
  const [ordem, setOrdem] = useState(() => itens.map((_, i) => i));
  const [preso, setPreso] = useState<number | null>(null);
  const ol = useRef<HTMLOListElement>(null);
  const atual = ordem.length === itens.length ? ordem : itens.map((_, i) => i);
  const lista = guardada ?? atual.map((i) => itens[i]);
  const mover = (item: number, para: number) => setOrdem(() => {
    const de = atual.indexOf(item);
    if (de < 0 || para < 0 || para >= atual.length || de === para) return atual;
    const n = [...atual];
    n.splice(de, 1);
    n.splice(para, 0, item);
    return n;
  });
  const arrastar = (y: number) => {
    if (preso === null) return;
    const i = [...(ol.current?.children ?? [])].findIndex((li) => { const r = li.getBoundingClientRect(); return y >= r.top && y < r.bottom; });
    if (i >= 0) mover(preso, i);
  };
  return (
    <Entrada quem={quem} titulo={titulo ?? "Ponha em ordem de prioridade"} feito={feito}>
      {!feito && <p className="nc-fraco">Arraste, use as setas ou, com o foco numa linha, ↑ e ↓ do teclado.</p>}
      <ol className="nc-ordem" ref={ol} onPointerMove={(e) => arrastar(e.clientY)} onPointerUp={() => setPreso(null)} onPointerCancel={() => setPreso(null)}>
        {lista.map((texto, i) => {
          const item = guardada ? i : atual[i];
          return (
            <li key={item} className={preso === item ? "presa" : ""} tabIndex={feito ? -1 : 0}
              onKeyDown={(e) => {
                if (feito || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
                e.preventDefault();
                const li = e.currentTarget;
                mover(item, i + (e.key === "ArrowUp" ? -1 : 1));
                requestAnimationFrame(() => li.focus());
              }}>
              {!feito && <span className="pega" title="Arrastar"
                onPointerDown={(e) => { ol.current?.setPointerCapture(e.pointerId); setPreso(item); }}><GripVertical size={14} /></span>}
              <b>{i + 1}</b><span className="nome">{texto}</span>
              {!feito && <>
                <button type="button" className="btn-icone mini" aria-label={`Subir ${texto}`} disabled={i === 0} onClick={() => mover(item, i - 1)}><ChevronUp size={14} /></button>
                <button type="button" className="btn-icone mini" aria-label={`Descer ${texto}`} disabled={i === lista.length - 1} onClick={() => mover(item, i + 1)}><ChevronDown size={14} /></button>
              </>}
            </li>
          );
        })}
      </ol>
      {!feito && <div className="nc-perg-pe"><button type="button" className="btn primario" onClick={() => aoEnviar(lista)}>Enviar a ordem</button></div>}
    </Entrada>
  );
}
