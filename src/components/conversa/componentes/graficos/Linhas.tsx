import { useState } from "react";
import { CaixaDaDica, Legenda, Quadro, cor, curto, marcas, useLargura, type Serie } from "./comum";
import { numero } from "../formato";

type Ponto = [number, number] | null;

/** Curva que passa pelos pontos sem passar do valor deles (monótona), reta, ou em degraus. */
function caminho(p: [number, number][], forma: "reta" | "curva" | "degrau"): string {
  if (!p.length) return "";
  let d = `M${p[0][0]},${p[0][1]}`;
  if (forma === "degrau") { for (let i = 1; i < p.length; i++) d += `H${p[i][0]}V${p[i][1]}`; return d; }
  if (forma === "reta" || p.length < 3) { for (let i = 1; i < p.length; i++) d += `L${p[i][0]},${p[i][1]}`; return d; }
  const s = p.slice(1).map((q, i) => (q[1] - p[i][1]) / (q[0] - p[i][0]));
  const m = p.map((_, i) => (i === 0 ? s[0] : i === p.length - 1 ? s[i - 1] : s[i - 1] * s[i] <= 0 ? 0 : 2 / (1 / s[i - 1] + 1 / s[i])));
  for (let i = 1; i < p.length; i++) {
    const h = (p[i][0] - p[i - 1][0]) / 3;
    d += `C${p[i - 1][0] + h},${p[i - 1][1] + m[i - 1] * h} ${p[i][0] - h},${p[i][1] - m[i] * h} ${p[i][0]},${p[i][1]}`;
  }
  return d;
}
/** Os trechos sem buraco: valor que falta corta a linha. */
function trechos(p: Ponto[]) {
  const r: [number, number][][] = [[]];
  for (const q of p) if (q) r[r.length - 1].push(q); else r.push([]);
  return r.filter((t) => t.length);
}

export function Linhas({ titulo, nota, categorias, series, forma = "curva", area, unidade = "" }: {
  titulo?: string; nota?: string; categorias: string[]; series: Serie[]; forma?: "reta" | "curva" | "degrau"; area?: boolean; unidade?: string;
}) {
  const [ref, largura] = useLargura();
  const [i, setI] = useState<number | null>(null);
  const t = marcas(series.flatMap((s) => s.valores.map((v) => v ?? 0)));
  const min = t[0], max = t[t.length - 1];
  const esq = 40, dir = 14, topo = 10, baixo = 22, plano = 180, altura = topo + plano + baixo;
  const x = (k: number) => esq + (categorias.length > 1 ? (k / (categorias.length - 1)) * (largura - esq - dir) : (largura - esq - dir) / 2);
  const y = (v: number) => topo + plano - ((v - min) / (max - min)) * plano;
  const perto = (px: number) => Math.max(0, Math.min(categorias.length - 1, Math.round(((px - esq) / (largura - esq - dir)) * (categorias.length - 1))));
  const cada = Math.ceil(categorias.length / Math.max(2, Math.floor(largura / 60)));
  return (
    <Quadro titulo={titulo} nota={nota} legenda={series.length > 1 ? <Legenda nomes={series.map((s) => s.nome)} linha={!area} /> : undefined}
      tabela={{ cabecalho: ["", ...series.map((s) => s.nome)], linhas: categorias.map((c, k) => [c, ...series.map((s) => s.valores[k])]) }}>
      <div className="nc-plano" ref={ref} onMouseLeave={() => setI(null)}>
        <svg width={largura} height={altura} role="img" aria-label={titulo ?? "Gráfico de linhas"} tabIndex={0}
          onMouseMove={(e) => setI(perto(e.clientX - e.currentTarget.getBoundingClientRect().left))}
          onKeyDown={(e) => { if (e.key === "ArrowRight" || e.key === "ArrowLeft") { e.preventDefault(); setI((v) => Math.max(0, Math.min(categorias.length - 1, (v ?? -1) + (e.key === "ArrowRight" ? 1 : -1)))); } }}
          onBlur={() => setI(null)}>
          {t.map((v) => (
            <g key={v} className="nc-grade"><line x1={esq} x2={largura - dir} y1={y(v)} y2={y(v)} /><text x={esq - 6} y={y(v) + 3.5} textAnchor="end">{curto(v)}</text></g>
          ))}
          {categorias.map((c, k) => (k % cada ? null : <text key={k} className="nc-eixo" x={x(k)} y={altura - 6} textAnchor="middle">{c}</text>))}
          {series.map((s, n) => {
            const partes = trechos(s.valores.map((v, k): Ponto => (v == null ? null : [x(k), y(v)])));
            return (
              <g key={n}>
                {partes.map((p, m) => (
                  <g key={m}>
                    {area && <path d={`${caminho(p, forma)}L${p[p.length - 1][0]},${y(0)}L${p[0][0]},${y(0)}Z`} fill={cor(n)} opacity={0.12} />}
                    <path d={caminho(p, forma)} className="nc-linha" fill="none" stroke={cor(n)} strokeLinejoin="round" strokeLinecap="round" />
                  </g>
                ))}
              </g>
            );
          })}
          {i != null && (
            <g>
              <line className="nc-mira" x1={x(i)} x2={x(i)} y1={topo} y2={topo + plano} />
              {series.map((s, n) => (s.valores[i] == null ? null : <circle key={n} cx={x(i)} cy={y(s.valores[i]!)} r={4.5} fill={cor(n)} stroke="var(--bg-elev)" strokeWidth={2} />))}
            </g>
          )}
        </svg>
        {i != null && <CaixaDaDica largura={largura} d={{
          x: x(i), y: topo + plano / 2, titulo: categorias[i],
          linhas: series.map((s, n) => ({ cor: series.length > 1 ? cor(n) : undefined, nome: s.nome, valor: s.valores[i] == null ? "—" : `${numero(s.valores[i]!)}${unidade}` })),
        }} />}
      </div>
    </Quadro>
  );
}
