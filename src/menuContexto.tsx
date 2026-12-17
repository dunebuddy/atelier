// O botão direito. O menu do navegador nunca aparece: um ouvinte só, para o app inteiro, barra o dele e mostra o do
// atelier com o que há no lugar clicado (link, imagem, texto selecionado, caixa de texto e as ações do item, que cada
// tela declara com `menuDe`). Sem nada a oferecer, não aparece nada. Quem já tem menu próprio (abas, voltar/avançar,
// avisos) chama preventDefault no próprio elemento, e aqui passa direto.
import { ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Popover } from "./components/Popover";
import { abrirSite } from "./components/Site";
import { verImagem } from "./components/VerImagem";
import { copiarLink, sairDaMoldura, seguirLink } from "./links";
import { avisar, falhou } from "./ui";

export type ItemMenu =
  | "sep"
  | {
      rotulo: string;
      icone?: ReactNode;
      ao: () => unknown;
      desligado?: boolean;
      perigo?: boolean;
      /** pede um segundo clique: o texto que o item passa a mostrar */
      confirmar?: string;
    };

type Entrada = ItemMenu | false | null | undefined;

interface Opcoes {
  /** as ações valem também quando o clique cai numa caixa de texto (editor, terminal) */
  noCampo?: boolean;
  /** as ações já são o menu inteiro: não junta as de caixa de texto nem as de texto selecionado */
  sozinho?: boolean;
  /** como abrir um link daqui (o editor resolve caminhos relativos à pasta do documento) */
  abrirLink?: (href: string) => void;
}

type ComItens = MouseEvent & { doItem?: { itens: () => Entrada[]; opcoes: Opcoes } };

/** As ações deste elemento no botão direito: `<div onContextMenu={menuDe(() => [...])}>`. Vale o mais de dentro. */
export function menuDe(itens: () => Entrada[], opcoes: Opcoes = {}) {
  return (e: { nativeEvent: MouseEvent }) => {
    const n = e.nativeEvent as ComItens;
    n.doItem ??= { itens, opcoes };
  };
}

interface Menu { x: number; y: number; aoEscapar?: () => void; itens: ItemMenu[] }

let mostrarMenu: (m: Menu | null) => void = () => {};

/** Junta os grupos com um separador entre eles, sem separador sobrando. */
function juntar(grupos: Entrada[][]): ItemMenu[] {
  const saida: ItemMenu[] = [];
  for (const g of grupos) {
    const limpo = g.filter((i): i is ItemMenu => !!i);
    if (!limpo.length) continue;
    if (saida.length) saida.push("sep");
    for (const i of limpo) {
      if (i === "sep" && (!saida.length || saida[saida.length - 1] === "sep")) continue;
      saida.push(i);
    }
    if (saida[saida.length - 1] === "sep") saida.pop();
  }
  return saida;
}

export function abrirMenu(x: number, y: number, grupos: Entrada[][], aoEscapar?: () => void) {
  const itens = juntar(grupos);
  mostrarMenu(itens.length ? { x, y, itens, aoEscapar } : null);
}

// ---------- caixas de texto ----------

const TIPOS_DE_TEXTO = ["text", "search", "url", "tel", "password", "email", "number"];

function campoDeTexto(alvo: Element): HTMLElement | null {
  const c = alvo.closest<HTMLElement>("input, textarea, [contenteditable]:not([contenteditable='false'])");
  if (c instanceof HTMLInputElement && !TIPOS_DE_TEXTO.includes(c.type)) {
    return c.parentElement ? campoDeTexto(c.parentElement) : null;
  }
  return c && !(c as HTMLInputElement).disabled ? c : null;
}

