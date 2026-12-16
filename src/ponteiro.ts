// O destaque (`:hover`) e a mãozinha no Linux: o WebKitGTK só os refaz quando o mouse se mexe. Com o ponteiro parado e o
// conteúdo andando (resposta que chega, detalhe que abre ou se recolhe), o link de antes continuava marcado, longe do
// ponteiro. Aqui a tela percebe que o marcado não é o que está embaixo do ponteiro e pede ao app (`repor_ponteiro`) que
// entregue a posição de novo ao WebKit. Só no Linux: fora dele nada é ligado (o Chromium se corrige sozinho ao rolar).

/** de quanto em quanto tempo, no máximo, conferir enquanto o conteúdo anda */
const ESPERA = 120;

if ("__TAURI_INTERNALS__" in window && navigator.userAgent.includes("Linux")) {
  let mouse: { x: number; y: number } | null = null; // null: fora da janela, numa moldura, ou com um botão apertado (arrastando)
  let marcado = 0;

  const conferir = async () => {
    marcado = 0;
    const el = mouse && document.elementFromPoint(mouse.x, mouse.y);
    // quem contém o marcado também conta como `:hover`: certo é nada dentro dele estar marcado
    if (!mouse || !el || (el.matches(":hover") && !el.querySelector(":hover"))) return;
    const { invoke } = await import("@tauri-apps/api/core");
    if (mouse) await invoke("repor_ponteiro", mouse).catch(() => {});
  };
  const andou = () => { if (mouse && !marcado) marcado = window.setTimeout(conferir, ESPERA); };

  const onde = (e: MouseEvent) => {
    // a moldura repassa o clique como um mousedown montado pela página, sem coordenadas: guardaria o canto (0,0)
    if (!e.isTrusted) return;
    mouse = e.buttons ? null : { x: e.clientX, y: e.clientY };
  };
  for (const t of ["mousemove", "mousedown", "mouseup"] as const) window.addEventListener(t, onde, true);
  // dentro de uma moldura (prévia de arquivo) o mouse não é mais daqui: a posição guardada seria a de antes de entrar
  window.addEventListener("mouseover", (e) => { if (e.target instanceof HTMLIFrameElement) mouse = null; }, true);
  document.documentElement.addEventListener("mouseleave", () => { mouse = null; });

  // o que faz o conteúdo andar: rolagem, mudança na página, imagem ou fonte que chega, animação, janela de outro tamanho
  for (const t of ["scroll", "load", "transitionend", "animationend"]) document.addEventListener(t, andou, true);
  document.fonts.addEventListener("loadingdone", andou);
  window.addEventListener("resize", andou);
  new MutationObserver(andou).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
}

export {};
