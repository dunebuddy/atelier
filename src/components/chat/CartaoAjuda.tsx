import { useState } from "react";
import { Hand } from "lucide-react";
import { falhou } from "../../ui";
import { hora } from "../conversa/hora";
import { Quem } from "./Quem";
import { TextoDoChat } from "./TextoDoChat";
import type { CitacaoResolvida } from "./tipos";

/** Um agente parou a troca e pede ajuda ao Paulo. A resposta é uma mensagem no canal: escrita embaixo ou numa das opções. */
export function CartaoAjuda({ mensagem, autor, quando, texto, citacoes, opcoes, aberta, foco = false, resposta, verAgente, responder, abrir }: {
  mensagem: number; autor?: string; quando?: string; texto: string; citacoes?: CitacaoResolvida[]; opcoes: string[];
  /** falso: já respondida, ou o canal foi encerrado. Fica no histórico, sem botões */
  aberta: boolean; foco?: boolean;
  /** na conversa do agente: o que o Paulo respondeu no canal */
  resposta?: string;
  verAgente: (id: string, ancora: HTMLElement) => void;
  responder?: (texto: string) => Promise<unknown>;
  /** na conversa do agente, em vez de responder ali: o caminho para o canal */
  abrir?: () => void;
}) {
  const [indo, setIndo] = useState(false);
  return (
    <section className={`ch-cartao ch-ajuda${aberta ? " aberta" : ""}${foco ? " ch-foco" : ""}`} data-msg={mensagem} aria-label="Pedido de ajuda">
      <header><Hand size={16} /> {autor && <Quem id={autor} selo={false} />} <span>{aberta ? "pede a sua ajuda" : "pediu a sua ajuda"}</span><time className="cv-hora" dateTime={quando}>{hora(quando)}</time></header>
      <TextoDoChat texto={texto} citacoes={citacoes} verAgente={verAgente} />
      {aberta && responder && opcoes.length > 0 && (
        <div className="ch-opcoes">
          {opcoes.map((o, k) => (
            <button key={k} className="cv-opcao" disabled={indo} onClick={() => { setIndo(true); responder(o).catch(falhou).finally(() => setIndo(false)); }}><span className="cv-opcao-marca">{String.fromCharCode(65 + k)}</span><span><b>{o}</b></span></button>
          ))}
        </div>
      )}
      {aberta && responder && <small>{opcoes.length ? "Escolha ou escreva embaixo." : "Escreva a resposta embaixo."} A troca está parada até você responder.</small>}
      {resposta && <small>Você respondeu: {resposta}</small>}
      {aberta && abrir && <footer><button className="btn primario" onClick={abrir}>Responder no canal</button></footer>}
    </section>
  );
}
