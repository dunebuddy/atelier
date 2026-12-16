import { CircleAlert } from "lucide-react";
import { Pontinhos } from "../conversa/agentes";
import { useChat } from "./estado";
import { esperaVoce, temNova, type Canal } from "./tipos";

/** O sinal de um canal na lista, um só, do mais forte ao mais fraco. Com palavra e fundo, alguém parou e espera o Paulo;
 *  o resto é só para ele saber. */
export function SinalDoCanal({ canal }: { canal: Canal }) {
  const espera = useChat((e) => esperaVoce(canal, e.agentes));
  if (canal.ajudas) return <span className="ch-espera" title="Pararam e esperam a sua resposta">ajuda</span>;
  if (espera) return <span className="ch-espera" title={canal.permissoes.length ? "Um agente espera a sua permissão" : "Um agente espera a sua resposta"}>{canal.permissoes.length ? "seu ok" : "pergunta"}</span>;
  if (canal.longa) return <span className="ch-exclama" title="Conversa longa, vale uma olhada"><CircleAlert size={15} /></span>;
  if (canal.trabalhando.length) return <Pontinhos />;
  if (temNova(canal)) return <span className="ch-sinal" title={`${canal.novas} ${canal.novas === 1 ? "nova" : "novas"}`} />;
  return null;
}
