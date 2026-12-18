/** Nó da árvore do lowlight (hast): texto, ou elemento com filhos e classes. */
export interface No { type: string; value?: string; children?: No[]; properties?: { className?: string[] } }

/** Divide os nós em linhas lógicas (por "\n"). Um elemento que atravessa a quebra (comentário de várias linhas,
 *  template string) é repetido em cada linha, com as mesmas classes, só com os filhos daquela linha.
 *  Sempre devolve ao menos uma linha; uma linha vazia no meio vira lista vazia. */
export function dividirEmLinhas(nos: No[]): No[][] {
  const linhas: No[][] = [[]];
  for (const n of nos) {
    if (n.type === "text") {
      (n.value ?? "").split("\n").forEach((parte, i) => {
        if (i > 0) linhas.push([]);
        if (parte) linhas[linhas.length - 1].push({ type: "text", value: parte });
      });
    } else {
      dividirEmLinhas(n.children ?? []).forEach((filhos, i) => {
        if (i > 0) linhas.push([]);
        if (filhos.length) linhas[linhas.length - 1].push({ ...n, children: filhos });
      });
    }
  }
  return linhas;
}

/** O texto pode acabar em "\n" sem que isso seja uma linha a mais: a última linha vazia some (se houver outra). */
export function semLinhaFinalVazia<T>(linhas: T[][]): T[][] {
  return linhas.length > 1 && linhas[linhas.length - 1].length === 0 ? linhas.slice(0, -1) : linhas;
}
