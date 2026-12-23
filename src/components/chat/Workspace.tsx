import { useNomes } from "./estado";

/** O workspace de um agente: o ícone que ela já tem no app e o nome. Com duas de nome igual, também a pasta de cada uma. */
export function Workspace({ de }: { de: string }) {
  const nomes = useNomes();
  const { workspace, caminho } = nomes.ver(de);
  return <span className="ch-workspace" title={`Workspace ${workspace} (${caminho})`}><span className="workspace-icone" aria-hidden="true">{workspace.slice(0, 1).toUpperCase()}</span>{nomes.workspace(de)}</span>;
}
