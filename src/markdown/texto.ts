// Os bytes do arquivo ↔ o texto do editor, sem mudar nada que não foi digitado.

const BOM = "\uFEFF";

export interface Lido {
  texto: string;
  /** o arquivo começa com a marca BOM: ela não aparece no editor e volta ao salvar */
  bom: boolean;
  /** falso: não é UTF-8, e salvar estragaria os acentos */
  utf8: boolean;
}

export function decodificar(bytes: ArrayBuffer | Uint8Array): Lido {
  let utf8 = true;
  let cru: string;
  try {
    cru = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    utf8 = false;
    cru = new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes);
  }
  const bom = cru.startsWith(BOM);
  return { texto: bom ? cru.slice(1) : cru, bom, utf8 };
}

export const comBom = (texto: string, bom: boolean) => (bom ? BOM + texto : texto);

/** Quebra do Windows só quando o arquivo é todo dele; misturado, o `\r` fica como está. */
export const separador = (t: string): "\r\n" | "\n" => (t.includes("\r\n") && !/(^|[^\r])\n/.test(t) ? "\r\n" : "\n");
