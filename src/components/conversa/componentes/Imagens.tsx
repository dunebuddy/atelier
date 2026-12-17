// Imagens que estão no computador (capturas, o que o agente gerou): nunca da internet. Clicar amplia.
import { useEffect, useState } from "react";
import { X } from "lucide-react";

export function Imagens({ itens }: { itens: { src: string; mini?: string; legenda: string }[] }) {
  const [aberta, setAberta] = useState<number | null>(null);
  useEffect(() => {
    if (aberta == null) return;
    const tecla = (e: KeyboardEvent) => {
      if (e.key === "Escape") setAberta(null);
      if (e.key === "ArrowRight") setAberta((aberta + 1) % itens.length);
      if (e.key === "ArrowLeft") setAberta((aberta + itens.length - 1) % itens.length);
    };
    window.addEventListener("keydown", tecla);
    return () => window.removeEventListener("keydown", tecla);
  }, [aberta, itens.length]);
  return (
    <div className="nc-imagens">
      {itens.map((im, i) => (
        <figure key={i}>
          <button type="button" onClick={() => setAberta(i)} title="Ampliar"><img src={im.mini ?? im.src} alt={im.legenda} loading="lazy" /></button>
          <figcaption>{im.legenda}</figcaption>
        </figure>
      ))}
      {aberta != null && itens[aberta] && (
        <div className="nc-ampliada" role="dialog" aria-label={itens[aberta].legenda} onClick={() => setAberta(null)}>
          <img src={itens[aberta].src} alt={itens[aberta].legenda} />
          <span>{itens[aberta].legenda}</span>
          <button className="btn-icone" aria-label="Fechar"><X size={18} /></button>
        </div>
      )}
    </div>
  );
}