function itensDoCampo(campo: HTMLElement): Entrada[] {
  const caixa = campo instanceof HTMLInputElement || campo instanceof HTMLTextAreaElement ? campo : null;
  const s = window.getSelection();
  // email e número não informam a seleção (selectionStart nulo): deixa copiar e cortar ligados
  const temSelecao = caixa
    ? caixa.selectionStart == null || caixa.selectionStart !== caixa.selectionEnd
    : !!s && !s.isCollapsed && campo.contains(s.anchorNode);
  const soLeitura = !!caixa?.readOnly;
  const senha = caixa instanceof HTMLInputElement && caixa.type === "password";
  const focar = () => { if (!campo.contains(document.activeElement)) campo.focus({ preventScroll: true }); };
  return [
    { rotulo: "Recortar", desligado: !temSelecao || soLeitura || senha, ao: () => { focar(); document.execCommand("cut"); } },
    { rotulo: "Copiar", desligado: !temSelecao || senha, ao: () => { focar(); document.execCommand("copy"); } },
    { rotulo: "Colar", desligado: soLeitura, ao: () => { focar(); return colar(); } },
    { rotulo: "Selecionar tudo", ao: () => { focar(); if (caixa) caixa.select(); else document.execCommand("selectAll"); } },
  ];
}

/** Cola onde está o cursor, como o Ctrl+V. No Linux quem cola é o próprio WebKit (comando do app): vale para texto,
 *  imagem e arquivo copiado, sem a caixinha "Colar" dele. No Windows (e no navegador) lê a área de transferência e
 *  entrega à caixa um evento de colar, como o teclado faria. */
export async function colar(semNativo?: () => unknown) {
  if ("__TAURI_INTERNALS__" in window && navigator.userAgent.includes("Linux")) {
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      if (await invoke<boolean>("colar_na_tela")) return;
    } catch { /* app sem o comando: tenta pela área de transferência */ }
  }
  if (semNativo) return semNativo();
  const dados = new DataTransfer();
  try {
    try {
      for (const item of await navigator.clipboard.read()) {
        for (const tipo of item.types) {
          if (tipo === "text/plain" || tipo === "text/html") dados.setData(tipo, await (await item.getType(tipo)).text());
          else if (tipo.startsWith("image/")) dados.items.add(new File([await item.getType(tipo)], "imagem.png", { type: tipo }));
        }
      }
    } catch {
      dados.setData("text/plain", await navigator.clipboard.readText());
    }
  } catch {
    avisar("Não consegui ler a área de transferência. Use Ctrl+V.", undefined, true);
    return;
  }
  const alvo = document.activeElement ?? document.body;
  const evento = new ClipboardEvent("paste", { clipboardData: dados, bubbles: true, cancelable: true });
  // ninguém tratou: insere o texto como digitado (dá para desfazer). O terminal trata sozinho.
  if (alvo.dispatchEvent(evento) && !alvo.closest(".xterm")) {
    const texto = dados.getData("text/plain");
    if (texto) document.execCommand("insertText", false, texto);
  }
}

// ---------- links, imagens e texto selecionado ----------

/** Abrir e copiar o endereço de um link. `abrir` ausente = não há como abrir daqui (só copiar). */
export function itensDoLink(endereco: string, abrir?: () => void): Entrada[] {
  return [
    abrir && { rotulo: "Abrir link", ao: abrir },
    { rotulo: "Copiar o endereço", ao: () => copiarLink(endereco) },
  ];
}

