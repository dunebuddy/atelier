import { useState } from "react";
import { Dialogo } from "./Dialogo";
import { apiChat } from "./estado";
import type { Canal } from "./tipos";

export function Encerrar({ canal, fechar }: { canal: Canal; fechar: () => void }) {
  const [texto, setTexto] = useState("");
  return (
    <Dialogo titulo={`Encerrar ${canal.nome}`} confirmar="Encerrar" pode={!!texto.trim()} aoConfirmar={() => apiChat.mexer(canal.id, { acao: "encerrar", texto: texto.trim() })} fechar={fechar}>
      <label className="ch-campo"><span>O que ficou decidido</span>
        <textarea className="campo" autoFocus rows={3} value={texto} onChange={(e) => setTexto(e.target.value)} placeholder="Uma ou duas frases"
          onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); e.currentTarget.form?.requestSubmit(); } }} />
      </label>
      <p className="cv-fraco">{canal.trabalhando.length ? "Quem está trabalhando aqui para agora. " : ""}O histórico continua na lista, em Encerrados.</p>
    </Dialogo>
  );
}
