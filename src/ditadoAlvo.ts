// Captura, validação e inserção do ditado global em qualquer campo do app:
// <input>, <textarea>, CodeMirror 6 (arquivos e documentos), contenteditable genérico e terminal xterm.

export type CampoTexto = HTMLTextAreaElement | HTMLInputElement;
export interface Lugar { ini: number; fim: number }

/** Tipos de <input> que aceitam texto ditado. Senha, oculto, botão, arquivo, checkbox, data etc. ficam de fora. */
const TIPOS_INPUT_TEXTO = new Set(["", "text", "search", "url", "tel", "email", "number"]);

/** Põe o ditado `t` em `texto` no lugar do trecho `ini`–`fim` (igual: só insere), acertando os espaços em volta: nem
 *  palavra grudada, nem espaço dobrado. `cursor` fica logo depois do que entrou. */
export function encaixarDitado(texto: string, { ini, fim }: Lugar, t: string): { texto: string; cursor: number } {
  const dito = t.trim();
  if (!dito) return { texto, cursor: fim };
  const antes = texto.slice(0, ini), depois = texto.slice(fim);
  const { inserir, cursorOffset } = calcularInsercao(antes, depois, dito);
  return { texto: antes + inserir + depois, cursor: ini + cursorOffset };
}

/** Calcula o texto exato a inserir (com eventuais espaços nas pontas) e o deslocamento do cursor após o que foi dito. */
export function calcularInsercao(antes: string, depois: string, t: string): { inserir: string; cursorOffset: number } {
  const dito = t.trim();
  if (!dito) return { inserir: "", cursorOffset: 0 };
  const e = antes && !/[\s([{“‘]$/.test(antes) ? " " : "";
  const d = depois && !/^[\s.,;:!?…)\]}”’]/.test(depois) ? " " : "";
  return { inserir: e + dito + d, cursorOffset: e.length + dito.length };
}

export interface AlvoCapturado {
  /** elemento DOM do alvo (para saber se ainda está à vista) */
  elemento: HTMLElement | null;
  /** nome legível de onde o texto vai entrar (ex.: "Conversa", "README.md", "Sua resposta") */
  destino: string;
  /** se este campo tem ação de enviar no Enter */
  envia: boolean;
  /** ainda existe e pode receber texto? */
  vivo: () => boolean;
  /** está visível dentro da janela agora? */
  aVista: () => boolean;
  /** insere o texto de uma vez no lugar capturado; false = alvo não existe mais */
  inserir: (texto: string) => boolean;
  /** Enter no fim do ditado (só existe quando `envia` é true): escreve e envia; false = alvo sumiu */
  enviar?: (texto: string) => boolean;
  /** gancho opcional antes de inserir (ex.: dizer "enviar" no fim na Conversa); true = já tratou */
  antesDeInserir?: (texto: string) => boolean;
}

export type ResultadoCaptura =
  | { tipo: "alvo"; alvo: AlvoCapturado }
  | { tipo: "bloqueado" }
  | { tipo: "nenhum" };

// ---------- registro de editores e ações de envio ----------

interface RegistroEditor {
  capturar: () => AlvoCapturado | null;
}

export interface RegistroEnvio {
  /** escreve (ou combina no lugar do cursor) e envia */
  enviar: (textoFinal: string) => void;
  /** nome amigável do destino */
  destino?: () => string;
  /** gancho opcional antes de inserir normal (ex.: "enviar" falado no fim); true = já tratou */
  antesDeInserir?: (textoDitado: string, lugar: Lugar) => boolean;
}

const editoresRegistrados = new WeakMap<HTMLElement, RegistroEditor>();
const enviosRegistrados = new WeakMap<HTMLElement, RegistroEnvio>();

/** Registra um editor customizado (CodeMirror 6, Terminal) para o ditado global capturar seu cursor. */
export function registrarEditorDitado(el: HTMLElement, reg: RegistroEditor): () => void {
  editoresRegistrados.set(el, reg);
  return () => { if (editoresRegistrados.get(el) === reg) editoresRegistrados.delete(el); };
}

