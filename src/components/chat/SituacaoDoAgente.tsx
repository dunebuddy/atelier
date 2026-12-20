import { Pontinhos } from "../conversa/agentes";
import type { Agente, Situacao } from "./tipos";

const TEXTO: Record<Situacao, string> = {
  parado: "parado", trabalhando: "trabalhando", esperando: "esperando você", fechada: "fechada", arquivada: "arquivada", apagada: "apagada", remota: "em outro computador",
};

/** O texto de quem roda em outro computador: o nome dele, e se está lá. */
function emOutroPc(situacao: Situacao, nome: string | null | undefined, online?: boolean) {
  const onde = nome ? `em ${nome}` : TEXTO.remota;
  if (online === false) return `${onde} · offline`;
  if (online === undefined) return onde;
  return `${onde} · ${situacao === "trabalhando" ? "trabalhando" : situacao === "esperando" ? "esperando você" : "online"}`;
}

/** A situação do agente, em palavras. Só o que pede atenção tem cor. Quem roda em outro computador diz qual, e se está online. */
export function SituacaoDoAgente({ situacao, executor_nome, executor_online }: { situacao: Situacao } & Partial<Pick<Agente, "executor_nome" | "executor_online">>) {
  if (executor_nome || situacao === "remota") {
    const offline = executor_online === false;
    return <span className={`ch-estado ${situacao}${offline ? " offline" : ""}`} title={offline ? "Esse computador está desligado ou sem rede: o agente só responde quando voltar" : undefined}>{!offline && situacao === "trabalhando" && <Pontinhos />}{emOutroPc(situacao, executor_nome, executor_online)}</span>;
  }
  return <span className={`ch-estado ${situacao}`} title={situacao === "fechada" ? "A conversa está fechada. Se for chamado pelo nome, ele acorda, responde e fecha de novo" : undefined}>{situacao === "trabalhando" && <Pontinhos />}{TEXTO[situacao]}</span>;
}
