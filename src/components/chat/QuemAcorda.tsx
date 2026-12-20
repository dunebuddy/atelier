import { BellOff, CircleAlert, X } from "lucide-react";
import type { Duvida } from "./nomes";
import { useNomes } from "./estado";
import { Quem } from "./Quem";
import type { Agente } from "./tipos";

/** De quantos em diante os nomes viram só a conta. */
const MUITOS = 8;

/** Em cima da caixa de texto, antes de mandar: quem vai trabalhar por causa desta mensagem, e o @ que não deu em ninguém. */
export function QuemAcorda({ resposta, chamados, todos, deFora, duvidas, sugerido, tirarSugestao, oferta, chamar, escolher }: {
  /** quem pediu ajuda e espera: esta mensagem é a resposta, e eles acordam com ela */
  resposta: Agente[]; chamados: Agente[]; todos: boolean;
  /** com @todos, quantos do canal estão com a conversa fechada e não são chamados */
  deFora: number; duvidas: Duvida[];
  /** ninguém foi citado: a tela sugere um, e dá para dispensar */
  sugerido: boolean; tirarSugestao: () => void; oferta: Agente | null; chamar: () => void; escolher: (d: Duvida) => void;
}) {
  const nomes = useNomes();
  return (
    <div className="ch-acorda" aria-live="polite">
      {duvidas.map((d) => (
        <span key={d.inicio} className="ch-duvida"><CircleAlert size={13} />
          {d.opcoes.length ? <>Há {d.opcoes.length} com o nome {d.nome}. <button onClick={() => escolher(d)}>Escolher</button></>
            : d.fora ? d.fora.situacao === "arquivada" || d.fora.situacao === "apagada" ? `${nomes.nome(d.fora.id)} não pode ser chamado: a conversa está ${d.fora.situacao}.` : `${nomes.rotulo(d.fora.id)} não está neste canal.`
              : d.sumiu ? `A conversa de ${d.nome} foi apagada.` : `Ninguém aqui se chama ${d.nome}.`}
        </span>
      ))}
      {resposta.length > 0 && <><span>Responde a</span>{resposta.map((a) => <span key={a.id} className="ch-chamado"><Quem id={a.id} tamanho={14} /></span>)}</>}
      {chamados.length > 0 ? (
        <>
          <span>{todos ? `Chama os ${chamados.length} conectados${chamados.length > MUITOS ? "" : ":"}` : "Chama"}</span>
          {chamados.length <= MUITOS && chamados.map((a) => (
            <span key={a.id} className="ch-chamado">
              <Quem id={a.id} tamanho={14} />
              {sugerido && <button onClick={tirarSugestao} title="Não chamar ninguém" aria-label="Não chamar ninguém"><X size={12} /></button>}
            </span>
          ))}
        </>
      ) : !resposta.length && duvidas.every((d) => !d.opcoes.length) && (
        <><BellOff size={13} /> <span>{todos ? "Ninguém conectado para chamar." : "Fica como aviso: ninguém trabalha agora."}</span></>
      )}
      {chamados.filter((a) => a.executor_nome).map((a) => (
        <span key={`r${a.id}`} className={`ch-remoto${a.executor_online === false || a.controle_remoto_bloqueado ? " aviso" : ""}`}>
          {a.executor_online === false ? `${nomes.nome(a.id)} em ${a.executor_nome} (offline — não acorda agora)`
            : a.controle_remoto_bloqueado ? `controle remoto bloqueado em ${a.executor_nome}`
              : a.executor_online ? `${nomes.nome(a.id)} chama em ${a.executor_nome} (modo pede/planeja)` : null}
        </span>
      ))}
      {todos && deFora > 0 && <span>{deFora === 1 ? "1 fechado fica de fora" : `${deFora} fechados ficam de fora`}. Para acordar um, cite pelo nome.</span>}
      {oferta && <button onClick={chamar}>Chamar <Quem id={oferta.id} tamanho={14} />{oferta.situacao === "fechada" && " (fechada)"}</button>}
    </div>
  );
}