/** O jeito padrão de abrir um endereço completo; null para o que não se sabe abrir sozinho. */
export function abrirEndereco(href: string): (() => void) | null {
  if (/^atelier:\/\//i.test(href)) return () => { void seguirLink(href); };
  if (/^https?:/i.test(href)) return () => abrirSite(href);
  return null;
}

/** Copia a imagem em si (PNG), não o endereço. */
function copiarImagem(src: string) {
  sairDaMoldura();
  const png = (async () => {
    const blob = await (await fetch(src)).blob();
    if (blob.type === "image/png") return blob;
    const url = URL.createObjectURL(blob);
    try {
      const img = new Image();
      img.src = url;
      await img.decode();
      const tela = document.createElement("canvas");
      tela.width = img.naturalWidth || 300;
      tela.height = img.naturalHeight || 150;
      tela.getContext("2d")!.drawImage(img, 0, 0, tela.width, tela.height);
      return await new Promise<Blob>((ok, erro) => tela.toBlob((b) => (b ? ok(b) : erro(new Error("Não consegui converter a imagem."))), "image/png"));
    } finally {
      URL.revokeObjectURL(url);
    }
  })();
  // a promessa vai direto para o item: o WebKit só deixa escrever dentro do clique
  navigator.clipboard.write([new ClipboardItem({ "image/png": png })])
    .then(() => avisar("Imagem copiada"))
    .catch(() => avisar("Não consegui copiar a imagem.", undefined, true));
}

export function itensDaImagem(endereco: string, nome?: string, abrir = true): Entrada[] {
  // miniatura: abre e copia a imagem inteira, não a pequena
  const src = endereco.replace(/\/arquivo\/miniatura\?lado=\d+&/, "/arquivo?");
  return [
    abrir && { rotulo: "Abrir imagem", ao: () => verImagem([{ src, nome }]) },
    { rotulo: "Copiar imagem", ao: () => copiarImagem(src) },
  ];
}

/** O clique caiu em cima do texto selecionado? */
function sobreSelecao(x: number, y: number): boolean {
  const s = window.getSelection();
  if (!s || s.isCollapsed || !s.toString().trim()) return false;
  for (let i = 0; i < s.rangeCount; i++) {
    for (const r of s.getRangeAt(i).getClientRects()) {
      if (x >= r.left - 2 && x <= r.right + 2 && y >= r.top - 2 && y <= r.bottom + 2) return true;
    }
  }
  return false;
}

// ---------- o ouvinte e o menu ----------

/** A prévia do relatório é uma moldura sem script (mesma origem): o app ouve o botão direito dela por fora. */
export function menuNaPrevia(e: { currentTarget: HTMLIFrameElement }) {
  const moldura = e.currentTarget, doc = moldura.contentDocument, win = moldura.contentWindow;
  if (!doc || !win) return;
  doc.addEventListener("contextmenu", (ev) => {
    ev.preventDefault();
    const s = win.getSelection()?.toString() ?? "";
    const href = (ev.target as Element).closest?.("a[href]")?.getAttribute("href");
    const r = moldura.getBoundingClientRect();
    abrirMenu(r.left + ev.clientX, r.top + ev.clientY, [
      href && !href.startsWith("#") ? itensDoLink(href, abrirEndereco(href) ?? undefined) : [],
      s.trim() ? [{ rotulo: "Copiar", ao: () => navigator.clipboard.writeText(s) }] : [],
    ]);
  });
  doc.addEventListener("mousedown", () => mostrarMenu(null));
}

// havia texto selecionado antes do botão direito? (o navegador pode selecionar a palavra no próprio clique)
let selecaoAntes: boolean | null = null;

function aoBotaoDireito(e: MouseEvent) {
  const antes = selecaoAntes;
  selecaoAntes = null;
  if (e.defaultPrevented) return; // menu próprio do lugar
  e.preventDefault();
  const no = e.target as Node;
  const alvo = no instanceof Element ? no : no.parentElement;
  if (!alvo || alvo.closest(".menu-contexto")) return;
  const doItem = (e as ComItens).doItem;
  const grupos: Entrada[][] = [];
  const campo = campoDeTexto(alvo);

  const link = alvo.closest("a[href]");
  const href = link?.getAttribute("href");
  if (link && href && href !== "#") {
    const abrir = doItem?.opcoes.abrirLink;
    grupos.push(itensDoLink(href, abrir ? () => abrir(href) : abrirEndereco(href) ?? (() => (link as HTMLElement).click())));
  }

  const img = alvo.closest("img");
  // ícone e emoji desenhado não contam como imagem
  if (img && img.src && img.width >= 40 && img.height >= 40) {
    grupos.push(itensDaImagem(img.currentSrc || img.src, img.alt || undefined, !img.closest(".ver-imagem")));
  }

  if (!doItem?.opcoes.sozinho) {
    if (campo) grupos.push(itensDoCampo(campo));
    else if (antes !== false && sobreSelecao(e.clientX, e.clientY)) {
      grupos.push([{ rotulo: "Copiar", ao: () => { document.execCommand("copy"); } }]);
    }
  }

  if (doItem && (!campo || doItem.opcoes.noCampo)) {
    const acoes = doItem.itens();
    // na caixa de texto as ações do lugar vêm antes (Guardar no cofre); fora, depois do que é do ponto clicado
    if (campo) grupos.unshift(acoes);
    else grupos.push(acoes);
  }
  abrirMenu(e.clientX, e.clientY, grupos);
}

/** Uma vez no app (e em cada janelinha): liga o botão direito e desenha o menu. */
export function MenuDeContexto() {
  const [menu, setMenu] = useState<Menu | null>(null);
  const fechar = useCallback(() => setMenu(null), []);

  useEffect(() => {
    mostrarMenu = setMenu;
    const antes = (e: MouseEvent) => {
      if (e.button === 2) selecaoAntes = !(window.getSelection()?.isCollapsed ?? true);
    };
    window.addEventListener("mousedown", antes, true);
    window.addEventListener("contextmenu", aoBotaoDireito);
    return () => {
      mostrarMenu = () => {};
      window.removeEventListener("mousedown", antes, true);
      window.removeEventListener("contextmenu", aoBotaoDireito);
    };
  }, []);

  return menu && <Caixa key={`${menu.x},${menu.y}`} menu={menu} fechar={fechar} />;
}

function Caixa({ menu, fechar }: { menu: Menu; fechar: () => void }) {
  const [confirmando, setConfirmando] = useState<number | null>(null);
  const caixa = useRef<HTMLDivElement>(null);
  // âncora no ponto do clique (o Popover ancora em elementos)
  const ancora = useMemo(() => ({
    getBoundingClientRect: () => DOMRect.fromRect({ x: menu.x, y: menu.y - 4, width: 0, height: 0 }),
    contains: () => false,
  }) as unknown as HTMLElement, [menu]);

  useEffect(() => {
    const el = caixa.current?.parentElement;
    // o clique no menu não pode tirar o foco (e a seleção) da caixa de texto nem fechar o que está aberto embaixo
    const segurar = (e: MouseEvent) => { e.preventDefault(); e.stopPropagation(); };
    const tecla = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      fechar();
      menu.aoEscapar?.();
    };
    const rolar = (e: Event) => { if (!el?.contains(e.target as Node)) fechar(); };
    el?.addEventListener("mousedown", segurar);
    window.addEventListener("keydown", tecla, true);
    window.addEventListener("wheel", rolar, true);
    window.addEventListener("resize", fechar);
    window.addEventListener("blur", fechar);
    return () => {
      el?.removeEventListener("mousedown", segurar);
      window.removeEventListener("keydown", tecla, true);
      window.removeEventListener("wheel", rolar, true);
      window.removeEventListener("resize", fechar);
      window.removeEventListener("blur", fechar);
    };
  }, [menu, fechar]);

  return (
    <Popover ancora={ancora} aoFechar={fechar} classe="menu-contexto">
      <div ref={caixa} style={{ display: "contents" }} />
      {menu.itens.map((i, n) =>
        i === "sep" ? (
          <div key={n} className="menu-sep" />
        ) : (
          <button
            key={n}
            className={`menu-item${i.perigo || confirmando === n ? " perigo" : ""}`}
            disabled={i.desligado}
            onClick={(e) => {
              e.stopPropagation();
              if (i.confirmar && confirmando !== n) { setConfirmando(n); return; }
              fechar();
              try {
                Promise.resolve(i.ao()).catch(falhou);
              } catch (erro) {
                falhou(erro);
              }
            }}
          >
            {i.icone}
            {confirmando === n ? i.confirmar : i.rotulo}
          </button>
        ),
      )}
    </Popover>
  );
}
