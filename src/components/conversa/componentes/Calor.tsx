// Mapa de calor por dia: colunas são semanas, na escala de cores escolhida em Configurações.
import { useState } from "react";
import { chaveDoDia, diaDe, segunda, somarDias } from "./Agenda";
import { numero } from "./formato";
import { naEscala } from "./graficos/esquemas";

const DIAS = ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"];
const curta = (d: Date) => `${String(d.getDate()).padStart(2, "0")}/${String(d.getMonth() + 1).padStart(2, "0")}`;

export function Calor({ datas, valores, titulo, unidade }: { datas: string[]; valores: (number | null)[]; titulo?: string; unidade?: string }) {
  const [sobre, setSobre] = useState<string>();
  const [numeros, setNumeros] = useState(false);
  const por = new Map<string, number>();
  let primeiro: Date | null = null, ultimo: Date | null = null;
  datas.forEach((t, i) => {
    const d = diaDe(t), v = valores[i];
    if (!d || v == null) return;
    por.set(chaveDoDia(d), v);
    if (!primeiro || d < primeiro) primeiro = d;
    if (!ultimo || d > ultimo) ultimo = d;
  });
  if (!primeiro || !ultimo) return <div className="nc-cartao"><p className="nc-fraco">Mapa sem dados.</p></div>;
  const inicio = segunda(primeiro);
  // no máximo um ano: o que passar disso fica nos números
  const semanas = Math.min(53, Math.floor(Math.round((segunda(ultimo).getTime() - inicio.getTime()) / 86_400_000) / 7) + 1);
  const todos = [...por.values()], maximo = Math.max(...todos), minimo = Math.min(0, ...todos);
  const escrito = (v: number) => `${numero(v)}${unidade ? ` ${unidade}` : ""}`;
  const cada = Math.max(1, Math.ceil(semanas / 6));
  const passo = semanas > 26 ? 1 : 3;
  return (
    <div className="nc-cartao nc-pilha">
      <header className="nc-cartao-cab">{titulo && <h3>{titulo}</h3>}<p className="nc-fraco">{sobre ?? "Passe o mouse para ver o número de um dia."}</p></header>
      {numeros ? (
        <div className="nc-tabela"><div className="nc-tabela-rolo"><table>
          <thead><tr><th>Dia</th><th className="num">{unidade ?? "Valor"}</th></tr></thead>
          <tbody>{[...por].sort((a, b) => a[0].localeCompare(b[0])).map(([k, v]) => <tr key={k}><td>{curta(diaDe(k)!)}</td><td className="num">{numero(v)}</td></tr>)}</tbody>
        </table></div></div>
      ) : (
        <div className="nc-calor" style={{ gridTemplateColumns: `30px repeat(${semanas}, minmax(0, 1fr))`, gap: passo, maxWidth: 30 + semanas * 40 }} onMouseLeave={() => setSobre(undefined)}>
          {DIAS.map((d, i) => <span key={d} style={{ gridRow: i + 2, gridColumn: 1 }}>{d}</span>)}
          {Array.from({ length: semanas }, (_, s) => <span key={s} style={{ gridRow: 1, gridColumn: s + 2 }}>{s % cada ? "" : curta(somarDias(inicio, s * 7))}</span>)}
          {Array.from({ length: semanas * 7 }, (_, k) => {
            const s = Math.floor(k / 7), n = k % 7, d = somarDias(inicio, k), v = por.get(chaveDoDia(d));
            const texto = `${DIAS[n]}, ${curta(d)}: ${v == null ? "sem dado" : escrito(v)}`;
            return <i key={k} className={v == null ? "vazio" : ""} title={texto} onMouseEnter={() => setSobre(texto)}
              style={{ gridRow: n + 2, gridColumn: s + 2, background: v == null ? undefined : naEscala((v - minimo) / (maximo - minimo || 1)) }} />;
          })}
        </div>
      )}
      <div className="nc-escala"><button type="button" onClick={() => setNumeros(!numeros)}>{numeros ? "Ver o mapa" : "Ver os números"}</button><span className="nc-vao" /><span>{numero(minimo)}</span><i /><span>{escrito(maximo)}</span></div>
    </div>
  );
}
