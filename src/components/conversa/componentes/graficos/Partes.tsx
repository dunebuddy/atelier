// Partes de um todo: rosca, pizza ou uma barra só.
import { useState } from "react";
import { Legenda, Quadro, cor, CaixaDaDica, useLargura } from "./comum";
import { numero } from "../formato";

export function Partes({ titulo, nota, nomes, valores, formato = "rosca", unidade = "" }: {
  titulo?: string; nota?: string; nomes: string[]; valores: number[]; formato?: "rosca" | "pizza" | "barra"; unidade?: string;
}) {
  const [ref, largura] = useLargura();
  const [i, setI] = useState<number | null>(null);
  const total = valores.reduce((a, b) => a + b, 0) || 1;
  const pct = (v: number) => `${numero(Math.round((v / total) * 1000) / 10)}%`;
  const R = 82, r = formato === "rosca" ? 52 : 0, C = 90;
  let soma = 0;
  const fatias = valores.map((v) => {
    const a0 = (soma / total) * 2 * Math.PI - Math.PI / 2;
    soma += v;
    const a1 = (soma / total) * 2 * Math.PI - Math.PI / 2 - (v === total ? 0.0001 : 0);
    const p = (a: number, raio: number) => `${C + raio * Math.cos(a)},${C + raio * Math.sin(a)}`;
    const g = a1 - a0 > Math.PI ? 1 : 0;
    return r ? `M${p(a0, R)}A${R},${R} 0 ${g} 1 ${p(a1, R)}L${p(a1, r)}A${r},${r} 0 ${g} 0 ${p(a0, r)}Z` : `M${C},${C}L${p(a0, R)}A${R},${R} 0 ${g} 1 ${p(a1, R)}Z`;
  });
  const linha = (k: number) => ({ nome: nomes[k], valor: `${numero(valores[k])}${unidade} · ${pct(valores[k])}`, cor: cor(k) });
  return (
    <Quadro titulo={titulo} nota={nota} tabela={{ cabecalho: ["", "Valor", "Parte"], linhas: nomes.map((n, k) => [n, valores[k], pct(valores[k])]) }}>
      <div className="nc-plano" ref={ref} onMouseLeave={() => setI(null)}>
        {formato === "barra" ? (
          <>
            <div className="nc-barra-unica">
              {valores.map((v, k) => (
                <span key={k} tabIndex={0} aria-label={`${nomes[k]}: ${numero(v)}${unidade}, ${pct(v)}`}
                  className={i != null && i !== k ? "apagada" : ""} style={{ flex: v, background: cor(k), color: `var(--serie-texto-${(k % 6) + 1})` }}
                  onMouseEnter={() => setI(k)} onFocus={() => setI(k)} onBlur={() => setI(null)}>{(v / total) * largura > 44 ? pct(v) : ""}</span>
              ))}
            </div>
            <Legenda nomes={nomes} />
            {i != null && <CaixaDaDica largura={largura} d={{ x: ((valores.slice(0, i).reduce((a, b) => a + b, 0) + valores[i] / 2) / total) * largura, y: 56, titulo: nomes[i], linhas: [linha(i)] }} />}
          </>
        ) : (
          <div className="nc-rosca">
            <svg width={180} height={180} role="img" aria-label={titulo ?? "Partes de um todo"}>
              {fatias.map((d, k) => (
                <path key={k} d={d} fill={cor(k)} stroke="var(--bg-elev)" strokeWidth={2} className={i != null && i !== k ? "apagada" : ""}
                  tabIndex={0} onMouseEnter={() => setI(k)} onFocus={() => setI(k)} onBlur={() => setI(null)} />
              ))}
              {formato === "rosca" && (
                <g textAnchor="middle">
                  <text x={C} y={C - 2} className="nc-centro">{numero(i == null ? total : valores[i])}{unidade}</text>
                  <text x={C} y={C + 16} className="nc-eixo">{i == null ? "no total" : nomes[i]}</text>
                </g>
              )}
            </svg>
            <ul>
              {nomes.map((n, k) => (
                <li key={k} className={i === k ? "nc-sobre" : ""} onMouseEnter={() => setI(k)}>
                  <i style={{ background: cor(k) }} /><span>{n}</span><b>{numero(valores[k])}{unidade}</b><em>{pct(valores[k])}</em>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </Quadro>
  );
}
