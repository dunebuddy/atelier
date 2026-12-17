// Um texto do agente que o Paulo ajusta ali mesmo antes de usar.
import { useState } from "react";
import { ComCopiar } from "./Copiar";
import { Entrada } from "./Entrada";

export function Rascunho({ quem, texto: original, titulo, feito, guardado, aoResponder }: {
  quem: string; texto: string; titulo?: string; feito?: string;
  /** o texto como o Paulo deixou, quando já respondido */
  guardado?: string; aoResponder: (escolha: string, mensagem: string, texto: string) => void;
}) {
  const [editado, setEditado] = useState<string | null>(null);
  const [ajuste, setAjuste] = useState("");
  const texto = guardado ?? editado ?? original;
  const responder = (escolha: string, pedido: string) => aoResponder(escolha, `${pedido}\n\n${texto}`, texto);
  const pedir = () => { if (ajuste.trim()) responder("Ajuste pedido", `Ajuste o rascunho: ${ajuste.trim()}`); };
  return (
    <Entrada quem={quem} titulo={titulo} feito={feito}>
      <ComCopiar texto={() => texto} titulo="Copiar o rascunho">
        <textarea className="nc-campo nc-rascunho" rows={Math.min(16, Math.max(4, texto.split("\n").length + 1))} value={texto} disabled={!!feito}
          onChange={(e) => setEditado(e.target.value)} aria-label={titulo ?? "Rascunho"} />
      </ComCopiar>
      {!feito && <>
        <input className="nc-campo" placeholder="Pedir um ajuste… (ex.: mais curto) e Enter" value={ajuste} onChange={(e) => setAjuste(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") pedir(); }} />
        <div className="nc-perg-pe">
          <button type="button" className="btn" disabled={!ajuste.trim()} onClick={pedir}>Pedir ajuste</button>
          <span className="nc-vao" />
          <button type="button" className="btn" onClick={() => responder("Para salvar como documento", "Salve este rascunho como documento.")}>Salvar como documento</button>
          <button type="button" className="btn primario" onClick={() => responder("Ficou bom", "Fiquei com esta versão:")}>Ficou bom</button>
        </div>
      </>}
    </Entrada>
  );
}
