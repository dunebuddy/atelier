// Desenho de diagramas Mermaid, feito no app (a biblioteca só carrega quando aparece o primeiro diagrama).
// O editor de documento usa direto; o leitor de Markdown e o de arquivo .mmd recebem o SVG pronto, porque a moldura
// onde o Markdown aparece não roda script.

let proximo = 0;

/** O SVG do diagrama; lança erro (a primeira linha da mensagem do Mermaid) se o código não desenha. */
export async function desenharMermaid(codigo: string): Promise<string> {
  const id = `mermaid-${++proximo}`;
  try {
    const { default: m } = await import("mermaid");
    const escuro = getComputedStyle(document.documentElement).colorScheme.includes("dark");
    m.initialize({ startOnLoad: false, theme: escuro ? "dark" : "default", securityLevel: "strict", fontFamily: "inherit" });
    return (await m.render(id, codigo)).svg;
  } catch (e) {
    // o Mermaid deixa no documento a caixa do desenho que falhou
    document.getElementById("d" + id)?.remove();
    throw new Error(e instanceof Error ? e.message.split("\n")[0] : String(e));
  }
}

function desescapar(s: string) {
  return s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, "&");
}

function escapar(s: string) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** Um diagrama (ou o erro dele) pronto para pôr numa moldura. */
export async function diagramaHtml(codigo: string): Promise<string> {
  try {
    return `<div class="diagrama">${await desenharMermaid(codigo)}</div>`;
  } catch (e) {
    return `<div class="diagrama-erro">Diagrama com erro: ${escapar((e as Error).message)}</div><pre><code>${escapar(codigo)}</code></pre>`;
  }
}

/** Troca os blocos ```mermaid do HTML que o marked gerou pelo diagrama desenhado. */
export async function comDiagramas(html: string): Promise<string> {
  const re = /<pre><code class="language-mermaid">([\s\S]*?)<\/code><\/pre>/g;
  const blocos = [...html.matchAll(re)];
  if (!blocos.length) return html;
  const svgs = await Promise.all(blocos.map((b) => diagramaHtml(desescapar(b[1]))));
  let i = 0;
  return html.replace(re, () => svgs[i++]);
}

/** O CSS dos diagramas dentro da moldura. */
export const cssDiagrama =
  ".diagrama{margin:.8em 0;text-align:center;overflow:auto}.diagrama svg{max-width:100%;height:auto}" +
  ".diagrama-erro{color:#c2410c;font-size:13px;margin:.6em 0}";
