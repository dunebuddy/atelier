import { Pontinhos } from "../conversa/agentes";
import type { Situacao } from "./tipos";

const TEXTO: Record<Situacao, string> = {
  parado: "parado", trabalhando: "trabalhando", esperando: "esperando você", fechada: "fechada", arquivada: "arquivada", apagada: "apagada",
};

/** A situação do agente, em palavras. Só o que pede atenção tem cor. */
export function SituacaoDoAgente({ situacao }: { situacao: Situacao }) {
  return <span className={`ch-estado ${situacao}`} title={situacao === "fechada" ? "A conversa está fechada. Se for chamado pelo nome, ele acorda, responde e fecha de novo" : undefined}>{situacao === "trabalhando" && <Pontinhos />}{TEXTO[situacao]}</span>;
}
