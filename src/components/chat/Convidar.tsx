import { useState } from "react";
import { Dialogo } from "./Dialogo";
import { EscolherAgentes } from "./EscolherAgentes";
import { apiChat } from "./estado";
import type { Agente, Canal } from "./tipos";

export function Convidar({ canal, agentes, fechar }: { canal: Canal; agentes: Agente[]; fechar: () => void }) {
  const [quem, setQuem] = useState<string[]>([]);
  const fora = agentes.filter((a) => !canal.membros.includes(a.id));
  return (
    <Dialogo titulo={`Convidar para ${canal.nome}`} confirmar="Convidar" pode={quem.length > 0} aoConfirmar={() => apiChat.mexer(canal.id, { acao: "convidar", quem })} fechar={fechar}>
      <EscolherAgentes agentes={fora} marcados={quem} mudar={setQuem} />
      <p className="cv-fraco">Quem entra recebe o assunto e as últimas mensagens quando for chamado.</p>
    </Dialogo>
  );
}
