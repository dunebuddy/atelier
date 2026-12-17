import { useState, type ReactNode } from "react";
import { ArrowDown, ArrowUp, ArrowUpDown } from "lucide-react";
import { ComCopiar, copiarTabela } from "./Copiar";
import { numero } from "./formato";

export interface Coluna {
  rotulo: string;
  dados: (string | number)[];
  /** como desenhar a célula (etiqueta, botão); a ordem e a cópia usam o valor de `dados` */
  desenhar?: (v: string | number, linha: number) => ReactNode;
  /** coluna de botões: não ordena nem entra na cópia */
  acao?: boolean;
  /** números que chegaram como texto ("R$ 1.200"): alinham à direita */
  numerica?: boolean;
}

const POR_VEZ = 6;

export function Tabela({ colunas }: { colunas: Coluna[] }) {
  const [ordem, setOrdem] = useState<{ col: number; sobe: boolean } | null>(null);
  const [mostrar, setMostrar] = useState(POR_VEZ);
  const linhas = Array.from({ length: Math.max(0, ...colunas.map((c) => c.dados.length)) }, (_, i) => i);
  if (ordem) {
    const d = colunas[ordem.col].dados;
    linhas.sort((a, b) => {
      const x = d[a], y = d[b];
      const r = typeof x === "number" && typeof y === "number" ? x - y : String(x).localeCompare(String(y), "pt-BR", { numeric: true });
      return ordem.sobe ? r : -r;
    });
  }
  // sobe, desce e volta à ordem em que veio
  const ordenar = (col: number) => setOrdem((o) => (o?.col !== col ? { col, sobe: true } : o.sobe ? { col, sobe: false } : null));
  const ehNumero = (c: Coluna) => !!c.numerica || c.dados.every((v) => typeof v === "number");
  const celula = (v: string | number) => (typeof v === "number" ? numero(v) : v);
  const copiar = () => {
    const c = colunas.filter((x) => !x.acao);
    return copiarTabela([c.map((x) => x.rotulo), ...linhas.map((i) => c.map((x) => String(celula(x.dados[i] ?? ""))))]);
  };
  return (
    <ComCopiar className="nc-tabela" titulo="Copiar a tabela" texto={copiar}>
      <div className="nc-tabela-rolo">
        <table>
          <thead>
            <tr>
              {colunas.map((c, i) => (
                <th key={i} className={ehNumero(c) ? "num" : ""} aria-sort={ordem?.col === i ? (ordem.sobe ? "ascending" : "descending") : undefined}>
                  {c.acao ? c.rotulo : (
                    <button onClick={() => ordenar(i)} title="Ordenar por esta coluna">
                      {c.rotulo}
                      {ordem?.col !== i ? <ArrowUpDown size={11} className="apagado" /> : ordem.sobe ? <ArrowUp size={11} /> : <ArrowDown size={11} />}
                    </button>
                  )}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {linhas.slice(0, mostrar).map((l) => (
              <tr key={l}>{colunas.map((c, i) => <td key={i} className={ehNumero(c) ? "num" : ""}>{c.desenhar ? c.desenhar(c.dados[l], l) : celula(c.dados[l] ?? "")}</td>)}</tr>
            ))}
          </tbody>
        </table>
      </div>
      {linhas.length > POR_VEZ && (
        <div className="nc-tabela-pe">
          <button className="nc-mais" onClick={() => setMostrar(mostrar < linhas.length ? linhas.length : POR_VEZ)}>
            {mostrar < linhas.length ? `Mostrar mais ${linhas.length - mostrar}` : "Mostrar menos"}
          </button>
        </div>
      )}
    </ComCopiar>
  );
}
