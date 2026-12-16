import { useState } from "react";
import { ShieldQuestion } from "lucide-react";
import { falhou } from "../../ui";
import { apiChat, falarDireto, useAgente } from "./estado";
import { Quem } from "./Quem";
import { TextoDoChat } from "./TextoDoChat";
import type { Permissao } from "./tipos";

/** Um agente parou à espera do Paulo. Responder aqui é o mesmo que responder na conversa dele. */
export function CartaoPermissao({ canal, pedido, verAgente }: { canal: number; pedido: Permissao; verAgente: (id: string, ancora: HTMLElement) => void }) {
  const agente = useAgente(pedido.agente);
  const [indo, setIndo] = useState(false);
  const responder = (opcao: string) => {
    setIndo(true);
    apiChat.mexer(canal, { acao: "permitir", quem: pedido.agente, evento: pedido.evento, opcao }).catch(falhou).finally(() => setIndo(false));
  };
  // o título de um comando costuma ser o próprio comando: aí não se repete
  const titulo = pedido.titulo.replace(/`/g, "").trim();
  // o plano: aprovar (seguindo a pedir licença) ou continuar planejando, como na conversa
  const opcoes = pedido.plano == null ? pedido.opcoes
    : [pedido.opcoes.find((o) => o.tipo === "allow_once"), pedido.opcoes.find((o) => o.tipo.startsWith("reject"))].flatMap((o, i) => (o ? [{ ...o, nome: i ? "Continuar planejando" : "Aprovar e executar" }] : []));
  return (
    <section className="ch-cartao" aria-label="Pedido de permissão">
      <header><ShieldQuestion size={15} /> <Quem id={pedido.agente} selo={false} /> <span>precisa do seu ok</span></header>
      {titulo !== pedido.comando?.trim() && <p>{titulo}</p>}
      {pedido.comando && <pre>{pedido.comando}</pre>}
      {pedido.plano && <div className="ch-plano"><TextoDoChat texto={pedido.plano} verAgente={verAgente} /></div>}
      <footer>
        {opcoes.map((o) => <button key={o.id} className={`btn${o.tipo === "allow_once" ? " primario" : ""}`} disabled={indo} onClick={() => responder(o.id)}>{o.nome}</button>)}
        {agente?.conversa != null && <button className="btn ch-direita" onClick={() => falarDireto(agente)}>Ver a conversa dele</button>}
      </footer>
    </section>
  );
}
