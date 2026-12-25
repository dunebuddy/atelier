import { lazy, Suspense, type MouseEvent } from "react";
import { abrir } from "../../ui";
// os estilos dos componentes da conversa: quem desenha texto do agente passa por aqui
import "./componentes/componentes.css";
import "./componentes/perguntas.css";
import "./componentes/graficos/graficos.css";
import "./componentes/novos.css";

// pedido já na abertura da conversa, para estar pronto quando o texto chegar
const pacote = import("./componentes/Texto");
const Texto = lazy(() => pacote.then((m) => ({ default: m.Texto })));

/** Links do markdown do agente: `#código` abre o documento; arquivo abre no atelier; site abre dentro do atelier. */
export function clicarNoMarkdown(e: MouseEvent) {
  const a = (e.target as HTMLElement).closest("a");
  if (!a) return;
  e.preventDefault();
  const href = a.getAttribute("href") ?? "";
  if (/^https?:/.test(href)) abrir({ v: "site", url: href }, true);
  else if (href.startsWith("atelier://")) window.dispatchEvent(new CustomEvent("atelier:link-local", { detail: href }));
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

export function Markdown({ texto, emAndamento }: { texto: string; emAndamento?: boolean }) {
  return <div className="cvr" onClick={clicarNoMarkdown}><Suspense fallback={<div className="cvr-espera">{texto}</div>}><Texto texto={texto} emAndamento={emAndamento} /></Suspense></div>;
}
