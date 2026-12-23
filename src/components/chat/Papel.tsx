import { useState } from "react";
import { falhou } from "../../ui";
import { apiChat, useChat } from "./estado";
import type { Agente } from "./tipos";

const SUGESTOES = ["Gerente", "Revisor", "Dados", "Testes", "Textos"];

/** O papel de uma conversa no chat: o nome pelo qual ela é chamada. Único no workspace. */
export function Papel({ agente, salvo }: { agente: Agente; salvo: () => void }) {
  const [papel, setPapel] = useState(agente.papel ?? "");
  const limpo = papel.trim();
  const mudou = limpo !== (agente.papel ?? "");
  const igual = useChat((e) => e.agentes.some((a) => a.id !== agente.id && a.conversa != null && a.bancada.caminho === agente.bancada.caminho && a.papel?.toLowerCase() === limpo.toLowerCase()));
  return (
    <form className="ch-papel" onSubmit={(e) => { e.preventDefault(); if (mudou && !igual) apiChat.papel(agente.conversa!, limpo).then(salvo, falhou); }}>
      <label htmlFor="ch-papel">Papel no Swarm</label>
      <div>
        <input id="ch-papel" className="campo" value={papel} onChange={(e) => setPapel(e.target.value)} list="ch-papeis" placeholder="Sem papel" maxLength={24} />
        <button className="btn primario" disabled={!mudou || igual}>Salvar</button>
      </div>
      <datalist id="ch-papeis">{SUGESTOES.map((p) => <option key={p} value={p} />)}</datalist>
      <small>{limpo && igual ? `Já existe ${limpo} no workspace ${agente.bancada.nome}. Escolha outro nome.` : "É por este nome que os outros o chamam."}</small>
    </form>
  );
}
