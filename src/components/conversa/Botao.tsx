// Botão de conversa na barra do painel (ao lado do terminal): clique abre a conversa mais recente da bancada (ou
// cria a primeira, com o agente padrão (Configurações → Conversa)); a setinha escolhe entre agentes prontos ou reabre uma conversa recente.
import { useEffect, useState } from "react";
import { ChevronDown, MessageSquare, Plug } from "lucide-react";
import { abrir } from "../../ui";
import { Popover, usePopover } from "../Popover";
import { agentePadrao, AGENTES, IDS, Selo } from "./agentes";
import { abrirConversaDaBancada, apiConversa, novaConversa, type SituacaoAgente } from "./Conversa";

function abrirConfigAgentes() {
  window.dispatchEvent(new CustomEvent("atelier:config", { detail: "agentes" }));
}

export function BotaoConversa({ item }: { item: number | null }) {
  const pop = usePopover();
  const [recentes, setRecentes] = useState<Awaited<ReturnType<typeof apiConversa.listar>>>([]);
  const [agentes, setAgentes] = useState<SituacaoAgente[] | null>(null);
  useEffect(() => {
    if (!pop.ancora) return;
    apiConversa.listar(item, false).then((l) => setRecentes(l.filter((c) => !c.arquivada && !c.aposentada_em).slice(0, 8))).catch(() => setRecentes([]));
    apiConversa.agentes().then(setAgentes).catch(() => setAgentes([]));
  }, [pop.ancora, item]);

  const agente = agentePadrao();
  const prontos = agentes
    ? IDS.filter((id) => agentes.find((x) => x.id === id)?.pronto === true)
    : [];

  return (
    <span className="botao-terminal">
      <button className="btn-icone" title="Abrir conversa desta bancada (ou iniciar nova)" onClick={() => abrirConversaDaBancada(item, agente)}><MessageSquare size={15} /></button>
      <button className="btn-icone seta" title="Conversar com outro agente, ou reabrir uma conversa" onClick={pop.abrir}><ChevronDown size={12} /></button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={265}>
          <div className="menu-rotulo">Nova conversa com</div>
          {agentes === null ? (
            <div className="cv-pop-nota">Verificando agentes…</div>
          ) : prontos.length > 0 ? (
            prontos.map((id) => (
              <button key={id} className="menu-item" onClick={() => { pop.fechar(); novaConversa(item, id); }}>
                <Selo agente={id} tamanho={15} />
                <span style={{ flex: 1 }}>{AGENTES[id].nome}</span>
              </button>
            ))
          ) : (
            <div className="cv-pop-nota">Nenhum agente pronto nesta máquina.</div>
          )}
          {recentes.length > 0 && <div className="menu-rotulo">Conversas desta bancada</div>}
          {recentes.map((c) => (
            <button key={c.id} className="menu-item" title={c.titulo} onClick={() => { pop.fechar(); abrir({ v: "conversa", id: c.id }, true); }}>
              <Selo agente={c.agente} tamanho={15} /> <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{c.titulo || "Conversa nova"}</span>
            </button>
          ))}
          <div className="menu-sep" />
          <button
            type="button"
            className="menu-item"
            onClick={() => { pop.fechar(); abrirConfigAgentes(); }}
          >
            <Plug size={14} />
            <span>Configurar agentes…</span>
          </button>
        </Popover>
      )}
    </span>
  );
}
