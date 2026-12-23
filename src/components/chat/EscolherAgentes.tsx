import { useState } from "react";
import { Selo } from "../conversa/agentes";
import { Workspace } from "./Workspace";
import { SituacaoDoAgente } from "./SituacaoDoAgente";
import { useNomes } from "./estado";
import { procurar } from "./nomes";
import { chamavel, conectado, type Agente } from "./tipos";

const MAXIMO = 50;

/** Os agentes para marcar, separados por workspace: os conectados; as conversas fechadas aparecem quando se digita. */
export function EscolherAgentes({ agentes, marcados, mudar }: { agentes: Agente[]; marcados: string[]; mudar: (ids: string[]) => void }) {
  const nomes = useNomes();
  const [busca, setBusca] = useState("");
  const podem = agentes.filter(chamavel);
  const ligados = podem.filter(conectado), fechados = podem.length - ligados.length;
  const achados = busca.trim() ? procurar([...ligados, ...podem.filter((a) => !conectado(a))], nomes, busca) : ligados;
  const lista = [...podem.filter((a) => marcados.includes(a.id) && !achados.includes(a)), ...achados.slice(0, MAXIMO)];
  return (
    <>
      <input className="campo" value={busca} onChange={(e) => setBusca(e.target.value)} placeholder={fechados ? "Procurar, também entre as fechadas" : "Procurar"} aria-label="Procurar agentes"
        onKeyDown={(e) => { if (e.key === "Enter") e.preventDefault(); if (e.key === "Escape" && busca) { e.stopPropagation(); setBusca(""); } }} />
      <div className="ch-escolher">
        {[...new Set(lista.map((a) => a.bancada.caminho))].map((b) => {
          const daqui = lista.filter((a) => a.bancada.caminho === b);
          return (
            <fieldset key={b}>
              <legend><Workspace de={daqui[0].id} /></legend>
              {daqui.map((a) => (
                <label key={a.id}>
                  <input type="checkbox" checked={marcados.includes(a.id)} onChange={(e) => mudar(e.target.checked ? [...marcados, a.id] : marcados.filter((x) => x !== a.id))} />
                  <Selo agente={a.agente} tamanho={18} /> <b>{nomes.nome(a.id)}</b>{a.papel && <span>{a.titulo}</span>}{!conectado(a) && <SituacaoDoAgente situacao={a.situacao} executor_nome={a.executor_nome} executor_online={a.executor_online} />}
                </label>
              ))}
            </fieldset>
          );
        })}
        {!lista.length && <p className="ch-nada">{busca.trim() ? "Nenhum agente com esse nome." : podem.length ? "Nenhum agente conectado. Digite para achar uma conversa fechada." : "Nenhum agente neste workspace. Abra uma conversa primeiro."}</p>}
        {achados.length > MAXIMO && <p className="ch-nada">E mais {achados.length - MAXIMO}. Digite mais do nome para achar.</p>}
      </div>
    </>
  );
}
