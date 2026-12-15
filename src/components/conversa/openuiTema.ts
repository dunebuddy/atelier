// Liga os tokens do OpenUI (--openui-*) às variáveis do atelier (--bg, --texto, --acento...).
// Os valores são var(...) — o tema do atelier troca as variáveis e o OpenUI acompanha sem recalcular nada.
import { createTheme, defaultLightTheme, type Theme } from "@openuidev/react-ui";

// a letra do pacote é maior que a da conversa (14px): cada tamanho desce um degrau
const DEGRAU: Record<string, string> = { "14px": "13px", "16px": "14px", "18px": "16px", "24px": "20px", "28px": "24px", "32px": "28px" };
const menor = (v: string) => v.replace(/\b\d+px/, (t) => DEGRAU[t] ?? t);

const INTER = '"Inter Variable", "Atelier Emoji", "Segoe UI", system-ui, sans-serif';
const FRAUNCES = '"Fraunces Variable", "Atelier Emoji", Georgia, serif';

// Os tokens de tipografia compostos ("400 16px/1.5 \"Inter\", sans-serif") trazem a fonte embutida:
// trocar só fontBody não basta, então reescrevemos todos a partir do tema padrão.
function fontes(): Theme {
  const t: Record<string, string> = {};
  for (const [k, v] of Object.entries(defaultLightTheme)) {
    if (typeof v !== "string" || !v.includes('"Inter", sans-serif')) continue;
    const familia = k.startsWith("textHeading") || k === "fontHeading" ? FRAUNCES : INTER;
    t[k] = menor(v).replace('"Inter", sans-serif', familia);
  }
  return t as Theme;
}

export const temaAtelier: Theme = createTheme({
  ...fontes(),
  // superfícies
  background: "var(--bg)",
  foreground: "var(--bg-elev)",
  popoverBackground: "var(--bg-elev)",
  sunkLight: "var(--hover)",
  sunk: "var(--bg-fundo)",
  sunkDeep: "var(--ativo)",
  elevatedLight: "var(--bg-elev)",
  elevated: "var(--bg-elev)",
  elevatedStrong: "var(--bg-elev)",
  elevatedIntense: "var(--bg-elev)",
  highlightSubtle: "var(--hover)",
  highlight: "var(--hover)",
  highlightStrong: "var(--ativo)",
  highlightIntense: "var(--acento-suave)",
  infoBackground: "var(--c-blue)",
  successBackground: "var(--c-green)",
  alertBackground: "var(--c-yellow)",
  dangerBackground: "var(--c-red)",
  purpleBackground: "var(--c-purple)",
  pinkBackground: "var(--c-pink)",
  // texto
  textNeutralPrimary: "var(--texto)",
  textNeutralSecondary: "var(--texto-2)",
  textNeutralTertiary: "var(--texto-3)",
  textNeutralLink: "var(--acento)",
  textBrand: "var(--acento)",
  textAccentPrimary: "var(--acento-texto)",
  textSuccessPrimary: "var(--t-green)",
  textAlertPrimary: "var(--t-yellow)",
  textDangerPrimary: "var(--t-red)",
  textInfoPrimary: "var(--t-blue)",
  textPurplePrimary: "var(--t-purple)",
  textPinkPrimary: "var(--t-pink)",
  // interação (botão primário etc.)
  interactiveAccentDefault: "var(--acento)",
  interactiveAccentHover: "color-mix(in srgb, var(--acento) 88%, black)",
  interactiveAccentPressed: "color-mix(in srgb, var(--acento) 78%, black)",
  interactiveAccentDisabled: "var(--acento-suave)",
  // bordas
  borderDefault: "var(--borda-forte)",
  borderInteractive: "var(--borda-forte)",
  borderInteractiveEmphasis: "var(--texto-3)",
  borderInteractiveSelected: "var(--acento)",
  borderAccent: "var(--acento)",
  borderAccentEmphasis: "var(--acento)",
  borderInfo: "var(--b-blue)",
  borderSuccess: "var(--b-green)",
  borderAlert: "var(--b-yellow)",
  borderDanger: "var(--b-red)",
  // chat, raio, sombra
  chatUserResponseBg: "var(--acento-suave)",
  chatUserResponseText: "var(--texto)",
  radiusM: "8px",
  radiusL: "10px",
  radiusXl: "12px",
  shadowS: "none",
  shadowM: "var(--sombra-folha)",
  shadowL: "var(--sombra)",
  shadowXl: "var(--sombra)",
  // gráficos: paleta categórica com as cores de texto das etiquetas do atelier
  defaultChartPalette: [
    "var(--t-orange)",
    "var(--t-blue)",
    "var(--t-green)",
    "var(--t-purple)",
    "var(--t-yellow)",
    "var(--t-pink)",
  ],
});
