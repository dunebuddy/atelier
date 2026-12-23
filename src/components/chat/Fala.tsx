import { memo } from "react";
import { Selo } from "../conversa/agentes";
import { hora } from "../conversa/hora";
import { Workspace } from "./Workspace";
import { useAgente, useNomes } from "./estado";
import { Frase } from "./Frase";
import { TextoDoChat } from "./TextoDoChat";
import { nomeDoHumano } from "./Quem";
import type { Mensagem } from "./tipos";

/** Uma mensagem do canal. A do Paulo é o balão da direita, como na conversa; a do agente leva o selo, o papel e o workspace. */
export const Fala = memo(function Fala({ fala, curto, foco, verAgente }: { fala: Mensagem; curto: boolean; foco: boolean; verAgente: (id: string, ancora: HTMLElement) => void }) {
  const agente = useAgente(fala.autor), nomes = useNomes();
  const texto = <TextoDoChat texto={fala.texto} curto={curto} citacoes={fala.citacoes} verAgente={verAgente} />;
  const aHora = <time className="cv-hora" dateTime={fala.hora}>{hora(fala.hora)}</time>;
  if (fala.autor === "paulo") {
    const outro = fala.autor_info?.tipo === "humano" && fala.autor_info.local === false ? fala.autor_info : null;
    const naoCitados = /@todos\b/.test(fala.texto) ? [] : fala.para.filter((id) => !fala.texto.includes(`@${id}`));
    return (
      <div className={`cv-msg cv-usuario ch-minha${foco ? " ch-foco" : ""}`} data-msg={fala.id}>
        <div className="cv-balao">{texto}</div>
        {outro && <span className="ch-autor-humano">{nomeDoHumano(outro)}</span>}
        <span className="ch-para">{naoCitados.length > 0 && <>para <Frase texto={naoCitados.map((id) => `@${id}`).join(" ")} /></>}{aHora}</span>
      </div>
    );
  }
  const ver = (e: React.MouseEvent<HTMLElement>) => verAgente(fala.autor, e.currentTarget);
  return (
    <article className={`ch-fala${foco ? " ch-foco" : ""}`} data-msg={fala.id}>
      <button className="ch-fala-selo" onClick={ver} aria-label={`Ver ${nomes.nome(fala.autor)}`}><Selo agente={agente?.agente} tamanho={24} /></button>
      <div>
        <header><button onClick={ver}>{nomes.nome(fala.autor)}</button><Workspace de={fala.autor} />{aHora}</header>
        {texto}
      </div>
    </article>
  );
});
