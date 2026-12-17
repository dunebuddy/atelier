// O desenho livre (SVG) e o simulador (HTML) do agente, cada um na sua moldura isolada (moldura.ts).
import { useEffect, useMemo, useRef, useState } from "react";
import { Aviso } from "./Aviso";
import { ComCopiar } from "./Copiar";
import { estiloDaMoldura, moldura, semWebRTC } from "./moldura";
import { useTema } from "./useTema";

export function VerCodigo({ codigo }: { codigo: string }) {
  return (
    <details className="nc-ver-codigo">
      <summary>Ver o código</summary>
      <ComCopiar texto={() => codigo} titulo="Copiar o código"><pre>{codigo}</pre></ComCopiar>
    </details>
  );
}

/** A proporção do desenho, pelo `viewBox` (ou largura e altura); sem isso, uma altura fixa. */
function formaDe(svg: string) {
  const n = "([\\d.]+)";
  const m = new RegExp(`viewBox\\s*=\\s*["']\\s*-?${n}[\\s,]+-?${n}[\\s,]+${n}[\\s,]+${n}`, "i").exec(svg);
  const [l, a] = m ? [+m[3], +m[4]] : [+(/<svg[^>]*\swidth\s*=\s*["']([\d.]+)(px)?["']/i.exec(svg)?.[1] ?? 0), +(/<svg[^>]*\sheight\s*=\s*["']([\d.]+)(px)?["']/i.exec(svg)?.[1] ?? 0)];
  return l > 0 && a > 0 ? { aspectRatio: `${l} / ${a}`, maxHeight: 560 } : { height: 320 };
}

export function Desenho({ svg, titulo }: { svg: string; titulo?: string }) {
  const tema = useTema();
  const m = useMemo(() => moldura(svg, `${estiloDaMoldura()}body>svg{display:block;width:100%;height:100vh}`, false), [svg, tema]);
  return (
    <div className="nc-cartao nc-pilha">
      {titulo && <header className="nc-cartao-cab"><h3>{titulo}</h3></header>}
      <iframe className="nc-moldura" title={titulo ?? "Desenho do agente"} {...m} style={formaDe(svg)} />
      <VerCodigo codigo={svg} />
    </div>
  );
}

export function Simulador({ html, titulo, altura, feito, aoMandar }: {
  html: string; titulo?: string; altura?: number;
  /** já respondido: o que foi mandado; o simulador continua mexendo, mas não manda mais */
  feito?: string; aoMandar: (texto: string) => void;
}) {
  const tema = useTema();
  const quadro = useRef<HTMLIFrameElement>(null);
  const [liberado, setLiberado] = useState<boolean | null>(null);
  const [medida, setMedida] = useState(altura ?? 220);
  const [pedido, setPedido] = useState<string | null>(null);
  const [barrado, setBarrado] = useState<string | null>(null);
  useEffect(() => { let vivo = true; void semWebRTC().then((v) => { if (vivo) setLiberado(v); }); return () => { vivo = false; }; }, []);
  // refeito só quando o código ou o tema muda, para os controles não voltarem ao começo
  const m = useMemo(() => (liberado ? moldura(html, estiloDaMoldura(), true) : null), [html, tema, liberado]);
  useEffect(() => {
    const ouvir = (e: MessageEvent) => {
      if (!quadro.current || e.source !== quadro.current.contentWindow) return;
      const d = e.data as { enviar?: unknown; link?: unknown; altura?: unknown } | null;
      if (typeof d?.enviar === "string" && d.enviar.trim()) setPedido(d.enviar.slice(0, 4000));
      if (typeof d?.link === "string") setBarrado(d.link.slice(0, 300));
      if (typeof d?.altura === "number" && !altura) setMedida(Math.min(Math.max(d.altura, 60), 600));
    };
    window.addEventListener("message", ouvir);
    return () => window.removeEventListener("message", ouvir);
  }, [altura]);
  return (
    <div className="nc-cartao nc-pilha">
      {titulo && <header className="nc-cartao-cab"><h3>{titulo}</h3></header>}
      {m && <iframe ref={quadro} className="nc-moldura" title={titulo ?? "Simulador do agente"} {...m} style={{ height: medida }} />}
      {liberado === false && <Aviso tom="atencao" titulo="O simulador não roda neste computador" texto="O atelier não conseguiu fechar o WebRTC, por onde um script poderia mandar dados para fora. O código está logo abaixo." />}
      {barrado !== null && <p className="nc-fraco">O simulador tentou abrir um endereço e foi barrado: <code>{barrado}</code></p>}
      {pedido !== null && !feito && (
        <div className="nc-perg-pe">
          <span className="nc-fraco nc-pedido">Mandar ao agente: “{pedido}”?</span><span className="nc-vao" />
          <button type="button" className="btn" onClick={() => setPedido(null)}>Não</button>
          <button type="button" className="btn primario" onClick={() => { aoMandar(pedido); setPedido(null); }}>Mandar</button>
        </div>
      )}
      {feito && <p className="nc-fraco">Mandado: {feito}</p>}
      <VerCodigo codigo={html} />
    </div>
  );
}
