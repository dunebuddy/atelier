// Passo a passo de perguntas (src/components/conversa/componentes/Perguntas.tsx):
// Enter avança com opção marcada ou pergunta opcional, foca Enviar no resumo pronto e envia no Enter
// sem roubar Enter de outros botões (como voltar a uma pergunta no resumo).
//   bun scripts/teste-perguntas.mjs
import assert from "node:assert/strict";

// DOM mínimo para montar Perguntas com react-dom/client e simular foco/teclado/clique
function instalarDom() {
  let doc;
  class No {
    constructor(tipo) { this.nodeType = tipo; this.childNodes = []; this.parentNode = null; this.ownerDocument = doc; }
    get children() { return this.childNodes.filter((c) => c.nodeType === 1); }
    get firstChild() { return this.childNodes[0] ?? null; }
    appendChild(n) {
      if (n.parentNode) n.parentNode.removeChild(n);
      n.parentNode = this;
      this.childNodes.push(n);
      return n;
    }
    insertBefore(n, ref) {
      if (!ref) return this.appendChild(n);
      if (n.parentNode) n.parentNode.removeChild(n);
      n.parentNode = this;
      const i = this.childNodes.indexOf(ref);
      this.childNodes.splice(i < 0 ? this.childNodes.length : i, 0, n);
      return n;
    }
    removeChild(n) {
      const i = this.childNodes.indexOf(n);
      if (i >= 0) { this.childNodes.splice(i, 1); n.parentNode = null; }
      return n;
    }
    get textContent() { return this.childNodes.map((c) => c.textContent).join(""); }
    set textContent(v) { this.childNodes = v === "" ? [] : [new Texto(String(v))]; }
  }
  class Texto extends No {
    constructor(v) { super(3); this.nodeValue = v; }
    get textContent() { return this.nodeValue; }
    set textContent(v) { this.nodeValue = v; }
  }
  const casa = (el, sel) => sel.split(",").map((s) => s.trim()).some((s) => {
    if (s === "*") return true;
    const tag = s.match(/^[a-z0-9]+/i)?.[0]?.toLowerCase();
    if (tag && el.tagName.toLowerCase() !== tag) return false;
    for (const m of s.matchAll(/\.([a-z0-9_-]+)/gi)) if (!el.classList.contains(m[1])) return false;
    for (const m of s.matchAll(/\[([a-z0-9_-]+)=['"]?([^'"\]]+)['"]?\]/gi)) if (el.getAttribute(m[1]) !== m[2]) return false;
    const is = s.match(/:is\(([^)]+)\)/);
    if (is && !casa(el, is[1])) return false;
    return true;
  });
  const seletorCasa = (el, sel) => sel.split(",").some((grupo) => {
    const partes = grupo.trim().split(/\s+/);
    if (!casa(el, partes[partes.length - 1])) return false;
    let cur = el.parentNode;
    for (let i = partes.length - 2; i >= 0; i--) {
      while (cur && (cur.nodeType !== 1 || !casa(cur, partes[i]))) cur = cur.parentNode;
      if (!cur) return false;
      cur = cur.parentNode;
    }
    return true;
  });
  class Elem extends No {
    constructor(tag) {
      super(1);
      this.tagName = tag.toUpperCase();
      this.attrs = {};
      this.style = {};
      this.listeners = {};
      this._value = "";
      this.disabled = false;
    }
    get className() { return this.attrs.class ?? ""; }
    set className(v) { this.attrs.class = v; }
    get classList() {
      const lista = () => (this.className || "").split(/\s+/).filter(Boolean);
      return { contains: (c) => lista().includes(c), add: (c) => { if (!lista().includes(c)) this.className = [...lista(), c].join(" "); } };
    }
    get value() { return this._value; }
    set value(v) { this._value = String(v ?? ""); }
    setAttribute(k, v) {
      if (k === "disabled") this.disabled = true;
      this.attrs[k] = String(v);
    }
    removeAttribute(k) {
      if (k === "disabled") this.disabled = false;
      delete this.attrs[k];
    }
    getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; }
    addEventListener(t, fn) { (this.listeners[t] ??= []).push(fn); }
    removeEventListener(t, fn) { this.listeners[t] = (this.listeners[t] ?? []).filter((f) => f !== fn); }
    dispatchEvent(ev) {
      ev.target ??= this;
      let cur = this;
      while (cur) {
        if (cur.listeners?.[ev.type]) {
          ev.currentTarget = cur;
          for (const fn of [...cur.listeners[ev.type]]) fn(ev);
        }
        cur = ev.bubbles ? cur.parentNode : null;
      }
      return !ev.defaultPrevented;
    }
    focus() { doc.activeElement = this; }
    click() {
      if (this.disabled) return;
      this.dispatchEvent(new Ev("click", { bubbles: true, cancelable: true }));
    }
    closest(sel) {
      let cur = this;
      while (cur && cur.nodeType === 1) { if (seletorCasa(cur, sel)) return cur; cur = cur.parentNode; }
      return null;
    }
    querySelectorAll(sel) {
      const out = [];
      const andar = (n) => {
        for (const c of n.children) { if (seletorCasa(c, sel)) out.push(c); andar(c); }
      };
      andar(this);
      return out;
    }
    querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; }
  }
  class Ev {
    constructor(type, opts = {}) {
      this.type = type;
      this.bubbles = !!opts.bubbles;
      this.cancelable = !!opts.cancelable;
      this.defaultPrevented = false;
      Object.assign(this, opts);
    }
    preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
    stopPropagation() {}
  }
  const body = new Elem("body");
  doc = {
    nodeType: 9,
    body,
    documentElement: body,
    activeElement: body,
    defaultView: null,
    createElement: (t) => new Elem(t),
    createElementNS: (_ns, t) => new Elem(t),
    createTextNode: (v) => new Texto(v),
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  body.ownerDocument = doc;
  const win = {
    document: doc,
    setTimeout,
    clearTimeout,
    HTMLElement: Elem,
    HTMLIFrameElement: class HTMLIFrameElement {},
    Element: Elem,
    Node: No,
    Event: Ev,
    KeyboardEvent: Ev,
    MouseEvent: Ev,
  };
  doc.defaultView = win;
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: Elem, Element: Elem, Node: No, Event: Ev, KeyboardEvent: Ev, MouseEvent: Ev, IS_REACT_ACT_ENVIRONMENT: true });
  return { doc, Ev };
}

