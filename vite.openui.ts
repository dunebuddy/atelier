// O pacote do OpenUI traz textos fixos em inglês, sem opção de tradução. Aqui eles viram português quando o app é
// gerado (e no modo de desenvolvimento). Se uma versão nova do pacote mudar um destes textos, a geração falha e diz
// qual: é só acertar a lista.
type Troca = [de: string, para: string];
const PACOTE: Troca[] = [
  // data e calendário
  ['"Select a range"', '"Escolha o período"'],
  ['"Select a date"', '"Escolha a data"'],
  ['"Select a month"', '"Escolha o mês"'],
  ['"MMM d, yyyy"', '"dd/MM/yyyy"'],
  ['import { DayPicker,', 'import { ptBR } from "react-day-picker/locale";\nimport { DayPicker,'],
  ['captionLayout: "dropdown"', 'locale: ptBR, captionLayout: "dropdown"'],
  // gráficos
  ['"X-Axis:"', '"Horizontal:"'],
  ['"Y-Axis:"', '"Vertical:"'],
  ['"Show Less"', '"Mostrar menos"'],
  ['"Show less"', '"Mostrar menos"'],
  ['"Show more"', '"Mostrar mais"'],
  ["} more`", "} a mais`"],
  ['"No data available"', '"Sem dados"'],
  ["toFixed(1)}%", 'toFixed(1).replace(".", ",")}%'],
  ['percentage.toFixed(1), "%"', 'percentage.toFixed(1).replace(".", ","), "%"'],
  [' + "K"', '.replace(".", ",") + " mil"'],
  [' + "M"', '.replace(".", ",") + " mi"'],
  [' + "B"', '.replace(".", ",") + " bi"'],
  [' + "T"', '.replace(".", ",") + " tri"'],
  // textos
  ['"Related Queries"', '"Para continuar"'],
  ['children: "Sources"', 'children: "Fontes"'],
  ['"aria-label": copied ? "Copied to clipboard" : "Copy code"', 'title: copied ? "Copiado" : "Copiar", "aria-label": copied ? "Copiado" : "Copiar"'],
  // o bloco de código solto vinha sempre com as cores do tema escuro
  ["const [copied, setCopied] = useState(false);", "const [copied, setCopied] = useState(false);\n\tconst { mode: modoDoTema } = useTheme();"],
  ["theme ?? vscDarkPlus", 'theme ?? (modoDoTema === "dark" ? vscDarkPlus : oneLight)'],
  // sem rótulo, a régua mostrava o nome interno do campo
  ["label: props.label || field.name", 'label: props.label || "\\u00a0"'],
];
const TEXTOS: Record<string, Troca[]> = {
  "@openuidev/react-ui/dist/index.mjs": PACOTE,
  "@openuidev/react-ui/dist/genui-lib/index.mjs": PACOTE,
  "@openuidev/lang-core/dist/validation-": [
    ['"This field is required"', '"Preencha este campo"'],
    ['"At least one option is required"', '"Escolha pelo menos uma opção"'],
    ['"Please enter a valid email"', '"Escreva um e-mail válido"'],
    ['"Please enter a valid URL"', '"Escreva um endereço válido"'],
    ['"Must be a number"', '"Tem de ser um número"'],
    ["`Must be at least ${min}`", "`O mínimo é ${min}`"],
    ["`Must be no more than ${max}`", "`O máximo é ${max}`"],
    ["`Must be at least ${min} characters`", "`Pelo menos ${min} letras`"],
    ["`Must be no more than ${max} characters`", "`No máximo ${max} letras`"],
    ['"Invalid format"', '"Formato inválido"'],
  ],
};

export function openuiEmPortugues() {
  return {
    name: "openui-em-portugues",
    transform(codigo: string, id: string) {
      const caminho = id.replace(/\\/g, "/").split("?")[0];
      if (!caminho.includes("@openuidev/")) return null;
      const achado = Object.entries(TEXTOS).find(([arquivo]) => caminho.includes(arquivo));
      if (!achado) return null;
      let novo = codigo;
      for (const [de, para] of achado[1]) {
        if (!novo.includes(de)) throw new Error(`OpenUI em português: não achei ${de} em ${achado[0]} (o pacote mudou? acerte vite.openui.ts)`);
        novo = novo.split(de).join(para);
      }
      return { code: novo, map: null };
    },
  };
}
