import { MessageSquare, UserMinus } from "lucide-react";
import { nomeDo, Selo } from "../conversa/agentes";
import { Popover } from "../Popover";
import { Workspace } from "./Workspace";
import { SituacaoDoAgente } from "./SituacaoDoAgente";
import { falarDireto, useAgente, useChat } from "./estado";
import { Papel } from "./Papel";

/** O agente de perto: quem é, o papel (que se muda aqui mesmo) e o caminho para a conversa dele. */
export function Ficha({ id, ancora, fechar, tirar }: { id: string; ancora: HTMLElement; fechar: () => void; tirar?: () => void }) {
  const agente = useAgente(id);
  const daqui = useChat((e) => e.workspace === agente?.bancada.caminho);
  if (!agente) return null;
  const remota = agente.situacao === "remota";
  return (
    <Popover ancora={ancora} aoFechar={fechar} largura={290}>
      <div className="ch-ficha">
        <div className="ch-ficha-topo">
          <Selo agente={agente.agente} tamanho={26} />
          <div><b>{agente.titulo}</b><span>{nomeDo(agente.agente)}{agente.conversa != null && ` #${agente.conversa}`} · <Workspace de={id} /></span></div>
        </div>
        <SituacaoDoAgente situacao={agente.situacao} executor_nome={agente.executor_nome} executor_online={agente.executor_online} />
        {remota && <span className="ch-remoto">Conversa em {agente.executor_nome ?? "outro computador"} (workspace não sincronizado aqui)</span>}
        {agente.conflito_endereco && agente.apelido_local && <span className="ch-remoto">@{agente.id} · Neste PC: @{agente.apelido_local}</span>}
        {agente.conversa != null && (daqui ? <Papel agente={agente} salvo={fechar} /> : agente.papel && <span>Papel no Swarm: <b>{agente.papel}</b></span>)}
      </div>
      {((agente.conversa != null && !remota) || tirar) && <div className="menu-sep" />}
      {agente.conversa != null && !remota && <button className="menu-item" onClick={() => { fechar(); falarDireto(agente); }}><MessageSquare size={14} /> Falar direto, na conversa dele</button>}
      {tirar && <button className="menu-item" onClick={() => { fechar(); tirar(); }}><UserMinus size={14} /> Tirar do canal</button>}
    </Popover>
  );
}
