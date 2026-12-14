// Gera mcp/src/openui.md: o manual da linguagem OpenUI Lang que o agente lê (ferramenta `como_mostrar` do MCP da
// conversa). Sai da mesma biblioteca que a tela usa para desenhar (src/components/conversa/openui.ts), então os dois
// andam juntos. Rodar depois de atualizar @openuidev/*: `bun scripts/openui-manual.mjs`.
import { writeFileSync } from "node:fs";
import { bibliotecaDoAtelier, PREAMBULO, REGRAS } from "../src/components/conversa/openuiLib.ts";

const p = bibliotecaDoAtelier().prompt({ preamble: PREAMBULO, examples: [], additionalRules: REGRAS });
writeFileSync(new URL("../mcp/src/openui.md", import.meta.url), p + "\n");
console.log(`mcp/src/openui.md: ${p.length} caracteres`);
