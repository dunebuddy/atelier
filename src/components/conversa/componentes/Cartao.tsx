import type { ReactNode } from "react";

export interface Fonte { titulo: string; origem: string; abrir?: () => void }

export function Cartao({ titulo, subtitulo, fontes, children }: { titulo?: string; subtitulo?: string; fontes?: Fonte[]; children?: ReactNode }) {
  return (
    <div className="nc-cartao nc-pilha">
      {titulo && <header className="nc-cartao-cab"><h3>{titulo}</h3>{subtitulo && <p className="nc-fraco">{subtitulo}</p>}</header>}
      {children}
      {fontes && (
        <footer className="nc-fontes">
          <span>Fontes</span>
          {fontes.map((f, i) => <button type="button" key={i} title={f.origem} onClick={f.abrir}><b>{i + 1}</b> {f.titulo}</button>)}
        </footer>
      )}
    </div>
  );
}
export const Divisoria = () => <hr className="nc-divisoria" />;
