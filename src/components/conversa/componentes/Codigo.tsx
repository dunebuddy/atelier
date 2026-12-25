import { createContext, createElement, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { ListOrdered, Maximize2, WrapText, X } from "lucide-react";
import { Copiar } from "./Copiar";
import { dividirEmLinhas, semLinhaFinalVazia, type No } from "./linhasCodigo";
import { lowlight } from "./lowlightCompartilhado";

/** Quando `true`, o bloco de código ainda está em streaming: pula `lowlight.highlight()` até estabilizar/fechar. */
export const CodigoEmStreamingContext = createContext(false);

const desenhar = (n: No, i: number): ReactNode =>
  n.type === "text" ? n.value : createElement("span", { key: i, className: n.properties?.className?.join(" ") }, n.children?.map(desenhar));

interface Modos { quebra: boolean; numeros: boolean }

/** Quebra de linha, numeração, expandir e copiar: a barra do cabeçalho (a mesma no bloco e na leitura ampla). */
function Barra({ modos, mudar, codigo, expandido, alternarExpandido }: {
  modos: Modos; mudar: (m: Partial<Modos>) => void; codigo: string; expandido: boolean; alternarExpandido: () => void;
}) {
  const tituloQuebra = modos.quebra ? "Sem quebra de linha" : "Quebrar linhas";
  const tituloNumeros = modos.numeros ? "Esconder a numeração das linhas" : "Numerar linhas";
  const tituloExpandir = expandido ? "Fechar a leitura ampla" : "Leitura ampla";
  return (
    <div className="nc-codigo-acoes">
      <button type="button" className={`btn-icone mini ${modos.quebra ? "ativo" : ""}`} title={tituloQuebra} aria-label={tituloQuebra} aria-pressed={modos.quebra}
        onClick={() => mudar({ quebra: !modos.quebra })}><WrapText size={13} /></button>
      <button type="button" className={`btn-icone mini ${modos.numeros ? "ativo" : ""}`} title={tituloNumeros} aria-label={tituloNumeros} aria-pressed={modos.numeros}
        onClick={() => mudar({ numeros: !modos.numeros })}><ListOrdered size={13} /></button>
      <button type="button" className="btn-icone mini" title={tituloExpandir} aria-label={tituloExpandir} onClick={alternarExpandido}>
        {expandido ? <X size={13} /> : <Maximize2 size={13} />}
      </button>
      <Copiar texto={() => codigo} titulo="Copiar o código" />
    </div>
  );
}

function Corpo({ nos, codigo, modos }: { nos: No[] | null; codigo: string; modos: Modos }) {
  const linhas = useMemo(
    () => (modos.numeros ? semLinhaFinalVazia(dividirEmLinhas(nos ?? [{ type: "text", value: codigo }])) : null),
    [modos.numeros, nos, codigo],
  );
  if (!linhas) return <pre><code>{nos ? nos.map(desenhar) : codigo}</code></pre>;
  const largura = `${String(linhas.length).length}ch`;
  return (
    <pre><code>
      {linhas.map((nosDaLinha, i) => (
        <span key={i} className="nc-linha">
          <span className="nc-linha-num" aria-hidden="true" style={{ minWidth: largura }}>{i + 1}</span>
          <span className="nc-linha-txt">{nosDaLinha.map(desenhar)}</span>
        </span>
      ))}
    </code></pre>
  );
}

/** A leitura ampla: janela sobre o app, fecha com Esc ou clicando fora. */
function LeituraAmpla({ fechar, ...p }: { fechar: () => void; meta: string } & Omit<Parameters<typeof Barra>[0], "expandido" | "alternarExpandido"> & { nos: No[] | null }) {
  const dialogoRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const anterior = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialogoRef.current?.focus();
    const tecla = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); fechar(); } };
    window.addEventListener("keydown", tecla, true);
    return () => {
      window.removeEventListener("keydown", tecla, true);
      anterior?.focus();
    };
  }, [fechar]);
  return createPortal(
    <div className="nc-codigo-fundo" onMouseDown={(e) => { if (e.target === e.currentTarget) fechar(); }}>
      <div ref={dialogoRef} tabIndex={-1} className={`nc-codigo nc-codigo-modal ${p.modos.quebra ? "quebra" : ""}`} role="dialog" aria-modal="true" aria-label="Leitura ampla">
        <div className="nc-codigo-cab">
          <span>{p.meta}</span>
          <Barra modos={p.modos} mudar={p.mudar} codigo={p.codigo} expandido alternarExpandido={fechar} />
        </div>
        <Corpo nos={p.nos} codigo={p.codigo} modos={p.modos} />
      </div>
    </div>,
    document.body,
  );
}

export function Codigo({ linguagem, codigo, streaming }: { linguagem?: string; codigo: string; streaming?: boolean }) {
  const [modos, setModos] = useState<Modos>({ quebra: false, numeros: false });
  const [aberto, setAberto] = useState(false);
  const streamingCtx = useContext(CodigoEmStreamingContext);
  const emStreaming = streaming ?? streamingCtx;
  const nos = useMemo(() => {
    if (emStreaming) return null;
    const arvore = linguagem && lowlight.registered(linguagem) ? (lowlight.highlight(linguagem, codigo) as unknown as No) : null;
    return arvore ? arvore.children ?? [] : null;
  }, [linguagem, codigo, emStreaming]);
  const total = useMemo(() => semLinhaFinalVazia(codigo.split("\n").map((l) => (l ? [l] : []))).length, [codigo]);
  const meta = `${linguagem || "texto"}${total > 1 ? ` · ${total} linhas` : ""}`;
  const mudar = (m: Partial<Modos>) => setModos((a) => ({ ...a, ...m }));
  return (
    <div className={`nc-codigo ${modos.quebra ? "quebra" : ""} ${modos.quebra || modos.numeros ? "tem-modo" : ""}`} tabIndex={-1}>
      <div className="nc-codigo-cab">
        <span>{meta}</span>
        <Barra modos={modos} mudar={mudar} codigo={codigo} expandido={false} alternarExpandido={() => setAberto(true)} />
      </div>
      <Corpo nos={nos} codigo={codigo} modos={modos} />
      {aberto && <LeituraAmpla fechar={() => setAberto(false)} meta={meta} modos={modos} mudar={mudar} codigo={codigo} nos={nos} />}
    </div>
  );
}
