// Particionamento incremental de Markdown em blocos independentes para streaming sem travar a tela (issue #146).
// Quebra em linhas em branco (`\n\n`) fora de code fences (``` ou ~~~) e fora de continuações indentadas,
// permitindo memoizar blocos já fechados e re-parsear no `ReactMarkdown` apenas o último bloco em andamento.

export interface BlocoMarkdown {
  texto: string;
  /** true quando o texto termina ainda dentro de uma code fence aberta (``` ou ~~~). */
  emCodigoAberto: boolean;
}

interface FenceAberta {
  char: "`" | "~";
  len: number;
}

const RE_ABRE_FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const RE_LINHA_VAZIA = /^[ \t]*$/;
const RE_CONTINUACAO_INDENTADA = /^(?: {2,}|\t)\S/;

function fecharFence(linha: string, fence: FenceAberta): boolean {
  let i = 0;
  let espacos = 0;
  while (i < linha.length && linha[i] === " " && espacos < 3) {
    i++;
    espacos++;
  }
  let contagem = 0;
  while (i < linha.length && linha[i] === fence.char) {
    i++;
    contagem++;
  }
  if (contagem < fence.len) return false;
  while (i < linha.length) {
    if (linha[i] !== " " && linha[i] !== "\t") return false;
    i++;
  }
  return true;
}

function abrirFence(linha: string): FenceAberta | null {
  const m = RE_ABRE_FENCE.exec(linha);
  if (!m) return null;
  const marcador = m[1];
  const char = marcador[0] as "`" | "~";
  // Regra CommonMark: info string de fence com crase não pode conter crase
  if (char === "`" && m[2].includes("`")) return null;
  return { char, len: marcador.length };
}

/**
 * Divide `texto` em blocos Markdown estáveis.
 * Blocos anteriores ao último permanecem com string idêntica enquanto novos chunks chegam no fim,
 * permitindo que `React.memo` evite re-parsear o histórico inteiro da resposta a cada delta.
 */
export function particionarMarkdown(texto: string): BlocoMarkdown[] {
  if (!texto) return [];
  const linhas = texto.split("\n");
  const blocos: BlocoMarkdown[] = [];
  let atual: string[] = [];
  let fence: FenceAberta | null = null;

  let i = 0;
  while (i < linhas.length) {
    const bruta = linhas[i];
    const limpa = bruta.endsWith("\r") ? bruta.slice(0, -1) : bruta;

    if (fence) {
      atual.push(bruta);
      if (fecharFence(limpa, fence)) fence = null;
      i++;
      continue;
    }

    if (RE_LINHA_VAZIA.test(limpa)) {
      // Consome todas as linhas em branco consecutivas para olhar a próxima linha real
      let prox = i + 1;
      while (prox < linhas.length) {
        const lProx = linhas[prox].endsWith("\r") ? linhas[prox].slice(0, -1) : linhas[prox];
        if (!RE_LINHA_VAZIA.test(lProx)) break;
        prox++;
      }

      if (atual.length > 0 && prox < linhas.length) {
        const proxLimpa = linhas[prox].endsWith("\r") ? linhas[prox].slice(0, -1) : linhas[prox];
        // Continuação indentada (ex.: segundo parágrafo de um item de lista) fica no mesmo bloco
        if (RE_CONTINUACAO_INDENTADA.test(proxLimpa)) {
          for (let k = i; k < prox; k++) atual.push(linhas[k]);
          i = prox;
          continue;
        }
        blocos.push({ texto: atual.join("\n"), emCodigoAberto: false });
        atual = [];
        i = prox;
        continue;
      }

      if (atual.length > 0) {
        // Linhas em branco finais: mantém anexadas ao bloco só se houver conteúdo; evita bloco vazio
        for (let k = i; k < prox; k++) atual.push(linhas[k]);
      }
      i = prox;
      continue;
    }

    const novaFence = abrirFence(limpa);
    if (novaFence) fence = novaFence;
    atual.push(bruta);
    i++;
  }

  if (atual.length > 0) {
    blocos.push({ texto: atual.join("\n"), emCodigoAberto: fence !== null });
  }

  return blocos;
}