/** Registra a ação de enviar de um campo (<input> ou <textarea>) para o Enter durante o ditado. */
export function registrarEnvioDitado(el: HTMLElement, reg: RegistroEnvio): () => void {
  enviosRegistrados.set(el, reg);
  return () => { if (enviosRegistrados.get(el) === reg) enviosRegistrados.delete(el); };
}

function acharEditorRegistrado(el: HTMLElement | null): RegistroEditor | null {
  let cur: HTMLElement | null = el;
  while (cur) {
    const r = editoresRegistrados.get(cur);
    if (r) return r;
    cur = cur.parentElement;
  }
  return null;
}

// ---------- regras de bloqueio, visibilidade e descrição ----------

/** Campos de senha, segredos do Cofre e elementos marcados com `data-sem-ditado` nunca recebem ditado. */
export function bloqueadoParaDitado(el: Element | null): boolean {
  if (!el) return false;
  if (el.closest("[data-sem-ditado]")) return true;
  if (el.classList.contains("mascarado")) return true;
  if (el instanceof HTMLInputElement) {
    const tipo = (el.getAttribute("type") ?? "").toLowerCase();
    if (tipo === "password") return true;
  }
  return false;
}

function ehCampoTextoAceito(el: Element): el is CampoTexto {
  if (el instanceof HTMLTextAreaElement) return !el.disabled && !el.readOnly;
  if (el instanceof HTMLInputElement) {
    const tipo = (el.getAttribute("type") ?? "").toLowerCase();
    return TIPOS_INPUT_TEXTO.has(tipo) && !el.disabled && !el.readOnly;
  }
  return false;
}

/** O elemento ainda está conectado, visível (não escondido por aba/bancada) e dentro da área visível da janela? */
export function elementoAVista(el: HTMLElement | null): boolean {
  if (!el || !el.isConnected) return false;
  if (el.closest("[hidden], .guardada, .dormindo")) return false;
  if (el.getClientRects().length === 0) return false;
  const st = getComputedStyle(el);
  if (st.display === "none" || st.visibility === "hidden" || st.opacity === "0") return false;
  const r = el.getBoundingClientRect();
  if (r.width === 0 || r.height === 0) return false;
  const w = window.innerWidth || document.documentElement.clientWidth;
  const h = window.innerHeight || document.documentElement.clientHeight;
  return r.bottom > 0 && r.top < h && r.right > 0 && r.left < w;
}

function limparRotulo(s: string | null | undefined): string {
  const t = (s ?? "").replace(/\s+/g, " ").trim();
  return t.length > 42 ? `${t.slice(0, 41)}…` : t;
}

/** Tenta extrair um nome curto e claro para o destino onde o texto vai entrar. */
export function descreverDestino(el: HTMLElement | null): string {
  if (!el) return "campo de texto";
  const explicito = limparRotulo(el.getAttribute("data-ditado-destino"));
  if (explicito) return explicito;
  const aria = limparRotulo(el.getAttribute("aria-label"));
  if (aria && aria !== "Texto do arquivo" && aria !== "Texto do documento") return aria;
  if ("labels" in el && (el as CampoTexto).labels?.length) {
    const rot = limparRotulo((el as CampoTexto).labels![0]?.textContent);
    if (rot) return rot;
  }
  // título da aba ativa na janela mais próxima
  const janela = el.closest(".janela");
  if (janela) {
    const aba = limparRotulo(janela.querySelector(".aba.ativa .aba-titulo, .aba.ativa, .janela-titulo")?.textContent);
    if (aba) return aba;
  }
  // modal / diálogo
  const dialog = el.closest("[role='dialog'], .modal, .comando");
  if (dialog) {
    const dAria = limparRotulo(dialog.getAttribute("aria-label"));
    if (dAria) return dAria;
    const h = limparRotulo(dialog.querySelector("h2, h3, strong")?.textContent);
    if (h) return h;
  }
  if ("placeholder" in el) {
    const ph = limparRotulo((el as CampoTexto).placeholder);
    if (ph) return ph;
  }
  if (el.closest(".cm-editor")) {
    const ehDocumento = !!el.closest(".md-documento")
      || el.getAttribute("aria-label") === "Texto do documento"
      || !!el.querySelector?.('[aria-label="Texto do documento"]');
    return ehDocumento ? "Documento" : "Editor Markdown";
  }
  if (el.closest(".xterm")) return "Terminal";
  return "campo de texto";
}

