import { useEffect, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import { falhou } from "../../ui";

/** A moldura das janelinhas do chat: título, conteúdo e os botões. Esc fecha; Enter num campo confirma; se não deu certo, fica aberta. */
export function Dialogo({ titulo, confirmar, pode, aoConfirmar, fechar, children }: {
  titulo: string; confirmar: string; pode: boolean; aoConfirmar: () => Promise<unknown>; fechar: () => void; children: ReactNode;
}) {
  const [indo, setIndo] = useState(false);
  useEffect(() => {
    const f = (e: KeyboardEvent) => e.key === "Escape" && fechar();
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [fechar]);
  const confirmado = () => {
    setIndo(true);
    aoConfirmar().then(fechar, (e) => { falhou(e); setIndo(false); });
  };
  return createPortal(
    <div className="cv-modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && fechar()}>
      <form className="cv-modal ch-dialogo" role="dialog" aria-modal="true" aria-label={titulo} onSubmit={(e) => { e.preventDefault(); if (pode && !indo) confirmado(); }}>
        <div className="cv-modal-cab"><b>{titulo}</b><button type="button" className="btn-icone" onClick={fechar} title="Fechar (Esc)" aria-label="Fechar"><X size={16} /></button></div>
        {children}
        <footer><button type="button" className="btn" onClick={fechar}>Cancelar</button><button className="btn primario" disabled={!pode || indo}>{confirmar}</button></footer>
      </form>
    </div>,
    document.body,
  );
}
