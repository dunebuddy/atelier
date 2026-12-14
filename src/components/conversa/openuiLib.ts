// A biblioteca OpenUI (Thesys, MIT) que os agentes usam no chat do atelier: a de chat do pacote, sem os componentes
// que dependem de imagem da internet ou que não cabem aqui. O mesmo objeto gera o manual do agente
// (scripts/openui-manual.mjs → mcp/src/openui.md) e desenha na tela (OpenUI.tsx): os dois andam juntos.
import { openuiChatLibrary } from "@openuidev/react-ui/genui-lib";

const FORA = [
  // imagens vêm de URL da internet: o agente gera arquivo e manda abrir no atelier
  "Image", "ImageBlock", "ImageGallery", "ImageText", "ImageTextLarge", "VisualCardBlock", "VisualCardItem",
  "CompositeCardBlock", "CompositeCardItem", "Carousel",
  // pouco uso aqui, e encurtam o manual
  "RadarChart", "RadialChart", "MetricIndicatorWithStrikethrough", "EditableTable",
  "OverviewCardBlock", "OverviewCardItem", "ContextCardBlock", "ContextCardItem",
  // textos fixos em inglês ("Related Queries")
  "FollowUpBlock", "FollowUpItem",
];

export const PREAMBULO =
  "Você está no chat do atelier, o sistema pessoal do Paulo. Para mostrar componentes ricos (gráficos, tabelas, " +
  "cartões, formulários), escreva um programa OpenUI Lang e passe-o à ferramenta `mostrar` (argumento `openui`). " +
  "Todo texto visível em português do Brasil.";

export const REGRAS = [
  "Escreva `root = ...` primeiro: a estrutura aparece enquanto o resto chega.",
  "Botões e formulários: use @ToAssistant(\"texto\") — o clique vira a próxima mensagem do Paulo para você. Não use links externos.",
  "Para citar um documento do atelier, escreva o código com # (ex.: #a3f9c21) num texto: o Paulo clica e abre.",
  "Não repita no texto da resposta o que o componente já mostra.",
];

type Lib = ReturnType<typeof openuiChatLibrary.extend>;
let lib: Lib | null = null;
export function bibliotecaDoAtelier(): Lib {
  return (lib ??= openuiChatLibrary.extend({ components: { remove: FORA } }));
}
