import { useState } from "react";
import { ChevronDown, CornerUpRight, MessagesSquare } from "lucide-react";
import { hora } from "../conversa/hora";
import { encontrarCanalPorUuidOuId, irAoCanal, numeroDaMensagem, useChat } from "./estado";
import { ENDERECO } from "./nomes";
import { Quem } from "./Quem";
// nesta ordem: o chat.css ajusta o que vem do conversa.css
import "../conversa/conversa.css";
import "./chat.css";

/** O que o núcleo guarda na conversa quando ela é chamada pelo chat. */
export interface Chamado {
  canal: number; canal_uuid?: string; mensagem_uuid?: string; nome: string; mensagem: number; texto: string; hora?: string;
  /** "paulo" ou o endereço de quem chamou (em `chegou`, de quem respondeu) */
  de: string;
  /** o agente tinha perguntado, e isto é a resposta */
  chegou?: boolean;
  /** onde a resposta dele aparece; null: só aqui, para o Paulo. Nas conversas de antes, o próprio canal */
  destino?: number | null;
  /** os agentes do texto, com o nome da época: o endereço pode mudar de dono, o que foi dito não */
  citados: { id: string; nome: string; bancada: string }[];
  /** a mensagem do canal em que ele respondeu */
  resposta?: number;
}

/** Dentro da conversa do agente: o turno começou por causa do chat, e não de uma mensagem do Paulo na conversa. */
export function CartaoChamado({ c }: { c: Chamado }) {
  const [aberto, setAberto] = useState(false);
  const canais = useChat((e) => e.canais);
  const texto = c.texto.replace(new RegExp(`@(${ENDERECO})`, "g"), (tudo, id) => {
    const a = c.citados.find((x) => x.id === id);
    return a ? `@${a.nome} (${a.bancada})` : tudo;
  });
  return (
    <section className={`ch-recado${aberto ? " aberto" : ""}`}>
      <div>
        <button aria-expanded={aberto} onClick={() => setAberto(!aberto)}>
          <MessagesSquare size={15} /> {c.de === "paulo" ? <b>Você</b> : <Quem id={c.de} />} <span>{c.chegou ? "respondeu em" : "chamou em"} {c.nome}</span> <time className="cv-hora" dateTime={c.hora}>{hora(c.hora)}</time><ChevronDown size={13} className="ch-seta" />
        </button>
      </div>
      <p>{texto}</p>
      {aberto && <button className="btn btn-pequeno" onClick={async () => {
        const canal = encontrarCanalPorUuidOuId(canais, c.canal_uuid, c.canal)?.id ?? c.canal;
        // o número da mensagem é de quem a escreveu: aqui vale o uuid, e o número de antes só se ele não chegou
        irAoCanal(canal, await numeroDaMensagem(canal, c.mensagem_uuid, c.mensagem));
      }}>Abrir o canal</button>}
    </section>
  );
}

/** O que o agente escreve para encerrar um chamado do canal sem dizer nada (CALADO, no núcleo). */
export const calado = (texto?: string) => texto?.trim() === "[nada a dizer]";

/** No lugar do balão de um chamado encerrado com `[nada a dizer]`: nada foi para o canal. */
export function SemMensagem() {
  return <span className="ch-calado">Sem nova mensagem no canal</span>;
}

/** Embaixo do que o agente disse: foi isto que apareceu no canal. */
export function Publicada({ canal, mensagem }: { canal: number; mensagem: number }) {
  return <button className="ch-publicada" onClick={() => irAoCanal(canal, mensagem)}><CornerUpRight size={12} /> Esta resposta foi para o canal</button>;
}
