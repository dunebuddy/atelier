import { useState, type ReactNode } from "react";

export function Abas({ abas }: { abas: { nome: string; conteudo: ReactNode }[] }) {
  const [atual, setAtual] = useState(0);
  return (
    <div className="nc-abas">
      <div role="tablist">
        {abas.map((a, i) => <button key={i} role="tab" aria-selected={i === atual} onClick={() => setAtual(i)}>{a.nome}</button>)}
      </div>
      <div role="tabpanel" className="nc-pilha">{abas[atual]?.conteudo}</div>
    </div>
  );
}
