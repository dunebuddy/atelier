import type { ReactNode } from "react";

/** Rótulo em cima, o controle, e embaixo o erro ou a dica. */
export function Campo({ rotulo, dica, erro, obrigatorio, children }: { rotulo: string; dica?: string; erro?: string; obrigatorio?: boolean; children: ReactNode }) {
  return (
    <div className={`nc-bloco-campo${erro ? " com-erro" : ""}`}>
      <span className="nc-rotulo">{rotulo}{obrigatorio && <em> *</em>}</span>
      {children}
      {erro ? <span className="nc-erro">{erro}</span> : dica && <span className="nc-fraco">{dica}</span>}
    </div>
  );
}
