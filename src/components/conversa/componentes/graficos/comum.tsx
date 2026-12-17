// O que os gráficos dividem: largura do painel, escala, legenda, a dica do mouse e a vista em tabela.
import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { numero } from "../formato";

export interface Serie { nome: string; valores: (number | null)[] }

export const cor = (i: number) => `var(--serie-${(i % 6) + 1})`;

export function useLargura(): [RefObject<HTMLDivElement | null>, number] {
  const ref = useRef<HTMLDivElement>(null);
  const [l, setL] = useState(600);
  useEffect(() => {
    const o = new ResizeObserver(([e]) => setL(Math.max(240, e.contentRect.width)));
    if (ref.current) o.observe(ref.current);
    return () => o.disconnect();
  }, []);
  return [ref, l];
}

/** Marcas redondas de zero (ou do menor, se negativo) até passar do maior. */
export function marcas(valores: number[], quantas = 4): number[] {
  const max = Math.max(0, ...valores), min = Math.min(0, ...valores);
  const cru = (max - min || 1) / quantas;
  const base = 10 ** Math.floor(Math.log10(cru));
  const passo = [1, 2, 2.5, 5, 10].map((m) => m * base).find((p) => p >= cru) ?? 10 * base;
  const r: number[] = [];
  for (let v = Math.floor(min / passo) * passo; v < max + passo - 1e-9; v += passo) r.push(+v.toFixed(6));
  return r;
}

export const curto = (n: number) =>
  Math.abs(n) >= 1e6 ? `${numero(n / 1e6)} mi` : Math.abs(n) >= 1e4 ? `${numero(n / 1e3)} mil` : numero(n);

export interface Dica { x: number; y: number; titulo: string; linhas: { cor?: string; nome: string; valor: string }[] }

export function CaixaDaDica({ d, largura }: { d: Dica | null; largura: number }) {
  if (!d) return null;
  const direita = d.x > largura * 0.6;
  return (
    <div className="nc-dica" style={{ left: d.x, top: d.y, transform: `translate(${direita ? "calc(-100% - 12px)" : "12px"}, -50%)` }}>
      <div className="nc-dica-titulo">{d.titulo}</div>
      {d.linhas.map((l, i) => <div key={i}>{l.cor && <i style={{ background: l.cor }} />}<b>{l.valor}</b><span>{l.nome}</span></div>)}
    </div>
  );
}

export function Legenda({ nomes, linha }: { nomes: string[]; linha?: boolean }) {
  return <div className="nc-legenda">{nomes.map((n, i) => <span key={i}><i className={linha ? "linha" : ""} style={{ background: cor(i) }} />{n}</span>)}</div>;
}

/** Título, o desenho e "ver os números" (a mesma coisa em tabela). */
export function Quadro({ titulo, nota, tabela, legenda, children }: {
  titulo?: string; nota?: string; tabela: { cabecalho: string[]; linhas: (string | number | null)[][] }; legenda?: ReactNode; children: ReactNode;
}) {
  const [numeros, setNumeros] = useState(false);
  return (
    <figure className="nc-grafico">
      <figcaption>
        <span>{titulo && <b>{titulo}</b>}{nota && <span className="nc-fraco">{nota}</span>}</span>
        <button onClick={() => setNumeros(!numeros)}>{numeros ? "Ver o gráfico" : "Ver os números"}</button>
      </figcaption>
      {numeros ? (
        <div className="nc-tabela"><div className="nc-tabela-rolo"><table>
          <thead><tr>{tabela.cabecalho.map((c, i) => <th key={i} className={i ? "num" : ""}>{c}</th>)}</tr></thead>
          <tbody>{tabela.linhas.map((l, i) => <tr key={i}>{l.map((v, j) => <td key={j} className={typeof v === "number" ? "num" : ""}>{typeof v === "number" ? numero(v) : v ?? "—"}</td>)}</tr>)}</tbody>
        </table></div></div>
      ) : <>{legenda}{children}</>}
    </figure>
  );
}
