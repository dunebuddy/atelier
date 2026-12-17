// Cartão discreto no lugar de imagem da internet: só busca a imagem depois que o Paulo clica em "Carregar".
import { useState, type MouseEvent } from "react";
import { ExternalLink, ImageOff } from "lucide-react";
import { abrir } from "../../../ui";

export function ImagemExterna({ url, dominio, alt, title, aoCarregar }: {
  url: string;
  dominio: string;
  alt?: string;
  title?: string;
  /** Quando fornecido (ex.: galeria), quem contém decide como exibir depois do clique. */
  aoCarregar?: () => void;
}) {
  const [liberada, setLiberada] = useState<string | null>(null);
  if (!aoCarregar && liberada === url) {
    return <img src={url} alt={alt ?? ""} title={title} loading="lazy" referrerPolicy="no-referrer" />;
  }
  const altLimpo = alt?.trim();
  const carregar = (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (aoCarregar) aoCarregar();
    else setLiberada(url);
  };
  const abrirLink = (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    abrir({ v: "site", url }, true);
  };
  return (
    <span className="nc-img-ext" title={url}>
      <ImageOff size={15} className="nc-img-ext-icone" aria-hidden="true" />
      <span className="nc-img-ext-info">
        <span className="nc-img-ext-titulo">Imagem de {dominio}</span>
        {altLimpo && <span className="nc-img-ext-alt">{altLimpo}</span>}
      </span>
      <span className="nc-img-ext-acoes">
        <button type="button" className="nc-img-ext-btn" onClick={carregar}>Carregar</button>
        <button type="button" className="nc-img-ext-abrir" title={`Abrir ${url}`} aria-label={`Abrir ${url}`} onClick={abrirLink}>
          <ExternalLink size={13} />
        </button>
      </span>
    </span>
  );
}
