// O cartão de tudo em que o Paulo responde alguma coisa: o mesmo visual do cartão de pergunta, para ficar
// claro que é com ele, separado do texto do agente.
import type { ReactNode } from "react";
import { Check, ClipboardPen, ListChecks } from "lucide-react";

export function Entrada({ quem, pede = "preencher", titulo, feito, children }: {
  quem: string; pede?: "preencher" | "escolher"; titulo?: string;
  /** já respondido: o cabeçalho diz o que aconteceu */
  feito?: string; children: ReactNode;
}) {
  const Icone = pede === "escolher" ? ListChecks : ClipboardPen;
  return (
    <div className="nc-cartao nc-entrada">
      <div className="nc-perg-cab">
        {feito ? <><Check size={14} className="nc-ok" /> <b>{feito}</b></> : <><Icone size={14} /> <b>{quem} pede para {pede}</b></>}
      </div>
      {titulo && <h4>{titulo}</h4>}
      {children}
    </div>
  );
}
