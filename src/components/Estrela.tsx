// A estrela do favorito: campo fixo de todo documento. Clicar marca ou desmarca (não conta como mudança do documento).
import { useEffect, useState } from "react";
import { Star } from "lucide-react";
import { api } from "../api";
import { falhou } from "../ui";

/** Marca ou desmarca: a tela muda na hora e volta atrás se o banco recusar. */
export async function marcarFavorito(id: number, favorito: boolean, aoMudar?: (f: boolean) => void) {
  aoMudar?.(favorito);
  try {
    await api.atualizarItem(id, { favorito });
    window.dispatchEvent(new CustomEvent("atelier:favoritos", { detail: { id, favorito } }));
  } catch (erro) {
    aoMudar?.(!favorito);
    falhou(erro);
  }
}

export function Estrela({ item, aoMudar, tam = 14, classe = "" }: {
  item: { id: number; favorito?: boolean };
  aoMudar: (favorito: boolean) => void;
  tam?: number;
  classe?: string;
}) {
  const f = !!item.favorito;
  return (
    <button
      className={`estrela${f ? " marcada" : ""} ${classe}`}
      title={f ? "Favorito (clique para tirar)" : "Marcar como favorito"}
      onClick={(e) => {
        e.stopPropagation();
        void marcarFavorito(item.id, !f, aoMudar);
      }}
    >
      <Star size={tam} fill={f ? "currentColor" : "none"} />
    </button>
  );
}

/** O favorito de quem não tem a lista na mão (árvore, ligações): guarda aqui e acompanha a estrela clicada em outro lugar. */
export function useFavorito(item: { id: number; favorito?: boolean } | null): [boolean, (f: boolean) => void] {
  const [f, setF] = useState(!!item?.favorito);
  useEffect(() => setF(!!item?.favorito), [item?.id, item?.favorito]);
  useEffect(() => {
    const ouvir = (e: Event) => {
      const d = (e as CustomEvent<{ id: number; favorito: boolean } | null>).detail;
      if (d && d.id === item?.id) setF(d.favorito);
    };
    window.addEventListener("atelier:favoritos", ouvir);
    return () => window.removeEventListener("atelier:favoritos", ouvir);
  }, [item?.id]);
  return [f, setF];
}

/** A estrela de quem é favorito, presa na ponta direita da linha, exatamente onde fica o botão dela (que a cobre
 * com o mouse na linha): o tamanho tem de ser o mesmo do botão. */
export function MarcaFavorito({ tam = 12 }: { tam?: number }) {
  return <Star className="estrela-marca" size={tam} fill="currentColor" aria-label="Favorito" />;
}
