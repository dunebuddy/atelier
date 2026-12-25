// Instância única de `lowlight` compartilhada entre blocos de código, VistaDiff e EditorBlocos.
// Evita carregar 3 cópias independentes das gramáticas `common` na memória da WebView.
import { common, createLowlight } from "lowlight";

export const lowlight = createLowlight(common);
