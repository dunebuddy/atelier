// A conversa que está na tela, para o "Abrir" de uma chamada de ferramenta achar o texto inteiro dela.
import { createContext } from "react";
import { BASE } from "../../api";
import { abrir } from "../../ui";

export const IdDaConversa = createContext(0);

/** Abre a entrada ou o resultado de uma chamada num visualizador, no outro painel: a conversa continua à vista. */
export function abrirChamada(d: { conversa: number; evento: number; ferramenta: string; campo: "entrada" | "saida"; titulo: string }) {
  abrir({ v: "dados", ...d }, true, true);
}

const conversasPorAba = new Map<string, number[]>();

/** Registra as conversas montadas dentro de uma `AbaConversa` (ativa + cache oculto). */
export function registrarConversasDaAba(abaId: string, ids: number[]) {
  conversasPorAba.set(abaId, ids);
}

/** Avisa o núcleo que o usuário fechou explicitamente uma aba de conversa (ou o workspace dela). */
export function notificarAbaConversaFechada(abaId: string, conversaId?: number) {
  const ids = new Set<number>(conversasPorAba.get(abaId) ?? []);
  conversasPorAba.delete(abaId);
  if (conversaId != null) ids.add(conversaId);
  for (const id of ids) {
    fetch(`${BASE}/conversas/${id}/aba-fechada`, { method: "POST", keepalive: true }).catch(() => {});
  }
}
