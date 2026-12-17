import { useState } from "react";
import { CaixaDaDica, Legenda, Quadro, cor, curto, marcas, useLargura, type Dica } from "./comum";
import { numero } from "../formato";

export interface Conjunto { nome: string; pontos: [number, number][] }

export function Dispersao({ titulo, nota, conjuntos, eixoX, eixoY }: { titulo?: string; nota?: string; conjuntos: Conjunto[]; eixoX: string; eixoY: string }) {
  const [ref, largura] = useLargura();
  const [dica, setDica] = useState<Dica | null>(null);
  const todos = conjuntos.flatMap((c) => c.pontos);
  const tx = marcas(todos.map((p) => p[0]), 6), ty = marcas(todos.map((p) => p[1]));
  const esq = 40, dir = 14, topo = 24, baixo = 38, plano = 200, altura = topo + plano + baixo;
  const x = (v: number) => esq + ((v - tx[0]) / (tx[tx.length - 1] - tx[0])) * (largura - esq - dir);
  const y = (v: number) => topo + plano - ((v - ty[0]) / (ty[ty.length - 1] - ty[0])) * plano;
  return (
    <Quadro titulo={titulo} nota={nota} legenda={conjuntos.length > 1 ? <Legenda nomes={conjuntos.map((c) => c.nome)} /> : undefined}
      tabela={{ cabecalho: ["Conjunto", eixoX, eixoY], linhas: conjuntos.flatMap((c) => c.pontos.map((p) => [c.nome, p[0], p[1]])) }}>
      <div className="nc-plano" ref={ref} onMouseLeave={() => setDica(null)}>
        <svg width={largura} height={altura} role="img" aria-label={titulo ?? "Dispersão"}>
          {ty.map((v) => <g key={v} className="nc-grade"><line x1={esq} x2={largura - dir} y1={y(v)} y2={y(v)} /><text x={esq - 6} y={y(v) + 3.5} textAnchor="end">{curto(v)}</text></g>)}
          {tx.map((v) => <text key={v} className="nc-eixo" x={x(v)} y={topo + plano + 16} textAnchor="middle">{curto(v)}</text>)}
          <text className="nc-eixo" x={largura - dir} y={altura - 4} textAnchor="end">{eixoX}</text>
          <text className="nc-eixo" x={4} y={12}>{eixoY}</text>
          {conjuntos.map((c, n) => c.pontos.map((p, k) => {
            const mostrar = () => setDica({ x: x(p[0]), y: y(p[1]), titulo: c.nome, linhas: [{ nome: eixoX, valor: numero(p[0]) }, { nome: eixoY, valor: numero(p[1]) }] });
            return (
              <g key={`${n}-${k}`} tabIndex={0} className="nc-ponto" onMouseEnter={mostrar} onFocus={mostrar} onBlur={() => setDica(null)}>
                <circle className="nc-alvo" cx={x(p[0])} cy={y(p[1])} r={12} />
                <circle cx={x(p[0])} cy={y(p[1])} r={5} fill={cor(n)} stroke="var(--bg-elev)" strokeWidth={2} />
              </g>
            );
          }))}
        </svg>
        <CaixaDaDica d={dica} largura={largura} />
      </div>
    </Quadro>
  );
}
