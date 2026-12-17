// Os esquemas de cor dos gráficos. Dois papéis diferentes: CATEGORIAS (cada série uma cor) e ESCALA (um valor
// que vai do menor ao maior). Viridis e Cividis são escalas: não servem para dizer "quem é quem".
// As medidas de cada jogo estão em docs/conversa/COMPONENTES.md (nota interna; a tela só mostra nome e amostras).
import type { CSSProperties } from "react";

export type Base = "claro" | "escuro";

export interface Esquema {
  id: string;
  nome: string;
  cores: Record<Base, string[]>;
  /** espessura das linhas, quando o esquema pede mais que o normal */
  traco?: number;
}

const iguais = (c: string[]) => ({ claro: c, escuro: c });
const hex = (s: string) => s.split(" ");

export const CATEGORICAS: Esquema[] = [
  {
    id: "atelier", nome: "Padrão do atelier",
    cores: { claro: hex("#dc6b10 #004da4 #9b74f1 #9b0511 #a35872 #3880b0"), escuro: hex("#d56435 #61e6ff #5b81e3 #fcbe7b #fc83b2 #aaacf8") },
  },
  {
    id: "tema", nome: "Cores do tema",
    cores: iguais(["var(--t-orange)", "var(--t-blue)", "var(--t-green)", "var(--t-purple)", "var(--t-yellow)", "var(--t-pink)"]),
  },
  {
    id: "okabe", nome: "Okabe-Ito",
    cores: iguais(hex("#e69f00 #56b4e9 #009e73 #0072b2 #d55e00 #cc79a7")),
  },
  {
    id: "tol-muted", nome: "Paul Tol, apagadas",
    cores: iguais(hex("#cc6677 #332288 #ddcc77 #117733 #88ccee #882255")),
  },
  {
    id: "tol-bright", nome: "Paul Tol, vivas",
    cores: iguais(hex("#4477aa #ee6677 #228833 #ccbb44 #66ccee #aa3377")),
  },
  {
    id: "ibm", nome: "IBM",
    cores: iguais([...hex("#648fff #785ef0 #dc267f #fe6100 #ffb000"), "var(--texto-2)"]),
  },
  {
    id: "alto", nome: "Alto contraste", traco: 3,
    cores: { claro: hex("#bd4600 #1a0142 #7e51d2 #601f00 #461097 #045f89"), escuro: hex("#03afff #f78b16 #f2f963 #3afdfe #a2d789 #ec9fc0") },
  },
];

export const ESCALAS: Esquema[] = [
  {
    id: "atelier", nome: "Azul do atelier",
    cores: { claro: hex("#d6e6f8 #abcbef #7dabe2 #4f88cd #2a64ac #0b3f7d"), escuro: hex("#1d3452 #27507f #356eab #4d8fce #7bb2ea #bfdcff") },
  },
  {
    id: "viridis", nome: "Viridis",
    cores: iguais(hex("#440154 #414487 #2a788e #22a884 #7ad151 #fde725")),
  },
  {
    id: "cividis", nome: "Cividis",
    cores: iguais(hex("#00224e #35456c #666970 #948e77 #c8b866 #fee838")),
  },
];

export const achar = (lista: Esquema[], id: string) => lista.find((e) => e.id === id) ?? lista[0];

/** Branco ou quase preto, o que se ler melhor em cima da cor. */
function textoSobre(cor: string): string {
  if (!cor.startsWith("#")) return "var(--bg)";
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(cor.slice(i, i + 2), 16) / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  const l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  return 1.05 / (l + 0.05) >= (l + 0.05) / 0.0567 ? "#fff" : "#141414";
}

/** As variáveis que os gráficos leem. */
export function variaveis(categorias: string, escala: string, base: Base): CSSProperties {
  const c = achar(CATEGORICAS, categorias), e = achar(ESCALAS, escala);
  const v: Record<string, string> = { "--traco": `${c.traco ?? 2}px` };
  c.cores[base].forEach((cor, i) => { v[`--serie-${i + 1}`] = cor; v[`--serie-texto-${i + 1}`] = textoSobre(cor); });
  e.cores[base].forEach((cor, i) => { v[`--escala-${i + 1}`] = cor; });
  return v as CSSProperties;
}

/** A cor de um ponto da escala, de 0 (menor) a 1 (maior). */
export function naEscala(t: number): string {
  const x = Math.max(0, Math.min(1, t)) * 5, i = Math.min(4, Math.floor(x));
  return `color-mix(in oklab, var(--escala-${i + 2}) ${Math.round((x - i) * 100)}%, var(--escala-${i + 1}))`;
}
