// O que sai e o que entra num texto ou num código: o mesmo diff das edições de arquivo da conversa.
import { useMemo } from "react";
import { contar, diffLinhas } from "../diff";
import { Diff, Stat } from "../VistaDiff";
import { ComCopiar } from "./Copiar";
import { Entrada } from "./Entrada";

export function AntesDepois({ quem, antes, depois, titulo, codigo, perguntar, feito, aoResponder }: {
  quem: string; antes: string; depois: string; titulo?: string;
  /** é código: a linha comprida rola em vez de quebrar */
  codigo?: boolean;
  perguntar: boolean; feito?: string; aoResponder: (escolha: string, mensagem: string) => void;
}) {
  const linhas = useMemo(() => diffLinhas(antes, depois), [antes, depois]);
  const n = contar(linhas);
  const corpo = n.mais + n.menos === 0 ? <p className="nc-fraco">Nada mudou.</p> : (
    <ComCopiar texto={() => depois} titulo="Copiar o texto novo">
      <div className="nc-mudanca"><Diff linhas={linhas} quebra={!codigo} /></div>
    </ComCopiar>
  );
  const soma = <div className="nc-mudanca-soma"><Stat {...n} /></div>;
  if (!perguntar) return <div className="nc-cartao nc-pilha">{titulo && <header className="nc-cartao-cab"><h3>{titulo}</h3></header>}{soma}{corpo}</div>;
  const sobre = titulo ? `: ${titulo}` : "";
  return (
    <Entrada quem={quem} pede="escolher" titulo={titulo} feito={feito}>
      {soma}
      {corpo}
      {!feito && <div className="nc-perg-pe">
        <button type="button" className="btn" onClick={() => aoResponder("Fica como está", `Mantenha como está${sobre}.`)}>Manter como está</button>
        <button type="button" className="btn primario" onClick={() => aoResponder("Aplicar", `Aplique a mudança${sobre}.`)}>Aplicar</button>
      </div>}
    </Entrada>
  );
}
