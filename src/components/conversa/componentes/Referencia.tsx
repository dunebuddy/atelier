// Um documento ou um arquivo do atelier, para abrir com um clique.
import { ArrowRight, type LucideIcon } from "lucide-react";
import { Etiqueta, type DadosEtiqueta } from "./Etiquetas";

export interface DadosReferencia { titulo: string; detalhe: string; icone: LucideIcon; estado?: DadosEtiqueta; abrir: () => void }

export function Referencias({ itens }: { itens: DadosReferencia[] }) {
  return (
    <div className="nc-referencias">
      {itens.map(({ titulo, detalhe, icone: Icone, estado, abrir }, i) => (
        <button type="button" key={i} onClick={abrir}>
          <span className="nc-ind-icone neutro"><Icone size={15} /></span>
          <span className="nc-opcao-texto"><b>{titulo}</b><span>{detalhe}</span></span>
          {estado && <Etiqueta {...estado} />}
          <ArrowRight size={14} />
        </button>
      ))}
    </div>
  );
}
