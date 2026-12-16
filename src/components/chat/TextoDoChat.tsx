import type { MouseEvent } from "react";
import { Markdown } from "../conversa/Markdown";
import { useNomes } from "./estado";
import { comLinks } from "./nomes";

/** Um texto em markdown em que os endereços dos agentes aparecem como nomes; clicar num deles abre a ficha. */
export function TextoDoChat({ texto, curto = false, verAgente }: { texto: string; /** sem o nome da bancada */ curto?: boolean; verAgente: (id: string, ancora: HTMLElement) => void }) {
  const nomes = useNomes();
  const clicar = (e: MouseEvent) => {
    const a = (e.target as HTMLElement).closest("a");
    const id = a?.getAttribute("href")?.match(/^atelier:\/\/agente\/(.+)$/)?.[1];
    if (!a || !id) return;
    e.preventDefault(); e.stopPropagation();
    verAgente(id, a);
  };
  return <div className="ch-texto" onClickCapture={clicar}><Markdown texto={comLinks(texto, nomes, curto)} /></div>;
}