const { doc, Ev } = instalarDom();
const React = await import("react");
const { act } = React;
const { createRoot } = await import("react-dom/client");
const { Perguntas } = await import("../src/components/conversa/componentes/Perguntas.tsx");

function montar(props) {
  const host = doc.createElement("div");
  doc.body.appendChild(host);
  const root = createRoot(host);
  act(() => { root.render(React.createElement(Perguntas, props)); });
  return {
    host,
    desmontar: () => { act(() => { root.unmount(); }); host.parentNode?.removeChild(host); },
  };
}

function apertarEnter(alvo) {
  const ev = new Ev("keydown", { key: "Enter", bubbles: true, cancelable: true, isComposing: false });
  let naoCancelado;
  act(() => { naoCancelado = alvo.dispatchEvent(ev); });
  // em navegador real, Enter não cancelado num <button> dispara click
  if (naoCancelado && alvo.tagName === "BUTTON" && !alvo.disabled) act(() => { alvo.click(); });
  return ev;
}

let feitos = 0;
const caso = (nome, f) => { f(); feitos++; console.log(`ok  ${nome}`); };

caso("passo a passo: Enter avança com opção marcada e com pergunta opcional, foca Enviar no resumo e envia", () => {
  let enviadas = null;
  const perguntas = [
    { id: "p1", pergunta: "Quais cores?", tipo: "multipla", livre: true, opcoes: [{ valor: "azul", titulo: "Azul" }, { valor: "verde", titulo: "Verde" }] },
    { id: "p2", pergunta: "Algo mais?", tipo: "texto", opcional: true },
  ];
  const { host, desmontar } = montar({ quem: "Agente", perguntas, aoEnviar: (d) => { enviadas = d; } });

  // marca "Azul" na pergunta 1 (múltipla) e aperta Enter no campo livre (escrito vazio) -> deve ir para pergunta 2
  const opcoes = host.querySelectorAll(".nc-passo.atual button");
  act(() => { opcoes[0].click(); });
  const campo1 = host.querySelector(".nc-passo.atual input");
  assert.ok(campo1.getAttribute("placeholder").includes("Enter avança"));
  apertarEnter(campo1);
  assert.equal(host.querySelector(".nc-perg-conta").textContent, "2 de 2");

  // pergunta 2 é opcional -> Enter sem escrever nada deve ir para o Resumo e focar Enviar
  const campo2 = host.querySelector(".nc-passo.atual textarea");
  assert.ok(campo2);
  apertarEnter(campo2);
  assert.equal(host.querySelector(".nc-perg-conta").textContent, "Resumo");

  const btnEnviar = host.querySelector(".nc-perg-pe .btn.primario");
  assert.equal(doc.activeElement, btnEnviar);

  // Enter no resumo pronto envia uma única vez
  apertarEnter(doc.activeElement);
  assert.equal(enviadas?.length, 2);
  assert.equal(enviadas[0].texto, "Azul");
  assert.equal(enviadas[1].texto, "");
  desmontar();
});

caso("resumo: Enter com foco no botão de editar a pergunta 1 volta à pergunta 1 em vez de enviar", () => {
  let enviou = 0;
  const perguntas = [
    { id: "p1", pergunta: "Primeira", tipo: "texto", inicial: { escrito: "um" } },
    { id: "p2", pergunta: "Segunda", tipo: "texto", inicial: { escrito: "dois" } },
  ];
  const { host, desmontar } = montar({ quem: "Agente", perguntas, aoEnviar: () => { enviou++; } });

  const bolinhaResumo = host.querySelectorAll(".nc-bolinhas .nc-bolinha")[2];
  act(() => { bolinhaResumo.click(); });
  assert.equal(host.querySelector(".nc-perg-conta").textContent, "Resumo");

  const btnEditarP1 = host.querySelectorAll(".nc-resumo dd button")[0];
  btnEditarP1.focus();
  apertarEnter(btnEditarP1);

  assert.equal(enviou, 0);
  assert.equal(host.querySelector(".nc-perg-conta").textContent, "1 de 2");
  desmontar();
});

caso("resumo: se faltar obrigatória, Enter no cartão não envia", () => {
  let enviou = 0;
  const perguntas = [
    { id: "p1", pergunta: "Obrigatória", tipo: "texto" },
    { id: "p2", pergunta: "Segunda", tipo: "texto", inicial: { escrito: "ok" } },
  ];
  const { host, desmontar } = montar({ quem: "Agente", perguntas, aoEnviar: () => { enviou++; } });

  const bolinhaResumo = host.querySelectorAll(".nc-bolinhas .nc-bolinha")[2];
  act(() => { bolinhaResumo.click(); });
  assert.equal(host.querySelector(".nc-perg-conta").textContent, "Resumo");

  const cartao = host.querySelector(".nc-cartao");
  apertarEnter(cartao);
  assert.equal(enviou, 0);
  desmontar();
});

console.log(`${feitos} casos`);
