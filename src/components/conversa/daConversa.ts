// A conversa que está na tela, para o "Abrir" de uma chamada de ferramenta achar o texto inteiro dela.
import { createContext } from "react";
import { abrir } from "../../ui";

export const IdDaConversa = createContext(0);

/** Abre a entrada ou o resultado de uma chamada num visualizador, no outro painel: a conversa continua à vista. */
export function abrirChamada(d: { conversa: number; evento: number; ferramenta: string; campo: "entrada" | "saida"; titulo: string }) {
  abrir({ v: "dados", ...d }, true, true);
}
