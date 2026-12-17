// Imagens do computador (capturas, o que o agente gerou) ou, se vier endereço da internet, só depois de clicar. Clicar amplia.
import { useEffect, useState } from "react";
import { X } from "lucide-react";
import { ImagemExterna } from "./ImagemExterna";
import { imagemExterna } from "./urlImagem";

export function Imagens({ itens }: { itens: { src: string; mini?: string; legenda: string }[] }) {
  const [aberta, setAberta] = useState<number | null>(null);
  const [liberadas, setLiberadas] = useState<Record<string, true>>({});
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
  const externaDe = (im: { src: string; mini?: string }) => imagemExterna(im.mini ?? im.src) ?? imagemExterna(im.src);
  const bloqueada = (im: { src: string; mini?: string }) => {
    const ext = externaDe(im);
    return ext && !liberadas[ext.url] ? ext : null;
  };
  return (
    <div className="nc-imagens">
      {itens.map((im, i) => {
        const ext = bloqueada(im);
        if (ext) {
          return (
            <figure key={i}>
              <ImagemExterna url={ext.url} dominio={ext.dominio} alt={im.legenda} aoCarregar={() => setLiberadas((x) => ({ ...x, [ext.url]: true }))} />
              <figcaption>{im.legenda}</figcaption>
            </figure>
          );
        }
        const ehExterna = externaDe(im) !== null;
        return (
          <figure key={i}>
            <button type="button" onClick={() => setAberta(i)} title="Ampliar">
              <img src={im.mini ?? im.src} alt={im.legenda} loading="lazy" referrerPolicy={ehExterna ? "no-referrer" : undefined} />
            </button>
            <figcaption>{im.legenda}</figcaption>
          </figure>
        );
      })}
      {aberta != null && itens[aberta] && !bloqueada(itens[aberta]) && (
        <div className="nc-ampliada" role="dialog" aria-label={itens[aberta].legenda} onClick={() => setAberta(null)}>
          <img src={itens[aberta].src} alt={itens[aberta].legenda} referrerPolicy={externaDe(itens[aberta]) ? "no-referrer" : undefined} />
          <span>{itens[aberta].legenda}</span>
          <button className="btn-icone" aria-label="Fechar"><X size={18} /></button>
        </div>
      )}
    </div>
  );
}
