// Gráfico de linhas no tempo, em SVG: até duas séries na mesma escala, com a leitura do ponto sob o mouse. Onde não há
// medição (o app fechado) a linha se interrompe.

import { useLayoutEffect, useRef, useState } from "react";
import { quandoFoi } from "./dados";

export interface SerieDoGrafico { nome: string; pontos: { t: number; v: number }[] }

const M = { cima: 10, direita: 12, baixo: 22, esquerda: 58 };

/** Um teto "redondo" para a escala: 1, 2 ou 5 vezes uma potência de dez. */
function teto(v: number) {
  if (v <= 0) return 1;
  const base = 10 ** Math.floor(Math.log10(v));
  return [1, 2, 2.5, 5, 10].map((k) => k * base).find((x) => x >= v)!;
}

export function Grafico({ series, de, ate, passo, escrever, altura = 170 }: {
  series: SerieDoGrafico[];
  de: number;
  ate: number;
  /** a distância normal entre dois pontos: bem mais que isso é um buraco */
  passo: number;
  escrever: (v: number) => string;
  altura?: number;
}) {
  const caixa = useRef<HTMLDivElement>(null);
  const [largura, setLargura] = useState(0);
  const [sob, setSob] = useState<number | null>(null);
  useLayoutEffect(() => {
    const el = caixa.current;
    if (!el) return;
    const medir = () => setLargura(el.clientWidth);
    medir();
    const o = new ResizeObserver(medir);
    o.observe(el);
    return () => o.disconnect();
  }, []);

  const w = Math.max(0, largura - M.esquerda - M.direita);
  const h = altura - M.cima - M.baixo;
  const max = teto(Math.max(0, ...series.flatMap((s) => s.pontos.map((p) => p.v))));
  // o eixo começa no primeiro dado: três dias de medição não ficam espremidos num canto de trinta
  const primeiro = Math.min(ate, ...series.flatMap((s) => (s.pontos[0] ? [s.pontos[0].t] : [])));
  const inicio = Math.max(de, Math.min(primeiro, ate - passo * 4));
  const x = (t: number) => M.esquerda + (w * (Math.max(t, inicio) - inicio)) / Math.max(1, ate - inicio);
  const y = (v: number) => M.cima + h - (h * v) / max;
  const tempos = [...new Set(series.flatMap((s) => s.pontos.map((p) => p.t)))].sort((a, b) => a - b);

  const caminho = (pontos: SerieDoGrafico["pontos"]) =>
    pontos.map((p, i) => `${i && p.t - pontos[i - 1].t <= passo * 2.5 ? "L" : "M"}${x(p.t).toFixed(1)},${y(p.v).toFixed(1)}`).join("");
  // ponto sem vizinho não desenha linha: vira um círculo
  const sozinhos = (pontos: SerieDoGrafico["pontos"]) =>
    pontos.filter((p, i) => (i === 0 || p.t - pontos[i - 1].t > passo * 2.5) && (i === pontos.length - 1 || pontos[i + 1].t - p.t > passo * 2.5));

  const mover = (e: React.MouseEvent<SVGSVGElement>) => {
    const px = e.clientX - e.currentTarget.getBoundingClientRect().left;
    let melhor: number | null = null;
    for (const t of tempos) if (melhor == null || Math.abs(x(t) - px) < Math.abs(x(melhor) - px)) melhor = t;
    setSob(melhor);
  };

  const longo = ate - inicio > 2 * 86_400_000;
  const marcasX = largura < 420 ? 3 : 5;

  return (
    <div className="dp-grafico" ref={caixa}>
      {series.length > 1 && (
        <div className="dp-legenda">
          {series.map((s, i) => <span key={s.nome}><i className={`dp-cor s${i + 1}`} />{s.nome}</span>)}
        </div>
      )}
      {largura > 0 && (
        <svg width={largura} height={altura} onMouseMove={mover} onMouseLeave={() => setSob(null)} role="img"
          aria-label={series.map((s) => s.nome).join(" e ")}>
          {[0, 0.5, 1].map((k) => (
            <g key={k}>
              <line className="dp-grade" x1={M.esquerda} x2={M.esquerda + w} y1={y(max * k)} y2={y(max * k)} />
              <text className="dp-eixo" x={M.esquerda - 6} y={y(max * k) + 4} textAnchor="end">{escrever(max * k)}</text>
            </g>
          ))}
          {Array.from({ length: marcasX }, (_, i) => inicio + ((ate - inicio) * i) / (marcasX - 1)).map((t, i) => (
            <text key={i} className="dp-eixo" x={x(t)} y={altura - 6} textAnchor={i === 0 ? "start" : i === marcasX - 1 ? "end" : "middle"}>
              {quandoFoi(t, longo ? "dia" : "hora")}
            </text>
          ))}
          {series.map((s, i) => (
            <g key={s.nome} className={`dp-serie s${i + 1}`}>
              <path d={caminho(s.pontos)} />
              {sozinhos(s.pontos).map((p) => <circle key={p.t} cx={x(p.t)} cy={y(p.v)} r={4} />)}
            </g>
          ))}
          {sob != null && (
            <g>
              <line className="dp-mira" x1={x(sob)} x2={x(sob)} y1={M.cima} y2={M.cima + h} />
              {series.map((s, i) => {
                const p = s.pontos.find((q) => q.t === sob);
                return p ? <circle key={s.nome} className={`dp-alvo s${i + 1}`} cx={x(p.t)} cy={y(p.v)} r={4.5} /> : null;
              })}
            </g>
          )}
        </svg>
      )}
      {sob != null && (
        <div className="dp-dica" style={x(sob) > largura / 2 ? { right: largura - x(sob) + 10 } : { left: x(sob) + 10 }}>
          <div className="dp-dica-quando">{quandoFoi(sob)}</div>
          {series.map((s, i) => {
            const p = s.pontos.find((q) => q.t === sob);
            return p ? <div key={s.nome}><i className={`dp-cor s${i + 1}`} />{s.nome}<strong>{escrever(p.v)}</strong></div> : null;
          })}
        </div>
      )}
    </div>
  );
}
