// A telemetria local vista da tela: cronometra o que só a tela sabe (abrir documento, visão, conversa, ditado) e manda
// ao núcleo em lote. Só nomes de etapa e números: nada do que está escrito vai junto. Desligada nas Configurações, o
// núcleo joga fora o que chegar.

import { BASE } from "./api";

interface Evento { etapa: string; duracao_ms: number; detalhe?: string }

const fila: Evento[] = [];
let marcado = false;

function enviar() {
  marcado = false;
  const eventos = fila.splice(0);
  if (!eventos.length) return;
  fetch(`${BASE}/telemetria/eventos`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ eventos }) }).catch(() => {});
}

export function anotar(etapa: string, duracao_ms: number, detalhe?: string) {
  if (fila.length >= 100) return;
  fila.push({ etapa, duracao_ms: Math.round(duracao_ms * 10) / 10, detalhe });
  if (!marcado) {
    marcado = true;
    window.setTimeout(enviar, 1000);
  }
}

/** Começa a contar. A função devolvida encerra depois de a tela desenhar o resultado. O que começa ou termina com o app
 *  fora da tela (`aVista` falso, minimizado) não conta: o relógio de desenho para e o número não diz nada. */
export function cronometro(etapa: string, aVista = true) {
  const inicio = performance.now();
  let vale = aVista && !document.hidden;
  return (detalhe?: string) => {
    if (!vale) return;
    vale = false;
    requestAnimationFrame(() => window.setTimeout(() => {
      if (!document.hidden) anotar(etapa, performance.now() - inicio, detalhe);
    }, 0));
  };
}
