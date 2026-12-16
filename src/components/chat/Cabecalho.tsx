import { Archive, Hash, Megaphone, MessageSquare, PanelLeft, Square, Users } from "lucide-react";
import { Dupla } from "./Dupla";
import type { Canal } from "./tipos";

/** Em cima da conversa: onde você está, quem está aqui e o que dá para fazer com o canal. */
export function Cabecalho({ canal, membros, lista, parar, encerrar, verMembros, verLista }: {
  canal: Canal; membros: { aberto: boolean; total: number }; lista: boolean;
  parar: () => void; encerrar: () => void; verMembros: () => void; verLista: () => void;
}) {
  const total = `${canal.total} ${canal.total === 1 ? "mensagem" : "mensagens"}`;
  return (
    <header className="cv-cab ch-cab">
      {!lista && <button className="cv-icone" title="Ver os canais" aria-label="Ver os canais" onClick={verLista}><PanelLeft size={16} /></button>}
      <div className={`cv-titulo ${canal.especie}`}>
        {canal.especie === "direta" ? <><b title={canal.nome}><span>{canal.nome}</span></b><Dupla ids={canal.membros} /></> : (
          <><b>{canal.especie === "geral" ? <Megaphone size={15} /> : <Hash size={15} />} <span>{canal.nome}</span></b><span className="cv-fraco" title={canal.assunto}><span>{canal.assunto}</span></span></>
        )}
      </div>
      <span className="ch-vao" />
      <span className="ch-total" title={total}><MessageSquare size={12} /> {canal.total}</span>
      {canal.trabalhando.length + canal.na_fila.length > 0 && <button className="btn" onClick={parar} title="Para quem está trabalhando neste canal"><Square size={10} fill="currentColor" /> Parar</button>}
      {canal.especie === "canal" && !canal.encerrado && <button className="btn" onClick={encerrar} title="Encerrar o canal e guardar a conclusão"><Archive size={14} /> <span className="ch-some">Encerrar</span></button>}
      <button className={`btn${membros.aberto ? " ch-ligado" : ""}`} onClick={verMembros} aria-expanded={membros.aberto} title="Quem está aqui"><Users size={14} /> {membros.total}</button>
    </header>
  );
}
