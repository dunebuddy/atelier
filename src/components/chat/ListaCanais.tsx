import type { ReactNode } from "react";
import { Hash, Megaphone, Plus } from "lucide-react";
import { Dupla } from "./Dupla";
import { SinalDoCanal } from "./SinalDoCanal";
import { grupo, temNova, type Canal } from "./tipos";

function Grupo({ nome, children }: { nome: string; children: ReactNode }) {
  return <div className="cv-lista-grupo" role="group" aria-label={nome}><div className="cv-lista-rotulo">{nome}</div>{children}</div>;
}

export function ListaCanais({ canais, atual, abrir, novo }: { canais: Canal[]; atual: number; abrir: (id: number) => void; novo: () => void }) {
  const item = (c: Canal) => (
    <button key={c.id} className={`cv-lista-item ch-item${c.id === atual ? " ativo" : ""}${temNova(c) ? " novo" : ""}`} aria-current={c.id === atual} onClick={() => abrir(c.id)} title={c.assunto || c.nome}>
      {c.especie === "direta" ? <span className="ch-assunto"><span className="titulo">{c.nome}</span><Dupla ids={c.membros} curta /></span>
        : <>{c.especie === "geral" ? <Megaphone size={14} /> : <Hash size={14} />}<span className="titulo">{c.nome}</span></>}
      <SinalDoCanal canal={c} />
    </button>
  );
  const diretas = canais.filter((c) => grupo(c) === 1), encerrados = canais.filter((c) => grupo(c) === 2);
  return (
    <nav className="cv-lista ch-lista" aria-label="Canais">
      <div className="cv-lista-cab"><b>Swarm</b><button className="cv-icone" title="Novo canal" aria-label="Novo canal" onClick={novo}><Plus size={16} /></button></div>
      <Grupo nome="Canais">{canais.filter((c) => grupo(c) === 0).map(item)}</Grupo>
      {diretas.length > 0 && <Grupo nome="Entre dois agentes">{diretas.map(item)}</Grupo>}
      {encerrados.length > 0 && <Grupo nome="Encerrados">{encerrados.map(item)}</Grupo>}
    </nav>
  );
}
