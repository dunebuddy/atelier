// Texto de verdade (saída de comando, log, arquivo lido): números de linha, quebra ligável, Ctrl+F e copiar.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Copy, Search, WrapText } from "lucide-react";
import { avisar, falhou, guardar, ler } from "../../ui";
import { acharNoTexto, partir, Pedaco, pedacoDe, pedacos } from "../../dados/linhas";
import { BarraBusca, copiar, useCtrlF, useTermo } from "./Busca";
import { ListaVirtual } from "./ListaVirtual";
import "./dados.css";

/** Sem quebra, uma linha enorme (um arquivo minificado) ainda é cortada, para a tela não travar. */
const SEM_QUEBRA = 4000;

export function VisorTexto({ texto, erro, antes }: {
  texto: string;
  /** a linha que não se deixa ler (a partir de 1): fica marcada e à vista */
  erro?: { linha: number; coluna: number } | null;
  /** botões de quem chamou, no começo da barra */
  antes?: React.ReactNode;
}) {
  const caixa = useRef<HTMLDivElement>(null);
  const regua = useRef<HTMLSpanElement>(null);
  const [quebrar, setQuebrar] = useState(() => ler("visor.quebrar", true));
  const [medida, setMedida] = useState({ largura: 600, letra: 7.3 });
  const linhas = useMemo(() => partir(texto), [texto]);
  const digitos = String(linhas.length).length;

  useLayoutEffect(() => {
    const el = caixa.current!;
    const medir = () => {
      const letra = (regua.current?.getBoundingClientRect().width ?? 0) / 100;
      if (el.clientWidth && letra) setMedida({ largura: el.clientWidth, letra });
    };
    const o = new ResizeObserver(medir);
    o.observe(el);
    document.fonts?.ready.then(medir);
    return () => o.disconnect();
  }, []);
  // a margem dos números, os respiros e a barra de rolagem
  const colunas = quebrar ? Math.max(20, Math.floor((medida.largura - 40) / medida.letra) - digitos) : SEM_QUEBRA;
  const lista = useMemo(() => pedacos(linhas, colunas), [linhas, colunas]);
  const comprida = useMemo(() => (quebrar ? 0 : lista.reduce((m, p) => Math.max(m, p.fim - p.inicio), 0)), [lista, quebrar]);

  const [buscando, setBuscando] = useState(false);
  const [foco, setFoco] = useState(0);
  const { digitado, termo, setDigitado } = useTermo();
  const [atual, setAtual] = useState(0);
  const [rolar, setRolar] = useState<{ i: number; vez: number } | null>(null);
  useCtrlF(caixa, useCallback(() => { setBuscando(true); setFoco((n) => n + 1); }, []));
  const { achados, mais } = useMemo(() => acharNoTexto(linhas, buscando ? termo : ""), [linhas, termo, buscando]);
  const porLinha = useMemo(() => {
    const m = new Map<number, number[]>();
    achados.forEach((a, i) => { const l = m.get(a.linha); if (l) l.push(i); else m.set(a.linha, [i]); });
    return m;
  }, [achados]);
  useEffect(() => setAtual(0), [achados]);
  useEffect(() => {
    if (achados[atual]) setRolar((r) => ({ i: pedacoDe(lista, achados[atual]), vez: (r?.vez ?? 0) + 1 }));
  }, [achados, atual, lista]);
  // sem quebra, o achado pode estar fora à direita
  useEffect(() => {
    const t = window.setTimeout(() => caixa.current?.querySelector("mark.atual")?.scrollIntoView({ block: "nearest", inline: "nearest" }), 30);
    return () => window.clearTimeout(t);
  }, [rolar]);
  useEffect(() => {
    if (erro) setRolar({ i: pedacoDe(lista, { linha: erro.linha - 1, coluna: Math.max(0, erro.coluna - 1) }), vez: 0 });
  }, [erro?.linha, erro?.coluna, lista]); // eslint-disable-line react-hooks/exhaustive-deps

  const pedaco = (p: Pedaco) => {
    const t = linhas[p.linha];
    const marcas = porLinha.get(p.linha);
    if (!marcas) return t.slice(p.inicio, p.fim);
    const partes: React.ReactNode[] = [];
    let de = p.inicio;
    for (const i of marcas) {
      const a = Math.max(de, achados[i].coluna), b = Math.min(p.fim, achados[i].coluna + termo.length);
      if (b <= a) continue;
      partes.push(t.slice(de, a), <mark key={i} className={i === atual ? "atual" : undefined}>{t.slice(a, b)}</mark>);
      de = b;
    }
    partes.push(t.slice(de, p.fim));
    return partes;
  };

  return (
    <div className="vd-caixa" ref={caixa}>
      <div className="vd-barra">
        {antes}
        <span className="vd-conta">{linhas.length} {linhas.length === 1 ? "linha" : "linhas"}</span>
        <span className="vd-vao" />
        <button className="btn-icone" title="Procurar (Ctrl+F)" onClick={() => { setBuscando(true); setFoco((n) => n + 1); }}><Search size={14} /></button>
        <button className={`btn${quebrar ? " vd-ligado" : ""}`} aria-pressed={quebrar} title="Quebrar as linhas compridas"
          onClick={() => { setQuebrar(!quebrar); guardar("visor.quebrar", !quebrar); }}><WrapText size={14} /> Quebrar</button>
        <button className="btn" onClick={() => copiar(texto, avisar, falhou, "Texto copiado.")}><Copy size={14} /> Copiar</button>
      </div>
      {buscando && <BarraBusca valor={digitado} mudar={setDigitado} atual={atual} total={achados.length} mais={mais} foco={foco} onde="no texto"
        ir={(p) => setAtual((a) => (achados.length ? (a + p + achados.length) % achados.length : 0))} fechar={() => setBuscando(false)} />}
      <span ref={regua} className="vd-regua" aria-hidden>{"0".repeat(100)}</span>
      <ListaVirtual total={lista.length} rolarPara={rolar} largura={quebrar ? undefined : `${comprida + digitos + 4}ch`} linha={(i) => {
        const p = lista[i];
        return (
          <div key={i} className={`vd-linha${erro && p.linha === erro.linha - 1 ? " vd-erro-linha" : ""}`}>
            <span className="vd-numero" style={{ width: `${digitos + 1}ch` }}>{p.inicio ? "" : p.linha + 1}</span>
            <span className="vd-texto">{pedaco(p)}</span>
          </div>
        );
      }} />
    </div>
  );
}
