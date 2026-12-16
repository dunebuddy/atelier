import { lazy, Suspense, type MouseEvent } from "react";
import { abrir } from "../../ui";

// pedido já na abertura da conversa, para estar pronto quando o texto chegar
const resposta = import("./RespostaOpenUI");
const Texto = lazy(() => resposta.then((m) => ({ default: m.Texto })));

/** Links do markdown do agente: `#código` abre o documento; arquivo abre no atelier; site abre dentro do atelier. */
function clicarNoMarkdown(e: MouseEvent) {
  const a = (e.target as HTMLElement).closest("a");
  if (!a) return;
  e.preventDefault();
  const href = a.getAttribute("href") ?? "";
  if (/^https?:/.test(href)) abrir({ v: "site", url: href }, true);
  else if (href.startsWith("atelier://")) window.dispatchEvent(new CustomEvent("atelier:link", { detail: href }));
  else {
    const caminho = decodeURIComponent(href.replace(/^file:\/\//, "")).replace(/#.*$/, "");
    if (caminho.startsWith("/") || /^[a-z]:[\\/]/i.test(caminho)) abrirArquivo(caminho);
  }
}

export function abrirArquivo(caminho: string) {
  const partes = caminho.split(/[\\/]/);
  const nome = partes.pop() ?? caminho;
  abrir({ v: "arquivos", raiz: partes.join("/") || "/", arquivo: caminho, titulo: nome }, true);
}

export function Markdown({ texto }: { texto: string }) {
  return <div onClick={clicarNoMarkdown}><Suspense fallback={<div className="cvr cvr-espera">{texto}</div>}><Texto texto={texto} /></Suspense></div>;
}
