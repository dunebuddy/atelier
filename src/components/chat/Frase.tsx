import { Fragment } from "react";
import { useNomes } from "./estado";
import { pedacos } from "./nomes";
import { Quem } from "./Quem";
import type { CitacaoResolvida } from "./tipos";

/** Uma frase curta com agentes no meio ("@casa/12 criou o canal"): cada endereço vira o agente com o workspace. */
export function Frase({ texto, citacoes }: { texto: string; citacoes?: CitacaoResolvida[] }) {
  const nomes = useNomes();
  return <>{pedacos(texto, nomes, citacoes).map((p, k) => <Fragment key={k}>{p.id ? <Quem id={p.id} selo={false} /> : p.texto}</Fragment>)}</>;
}