// ---------- inserção em <input> e <textarea> (preservando Ctrl+Z e React controlado) ----------

function definirValorNativo(el: CampoTexto, valor: string) {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const desc = Object.getOwnPropertyDescriptor(proto, "value");
  if (desc?.set) desc.set.call(el, valor);
  else el.value = valor;
}

/**
 * Insere `texto` em `el` na posição `lugar` de uma vez só, preservando o histórico de desfazer (Ctrl+Z)
 * quando o navegador suporta `execCommand("insertText")` e disparando o evento `input` para inputs controlados.
 */
export function inserirEmCampoTexto(el: CampoTexto, lugar: Lugar, texto: string): { ok: boolean; valorFinal: string; cursor: number } {
  if (!el.isConnected || el.disabled || el.readOnly) return { ok: false, valorFinal: el.value, cursor: lugar.fim };
  const atual = el.value;
  const ini = Math.max(0, Math.min(lugar.ini, atual.length));
  const fim = Math.max(ini, Math.min(lugar.fim, atual.length));
  const { inserir, cursorOffset } = calcularInsercao(atual.slice(0, ini), atual.slice(fim), texto);
  if (!inserir) return { ok: true, valorFinal: atual, cursor: fim };
  const esperado = atual.slice(0, ini) + inserir + atual.slice(fim);
  const pos = ini + cursorOffset;

  el.focus({ preventScroll: false });
  try { el.setSelectionRange(ini, fim); } catch { /* tipos como number não aceitam setSelectionRange */ }

  let inseriu = false;
  try {
    if (typeof document.execCommand === "function") {
      inseriu = document.execCommand("insertText", false, inserir) && el.value === esperado;
    }
  } catch {
    inseriu = false;
  }

  if (!inseriu) {
    // Fallback (ex.: jsdom ou input[type=number]): setter nativo + evento input para o React sincronizar
    definirValorNativo(el, esperado);
    const ev = typeof InputEvent === "function"
      ? new InputEvent("input", { bubbles: true, inputType: "insertText", data: inserir })
      : new Event("input", { bubbles: true });
    el.dispatchEvent(ev);
  }

  try { el.setSelectionRange(pos, pos); } catch { /* ignore */ }
  return { ok: true, valorFinal: esperado, cursor: pos };
}

/** Cria um AlvoCapturado para um <input> ou <textarea>, usando o lugar atual do cursor ou o fim do texto. */
export function criarAlvoCampoTexto(el: CampoTexto, usarCursorAtual = true): AlvoCapturado {
  const tam = el.value.length;
  let ini = tam, fim = tam;
  if (usarCursorAtual) {
    try {
      ini = el.selectionStart ?? tam;
      fim = el.selectionEnd ?? tam;
    } catch {
      ini = tam; fim = tam;
    }
  }
  const lugar: Lugar = { ini, fim };
  const envio = enviosRegistrados.get(el);
  const destino = envio?.destino?.() || descreverDestino(el);

  const vivo = () => el.isConnected && !el.disabled && !el.readOnly;

  return {
    elemento: el,
    destino,
    envia: !!envio,
    vivo,
    aVista: () => elementoAVista(el),
    antesDeInserir: envio?.antesDeInserir ? (t) => envio.antesDeInserir!(t, lugar) : undefined,
    inserir: (t) => {
      if (!vivo()) return false;
      return inserirEmCampoTexto(el, lugar, t).ok;
    },
    enviar: envio
      ? (t) => {
          if (!vivo()) return false;
          const r = inserirEmCampoTexto(el, lugar, t);
          if (!r.ok) return false;
          envio.enviar(r.valorFinal);
          return true;
        }
      : undefined,
  };
}

