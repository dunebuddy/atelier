// Onde um JSON quebra. O JSON.parse diz que quebrou, mas cada navegador conta de um jeito (e o do Linux nem diz onde):
// este leitor só anda pelo texto até o primeiro erro. Sem recursão, para não estourar com muito aninhamento.

const NUMERO = /-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?/y;
const TEXTO = /"(?:[^"\\\u0000-\u001f]|\\(?:["\\/bfnrt]|u[0-9a-fA-F]{4}))*"/y;

export function erroJson(s: string): { pos: number; motivo: string } | null {
  let i = 0;
  const pilha: ("}" | "]")[] = [];
  const espacos = () => { while (i < s.length && (s[i] === " " || s[i] === "\n" || s[i] === "\r" || s[i] === "\t")) i++; };
  const casar = (r: RegExp) => { r.lastIndex = i; if (!r.test(s)) return false; i = r.lastIndex; return true; };
  const erro = (motivo: string) => ({ pos: i, motivo: i >= s.length ? "o texto acaba antes da hora" : motivo });
  const chave = () => {
    espacos();
    if (s[i] !== '"') return erro("esperava o nome de um campo, entre aspas");
    if (!casar(TEXTO)) return erro("nome de campo mal escrito");
    espacos();
    if (s[i] !== ":") return erro('esperava ":"');
    i++;
    return null;
  };
  for (;;) {
    espacos();
    const c = s[i];
    if (c === "{" || c === "[") {
      i++;
      espacos();
      const fecha = c === "{" ? "}" : "]";
      if (s[i] === fecha) i++;
      else {
        pilha.push(fecha);
        if (fecha === "}") { const e = chave(); if (e) return e; }
        continue;
      }
    } else if (c === '"') {
      if (!casar(TEXTO)) return erro("texto mal escrito (aspas sem fechar, ou quebra de linha dentro)");
    } else if (s.startsWith("true", i) || s.startsWith("null", i)) i += 4;
    else if (s.startsWith("false", i)) i += 5;
    else if (!casar(NUMERO)) return erro("esperava um valor");
    // depois de um valor: a vírgula, o fecho, ou o fim
    for (;;) {
      espacos();
      const fecha = pilha[pilha.length - 1];
      if (!fecha) return i >= s.length ? null : erro("há texto depois do fim");
      if (s[i] === fecha) { i++; pilha.pop(); continue; }
      if (s[i] !== ",") return erro(`esperava "," ou "${fecha}"`);
      i++;
      if (fecha === "}") { const e = chave(); if (e) return e; }
      break;
    }
  }
}

/** Linha e coluna (a partir de 1) de uma posição no texto. */
export function linhaColuna(s: string, pos: number) {
  let linha = 1, inicio = 0;
  for (let i = s.indexOf("\n"); i >= 0 && i < pos; i = s.indexOf("\n", i + 1)) { linha++; inicio = i + 1; }
  return { linha, coluna: pos - inicio + 1 };
}
