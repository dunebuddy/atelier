// Opções lado a lado, com prós, contras e a recomendada em destaque.
import { Check, Minus, Plus } from "lucide-react";
import { Entrada } from "./Entrada";

export interface Caminho { nome: string; resumo?: string; pros: string[]; contras: string[]; indicada: boolean }

export function Comparacao({ quem, caminhos, titulo, feito, escolhido, aoEscolher }: {
  quem: string; caminhos: Caminho[]; titulo?: string; feito?: string; escolhido?: string; aoEscolher: (nome: string) => void;
}) {
  return (
    <Entrada quem={quem} pede="escolher" titulo={titulo} feito={feito}>
      <div className="nc-caminhos">
        {caminhos.map((o) => (
          <section key={o.nome} className={`${o.indicada ? "indicada" : ""}${escolhido === o.nome ? " escolhida" : ""}`}>
            <h5>{o.nome}{o.indicada && <em>recomendada</em>}</h5>
            {o.resumo && <p className="nc-fraco">{o.resumo}</p>}
            <ul>
              {o.pros.map((p) => <li key={p} className="pro"><Plus size={12} /> {p}</li>)}
              {o.contras.map((p) => <li key={p} className="contra"><Minus size={12} /> {p}</li>)}
            </ul>
            <button type="button" className={`btn${o.indicada ? " primario" : ""}`} disabled={!!feito} onClick={() => aoEscolher(o.nome)}>
              {escolhido === o.nome ? <><Check size={13} /> Escolhida</> : "Escolher"}
            </button>
          </section>
        ))}
      </div>
    </Entrada>
  );
}
