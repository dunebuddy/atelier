// A fonte de emojis para as molduras isoladas (o Markdown aberto no atelier): elas não enxergam as fontes do app nem
// podem buscá-las, então a fonte vai escrita dentro do HTML, só quando há emoji nele.
import { useEffect, useState } from "react";
import endereco from "./atelier-emoji.woff2?url";
import css from "./emojis.css?raw";

const TEM_EMOJI = /\p{Extended_Pictographic}|\p{Regional_Indicator}/u;
/** Os códigos que a família do texto recebe (sem os algarismos, que são da fonte do texto). */
const FAIXAS = /unicode-range: ([^;]+);/.exec(css)?.[1] ?? "U+1F000-1FAFF";

let pedido: Promise<string> | null = null;
function buscar(): Promise<string> {
  pedido ??= fetch(endereco)
    .then((r) => r.blob())
    .then((b) => new Promise<string>((ok, erro) => {
      const l = new FileReader();
      l.onload = () => ok(String(l.result).replace(/^data:[^,]*,/, ""));
      l.onerror = () => erro(l.error);
      l.readAsDataURL(b);
    }))
    .then((b64) => `@font-face{font-family:"Atelier Emoji";font-weight:100 900;src:url(data:font/woff2;base64,${b64}) format("woff2");unicode-range:${FAIXAS}}`)
    .catch(() => { pedido = null; return ""; });
  return pedido;
}

/** O CSS da fonte para pôr no HTML da moldura; null enquanto carrega, vazio se o texto não tem emoji. */
export function useFonteEmojis(html: string): string | null {
  const precisa = TEM_EMOJI.test(html);
  const [fonte, setFonte] = useState<string | null>(null);
  useEffect(() => {
    if (!precisa) return;
    let vivo = true;
    void buscar().then((f) => { if (vivo) setFonte(f); });
    return () => { vivo = false; };
  }, [precisa]);
  return precisa ? fonte : "";
}
