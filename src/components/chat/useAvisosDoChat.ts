import { useEffect, useRef } from "react";
import { notificar } from "../../notificacoes";
import { useChat, vendoCanal } from "./estado";

/** Um agente parou à espera do Paulo num canal que ele não está vendo: o app avisa. Vale para o pedido de ajuda e para a
 *  permissão de uma conversa fechada (a aberta avisa sozinha). O que já esperava quando o app abriu fica só no sinal do ícone
 *  do chat. Cada janela avisa dos agentes do workspace dela. */
export function useAvisosDoChat() {
  const ligado = useChat((e) => e.ligacao !== "abrindo");
  const canais = useChat((e) => e.canais), agentes = useChat((e) => e.agentes), workspace = useChat((e) => e.workspace), nomes = useChat((e) => e.nomes);
  const antes = useRef<Set<string> | null>(null);
  useEffect(() => {
    const esperam = canais.flatMap((c) => [
      ...(c.ajudas ?? []).map((a) => ({ id: `ajuda ${a.mensagem}`, agente: a.agente, canal: c, mensagem: a.mensagem as number | undefined, avisa: true, diz: "pede a sua ajuda" })),
      ...c.permissoes.map((p) => ({ id: `ok ${p.agente} ${p.evento}`, agente: p.agente, canal: c, mensagem: undefined, avisa: !!p.fechada, diz: "precisa do seu ok" })),
    ]);
    const conhecidos = antes.current;
    antes.current = ligado ? new Set(esperam.map((a) => a.id)) : null;
    if (!conhecidos) return;
    for (const a of esperam) {
      const daqui = agentes.find((x) => x.id === a.agente)?.bancada.caminho === workspace;
      if (!a.avisa || conhecidos.has(a.id) || !daqui || vendoCanal(a.canal.id)) continue;
      notificar({ msg: `${nomes.rotulo(a.agente)} ${a.diz}.`, nivel: "aviso", assunto: "agente", de: a.canal.nome, canal: { id: a.canal.id, mensagem: a.mensagem } });
    }
  }, [canais, ligado]); // eslint-disable-line react-hooks/exhaustive-deps
}
