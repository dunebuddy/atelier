// A caixa da consulta jq. O jq só é baixado quando a caixa abre, e sai da memória quando ela fecha.
import { useEffect, useRef, useState } from "react";
import { Copy, Play, Square, X } from "lucide-react";
import { avisar, falhou } from "../../ui";
import { paraCopiar } from "../../dados/arvore";
import { copiar } from "./Busca";

export interface Saidas { saidas: unknown[]; total: number; expr: string }

export function Consulta({ entrada, resultado, mostrar, fechar }: {
  /** o documento em JSON, pedido na primeira consulta */
  entrada: () => string;
  resultado: Saidas | null;
  mostrar: (r: Saidas | null) => void;
  fechar: () => void;
}) {
  const [expr, setExpr] = useState("");
  const [rodando, setRodando] = useState(false);
  const [erro, setErro] = useState<string | null>(null);
  const jq = useRef<{ w: Worker; temEntrada: boolean } | null>(null);
  const campo = useRef<HTMLInputElement>(null);
  const criar = () => (jq.current ??= { w: new Worker(new URL("../../dados/jq.worker.ts", import.meta.url), { type: "module" }), temEntrada: false });
  const soltar = () => { jq.current?.w.terminate(); jq.current = null; setRodando(false); };
  useEffect(() => { criar(); campo.current?.focus(); return soltar; }, []); // eslint-disable-line react-hooks/exhaustive-deps
  // o documento mudou: o jq recebe o novo na próxima consulta
  useEffect(() => { if (jq.current) jq.current.temEntrada = false; }, [entrada]);

  const rodar = () => {
    if (!expr.trim() || rodando) return;
    setErro(null);
    let doc: string | undefined;
    const atual = criar();
    try {
      if (!atual.temEntrada) doc = entrada();
    } catch {
      return setErro("Este dado aponta para si mesmo e não vira JSON.");
    }
    setRodando(true);
    atual.w.onmessage = (e) => {
      setRodando(false);
      if (e.data.erro != null) { setErro(e.data.erro); mostrar(null); }
      else mostrar({ saidas: e.data.saidas, total: e.data.total, expr });
    };
    atual.w.onerror = (e) => { soltar(); setErro(e.message || "o jq caiu (talvez por falta de memória)"); };
    atual.temEntrada = true;
    atual.w.postMessage({ entrada: doc, expr });
  };

  return (
    <div className="vd-consulta">
      <div className="vd-consulta-linha">
        <span className="vd-jq">jq</span>
        <input ref={campo} className="campo mono" spellCheck={false} placeholder={'.itens[] | select(.estado == "erro")'} value={expr} onChange={(e) => setExpr(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") { e.preventDefault(); rodar(); }
            if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); fechar(); }
          }} />
        {rodando
          ? <button className="btn" onClick={soltar}><Square size={11} fill="currentColor" /> Parar</button>
          : <button className="btn primario" disabled={!expr.trim()} onClick={rodar}><Play size={13} /> Consultar</button>}
        <button className="btn-icone" title="Fechar a consulta (Esc)" onClick={fechar}><X size={15} /></button>
      </div>
      {erro && <pre className="vd-aviso erro">{erro}</pre>}
      {rodando && <div className="vd-conta">consultando…</div>}
      {resultado && !rodando && (
        <div className="vd-consulta-linha">
          <span className="vd-conta">
            {resultado.total === 0 ? "nenhum resultado" : resultado.total === 1 ? "1 resultado" : `${resultado.total} resultados (mostrados como lista)`}
            {resultado.total > resultado.saidas.length ? ` · à vista os primeiros ${resultado.saidas.length}` : ""}
          </span>
          <span className="vd-vao" />
          <button className="btn" onClick={() => mostrar(null)}>Ver o documento</button>
          <button className="btn" disabled={!resultado.total}
            onClick={() => copiar(resultado.saidas.map((s) => paraCopiar(s)).join("\n"), avisar, falhou, "Resultado copiado.")}><Copy size={13} /> Copiar resultado</button>
        </div>
      )}
    </div>
  );
}
