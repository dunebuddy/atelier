import { CircleCheck } from "lucide-react";
import { quando } from "../../ui";
import { Quem } from "./Quem";
import type { Canal } from "./tipos";

/** No alto de um canal encerrado: o que ficou decidido, antes do histórico. */
export function Conclusao({ dados }: { dados: NonNullable<Canal["encerrado"]> }) {
  return (
    <section className="ch-conclusao">
      <CircleCheck size={18} />
      <div><p>{dados.texto}</p><small>Encerrado por {dados.por === "paulo" ? "você" : <Quem id={dados.por} selo={false} />}, {quando(dados.em)}</small></div>
    </section>
  );
}
