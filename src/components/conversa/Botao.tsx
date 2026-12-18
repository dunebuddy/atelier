// Botão de conversa na barra do painel (ao lado do terminal): clique abre uma conversa nova do workspace com o
// agente padrão (Configurações → Conversa); a setinha escolhe o agente ou reabre uma conversa recente do workspace.
import { useEffect, useState } from "react";
import { ChevronDown, MessageSquare } from "lucide-react";
import { abrir } from "../../ui";
import { Popover, usePopover } from "../Popover";
import { agentePadrao, AGENTES, IDS, nomeDo, Selo } from "./agentes";
import { apiConversa, novaConversa, seloSituacaoAgente, type SituacaoAgente } from "./Conversa";

export function BotaoConversa({ item }: { item: number | null }) {
  const pop = usePopover();
  const [recentes, setRecentes] = useState<Awaited<ReturnType<typeof apiConversa.listar>>>([]);
  const [agentes, setAgentes] = useState<SituacaoAgente[] | null>(null);
  useEffect(() => {
    if (!pop.ancora) return;
    apiConversa.listar(item, false).then((l) => setRecentes(l.slice(0, 8))).catch(() => setRecentes([]));
    apiConversa.agentes().then(setAgentes).catch(() => {});
  }, [pop.ancora, item]);
  const agente = agentePadrao();
  return (
    <span className="botao-terminal">
      <button className="btn-icone" title={`Nova conversa com o ${nomeDo(agente)}`} onClick={() => novaConversa(item, agente)}><MessageSquare size={15} /></button>
      <button className="btn-icone seta" title="Conversar com outro agente, ou reabrir uma conversa" onClick={pop.abrir}><ChevronDown size={12} /></button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={280}>
          <div className="menu-rotulo">Nova conversa com</div>
          {IDS.map((id) => {
            const s = agentes?.find((x) => x.id === id);
            const selo = seloSituacaoAgente(s);
            return (
              <button key={id} className="menu-item" title={s?.falta ?? "Pronto"} onClick={() => { pop.fechar(); novaConversa(item, id); }}>
                <Selo agente={id} tamanho={15} />
                <span style={{ flex: 1 }}>{AGENTES[id].nome}</span>
                {selo && <span className={`cv-ag-selo ${selo.classe}`}>{selo.texto}</span>}
              </button>
            );
          })}
          {recentes.length > 0 && <div className="menu-rotulo">Conversas deste workspace</div>}
          {recentes.map((c) => (
            <button key={c.id} className="menu-item" title={c.titulo} onClick={() => { pop.fechar(); abrir({ v: "conversa", id: c.id }, true); }}>
              <Selo agente={c.agente} tamanho={15} /> <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{c.titulo || "Conversa nova"}</span>
            </button>
          ))}
        </Popover>
      )}
    </span>
  );
}
