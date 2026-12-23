import type { MouseEvent } from "react";
import { Markdown } from "../conversa/Markdown";
import { useNomes } from "./estado";
import { comLinks } from "./nomes";
import type { CitacaoResolvida } from "./tipos";

/** Um texto em markdown em que os endereços dos agentes aparecem como nomes; clicar num deles abre a ficha. */
export function TextoDoChat({ texto, curto = false, citacoes, verAgente }: { texto: string; /** sem o nome do workspace */ curto?: boolean; /** quem cada endereço do texto era quando foi escrito: vale antes do endereço de hoje */ citacoes?: CitacaoResolvida[]; verAgente: (id: string, ancora: HTMLElement) => void }) {
  const nomes = useNomes();
  const clicar = (e: MouseEvent) => {
    const a = (e.target as HTMLElement).closest("a");
    const id = a?.getAttribute("href")?.match(/^atelier:\/\/agente\/(.+)$/)?.[1];
    if (!a || !id) return;
    e.preventDefault(); e.stopPropagation();
    verAgente(id, a);
  };
  return <div className="ch-texto" onClickCapture={clicar}><Markdown texto={comLinks(texto, nomes, curto, citacoes)} /></div>;
}
