// Arrastar arquivo para a conversa. Do sistema, o Tauri entrega pelo evento da janela (com os caminhos; o "drop" do DOM
// não chega). Do explorador do atelier é arraste por ponteiro: o do HTML não funciona no WebView2 com o do Tauri ligado.
import { useEffect, useRef } from "react";
import type { Colado } from "./colar";
import { zoomDoBody } from "./menuFlutuante";
import { avisar, falhou } from "./ui";

/** Onde o evento de arrastar da janela está, em px da página. O GTK já entrega assim; o Windows, em px da tela. */
export function pontoDoArraste(p: { x: number; y: number }) {
  const k = navigator.userAgent.includes("Linux") ? 1 : window.devicePixelRatio || 1;
  return { x: p.x / k, y: p.y / k };
}

/** O que vem arrastado de um navegador pode ser um endereço no lugar do arquivo. */
const local = (c: string) => /^(\/|\\\\|[a-z]:[\\/])/i.test(c);

/** A foto de fora vai com o conteúdo, como a colada: o atelier só faz miniatura do que está no workspace. A que o app
 *  não lê (grande demais) e o resto vão pelo caminho, como no clipe. */
async function ler(caminhos: string[]): Promise<Colado> {
  const { invoke } = await import("@tauri-apps/api/core");
  const r: Colado = { arquivos: [], caminhos: [] };
  for (const c of caminhos) {
    const ext = /\.(png|jpe?g|gif|webp)$/i.exec(c)?.[1].toLowerCase();
    const bytes = ext ? await invoke<ArrayBuffer>("imagem_solta", { caminho: c }).catch(() => null) : null;
    if (bytes) r.arquivos.push(new File([bytes], c.split(/[\\/]/).pop()!, { type: `image/${ext === "jpg" ? "jpeg" : ext}` }));
    else r.caminhos.push(c);
  }
  return r;
}

export interface Arraste { fase: "sobre" | "fora" | "solta"; caminho: string; clientX?: number; clientY?: number }
const EVENTO = "atelier-arraste";

/** Recebe arquivos soltos em qualquer ponto de `area` (quem contém `dentro`); enquanto passam por cima, ela ganha
 *  `data-soltando` (o destaque é do CSS). */
export function useSoltarArquivos(dentro: React.RefObject<HTMLElement | null>, area: string, aoSoltar: (c: Colado) => void) {
  const receber = useRef(aoSoltar);
  receber.current = aoSoltar;
  useEffect(() => {
    const alvo = dentro.current?.closest<HTMLElement>(area);
    if (!alvo) return;
    const destacar = (sim: boolean) => alvo.toggleAttribute("data-soltando", sim);
    const doExplorador = (e: Event) => {
      const d = (e as CustomEvent<Arraste>).detail;
      destacar(d.fase === "sobre");
      if (d.fase === "solta") receber.current({ arquivos: [], caminhos: [d.caminho] });
    };
    alvo.addEventListener(EVENTO, doExplorador);
    let solta: (() => void) | undefined;
    let vivo = true;
    let comArquivo = false;
    import("@tauri-apps/api/webview")
      .then(async ({ getCurrentWebview }) => {
        const f = await getCurrentWebview().onDragDropEvent(({ payload: p }) => {
          if (p.type === "leave") { destacar(false); return; }
          if (p.type === "enter") comArquivo = p.paths.some(local);
          const { x, y } = pontoDoArraste(p.position);
          // escondida (outra aba, outra bancada) ela nunca está embaixo do ponteiro
          const aqui = alvo.contains(document.elementFromPoint(x, y));
          if (p.type !== "drop") { destacar(aqui && comArquivo); return; }
          destacar(false);
          if (!aqui) return;
          const caminhos = p.paths.filter(local);
          if (caminhos.length) ler(caminhos).then((c) => receber.current(c)).catch(falhou);
          // endereço do próprio app (imagem ou link da conversa arrastado nela mesma) não é pedido de anexo
          else if (p.paths.some((c) => /^https?:\/\/(?!127\.0\.0\.1|localhost|tauri\.localhost)/i.test(c)))
            avisar("Veio só o endereço, não o arquivo. Salve a imagem e arraste o arquivo.");
        });
        if (vivo) solta = f;
        else f();
      })
      .catch((e) => { if ("__TAURI_INTERNALS__" in window) falhou(e); });
    return () => { vivo = false; solta?.(); alvo.removeEventListener(EVENTO, doExplorador); destacar(false); };
  }, [dentro, area]);
}

/** `onPointerDown` de um arquivo do explorador: segurar e mover leva o arquivo até a conversa. Sem mover, é clique. */
export function arrastarArquivo(caminho: string, nome: string) {
  return (ev: React.PointerEvent<HTMLElement>) => {
    if (ev.button !== 0) return;
    const el = ev.currentTarget, x0 = ev.clientX, y0 = ev.clientY, pid = ev.pointerId;
    let fantasma: HTMLElement | null = null;
    let sobre: Element | null = null;
    let ultimoX = x0;
    let ultimoY = y0;
    const mandar = (a: Element | null, fase: Arraste["fase"], clientX: number, clientY: number) =>
      a?.dispatchEvent(new CustomEvent<Arraste>(EVENTO, { detail: { fase, caminho, clientX, clientY } }));
    const mover = (e: PointerEvent) => {
      ultimoX = e.clientX;
      ultimoY = e.clientY;
      if (!fantasma) {
        if (Math.hypot(e.clientX - x0, e.clientY - y0) < 6) return;
        try { el.setPointerCapture(pid); } catch { /* ponteiro já solto */ }
        fantasma = document.body.appendChild(document.createElement("div"));
        fantasma.className = "arq-fantasma";
        fantasma.textContent = nome;
        document.body.style.userSelect = "none";
      }
      const z = zoomDoBody();
      fantasma.style.transform = `translate(${e.clientX / z + 12}px, ${e.clientY / z + 8}px)`;
      const a = document.elementFromPoint(e.clientX, e.clientY)?.closest(".cv-chat, .mapa-tela") ?? null;
      if (a !== sobre) mandar(sobre, "fora", ultimoX, ultimoY);
      sobre = a;
      mandar(sobre, "sobre", ultimoX, ultimoY);
    };
    const fim = (e: Event) => {
      window.removeEventListener("pointermove", mover);
      window.removeEventListener("pointerup", fim);
      window.removeEventListener("pointercancel", fim);
      window.removeEventListener("keydown", tecla, true);
      if (!fantasma) return;
      if (e instanceof PointerEvent) {
        ultimoX = e.clientX;
        ultimoY = e.clientY;
      }
      fantasma.remove();
      document.body.style.userSelect = "";
      mandar(sobre, e.type === "pointerup" ? "solta" : "fora", ultimoX, ultimoY);
      // o clique que o navegador dá ao soltar não abre o arquivo
      const engolir = (c: Event) => c.stopPropagation();
      window.addEventListener("click", engolir, true);
      window.setTimeout(() => window.removeEventListener("click", engolir, true));
    };
    const tecla = (e: KeyboardEvent) => { if (e.key === "Escape" && fantasma) { e.preventDefault(); e.stopPropagation(); fim(e); } };
    window.addEventListener("pointermove", mover);
    window.addEventListener("pointerup", fim);
    window.addEventListener("pointercancel", fim);
    window.addEventListener("keydown", tecla, true);
  };
}
