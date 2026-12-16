import { Fragment } from "react";
import { Bancada } from "./Bancada";
import { useNomes } from "./estado";

/** Quem conversa, em letra miúda, com a bancada na frente do nome. Na lista, só o ícone dela (o nome aparece no balão). */
export function Dupla({ ids, curta = false }: { ids: string[]; curta?: boolean }) {
  const nomes = useNomes();
  return (
    <span className={`ch-dupla${curta ? " curta" : ""}`}>
      {ids.map((id, k) => <Fragment key={id}>{k > 0 && <i>e</i>}<span><Bancada de={id} /><span>{nomes.nome(id)}</span></span></Fragment>)}
    </span>
  );
}
