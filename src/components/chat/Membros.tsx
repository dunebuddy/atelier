import { useState } from "react";
import { ChevronDown, UserPlus, X } from "lucide-react";
import { Selo } from "../conversa/agentes";
import { Workspace } from "./Workspace";
import { SituacaoDoAgente } from "./SituacaoDoAgente";
import { useNomes } from "./estado";
import { conectado, remoto, type Agente, type Canal } from "./tipos";

/** De quantas em quantas as conversas fechadas aparecem. */
const PAGINA = 50;

/** Os agentes separados por workspace. */
function PorWorkspace({ agentes, ver }: { agentes: Agente[]; ver: (id: string, ancora: HTMLElement) => void }) {
  const nomes = useNomes();
  return [...new Set(agentes.map((a) => a.bancada.caminho))].map((b) => {
    const daqui = agentes.filter((a) => a.bancada.caminho === b);
    return (
      <section key={b}>
        <h4><Workspace de={daqui[0].id} /></h4>
        {daqui.map((a) => (
          <button key={a.id} className="ch-membro" onClick={(e) => ver(a.id, e.currentTarget)} title={a.titulo}>
            <Selo agente={a.agente} tamanho={20} />
            <span><b>{nomes.nome(a.id)}</b><SituacaoDoAgente situacao={a.situacao} executor_nome={a.executor_nome} executor_online={a.executor_online} /></span>
          </button>
        ))}
      </section>
    );
  });
}

/** Quem está no canal. No geral, os agentes conectados, e as conversas fechadas recolhidas embaixo. */
export function Membros({ canal, membros, verAgente, convidar, fechar }: {
  canal: Canal; membros: Agente[]; verAgente: (id: string, ancora: HTMLElement) => void; convidar: () => void; fechar?: () => void;
}) {
  const geral = canal.especie === "geral";
  const nomes = useNomes();
  // por nome: com a ordem de uso, a lista trocava de lugar a cada resposta
  const aqui = (geral ? membros.filter(conectado) : [...membros]).sort((a, b) => nomes.nome(a.id).localeCompare(nomes.nome(b.id)));
  const fechadas = geral ? membros.filter((a) => (a.situacao === "fechada" || a.situacao === "remota") && !remoto(a)) : [];
  const [quantas, setQuantas] = useState(0);
  return (
    <aside className="cv-lateral ch-membros" aria-label="Quem está aqui">
      <div className="ch-membros-cab">
        <b>{geral ? "Quem está aqui" : canal.especie === "direta" ? "Nesta conversa" : "Neste canal"}</b>
        {canal.especie === "canal" && !canal.encerrado && <button className="btn btn-pequeno" onClick={convidar}><UserPlus size={13} /> Convidar</button>}
        {fechar && <button className="btn-icone mini" onClick={fechar} title="Fechar" aria-label="Fechar"><X size={14} /></button>}
      </div>
      <PorWorkspace agentes={aqui} ver={verAgente} />
      {!aqui.length && <p className="ch-nada">{geral ? "Nenhum agente conectado. Abra uma conversa e ele aparece aqui." : "Ninguém neste canal. Convide alguém para chamar."}</p>}
      {fechadas.length > 0 && (
        <div className="ch-fechadas">
          <button className="cv-lista-rotulo cv-lista-recolhe" aria-expanded={quantas > 0} onClick={() => setQuantas(quantas ? 0 : PAGINA)}><ChevronDown size={12} className="cvs-seta" /> Fechadas · {fechadas.length}</button>
          {quantas > 0 && <PorWorkspace agentes={fechadas.slice(0, quantas)} ver={verAgente} />}
          {quantas > 0 && quantas < fechadas.length && <button className="menu-item" onClick={() => setQuantas(quantas + PAGINA)}>Mostrar mais</button>}
        </div>
      )}
      <p className="ch-nada">Você está em todos os canais.</p>
    </aside>
  );
}
