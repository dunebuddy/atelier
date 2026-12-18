import { memo, useEffect, useMemo, useState } from "react";
import { comDiagramas } from "../../mermaid";
import { guardarMermaidEmCache, limparHtml, obterMermaidEmCache } from "./conteudoMapa";

type MarkedModulo = typeof import("marked");

/**
 * Renderiza Markdown formatado (marked + sanitização + diagramas ```mermaid assíncronos).
 * Regra sagrada: clique simples em links NUNCA navega — só Ctrl/Cmd+clique (quando `aoAbrirUrl` existe).
 */
export const MarkdownMapa = memo(function MarkdownMapa({
  texto,
  pasta,
  md,
  className,
  aoAbrirUrl,
}: {
  texto: string;
  pasta: string;
  md: MarkedModulo | null;
  className?: string;
  aoAbrirUrl?: (url: string) => void;
}) {
  const htmlBase = useMemo(() => {
    if (!md || !texto.trim()) return null;
    try {
      const bruto = md.marked.parse(texto, { async: false }) as string;
      return limparHtml(bruto, pasta);
    } catch {
      return null;
    }
  }, [md, texto, pasta]);

  const temMermaid = !!htmlBase && htmlBase.includes('class="language-mermaid"');
  const chaveMermaid = temMermaid ? `${document.documentElement.getAttribute("data-tema") ?? ""}|${htmlBase}` : "";
  const [htmlFinal, setHtmlFinal] = useState<string | null>(() =>
    temMermaid ? obterMermaidEmCache(chaveMermaid) ?? htmlBase : htmlBase,
  );

  useEffect(() => {
    if (!htmlBase) {
      setHtmlFinal(null);
      return;
    }
    if (!temMermaid) {
      setHtmlFinal(htmlBase);
      return;
    }
    const emCache = obterMermaidEmCache(chaveMermaid);
    if (emCache !== undefined) {
      setHtmlFinal(emCache);
      return;
    }
    setHtmlFinal(htmlBase);
    let vivo = true;
    comDiagramas(htmlBase)
      .then((renderizado) => {
        guardarMermaidEmCache(chaveMermaid, renderizado);
        if (vivo) setHtmlFinal(renderizado);
      })
      .catch(() => {
        /* mantém bloco de código original se Mermaid falhar */
      });
    return () => { vivo = false; };
  }, [htmlBase, temMermaid, chaveMermaid]);

  const cls = className ? `mp-md ${className}` : "mp-md";

  if (htmlFinal == null) {
    return <div className={cls} style={{ whiteSpace: "pre-wrap" }}>{texto}</div>;
  }

  return (
    <div
      className={cls}
      dangerouslySetInnerHTML={{ __html: htmlFinal }}
      onClick={(e) => {
        // Regra sagrada: clique simples em link dentro do Markdown NUNCA navega sozinho!
        const a = (e.target as HTMLElement).closest("a, area");
        if (a) {
          e.preventDefault();
          if ((e.ctrlKey || e.metaKey) && aoAbrirUrl) {
            const href = a.getAttribute("href");
            if (href && /^https?:\/\//i.test(href)) {
              aoAbrirUrl(href);
            }
          }
        }
      }}
    />
  );
});
