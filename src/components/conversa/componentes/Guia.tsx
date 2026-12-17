import { Check } from "lucide-react";

export interface PassoDoGuia { titulo: string; texto: string; estado?: "feito" | "agora" | "falta" }

export function Guia({ passos }: { passos: PassoDoGuia[] }) {
  return (
    <ol className="nc-guia">
      {passos.map((p, i) => (
        <li key={i} className={p.estado ?? ""}>
          <span className="nc-guia-num">{p.estado === "feito" ? <Check size={12} strokeWidth={3} /> : i + 1}</span>
          <div><b>{p.titulo}</b><p>{p.texto}</p></div>
        </li>
      ))}
    </ol>
  );
}
