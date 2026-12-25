// Estado global da janela principal na bandeja do sistema (Linux e Windows).
// O núcleo Tauri emite `atelier:bandeja` (true ao esconder, false ao reaparecer); o frontend usa isso para
// hibernar imediatamente conversas/abas paradas sem esperar o temporizador de ociosidade.

type OuvinteBandeja = (emBandeja: boolean) => void;

let naBandeja = false;
let iniciado = false;
const ouvintes = new Set<OuvinteBandeja>();

function definirEstadoBandeja(valor: boolean) {
  if (naBandeja === valor) return;
  naBandeja = valor;
  for (const f of ouvintes) f(naBandeja);
}

function iniciar() {
  if (iniciado || typeof window === "undefined") return;
  iniciado = true;

  import("@tauri-apps/api/event")
    .then(({ listen }) => listen<boolean>("atelier:bandeja", (e) => definirEstadoBandeja(Boolean(e.payload))))
    .catch(() => {});

  // Permite disparar localmente em testes ou depuração
  window.addEventListener("atelier:bandeja", (e) => {
    const detalhe = (e as CustomEvent<boolean>).detail;
    definirEstadoBandeja(Boolean(detalhe));
  });

  // Rede de segurança: se a janela voltar a ficar visível ou focada pelo gerenciador de janelas, sai da bandeja
  window.addEventListener("focus", () => {
    if (naBandeja) definirEstadoBandeja(false);
  });
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden && naBandeja) definirEstadoBandeja(false);
    });
  }
}

export function estaNaBandeja(): boolean {
  iniciar();
  return naBandeja;
}

export function assinarBandeja(ouvinte: OuvinteBandeja): () => void {
  iniciar();
  ouvintes.add(ouvinte);
  return () => {
    ouvintes.delete(ouvinte);
  };
}
