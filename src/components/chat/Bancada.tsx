import { useNomes } from "./estado";

/** A bancada de um agente: o ícone que ela já tem no app e o nome. Com duas de nome igual, também a pasta de cada uma. */
export function Bancada({ de }: { de: string }) {
  const nomes = useNomes();
  const { bancada, caminho } = nomes.ver(de);
  return <span className="ch-bancada" title={`Bancada ${bancada} (${caminho})`}><span className="bancada-icone" aria-hidden="true">{bancada.slice(0, 1).toUpperCase()}</span>{nomes.bancada(de)}</span>;
}
