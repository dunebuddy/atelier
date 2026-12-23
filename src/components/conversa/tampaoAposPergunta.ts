import { calado } from "../chat/CartaoChamado";

/** Texto-tampão que alguns modelos (ex.: Antigravity/Gemini) devolvem logo após `perguntar` quando a API recusa turno sem texto. */
export function tampaoAposPergunta(texto?: string): boolean {
  const t = (texto ?? "").trim().toLowerCase();
  return !t || t === "blank" || t === "." || t === "…" || t === "..." || t === "-" || t === "—" || calado(texto);
}

/**
 * True se o evento anterior significativo no mesmo bloco foi um cartão de pergunta ou formulário.
 * `pensamento` e `ferramenta` (a pílula "Perguntou a você" que fecha o turno da pergunta) não interrompem a busca.
 */
export function tevePerguntaAntes(itens: { e: { tipo: string }; i: number }[], idx: number): boolean {
  for (let j = idx - 1; j >= 0; j--) {
    const tipo = itens[j].e.tipo;
    if (tipo === "pergunta" || tipo === "formulario") return true;
    if (tipo === "pensamento" || tipo === "ferramenta") continue;
    return false;
  }
  return false;
}
