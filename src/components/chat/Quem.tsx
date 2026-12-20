import { Selo } from "../conversa/agentes";
import { Bancada } from "./Bancada";
import { useAgente, useNomes } from "./estado";
import type { AutorInfo } from "./tipos";

/** Um agente em qualquer lugar do chat: o selo, o papel (ou o título da conversa) e a bancada. */
export function Quem({ id, tamanho = 16, selo = true }: { id: string; tamanho?: number; selo?: boolean }) {
  const agente = useAgente(id), nomes = useNomes();
  return (
    <span className="ch-quem">
      {selo && <Selo agente={agente?.agente} tamanho={tamanho} />}
      <b>{nomes.nome(id)}</b>
      <Bancada de={id} />
    </span>
  );
}

/** Um humano que não é o dono desta máquina: `handle#tag`. O dono local segue sendo "Você". */
export const nomeDoHumano = (a: AutorInfo) => (a.tag ? `${a.handle}#${a.tag}` : a.handle);
