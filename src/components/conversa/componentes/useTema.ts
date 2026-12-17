import { useEffect, useState } from "react";

/** Muda quando o tema (ou as cores dos gráficos) muda: é no <html> que ele se escreve. Para o que não lê CSS vivo
 *  (diagrama, molduras) desenhar de novo. */
export function useTema(): number {
  const [vez, setVez] = useState(0);
  useEffect(() => {
    const o = new MutationObserver(() => setVez((v) => v + 1));
    o.observe(document.documentElement, { attributes: true, attributeFilter: ["data-tema", "style"] });
    return () => o.disconnect();
  }, []);
  return vez;
}
