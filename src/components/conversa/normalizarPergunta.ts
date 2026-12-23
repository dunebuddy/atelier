// Normaliza as `opcoes` do evento `perguntar` (sem React, testável em Bun/Node). O núcleo já grava `string[]`
// (+ `opcoes_descricoes`), mas eventos antigos podem ter objetos `{ rotulo, descricao }`: nunca sai "[object Object]".

export interface OpcaoPergunta { valor: string; titulo: string; descricao?: string }

const CAMPOS_TITULO = ["rotulo", "titulo", "label", "texto", "nome", "valor", "value", "text", "title"];
const CAMPOS_DESCRICAO = ["descricao", "description", "detalhe", "detail", "subtitulo"];

const primeiroTexto = (o: Record<string, unknown>, campos: string[]): string | undefined => {
  for (const c of campos) {
    const v = o[c];
    if (typeof v === "string" && v.trim()) return v.trim();
  }
  return undefined;
};

export function normalizarOpcoesPergunta(opcoes?: unknown[] | null, descricoes?: (string | null)[] | null): OpcaoPergunta[] {
  const saida: OpcaoPergunta[] = [];
  (Array.isArray(opcoes) ? opcoes : []).forEach((item, idx) => {
    let titulo: string | undefined;
    let descricao: string | undefined;
    if (typeof item === "string") titulo = item.trim();
    else if (typeof item === "number" || typeof item === "boolean") titulo = String(item);
    else if (item && typeof item === "object" && !Array.isArray(item)) {
      const o = item as Record<string, unknown>;
      titulo = primeiroTexto(o, CAMPOS_TITULO);
      descricao = primeiroTexto(o, CAMPOS_DESCRICAO);
    }
    if (!titulo) return;
    descricao ??= descricoes?.[idx]?.trim() || undefined;
    const ja = saida.find((o) => o.valor === titulo);
    if (ja) ja.descricao ??= descricao;
    else saida.push({ valor: titulo, titulo, ...(descricao ? { descricao } : {}) });
  });
  return saida;
}
