// Compromissos e vencimentos por dia, semana a semana. Só mostra; o clique abre o documento ou o arquivo.
import type { Cor } from "../../../api";

export interface Compromisso { dia: string; titulo: string; hora?: string; cor: Cor; abrir?: () => void }

const DIAS = ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"];
const deTexto = (s: string) => { const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(s); return m ? new Date(+m[1], +m[2] - 1, +m[3]) : null; };
const chave = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
const somar = (d: Date, n: number) => new Date(d.getFullYear(), d.getMonth(), d.getDate() + n);
export const segunda = (d: Date) => somar(d, -((d.getDay() + 6) % 7));
export const diaDe = deTexto;
export const chaveDoDia = chave;
export const somarDias = somar;

function nomeDaSemana(ini: Date) {
  const fim = somar(ini, 6);
  const mes = (d: Date) => d.toLocaleDateString("pt-BR", { month: "long" });
  return `Semana de ${ini.getDate()}${ini.getMonth() === fim.getMonth() ? "" : ` de ${mes(ini)}`} a ${fim.getDate()} de ${mes(fim)}`;
}

export function Agenda({ itens, titulo }: { itens: Compromisso[]; titulo?: string }) {
  const porDia = new Map<string, Compromisso[]>();
  const semanas = new Map<string, Date>();
  for (const i of itens) {
    const d = deTexto(i.dia);
    if (!d) continue;
    porDia.set(chave(d), [...(porDia.get(chave(d)) ?? []), i]);
    semanas.set(chave(segunda(d)), segunda(d));
  }
  const ordenadas = [...semanas].sort((a, b) => a[0].localeCompare(b[0])).slice(0, 6);
  const hoje = chave(new Date());
  if (!ordenadas.length) return <div className="nc-cartao"><p className="nc-fraco">Agenda sem datas.</p></div>;
  return (
    <div className="nc-cartao nc-pilha">
      {titulo && <header className="nc-cartao-cab"><h3>{titulo}</h3></header>}
      {ordenadas.map(([k, ini]) => (
        <div key={k} className="nc-semana">
          <p className="nc-fraco">{nomeDaSemana(ini)}</p>
          <div className="nc-agenda">
            {DIAS.map((nome, n) => {
              const d = somar(ini, n), do_dia = (porDia.get(chave(d)) ?? []).slice().sort((a, b) => (a.hora ?? "").localeCompare(b.hora ?? ""));
              return (
                <div key={nome} className={chave(d) === hoje ? "hoje" : ""}>
                  <header><span>{nome}</span><b>{d.getDate()}</b></header>
                  {do_dia.map((i, j) => {
                    const dentro = <>{i.hora && <small>{i.hora}</small>}{i.titulo}</>;
                    const cores = { background: `var(--c-${i.cor})`, borderColor: `var(--b-${i.cor})` };
                    return i.abrir ? <button type="button" key={j} style={cores} onClick={i.abrir}>{dentro}</button> : <span key={j} className="item" style={cores}>{dentro}</span>;
                  })}
                  {!do_dia.length && <span className="nc-fraco vazio">nada</span>}
                </div>
              );
            })}
          </div>
        </div>
      ))}
    </div>
  );
}
