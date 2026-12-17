// Aplica o tema: os de fábrica são só o atributo data-tema; os de arquivo usam a base e sobrescrevem variáveis.

import { TemaArquivo } from "./api";
import { variaveis } from "./components/conversa/componentes/graficos/esquemas";

// Nord continua no CSS como reserva, mas é escolhido pelo arquivo nord.toml
export const DE_FABRICA = ["claro", "escuro", "nord"] as const;

const CORES_ETIQUETA = ["gray", "brown", "orange", "yellow", "green", "blue", "purple", "pink", "red"];
let aplicadas: string[] = [];

// as cores dos gráficos (Configurações → Aparência); "" = o padrão do atelier
let graficos = { categorias: "", escala: "" };

/** Põe no documento as variáveis de cor que os gráficos leem. A base (clara ou escura) vem do tema aplicado. */
function pintarGraficos() {
  const raiz = document.documentElement;
  const base = raiz.dataset.tema === "claro" ? "claro" : "escuro";
  for (const [k, v] of Object.entries(variaveis(graficos.categorias, graficos.escala, base))) raiz.style.setProperty(k, String(v));
}

export function definirGraficos(g?: { categorias: string; escala: string }) {
  graficos = { categorias: g?.categorias ?? "", escala: g?.escala ?? "" };
  pintarGraficos();
}

export function aplicarTema(id: string, temas: TemaArquivo[]) {
  const raiz = document.documentElement;
  for (const v of aplicadas) raiz.style.removeProperty(v);
  aplicadas = [];

  const t = temas.find((x) => x.id === id && !x.erro);
  if (!t) {
    raiz.dataset.tema = (DE_FABRICA as readonly string[]).includes(id) ? id : "nord";
    pintarGraficos();
    return;
  }
  // a base dá os controles do sistema e tudo o que o arquivo não disser
  raiz.dataset.tema = t.base === "claro" ? "claro" : "escuro";
  const por = (nome: string, valor: string) => {
    raiz.style.setProperty(`--${nome}`, valor);
    aplicadas.push(`--${nome}`);
  };
  const cores = t.cores ?? {};
  for (const [k, v] of Object.entries(cores)) por(k, v);
  if (!cores["hover"]) por("hover", "color-mix(in srgb, var(--texto) 6%, transparent)");
  if (!cores["ativo"]) por("ativo", "color-mix(in srgb, var(--texto) 10%, transparent)");
  if (!cores["acento-suave"]) por("acento-suave", "color-mix(in srgb, var(--acento) 16%, transparent)");
  const claro = t.base === "claro";
  for (const c of CORES_ETIQUETA) {
    const base = t.etiquetas?.[c];
    if (!base) continue;
    por(`c-${c}`, `color-mix(in srgb, ${base} ${claro ? 14 : 18}%, var(--bg))`);
    por(`b-${c}`, `color-mix(in srgb, ${base} ${claro ? 38 : 36}%, var(--bg))`);
    por(`t-${c}`, claro ? `color-mix(in srgb, ${base} 78%, #000)` : base);
  }
  pintarGraficos();
}
