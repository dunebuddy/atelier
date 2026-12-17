// Um diagrama Mermaid (a biblioteca só carrega quando aparece o primeiro), nas cores do tema.
import { useEffect, useState } from "react";
import { desenharMermaid } from "../../../mermaid";
import { VerCodigo } from "./Molduras";
import { useTema } from "./useTema";

export function Diagrama({ codigo, titulo }: { codigo: string; titulo?: string }) {
  const tema = useTema();
  const [desenho, setDesenho] = useState<{ svg?: string; erro?: string }>({});
  useEffect(() => {
    let vivo = true;
    desenharMermaid(codigo, true).then((svg) => { if (vivo) setDesenho({ svg }); }, (e: Error) => { if (vivo) setDesenho({ erro: e.message }); });
    return () => { vivo = false; };
  }, [codigo, tema]);
  return (
    <div className="nc-cartao nc-pilha">
      {titulo && <header className="nc-cartao-cab"><h3>{titulo}</h3></header>}
      {desenho.erro ? <p className="nc-fraco">Diagrama com erro: {desenho.erro}</p>
        : desenho.svg ? <div className="nc-diagrama" dangerouslySetInnerHTML={{ __html: desenho.svg }} /> : <p className="nc-fraco">desenhando…</p>}
      <VerCodigo codigo={codigo} />
    </div>
  );
}
