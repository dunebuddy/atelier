import { useId, useState, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";

export function Secoes({ secoes, abertaDeInicio, unica }: {
  secoes: { titulo: string; resumo?: string; conteudo: ReactNode }[]; abertaDeInicio?: number;
  /** acordeão: abrir uma fecha a outra. Sem isto, várias ficam abertas */
  unica?: boolean;
}) {
  const [abertas, setAbertas] = useState<number[]>(abertaDeInicio == null ? [] : [abertaDeInicio]);
  const id = useId();
  return (
    <div className="nc-secoes">
      {secoes.map((s, i) => {
        const aberta = abertas.includes(i);
        return (
          <section key={i} className={aberta ? "aberta" : ""}>
            <button type="button" aria-expanded={aberta} aria-controls={`${id}-${i}`}
              onClick={() => setAbertas((a) => (aberta ? a.filter((x) => x !== i) : unica ? [i] : [...a, i]))}>
              <ChevronRight size={14} /> <b>{s.titulo}</b>{s.resumo && <span className="nc-fraco">{s.resumo}</span>}
            </button>
            {/* fica sempre montada, para animar a altura; fechada, sai do teclado e do leitor de tela */}
            <div className="nc-secao-corpo" id={`${id}-${i}`} inert={!aberta}><div><div className="nc-pilha">{s.conteudo}</div></div></div>
          </section>
        );
      })}
    </div>
  );
}
