// Atalhos com o foco numa moldura que não repassa a tecla (um site, um HTML do workspace): a página não recebe nada,
// quem pega é a janela do sistema (src-tauri/src/teclas.rs). Daqui vai a lista do que pegar, só enquanto o foco está
// numa moldura dessas (no app a tecla chega como sempre, e nada dispara duas vezes); de lá volta a combinação.
// As molduras com o repasse de src/moldura.ts se marcam com `data-repassa`.

import { armarDoisTempos, ATALHOS, combinacoes, comDoisTempos, dispararCombo, PREFIXO } from "./atalhos";

const naMoldura = () => {
  const e = document.activeElement;
  return e instanceof HTMLIFrameElement && !("repassa" in e.dataset);
};

const lista = () => [...new Set([...ATALHOS.flatMap((a) => combinacoes(a.id)), ...(comDoisTempos().length ? [PREFIXO] : [])])].filter(Boolean);

/** Liga (no App) e devolve como desligar. Fora do app do Tauri não faz nada. */
export function ouvirTeclasDaJanela(): () => void {
  if (!("__TAURI_INTERNALS__" in window)) return () => {};
  let mandada: string | null = null;
  let largar: (() => void) | undefined;
  let desligado = false;
  let relogio = 0;
  let mandar: ((l: string[]) => Promise<unknown>) | null = null;
  const eventos = ["focus", "blur", "focusin", "focusout", "atelier:atalhos"];
  // o activeElement só muda depois do evento
  const logo = () => window.setTimeout(atualizar, 0);

  (async () => {
    const { invoke } = await import("@tauri-apps/api/core");
    const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
    const solta = await getCurrentWebviewWindow().listen<{ combo: string; repete: boolean }>("atelier:tecla", ({ payload }) => {
      const alvo = document.activeElement ?? document.body;
      if (payload.combo === PREFIXO) armarDoisTempos(alvo);
      else dispararCombo(payload.combo, alvo, payload.repete);
    });
    if (desligado) return solta();
    largar = solta;
    mandar = (l) => invoke("atalhos_da_janela", { lista: l });
    atualizar();
    eventos.forEach((e) => window.addEventListener(e, logo, true));
    // o foco passa de uma moldura para outra (ou a moldura sai da tela) sem evento nenhum na página
    relogio = window.setInterval(atualizar, 200);
  })().catch((e) => console.error("atalhos da janela:", e));

  function atualizar() {
    const l = naMoldura() ? lista() : [];
    const texto = JSON.stringify(l);
    if (!mandar || texto === mandada) return;
    mandada = texto;
    mandar(l).catch(() => { mandada = null; });
  }

  return () => {
    desligado = true;
    window.clearInterval(relogio);
    eventos.forEach((e) => window.removeEventListener(e, logo, true));
    largar?.();
    mandar?.([]).catch(() => {});
  };
}
