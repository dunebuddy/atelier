import type { ReactNode } from "react";
import { ArrowDownRight, ArrowUpRight } from "lucide-react";

export interface Indicador {
  rotulo: string;
  valor?: string;
  nota?: string;
  /** a nota é um "+3" ou "-3": verde ou vermelha */
  notaTom?: "boa" | "ruim";
  icone?: ReactNode;
  tom?: "neutro" | "info" | "sucesso" | "atencao" | "erro";
  /** variação em %, e se ela é boa: subir número de bugs é ruim */
  variacao?: { pct: number; boa: boolean };
  acao?: () => void;
}

export function Indicadores({ itens, compacto }: { itens: Indicador[]; compacto?: boolean }) {
  return (
    <div className={`nc-indicadores${compacto ? " compacto" : ""}`}>
      {itens.map((i, k) => {
        const corpo = (
          <>
            <span className="nc-ind-topo">{i.icone && <span className={`nc-ind-icone ${i.tom ?? "neutro"}`}>{i.icone}</span>}{i.rotulo}</span>
            <span className="nc-ind-baixo">
              {i.valor && <b>{i.valor}</b>}
              {i.variacao && (
                <span className={`nc-var ${i.variacao.boa ? "boa" : "ruim"}`}>
                  {i.variacao.pct >= 0 ? <ArrowUpRight size={12} /> : <ArrowDownRight size={12} />}{Math.abs(i.variacao.pct)}%
                </span>
              )}
              {i.nota && <span className={i.notaTom ? `nc-var ${i.notaTom}` : "nc-fraco"}>{i.nota}</span>}
            </span>
          </>
        );
        return i.acao ? <button type="button" key={k} className="nc-ind clicavel" onClick={i.acao}>{corpo}</button> : <div key={k} className="nc-ind">{corpo}</div>;
      })}
    </div>
  );
}
