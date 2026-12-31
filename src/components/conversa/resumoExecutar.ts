// A ferramenta `executar` do MCP `atelier` (Code Mode): o título da chamada e o resumo curto do resultado
// (`{ resultado, operacoes, log, ms }`) que a conversa mostra na linha da ferramenta, no lugar do JSON cru.

/** `mcp__atelier__executar`, `atelier: executar`, `MCP Tool: atelier/executar`… (nunca o `atelier-conversa`). */
export function ehExecutarDoAtelier(titulo: string | undefined, nome?: string): boolean {
  const casa = (t: string | undefined) =>
    !!t && /^(?:MCP Tool:?\s*)?(?:mcp__atelier__|atelier\s*[.:/_ -]+\s*)executar$/i.test(t.trim());
  return casa(titulo) || casa(nome);
}

/** O JSON do resultado, com ou sem o envelope de conteúdo do MCP (`[{ type: "text", text }]` ou `{ content: [...] }`). */
function lerResultado(saida: string): Record<string, unknown> | null {
  let v: unknown;
  try { v = JSON.parse(saida); } catch { return null; }
  for (let nivel = 0; nivel < 3; nivel++) {
    if (v && typeof v === "object" && !Array.isArray(v) && Array.isArray((v as { content?: unknown }).content)) {
      v = (v as { content: unknown[] }).content;
    }
    if (Array.isArray(v)) {
      const texto = v.find((x): x is { text: string } => !!x && typeof (x as { text?: unknown }).text === "string");
      if (!texto) return null;
      try { v = JSON.parse(texto.text); } catch { return null; }
      continue;
    }
    break;
  }
  return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

/** "3 operações · 12 ms" (e "2 linhas no console" quando o código usou `console.log`); null se a saída não for do
 * `executar`. O `log` (uma linha por operação) não entra: repetiria a contagem de operações. */
export function resumoDoExecutar(saida: string | undefined): string | null {
  if (!saida) return null;
  const r = lerResultado(saida);
  if (!r || typeof r.operacoes !== "number" || !Array.isArray(r.log)) return null;
  const partes = [`${r.operacoes} ${r.operacoes === 1 ? "operação" : "operações"}`];
  if (typeof r.ms === "number") partes.push(`${Math.round(r.ms)} ms`);
  if (Array.isArray(r.console) && r.console.length > 0) {
    partes.push(`${r.console.length} ${r.console.length === 1 ? "linha" : "linhas"} no console`);
  }
  return partes.join(" · ");
}
