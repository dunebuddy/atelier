// Gráfico SVG no tempo, 100% em tokens do tema:
// - até duas séries (contínua e opcionalmente tracejada), com envelope/hastes de pico opcionais;
// - faixa inferior sutil de barras de contagem de amostras (para o detalhe de etapa);
// - lacunas reais preservadas (> 1.6 × passo interrompe a linha);
// - mira vertical sincronizável (hover move, clique fixa, Esc solta);
// - arraste horizontal (brush) para recortar [de, ate].

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { quandoFoi, vezes } from "./dados";

export interface PontoGrafico {
  t: number;
  v: number;
  pico?: number;
}

export interface SerieDoGrafico {
  nome: string;
  pontos: PontoGrafico[];
  tracejada?: boolean;
  /** se verdadeiro, desenha envelope/hastes translúcidas entre `v` e `pico` */
  mostrarPicos?: boolean;
}

const M_BASE = { cima: 10, direita: 14, baixo: 24, esquerda: 62 };

/** Um teto "redondo" para a escala: 1, 2, 2.5, 5 ou 10 vezes uma potência de dez. */
function teto(v: number) {
  if (v <= 0) return 1;
  const base = 10 ** Math.floor(Math.log10(v));
  return [1, 2, 2.5, 5, 10].map((k) => k * base).find((x) => x >= v) ?? v;
}

