// Desenho de diagramas Mermaid, feito no app (a biblioteca só carrega quando aparece o primeiro diagrama).
// O editor de documento usa direto; o leitor de Markdown e o de arquivo .mmd recebem o SVG pronto, porque a moldura
// onde o Markdown aparece não roda script.

let proximo = 0;

/** O SVG do diagrama; lança erro (a primeira linha da mensagem do Mermaid) se o código não desenha. */
export async function desenharMermaid(codigo: string, comCoresDoTema = false): Promise<string> {
  const id = `mermaid-${++proximo}`;
  try {
    const { default: m } = await import("mermaid");
    const escuro = getComputedStyle(document.documentElement).colorScheme.includes("dark");
    const tema = comCoresDoTema ? { theme: "base" as const, themeVariables: coresDoTema(escuro) } : { theme: escuro ? ("dark" as const) : ("default" as const), themeVariables: {} };
    // o Gantt se mede pela largura da página e depois encolhe: a letra some; na conversa ele já nasce na largura do cartão, com a data curta (a completa se atropela)
    m.initialize({ startOnLoad: false, ...tema, ...(comCoresDoTema && { gantt: { useWidth: 640, axisFormat: "%d/%m" } }), securityLevel: "strict", fontFamily: "inherit" });
    return (await m.render(id, codigo)).svg;
  } catch (e) {
    // o Mermaid deixa no documento a caixa do desenho que falhou
    document.getElementById("d" + id)?.remove();
    throw new Error(e instanceof Error ? e.message.split("\n")[0] : String(e));
  }
}

/** As variáveis do tema em `#rrggbb`: o Mermaid não entende `var()`, `color-mix()` nem transparência. */
function coresDoTema(escuro: boolean) {
  const sonda = document.body.appendChild(document.createElement("i"));
  const ler = (nome: string) => {
    sonda.style.color = `var(${nome})`;
    const c = getComputedStyle(sonda).color;
    const n = c.match(/-?[\d.]+(e-?\d+)?/g)?.map(Number) ?? [0, 0, 0];
    // `rgb(...)` vem de 0 a 255; `color(srgb ...)`, que é o que o color-mix devolve, de 0 a 1
    const k = c.startsWith("color(") ? 255 : 1;
    return { rgb: [n[0] * k, n[1] * k, n[2] * k], a: n[3] ?? 1 };
  };
  const fundo = ler("--bg-elev").rgb;
  const cor = (nome: string) => {
    const { rgb, a } = ler(nome);
    return "#" + rgb.map((v, i) => Math.round(Math.max(0, Math.min(255, v * a + fundo[i] * (1 - a)))).toString(16).padStart(2, "0")).join("");
  };
  const [bg, elev, texto, texto2, borda, forte, acento, suave, sobre] = ["--bg", "--bg-elev", "--texto", "--texto-2", "--borda", "--borda-forte", "--acento", "--acento-suave", "--acento-texto"].map(cor);
  sonda.remove();
  return {
    darkMode: escuro, background: elev, textColor: texto, titleColor: texto, lineColor: texto2, edgeLabelBackground: elev,
    primaryColor: bg, primaryTextColor: texto, primaryBorderColor: acento, mainBkg: bg, nodeBorder: acento,
    secondaryColor: suave, secondaryTextColor: texto, secondaryBorderColor: forte, tertiaryColor: bg, tertiaryTextColor: texto, tertiaryBorderColor: borda,
    clusterBkg: elev, clusterBorder: forte, noteBkgColor: suave, noteTextColor: texto, noteBorderColor: forte,
    actorBkg: bg, actorBorder: acento, actorTextColor: texto, actorLineColor: forte, signalColor: texto2, signalTextColor: texto, labelBoxBkgColor: bg, labelTextColor: texto, loopTextColor: texto,
    sectionBkgColor: suave, sectionBkgColor2: suave, altSectionBkgColor: elev, gridColor: forte, todayLineColor: acento,
    taskBkgColor: acento, taskBorderColor: acento, taskTextColor: sobre, taskTextLightColor: sobre, taskTextDarkColor: texto, taskTextOutsideColor: texto,
    activeTaskBkgColor: suave, activeTaskBorderColor: acento, doneTaskBkgColor: forte, doneTaskBorderColor: texto2,
  };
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
