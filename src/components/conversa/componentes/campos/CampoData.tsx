// Um dia ou um período: o campo, e o calendário que abre por cima (o campo de data do sistema é pobre no Linux).
import { useRef, useState } from "react";
import { Calendar } from "lucide-react";
import { data } from "../formato";
import { Calendario, type Periodo } from "./Calendario";

export type { Periodo };
export const textoDoPeriodo = ([a, b]: Periodo, periodo?: boolean) =>
  !a ? "" : periodo ? `${data(a)} a ${b ? data(b) : "…"}` : data(a);

export function CampoData({ valor, mudar, periodo, desligado, rotulo }: { valor: Periodo; mudar: (v: Periodo) => void; periodo?: boolean; desligado?: boolean; rotulo: string }) {
  const [aberto, setAberto] = useState(false);
  const campo = useRef<HTMLButtonElement>(null);
  const texto = textoDoPeriodo(valor, periodo);
  return (
    <div className="nc-data">
      <button ref={campo} type="button" className="nc-campo" disabled={desligado} aria-label={rotulo} aria-haspopup="dialog" aria-expanded={aberto} onClick={() => setAberto(!aberto)}>
        <span className={texto ? "" : "nc-fraco"}>{texto || (periodo ? "Escolha o período" : "Escolha a data")}</span><Calendar size={14} />
      </button>
      {aberto && <Calendario ancora={campo} valor={valor} mudar={mudar} periodo={periodo} rotulo={rotulo}
        fechar={(voltar) => { setAberto(false); if (voltar) campo.current?.focus({ preventScroll: true }); }} />}
    </div>
  );
}
