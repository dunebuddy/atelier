import { useState, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";

/** Um grupo do que já passou, numa seção do painel ao lado: começa recolhido, com a contagem. Vazio, não aparece. */
export function GrupoRecolhido({ titulo, n, children }: { titulo: string; n: number; children: ReactNode }) {
  const [aberto, setAberto] = useState(false);
  if (!n) return null;
  return (
    <div className="cv-antes">
      <button className="cv-antes-cab" aria-expanded={aberto} onClick={() => setAberto(!aberto)}>
        <ChevronDown size={13} className="cvs-seta" /> {titulo} <span>{n}</span>
      </button>
      {aberto && children}
    </div>
  );
}
