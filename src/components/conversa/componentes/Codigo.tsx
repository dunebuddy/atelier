import { createElement, type ReactNode } from "react";
import { common, createLowlight } from "lowlight";
import { ComCopiar } from "./Copiar";

const lowlight = createLowlight(common);
interface No { type: string; value?: string; children?: No[]; properties?: { className?: string[] } }
const desenhar = (n: No, i: number): ReactNode =>
  n.type === "text" ? n.value : createElement("span", { key: i, className: n.properties?.className?.join(" ") }, n.children?.map(desenhar));

export function Codigo({ linguagem, codigo }: { linguagem?: string; codigo: string }) {
  const arvore = linguagem && lowlight.registered(linguagem) ? (lowlight.highlight(linguagem, codigo) as unknown as No) : null;
  return (
    <ComCopiar className="nc-codigo" texto={() => codigo} titulo="Copiar o código">
      <div className="nc-codigo-cab"><span>{linguagem || "texto"}</span></div>
      <pre><code>{arvore ? arvore.children?.map(desenhar) : codigo}</code></pre>
    </ComCopiar>
  );
}
