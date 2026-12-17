import { useState } from "react";
import { CaixaDaDica, Legenda, Quadro, cor, curto, marcas, useLargura, type Dica, type Serie } from "./comum";
import { numero } from "../formato";
import { naEscala } from "./esquemas";

const VAO = 2;

/** Barra com a ponta do dado arredondada e a base reta. */
function barra(x: number, y: number, l: number, a: number, deitada: boolean, redonda: boolean) {
  const r = redonda ? Math.min(4, l / 2, a / 2) : 0;
  return deitada
    ? `M${x},${y}h${l - r}q${r},0 ${r},${r}v${a - 2 * r}q0,${r} ${-r},${r}h${r - l}z`
    : `M${x},${y + a}v${r - a}q0,${-r} ${r},${-r}h${l - 2 * r}q${r},0 ${r},${r}v${a - r}z`;
}

export function Barras({ titulo, nota, categorias, series, deitadas, empilhadas, escala, unidade = "" }: {
  titulo?: string; nota?: string; categorias: string[]; series: Serie[]; deitadas?: boolean; empilhadas?: boolean;
  /** uma série só: a cor de cada barra diz o tamanho (escala contínua) */
  escala?: boolean; unidade?: string;
}) {
  const [ref, largura] = useLargura();
  const [dica, setDica] = useState<Dica | null>(null);
  const [sobre, setSobre] = useState<number | null>(null);
  const somas = categorias.map((_, c) => series.reduce((s, x) => s + (x.valores[c] ?? 0), 0));
  const t = marcas(empilhadas ? somas : series.flatMap((s) => s.valores.map((v) => v ?? 0)));
  const min = t[0], max = t[t.length - 1];
  const porGrupo = empilhadas ? 1 : series.length;
  const usaEscala = !!escala && series.length === 1;
  const valores = series[0].valores.map((v) => v ?? 0);
  const menor = Math.min(...valores), maior = Math.max(...valores);
  const corDe = (i: number, v: number) => (usaEscala ? naEscala((v - menor) / (maior - menor || 1)) : cor(i));

  const esq = deitadas ? Math.min(170, largura * 0.32) : 40, dir = deitadas ? 46 : 8, topo = 14, baixo = 22;
  const faixa = deitadas ? Math.max(30, porGrupo * 18 + 14) : (largura - esq - dir) / categorias.length;
  const alturaPlano = deitadas ? faixa * categorias.length : 180;
  const larguraPlano = largura - esq - dir;
  const altura = topo + alturaPlano + baixo;
  const grossura = Math.max(2, Math.min(24, ((deitadas ? faixa : faixa * 0.72) - 8 - VAO * (porGrupo - 1)) / porGrupo));
  const pos = (v: number) => (deitadas ? esq + ((v - min) / (max - min)) * larguraPlano : topo + alturaPlano - ((v - min) / (max - min)) * alturaPlano);
  const zero = pos(0);

  const mostrar = (c: number) => {
    setSobre(c);
    const meio = (deitadas ? topo : esq) + faixa * (c + 0.5);
    setDica({
      x: deitadas ? pos(empilhadas ? somas[c] : Math.max(...series.map((s) => s.valores[c] ?? 0))) : meio,
      y: deitadas ? meio : pos(empilhadas ? somas[c] : Math.max(...series.map((s) => s.valores[c] ?? 0))) + 10,
      titulo: categorias[c],
      linhas: [
        ...series.map((s, i) => ({ cor: series.length > 1 ? cor(i) : undefined, nome: s.nome, valor: s.valores[c] == null ? "—" : `${numero(s.valores[c]!)}${unidade}` })),
        ...(empilhadas && series.length > 1 ? [{ nome: "Total", valor: `${numero(somas[c])}${unidade}` }] : []),
      ],
    });
  };

  return (
    <Quadro titulo={titulo} nota={nota} legenda={series.length > 1 ? <Legenda nomes={series.map((s) => s.nome)} /> : usaEscala ? <div className="nc-rampa"><span>{numero(menor)}{unidade}</span><i /><span>{numero(maior)}{unidade}</span></div> : undefined}
      tabela={{ cabecalho: ["", ...series.map((s) => s.nome)], linhas: categorias.map((c, i) => [c, ...series.map((s) => s.valores[i])]) }}>
      <div className="nc-plano" ref={ref} onMouseLeave={() => { setDica(null); setSobre(null); }}>
        <svg width={largura} height={altura} role="img" aria-label={titulo ?? "Gráfico de barras"}>
          {t.map((v) => (
            <g key={v} className="nc-grade">
              {deitadas ? <line x1={pos(v)} x2={pos(v)} y1={topo} y2={topo + alturaPlano} /> : <line x1={esq} x2={largura - dir} y1={pos(v)} y2={pos(v)} />}
              <text x={deitadas ? pos(v) : esq - 6} y={deitadas ? altura - 6 : pos(v) + 3.5} textAnchor={deitadas ? "middle" : "end"}>{curto(v)}</text>
            </g>
          ))}
          {categorias.map((nome, c) => {
            const inicio = (deitadas ? topo : esq) + faixa * c;
            const ocupa = porGrupo * grossura + VAO * (porGrupo - 1);
            let acumulado = 0;
            const ultima = series.reduce((u, s, i) => (s.valores[c] ? i : u), 0);
            return (
              <g key={c} tabIndex={0} onFocus={() => mostrar(c)} onBlur={() => { setDica(null); setSobre(null); }} onMouseEnter={() => mostrar(c)}
                className={sobre != null && sobre !== c ? "apagada" : ""}>
                <rect className="nc-alvo" x={deitadas ? 0 : inicio} y={deitadas ? inicio : topo} width={deitadas ? largura : faixa} height={deitadas ? faixa : alturaPlano} />
                {series.map((s, i) => {
                  const v = s.valores[c];
                  if (v == null || v === 0) return null;
                  const de = empilhadas ? acumulado : 0;
                  acumulado += v;
                  const a = pos(de), b = pos(de + v);
                  const folga = empilhadas && i !== ultima ? VAO : 0;
                  const transversal = inicio + (faixa - ocupa) / 2 + (empilhadas ? 0 : i * (grossura + VAO));
                  const tamanho = Math.max(1, Math.abs(b - a) - folga);
                  const redonda = !empilhadas || i === ultima;
                  const d = deitadas
                    ? barra(Math.min(a, b), transversal, tamanho, grossura, true, redonda)
                    : barra(transversal, Math.min(a, b) + folga, grossura, tamanho, false, redonda);
                  return <path key={i} d={d} style={{ fill: corDe(i, v) }} className={usaEscala ? "nc-na-escala" : undefined} />;
                })}
                <text className="nc-eixo" x={deitadas ? esq - 8 : inicio + faixa / 2} y={deitadas ? inicio + faixa / 2 + 4 : altura - 6} textAnchor={deitadas ? "end" : "middle"}>{nome}</text>
                {/* uma série só, deitada: o número na ponta */}
                {deitadas && series.length === 1 && <text className="nc-ponta" x={pos(series[0].valores[c] ?? 0) + 6} y={inicio + faixa / 2 + 4}>{curto(series[0].valores[c] ?? 0)}</text>}
              </g>
            );
          })}
          <line className="nc-base" x1={deitadas ? zero : esq} x2={deitadas ? zero : largura - dir} y1={deitadas ? topo : zero} y2={deitadas ? topo + alturaPlano : zero} />
        </svg>
        <CaixaDaDica d={dica} largura={largura} />
      </div>
    </Quadro>
  );
}
