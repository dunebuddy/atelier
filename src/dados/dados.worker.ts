// O que é lento com arquivo grande (ler YAML e TOML, escrever YAML) fora da linha da tela.
import { stringify } from "yaml";
import { analisar } from "./analisar.ts";
import type { Formato } from "./detectar.ts";

export type Pedido = { op: "analisar"; texto: string; formato: Exclude<Formato, "texto"> } | { op: "yaml"; valor: unknown };

self.onmessage = (e: MessageEvent<Pedido>) => {
  const p = e.data;
  try {
    self.postMessage({ ok: p.op === "analisar" ? analisar(p.texto, p.formato) : stringify(p.valor, { lineWidth: 0 }) });
  } catch (x) {
    self.postMessage({ erro: x instanceof Error ? x.message : String(x) });
  }
};
