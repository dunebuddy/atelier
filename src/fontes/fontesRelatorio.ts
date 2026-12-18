// As fontes do atelier dentro do HTML que sai do app (exportação em HTML, PDF pela impressão e a prévia): o arquivo vai
// aberto em outro computador, sem Inter, Fraunces nem Cascadia instaladas, então as fontes vão escritas no próprio HTML
// (base64), com os mesmos nomes de família que o app usa. Só o recorte latino (português inteiro); o resto cai no sistema.
import inter from "@fontsource-variable/inter/files/inter-latin-wght-normal.woff2?url";
import fraunces from "@fontsource-variable/fraunces/files/fraunces-latin-wght-normal.woff2?url";
import cascadia from "@fontsource-variable/cascadia-code/files/cascadia-code-latin-wght-normal.woff2?url";
import { cssFonteEmojis, emBase64, TEM_EMOJI } from "./embutida";

const LATINO = "U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD";

let base: Promise<string> | null = null;
function faces(): Promise<string> {
  base ??= Promise.all([
    ["Inter Variable", inter, 100, 900],
    ["Fraunces Variable", fraunces, 100, 900],
    ["Cascadia Code Variable", cascadia, 200, 700],
  ].map(async ([nome, url, de, ate]) => {
    const b64 = await emBase64(String(url));
    return `@font-face{font-family:"${nome}";font-style:normal;font-weight:${de} ${ate};font-display:block;src:url(data:font/woff2;base64,${b64}) format("woff2");unicode-range:${LATINO}}`;
  })).then((l) => l.join("\n")).catch(() => { base = null; return ""; });
  return base;
}

/** O mesmo HTML com as fontes do atelier escritas dentro (a de emojis só se houver emoji nele). */
export async function comFontes(html: string): Promise<string> {
  const css = [await faces(), TEM_EMOJI.test(html) ? await cssFonteEmojis() : ""].filter(Boolean).join("\n");
  if (!css) return html;
  const estilo = `<style data-fontes>${css}</style>`;
  return /<\/head>/i.test(html) ? html.replace(/<\/head>/i, () => `${estilo}</head>`) : estilo + html;
}
