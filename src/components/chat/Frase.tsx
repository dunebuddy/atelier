import { Fragment } from "react";
import { useNomes } from "./estado";
import { pedacos } from "./nomes";
import { Quem } from "./Quem";

/** Uma frase curta com agentes no meio ("@casa/12 criou o canal"): cada endereço vira o agente com a bancada. */
export function Frase({ texto }: { texto: string }) {
  const nomes = useNomes();
  return <>{pedacos(texto, nomes).map((p, k) => <Fragment key={k}>{p.id ? <Quem id={p.id} selo={false} /> : p.texto}</Fragment>)}</>;
}
