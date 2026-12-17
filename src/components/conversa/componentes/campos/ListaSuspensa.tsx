// Lista suspensa no visual do atelier (a do sistema não segue o tema no Linux).
import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown } from "lucide-react";
import type { DadosOpcao } from "../Opcao";

export function ListaSuspensa({ valor, mudar, opcoes, exemplo = "Escolha…", desligado, rotulo }: {
  valor: string; mudar: (v: string) => void; opcoes: DadosOpcao[]; exemplo?: string; desligado?: boolean; rotulo: string;
}) {
  const [aberta, setAberta] = useState(false);
  const caixa = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!aberta) return;
    const fora = (e: MouseEvent) => { if (!caixa.current?.contains(e.target as Node)) setAberta(false); };
    document.addEventListener("mousedown", fora);
    return () => document.removeEventListener("mousedown", fora);
  }, [aberta]);
  const atual = opcoes.find((o) => o.valor === valor);
  return (
    <div className="nc-suspensa" ref={caixa} onKeyDown={(e) => { if (e.key === "Escape") setAberta(false); }}>
      <button type="button" className="nc-campo" disabled={desligado} aria-haspopup="listbox" aria-expanded={aberta} aria-label={rotulo} onClick={() => setAberta(!aberta)}>
        <span className={atual ? "" : "nc-fraco"}>{atual?.titulo ?? exemplo}</span><ChevronDown size={14} />
      </button>
      {aberta && (
        <div className="popover nc-suspensa-lista" role="listbox">
          {opcoes.map((o) => (
            <button type="button" key={o.valor} role="option" aria-selected={o.valor === valor} className="menu-item" onClick={() => { mudar(o.valor); setAberta(false); }}>
              {o.titulo}{o.valor === valor && <span className="dir"><Check size={14} /></span>}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
