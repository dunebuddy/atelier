// O jq de verdade (1.8, em WebAssembly), numa linha de execução à parte: dá para parar uma consulta que não acaba, e
// a memória dele volta quando a caixa de consulta fecha. Nada sai do computador.
import { loadJq } from "jq-wasm";
import wasmURL from "jq-wasm/jq.wasm?url";

const jq = loadJq({ wasmURL });
/** o documento fica aqui: cada consulta manda só a expressão */
let entrada = "null";

/** Acima disto o resultado é cortado, para a tela não engasgar. */
const MAXIMO = 100_000;

self.onmessage = async (e: MessageEvent<{ entrada?: string; expr: string }>) => {
  try {
    if (e.data.entrada != null) entrada = e.data.entrada;
    const r = (await jq).raw(entrada, e.data.expr, ["-c"]);
    if (r.exitCode !== 0 && r.stderr) return self.postMessage({ erro: r.stderr.replace(/^jq: /gm, "").trim() });
    const linhas = r.stdout ? r.stdout.split("\n").filter(Boolean) : [];
    self.postMessage({ saidas: linhas.slice(0, MAXIMO).map((l) => JSON.parse(l)), total: linhas.length });
  } catch (x) {
    self.postMessage({ erro: x instanceof Error ? x.message : String(x) });
  }
};
