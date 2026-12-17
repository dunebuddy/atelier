// Escolher uma ou várias de poucas opções: em linhas, em cartões lado a lado ou em pílulas.
import { Check } from "lucide-react";
import type { ReactNode } from "react";
import { Opcao, type DadosOpcao } from "../Opcao";

export interface OpcaoComIcone extends DadosOpcao { icone?: ReactNode }

export function Escolha({ valor, mudar, opcoes, multipla, formato = "linhas", desligado, rotulo }: {
  valor: string[]; mudar: (v: string[]) => void; opcoes: OpcaoComIcone[]; multipla?: boolean; formato?: "linhas" | "cartoes" | "pilulas"; desligado?: boolean; rotulo: string;
}) {
  const marcar = (v: string) => mudar(multipla ? (valor.includes(v) ? valor.filter((x) => x !== v) : [...valor, v]) : [v]);
  const grupo = multipla ? "group" : "radiogroup";
  if (formato === "linhas") {
    return <div className="nc-opcoes" role={grupo} aria-label={rotulo}>{opcoes.map((o) => <Opcao key={o.valor} o={o} multipla={multipla} desligada={desligado} marcada={valor.includes(o.valor)} aoClicar={() => marcar(o.valor)} />)}</div>;
  }
  return (
    <div className={formato === "cartoes" ? "nc-cartoes" : "nc-pilulas"} role={grupo} aria-label={rotulo}>
      {opcoes.map((o) => {
        const marcada = valor.includes(o.valor);
        return (
          <button type="button" key={o.valor} className={marcada ? "marcada" : ""} role={multipla ? "checkbox" : "radio"} aria-checked={marcada} disabled={desligado} onClick={() => marcar(o.valor)}>
            {formato === "pilulas" ? marcada && <Check size={12} strokeWidth={3} /> : <span className="nc-cartoes-icone">{o.icone}</span>}
            {formato === "pilulas" ? o.titulo : <span className="nc-opcao-texto"><b>{o.titulo}</b>{o.descricao && <span>{o.descricao}</span>}</span>}
          </button>
        );
      })}
    </div>
  );
}