export function Grafico({
  series,
  de,
  ate,
  passo,
  escrever,
  escreverDica,
  calcularTeto,
  altura = 185,
  contagens,
  miraTempo,
  miraFixa,
  aoMoverMira,
  aoFixarMira,
  aoSelecionarFaixa,
  extraDica,
  rotuloBalde,
}: {
  series: SerieDoGrafico[];
  de: number;
  ate: number;
  /** a distância normal entre dois baldes: > 1.6 × passo é lacuna real */
  passo: number;
  escrever: (v: number) => string;
  /** formatação alternativa na dica (ex.: CPU com núcleos) */
  escreverDica?: (v: number) => string;
  /** teto alternativo para o eixo Y (ex.: GB redondos de 1024 MB na memória) */
  calcularTeto?: (v: number) => number;
  altura?: number;
  /** barras sutis de contagem na base (ex.: quantas amostras em cada balde da etapa) */
  contagens?: { t: number; n: number }[];
  /** mira sincronizada vinda do pai (opcional; sem ela, o gráfico usa estado local) */
  miraTempo?: number | null;
  miraFixa?: boolean;
  aoMoverMira?: (t: number | null) => void;
  aoFixarMira?: (t: number | null) => void;
  /** arraste horizontal para zoom em `[de, ate]` */
  aoSelecionarFaixa?: (novoDe: number, novoAte: number) => void;
  /** linha adicional na dica para um timestamp (ex.: filhos = total - atelier para médias) */
  extraDica?: (t: number) => { rotulo: string; valor: string } | null;
  /** legenda sutil no canto (ex.: "baldes de 6 min") */
  rotuloBalde?: string;
}) {
  const caixa = useRef<HTMLDivElement>(null);
  const [largura, setLargura] = useState(0);
  const [miraLocal, setMiraLocal] = useState<number | null>(null);
  const [fixaLocal, setFixaLocal] = useState(false);
  const [arraste, setArraste] = useState<{ x0: number; x1: number } | null>(null);

  const controlada = aoMoverMira != null;
  const sob = controlada ? (miraTempo ?? null) : miraLocal;
  const travada = controlada ? !!miraFixa : fixaLocal;

  useLayoutEffect(() => {
    const el = caixa.current;
    if (!el) return;
    const medir = () => setLargura(el.clientWidth);
    medir();
    const o = new ResizeObserver(medir);
    o.observe(el);
    return () => o.disconnect();
  }, []);

  // Esc solta a mira fixa (quando o estado é local)
  useEffect(() => {
    if (controlada || !fixaLocal) return;
    const aoTecla = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setFixaLocal(false);
        setMiraLocal(null);
      }
    };
    window.addEventListener("keydown", aoTecla);
    return () => window.removeEventListener("keydown", aoTecla);
  }, [controlada, fixaLocal]);

  const temContagem = !!(contagens && contagens.length > 0);
  const hContagem = temContagem ? 24 : 0;
  const M = M_BASE;
  const w = Math.max(0, largura - M.esquerda - M.direita);
  const hTotal = altura - M.cima - M.baixo;
  const h = Math.max(40, hTotal - hContagem - (temContagem ? 6 : 0));

  const maxValor = useMemo(() => {
    let maior = 0;
    for (const s of series) {
      for (const p of s.pontos) {
        if (p.v > maior) maior = p.v;
        if (s.mostrarPicos && p.pico != null && p.pico > maior) maior = p.pico;
      }
    }
    return (calcularTeto ?? teto)(maior);
  }, [series, calcularTeto]);

  const maxContagem = useMemo(
    () => (contagens ? Math.max(1, ...contagens.map((c) => c.n)) : 1),
    [contagens],
  );

  // Mantém a janela [de, ate] fiel quando há arraste/sincronia; se só há poucos dados no fim de uma janela longa
  // sem sincronia externa, ainda respeitamos [de, ate] para o eixo X bater entre gráficos sincronizados.
  const inicio = de;
  const fim = Math.max(de + 1, ate);
  const limiarLacuna = passo * 1.6;

  const x = (t: number) => M.esquerda + (w * (Math.max(inicio, Math.min(fim, t)) - inicio)) / (fim - inicio);
  const tDeX = (px: number) => inicio + ((Math.max(M.esquerda, Math.min(M.esquerda + w, px)) - M.esquerda) / Math.max(1, w)) * (fim - inicio);
  const y = (v: number) => M.cima + h - (h * Math.max(0, v)) / maxValor;

  const tempos = useMemo(() => {
    const set = new Set<number>();
    for (const s of series) for (const p of s.pontos) set.add(p.t);
    return [...set].sort((a, b) => a - b);
  }, [series]);

  const mapaSeries = useMemo(() => {
    return series.map((s) => {
      const m = new Map<number, PontoGrafico>();
      for (const p of s.pontos) m.set(p.t, p);
      return m;
    });
  }, [series]);

  const mapaContagens = useMemo(() => {
    const m = new Map<number, number>();
    if (contagens) for (const c of contagens) m.set(c.t, c.n);
    return m;
  }, [contagens]);

  const caminho = (pontos: PontoGrafico[]) =>
    pontos
      .map((p, i) => `${i && p.t - pontos[i - 1].t <= limiarLacuna ? "L" : "M"}${x(p.t).toFixed(1)},${y(p.v).toFixed(1)}`)
      .join("");

  const sozinhos = (pontos: PontoGrafico[]) =>
    pontos.filter(
      (p, i) =>
        (i === 0 || p.t - pontos[i - 1].t > limiarLacuna) &&
        (i === pontos.length - 1 || pontos[i + 1].t - p.t > limiarLacuna),
    );

  // Envelope entre `v` e `pico` por segmento contínuo
  const envelopesPico = (pontos: PontoGrafico[]) => {
    const segs: PontoGrafico[][] = [];
    let atual: PontoGrafico[] = [];
    for (let i = 0; i < pontos.length; i++) {
      const p = pontos[i];
      if (p.pico == null || p.pico <= p.v) {
        if (atual.length) {
          segs.push(atual);
          atual = [];
        }
        continue;
      }
      if (atual.length && p.t - atual[atual.length - 1].t > limiarLacuna) {
        segs.push(atual);
        atual = [p];
      } else {
        atual.push(p);
      }
    }
    if (atual.length) segs.push(atual);

    const areas: string[] = [];
    const hastes: PontoGrafico[] = [];
    for (const s of segs) {
      if (s.length === 1) {
        hastes.push(s[0]);
      } else {
        const topo = s.map((p, i) => `${i === 0 ? "M" : "L"}${x(p.t).toFixed(1)},${y(p.pico!).toFixed(1)}`).join("");
        const base = [...s]
          .reverse()
          .map((p) => `L${x(p.t).toFixed(1)},${y(p.v).toFixed(1)}`)
          .join("");
        areas.push(`${topo}${base}Z`);
      }
    }
    return { areas, hastes };
  };

  const acharTempo = (px: number): number | null => {
    if (!tempos.length) return null;
    let melhor = tempos[0];
    let dist = Math.abs(x(melhor) - px);
    for (let i = 1; i < tempos.length; i++) {
      const d = Math.abs(x(tempos[i]) - px);
      if (d < dist) {
        dist = d;
        melhor = tempos[i];
      }
    }
    return melhor;
  };

  const definirMira = (t: number | null) => {
    if (controlada) aoMoverMira!(t);
    else setMiraLocal(t);
  };

  const aoMouseDown = (e: React.MouseEvent<SVGSVGElement>) => {
    if (e.button !== 0 || w <= 0) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const px = Math.max(M.esquerda, Math.min(M.esquerda + w, e.clientX - rect.left));
    setArraste({ x0: px, x1: px });
  };

  const aoMouseMove = (e: React.MouseEvent<SVGSVGElement>) => {
    if (w <= 0) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const px = Math.max(M.esquerda, Math.min(M.esquerda + w, e.clientX - rect.left));
    if (arraste) {
      setArraste({ ...arraste, x1: px });
      return;
    }
    if (travada) return;
    definirMira(acharTempo(px));
  };

  const finalizarArraste = (e?: React.MouseEvent<SVGSVGElement>) => {
    if (!arraste) return;
    const { x0, x1 } = arraste;
    setArraste(null);
    const delta = Math.abs(x1 - x0);
    if (delta >= 12 && aoSelecionarFaixa) {
      const tA = tDeX(Math.min(x0, x1));
      const tB = tDeX(Math.max(x0, x1));
      if (tB - tA >= Math.max(60_000, passo)) {
        aoSelecionarFaixa(Math.round(tA), Math.round(tB));
      }
      return;
    }
    // Clique simples: fixa ou solta a mira
    if (e) {
      const rect = e.currentTarget.getBoundingClientRect();
      const px = Math.max(M.esquerda, Math.min(M.esquerda + w, e.clientX - rect.left));
      const alvo = acharTempo(px);
      if (controlada) {
        if (travada && alvo === sob) aoFixarMira?.(null);
        else aoFixarMira?.(alvo);
      } else {
        if (fixaLocal && alvo === miraLocal) {
          setFixaLocal(false);
          setMiraLocal(null);
        } else if (alvo != null) {
          setMiraLocal(alvo);
          setFixaLocal(true);
        }
      }
    }
  };

  const longo = fim - inicio > 2 * 86_400_000;
  const marcasX = largura < 420 ? 3 : largura < 680 ? 4 : 6;
  const fmtDica = escreverDica ?? escrever;
  const pontoProximoSob = useMemo(() => {
    if (sob == null || !tempos.length) return null;
    // Se sincronizado com outro gráfico, acha o tempo exato ou mais próximo dentro de 1 passo
    let melhor: number | null = null;
    let dist = Infinity;
    for (const t of tempos) {
      const d = Math.abs(t - sob);
      if (d < dist) {
        dist = d;
        melhor = t;
      }
    }
    return melhor != null && dist <= passo * 1.1 ? melhor : null;
  }, [sob, tempos, passo]);

  const extra = pontoProximoSob != null && extraDica ? extraDica(pontoProximoSob) : null;
  const contagemSob = pontoProximoSob != null ? mapaContagens.get(pontoProximoSob) : undefined;
  const baseContagemY = M.cima + h + 6 + hContagem;
  const largBarraCont = contagens && contagens.length > 0 ? Math.max(2, Math.min(12, (w / Math.max(1, (fim - inicio) / passo)) * 0.65)) : 4;

  return (
    <div className="dp-grafico" ref={caixa}>
      <div className="dp-grafico-meta">
        <div className="dp-legenda">
          {series.map((s, i) => (
            <span key={s.nome}>
              <i className={`dp-cor s${i + 1}${s.tracejada ? " tracejada" : ""}`} />
              {s.nome}
            </span>
          ))}
          {series.some((s) => s.mostrarPicos) && (
            <span className="dp-legenda-pico">
              <i className="dp-cor-pico" />
              picos
            </span>
          )}
        </div>
        <div className="dp-grafico-dicas-meta">
          {rotuloBalde && <span className="dp-balde">{rotuloBalde}</span>}
          {travada && <span className="dp-mira-fixa-selo">leitura fixa · Esc solta</span>}
          {!travada && aoSelecionarFaixa && <span className="dp-balde dp-dica-zoom">arraste para ampliar</span>}
        </div>
      </div>

      {largura > 0 && (
        <svg
          width={largura}
          height={altura}
          className={aoSelecionarFaixa ? "dp-svg-zoom" : ""}
          onMouseDown={aoMouseDown}
          onMouseMove={aoMouseMove}
          onMouseUp={finalizarArraste}
          onMouseLeave={() => {
            if (arraste) setArraste(null);
            if (!travada) definirMira(null);
          }}
          role="img"
          aria-label={series.map((s) => s.nome).join(" e ")}
        >
          {/* Grade horizontal e eixo Y */}
          {[0, 0.5, 1].map((k) => (
            <g key={k}>
              <line className="dp-grade" x1={M.esquerda} x2={M.esquerda + w} y1={y(maxValor * k)} y2={y(maxValor * k)} />
              <text className="dp-eixo" x={M.esquerda - 8} y={y(maxValor * k) + 4} textAnchor="end">
                {escrever(maxValor * k)}
              </text>
            </g>
          ))}

          {/* Faixa inferior sutil de barras de contagem */}
          {temContagem && contagens && (
            <g className="dp-contagens" aria-hidden>
              <line className="dp-grade" x1={M.esquerda} x2={M.esquerda + w} y1={baseContagemY} y2={baseContagemY} />
              <text className="dp-eixo dp-eixo-cont" x={M.esquerda - 8} y={baseContagemY - 4} textAnchor="end">
                n
              </text>
              {contagens.map((c) => {
                const bh = Math.max(2, (c.n / maxContagem) * hContagem);
                return (
                  <rect
                    key={c.t}
                    x={x(c.t) - largBarraCont / 2}
                    y={baseContagemY - bh}
                    width={largBarraCont}
                    height={bh}
                    rx={1}
                  />
                );
              })}
            </g>
          )}

          {/* Eixo X */}
          {Array.from({ length: marcasX }, (_, i) => inicio + ((fim - inicio) * i) / (marcasX - 1)).map((t, i) => (
            <text
              key={i}
              className="dp-eixo"
              x={x(t)}
              y={altura - 6}
              textAnchor={i === 0 ? "start" : i === marcasX - 1 ? "end" : "middle"}
            >
              {quandoFoi(t, longo ? "dia" : "hora")}
            </text>
          ))}

          {/* Envelopes e hastes de pico */}
          {series.map((s, i) => {
            if (!s.mostrarPicos) return null;
            const { areas, hastes } = envelopesPico(s.pontos);
            return (
              <g key={`pico-${s.nome}`} className={`dp-pico-grupo s${i + 1}`}>
                {areas.map((d, j) => (
                  <path key={j} className="dp-pico-area" d={d} />
                ))}
                {hastes.map((p) => (
                  <g key={p.t}>
                    <line className="dp-pico-haste" x1={x(p.t)} x2={x(p.t)} y1={y(p.v)} y2={y(p.pico!)} />
                    <circle className="dp-pico-ponto" cx={x(p.t)} cy={y(p.pico!)} r={2.2} />
                  </g>
                ))}
              </g>
            );
          })}

          {/* Séries principais */}
          {series.map((s, i) => (
            <g key={s.nome} className={`dp-serie s${i + 1}${s.tracejada ? " tracejada" : ""}`}>
              <path d={caminho(s.pontos)} />
              {sozinhos(s.pontos).map((p) => (
                <circle key={p.t} cx={x(p.t)} cy={y(p.v)} r={3.5} />
              ))}
            </g>
          ))}

          {/* Retângulo de arraste (brush) */}
          {arraste && Math.abs(arraste.x1 - arraste.x0) > 3 && (
            <rect
              className="dp-brush"
              x={Math.min(arraste.x0, arraste.x1)}
              y={M.cima}
              width={Math.abs(arraste.x1 - arraste.x0)}
              height={hTotal}
              rx={3}
            />
          )}

          {/* Mira vertical */}
          {sob != null && sob >= inicio && sob <= fim && (
            <g>
              <line className={`dp-mira${travada ? " fixa" : ""}`} x1={x(sob)} x2={x(sob)} y1={M.cima} y2={M.cima + hTotal} />
              {pontoProximoSob != null &&
                series.map((s, i) => {
                  const p = mapaSeries[i].get(pontoProximoSob);
                  if (!p) return null;
                  return (
                    <g key={s.nome}>
                      {s.mostrarPicos && p.pico != null && p.pico > p.v && (
                        <circle className={`dp-alvo-pico s${i + 1}`} cx={x(p.t)} cy={y(p.pico)} r={3} />
                      )}
                      <circle className={`dp-alvo s${i + 1}`} cx={x(p.t)} cy={y(p.v)} r={4.2} />
                    </g>
                  );
                })}
            </g>
          )}
        </svg>
      )}

      {/* Tooltip / dica */}
      {sob != null && pontoProximoSob != null && largura > 0 && (
        <div
          className="dp-dica"
          style={
            x(sob) > largura * 0.55
              ? { right: Math.max(8, largura - x(sob) + 12) }
              : { left: Math.max(M.esquerda, x(sob) + 12) }
          }
        >
          <div className="dp-dica-quando">
            {quandoFoi(pontoProximoSob)}
            {contagemSob != null && <span className="dp-dica-n"> · {vezes(contagemSob)}×</span>}
          </div>
          {series.map((s, i) => {
            const p = mapaSeries[i].get(pontoProximoSob);
            if (!p) return null;
            return (
              <div key={s.nome} className="dp-dica-linha">
                <span>
                  <i className={`dp-cor s${i + 1}${s.tracejada ? " tracejada" : ""}`} />
                  {s.nome}
                </span>
                <strong>
                  {fmtDica(p.v)}
                  {s.mostrarPicos && p.pico != null && p.pico > p.v * 1.02 && (
                    <span className="dp-dica-pico"> (pico {fmtDica(p.pico)})</span>
                  )}
                </strong>
              </div>
            );
          })}
          {extra && (
            <div className="dp-dica-linha dp-dica-extra">
              <span>{extra.rotulo}</span>
              <strong>{extra.valor}</strong>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
