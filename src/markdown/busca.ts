// Ctrl+F: a busca do CodeMirror, em português e com o visual do app (editorMarkdown.css).
import { EditorState, Extension } from "@codemirror/state";
import { keymap } from "@codemirror/view";
import { search, searchKeymap } from "@codemirror/search";

export const busca: Extension = [
  search({ top: true }),
  keymap.of(searchKeymap),
  EditorState.phrases.of({
    Find: "Buscar",
    Replace: "Trocar por",
    next: "próximo",
    previous: "anterior",
    all: "todos",
    "match case": "maiúsculas",
    "by word": "palavra inteira",
    regexp: "expressão",
    replace: "trocar",
    "replace all": "trocar todos",
    close: "Fechar (Esc)",
    "Go to line": "Ir para a linha",
    go: "ir",
    "current match": "achado atual",
    "on line": "na linha",
    "replaced match on line $": "trocado na linha $",
    "replaced $ matches": "$ trocados",
  }),
];
