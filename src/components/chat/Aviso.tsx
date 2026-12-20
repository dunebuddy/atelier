import { useState } from "react";
import { falhou } from "../../ui";
import { apiChat } from "./estado";
import { Frase } from "./Frase";
import type { Mensagem } from "./tipos";

/** Uma linha do que aconteceu no canal. Se o app fechou antes da resposta, dá para chamar de novo dali. */
export function Aviso({ canal, aviso }: { canal: number; aviso: Mensagem }) {
  const [indo, setIndo] = useState(false);
  return (
    <div className="ch-aviso" data-msg={aviso.id}>
      <span><Frase texto={aviso.texto} citacoes={aviso.citacoes} /></span>
      {aviso.de_novo && <button className="btn btn-pequeno" disabled={indo} onClick={() => { setIndo(true); apiChat.mexer(canal, { acao: "de_novo", mensagem: aviso.id }).catch(falhou).finally(() => setIndo(false)); }}>Chamar de novo</button>}
    </div>
  );
}
