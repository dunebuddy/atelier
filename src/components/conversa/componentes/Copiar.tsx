import { useState, type ReactNode } from "react";
import { Check, Copy } from "lucide-react";

/** O que copiar: um texto, ou a própria cópia (a tabela vai também com formatação). */
export type OQueCopiar = () => string | Promise<void>;

/** Copiar, com o visto de "copiado" no próprio botão. */
export function Copiar({ texto, titulo, className = "" }: { texto: OQueCopiar; titulo: string; className?: string }) {
  const [feito, setFeito] = useState(false);
  const t = feito ? "Copiado" : titulo;
  return (
    <button type="button" className={`btn-icone mini nc-copiar ${className}`} title={t} aria-label={t}
      onClick={() => {
        const c = texto();
        void (typeof c === "string" ? navigator.clipboard.writeText(c) : c).then(() => { setFeito(true); window.setTimeout(() => setFeito(false), 1500); });
      }}>
      {feito ? <Check size={13} /> : <Copy size={13} />}
    </button>
  );
}

/** Algo que se copia: o botão fica por cima, no canto, e só aparece com o mouse em cima ou o foco dentro. */
export function ComCopiar({ texto, titulo = "Copiar", className = "", children }: { texto: OQueCopiar; titulo?: string; className?: string; children: ReactNode }) {
  return (
    // o tabIndex deixa o toque dar foco ao bloco, e é o foco que mostra o botão onde não há mouse
    <div className={`nc-com-copiar ${className}`} tabIndex={-1}>
      {children}
      <Copiar texto={texto} titulo={titulo} />
    </div>
  );
}

/** Com formatação para quem entende HTML (documento, e-mail, planilha) e em markdown para quem só aceita texto. A
 *  primeira linha é o cabeçalho. */
export async function copiarTabela(linhas: string[][]) {
  const md = linhas.map((l) => `| ${l.map((c) => c.trim().replace(/\|/g, "\\|").replace(/\n/g, " ")).join(" | ")} |`);
  md.splice(1, 0, `|${" --- |".repeat(linhas[0]?.length ?? 0)}`);
  const texto = md.join("\n");
  const t = document.createElement("table");
  t.setAttribute("border", "1");
  linhas.forEach((l, i) => {
    const tr = t.insertRow();
    for (const c of l) { const x = document.createElement(i ? "td" : "th"); x.textContent = c.trim(); tr.append(x); }
  });
  const b = (s: string, type: string) => new Blob([s], { type });
  try { await navigator.clipboard.write([new ClipboardItem({ "text/html": b(t.outerHTML, "text/html"), "text/plain": b(texto, "text/plain") })]); }
  catch { await navigator.clipboard.writeText(texto); }
}
