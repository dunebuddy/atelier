import type { ReactNode } from "react";

export type TipoBotao = "principal" | "secundario" | "discreto";

export function Botao({ tipo = "secundario", perigo, pequeno, icone, soIcone, desligado, aoClicar, children }: {
  tipo?: TipoBotao; perigo?: boolean; pequeno?: boolean; icone?: ReactNode;
  /** só o ícone: o texto vira a dica do mouse */
  soIcone?: boolean; desligado?: boolean; aoClicar?: () => void; children: ReactNode;
}) {
  const nome = typeof children === "string" ? children : undefined;
  return (
    <button type="button" className={`nc-botao nc-b-${tipo}${perigo ? " perigo" : ""}${pequeno ? " pequeno" : ""}${soIcone ? " so-icone" : ""}`}
      disabled={desligado} onClick={aoClicar} title={soIcone ? nome : undefined} aria-label={soIcone ? nome : undefined}>
      {icone}{!soIcone && children}
    </button>
  );
}
export const Botoes = ({ coluna, children }: { coluna?: boolean; children: ReactNode }) => <div className={`nc-botoes${coluna ? " coluna" : ""}`}>{children}</div>;
