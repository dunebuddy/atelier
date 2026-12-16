import { useState } from "react";
import { Dialogo } from "./Dialogo";
import { EscolherAgentes } from "./EscolherAgentes";
import { apiChat } from "./estado";
import type { Agente } from "./tipos";

export function NovoCanal({ agentes, criado, fechar }: { agentes: Agente[]; criado: (id: number) => void; fechar: () => void }) {
  const [nome, setNome] = useState("");
  const [assunto, setAssunto] = useState("");
  const [membros, setMembros] = useState<string[]>([]);
  return (
    <Dialogo titulo="Novo canal" confirmar="Criar canal" pode={!!nome.trim() && membros.length > 0} aoConfirmar={() => apiChat.criar({ nome: nome.trim(), assunto: assunto.trim(), membros }).then((c) => criado(c.id))} fechar={fechar}>
      <label className="ch-campo"><span>Nome</span><input className="campo" autoFocus value={nome} onChange={(e) => setNome(e.target.value)} maxLength={40} placeholder="Busca do site" /></label>
      <label className="ch-campo"><span>Assunto</span><input className="campo" value={assunto} onChange={(e) => setAssunto(e.target.value)} maxLength={120} placeholder="O que precisa ficar resolvido aqui" /></label>
      <div className="ch-campo"><span>Quem participa</span><EscolherAgentes agentes={agentes} marcados={membros} mudar={setMembros} /></div>
      <p className="cv-fraco">Criar não põe ninguém para trabalhar. Isso acontece quando você chamar com @.</p>
    </Dialogo>
  );
}