// ---------- fallback para contenteditable genérico ----------

function criarAlvoContentEditable(el: HTMLElement): AlvoCapturado {
  const sel = window.getSelection();
  let rangeSalvo: Range | null = null;
  if (sel && sel.rangeCount > 0) {
    const r = sel.getRangeAt(0);
    if (el.contains(r.commonAncestorContainer)) rangeSalvo = r.cloneRange();
  }
  const destino = descreverDestino(el);
  const vivo = () => el.isConnected && el.isContentEditable;

  return {
    elemento: el,
    destino,
    envia: false,
    vivo,
    aVista: () => elementoAVista(el),
    inserir: (t) => {
      if (!vivo()) return false;
      const dito = t.trim();
      if (!dito) return true;
      el.focus();
      const s = window.getSelection();
      if (s && rangeSalvo && el.contains(rangeSalvo.startContainer) && el.contains(rangeSalvo.endContainer)) {
        s.removeAllRanges();
        s.addRange(rangeSalvo);
      }
      const antes = rangeSalvo?.startContainer.nodeType === Node.TEXT_NODE
        ? (rangeSalvo.startContainer.textContent ?? "").slice(0, rangeSalvo.startOffset)
        : "";
      const depois = rangeSalvo?.endContainer.nodeType === Node.TEXT_NODE
        ? (rangeSalvo.endContainer.textContent ?? "").slice(rangeSalvo.endOffset)
        : "";
      const { inserir } = calcularInsercao(antes, depois, dito);
      if (typeof document.execCommand === "function" && document.execCommand("insertText", false, inserir)) {
        return true;
      }
      if (rangeSalvo) {
        rangeSalvo.deleteContents();
        const no = document.createTextNode(inserir);
        rangeSalvo.insertNode(no);
        rangeSalvo.setStartAfter(no);
        rangeSalvo.collapse(true);
        s?.removeAllRanges();
        s?.addRange(rangeSalvo);
        el.dispatchEvent(new Event("input", { bubbles: true }));
        return true;
      }
      return false;
    },
  };
}

// ---------- captura do alvo ativo ----------

/** Captura onde está o cursor agora. Distingue entre campo válido, campo bloqueado (senha/cofre) e nenhum campo. */
export function capturarAlvoAtivo(doc: Document = document): ResultadoCaptura {
  const foco = doc.activeElement;
  if (!foco || foco === doc.body || foco === doc.documentElement) return { tipo: "nenhum" };

  if (bloqueadoParaDitado(foco)) return { tipo: "bloqueado" };

  if (foco instanceof HTMLElement) {
    // 1. Editores registrados (CodeMirror 6, Terminal xterm) — checados antes porque xterm usa textarea interno
    const reg = acharEditorRegistrado(foco);
    if (reg) {
      const alvo = reg.capturar();
      if (alvo) return { tipo: "alvo", alvo };
    }

    // 2. <input> e <textarea>
    if (foco instanceof HTMLInputElement || foco instanceof HTMLTextAreaElement) {
      if (ehCampoTextoAceito(foco)) {
        return { tipo: "alvo", alvo: criarAlvoCampoTexto(foco, true) };
      }
      return { tipo: "nenhum" };
    }

    // 3. contenteditable genérico
    const editavel = foco.isContentEditable ? foco : foco.closest<HTMLElement>("[contenteditable='true'], [contenteditable='']");
    if (editavel && editavel.isContentEditable) {
      if (bloqueadoParaDitado(editavel)) return { tipo: "bloqueado" };
      return { tipo: "alvo", alvo: criarAlvoContentEditable(editavel) };
    }
  }

  return { tipo: "nenhum" };
}
