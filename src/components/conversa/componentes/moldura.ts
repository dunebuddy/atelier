// A moldura isolada do que o agente desenha (SVG) ou programa (HTML). Três travas:
// 1. sandbox sem same-origin, sem popups, sem formulários e sem mexer na página de cima;
// 2. CSP que não deixa carregar nada de fora;
// 3. duas molduras, uma dentro da outra: quem segura a navegação de uma moldura é o `frame-src` de quem a contém
//    (a CSP de dentro não segura a própria moldura, e `navigate-to` nenhum navegador implementa).
// O que passa por fora da CSP é o WebRTC: onde há script, só roda se o app confirmar que ele não existe lá dentro
// (`semWebRTC`; no Windows quem o tira é o src-tauri/src/sem_webrtc.js, e o WebKitGTK já não o tem ligado).

const atributo = (s: string) => s.replace(/&/g, "&amp;").replace(/"/g, "&quot;");

const csp = (script: boolean) =>
  `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-src 'none'; form-action 'none'; base-uri 'none'${script ? "; script-src 'unsafe-inline'" : ""}">`;

/** Roda antes do conteúdo: clique em link não navega (avisa quem está fora; `#âncora` só rola), `atelier.enviar(texto)`
 *  oferece um resultado ao Paulo, e a altura do conteúdo vai para a moldura de fora. */
const GUARDA = `<script>(function(){window.atelier={enviar:function(t){parent.postMessage({enviar:String(t).slice(0,4000)},"*")}};
function barrar(e){var a=e.composedPath().find(function(n){return n.localName==="a"||n.localName==="area"});if(!a)return;
var u=a.getAttribute("href")||a.getAttribute("xlink:href");if(u===null)return;e.preventDefault();u=String(u);
if(u.charAt(0)==="#"){var x=document.getElementById(u.slice(1));if(x)x.scrollIntoView()}else parent.postMessage({link:u.slice(0,300)},"*")}
addEventListener("click",barrar,true);addEventListener("auxclick",barrar,true);
addEventListener("DOMContentLoaded",function(){var b=document.body;new ResizeObserver(function(){parent.postMessage({altura:Math.ceil(document.documentElement.getBoundingClientRect().height)},"*")}).observe(b)})})()</script>`;

/** Repassa os recados de dentro para a página. */
const REPASSE = `<script>(function(){var f=document.querySelector("iframe");addEventListener("message",function(e){if(e.source===f.contentWindow)parent.postMessage(e.data,"*")})})()</script>`;

/** Sem script para interceptar o clique, o desenho perde os links (e o que mais navegaria) antes de entrar. */
function semLinks(corpo: string): string {
  const d = new DOMParser().parseFromString(corpo, "text/html");
  d.querySelectorAll("meta, base, link, form, iframe, object, embed").forEach((e) => e.remove());
  d.querySelectorAll("a, area").forEach((e) => { e.removeAttribute("href"); e.removeAttribute("xlink:href"); e.removeAttributeNS("http://www.w3.org/1999/xlink", "href"); });
  return d.head.innerHTML + d.body.innerHTML;
}

/** O `sandbox` e o `srcDoc` do iframe que vai para a página. */
export function moldura(corpo: string, estilo: string, script: boolean): { sandbox: string; srcDoc: string } {
  const sandbox = script ? "allow-scripts" : "";
  const dentro = `<!doctype html><meta charset="utf-8">${csp(script)}<style>${estilo}</style>${script ? GUARDA + corpo : semLinks(corpo)}`;
  const casca = `<!doctype html><meta charset="utf-8">${csp(script)}<style>html,body{margin:0;height:100%;overflow:hidden;background:transparent}iframe{display:block;width:100%;height:100%;border:0}</style>` +
    `<iframe sandbox="${sandbox}" srcdoc="${atributo(dentro)}"></iframe>${script ? REPASSE : ""}`;
  return { sandbox, srcDoc: casca };
}

/** As cores do tema, para dentro da moldura (lá as variáveis da página não existem). */
export function estiloDaMoldura(): string {
  const e = getComputedStyle(document.documentElement);
  const vars = ["--bg", "--bg-elev", "--texto", "--texto-2", "--texto-3", "--borda", "--borda-forte", "--acento", "--acento-suave", "--acento-texto"].map((v) => `${v}:${e.getPropertyValue(v)}`).join(";");
  return `:root{${vars}}html,body{margin:0;background:transparent;color:var(--texto);font:13px system-ui,sans-serif;accent-color:var(--acento)}` +
    // `flow-root`: a margem do primeiro e do último filho conta na altura; sem margem no controle deslizante, ele não estoura para o lado
    "body{display:flow-root}*{box-sizing:border-box}input[type=range]{margin-left:0;margin-right:0}";
}

// a sonda: olha se há WebRTC na moldura, numa moldura vazia que ela crie e numa com script próprio
const SONDA = `<script>(function(){var tem=function(w){return typeof w.RTCPeerConnection+","+typeof w.webkitRTCPeerConnection};var r={dentro:tem(window)},h=document.documentElement;
var v=document.createElement("iframe");h.appendChild(v);try{r.vazia=tem(v.contentWindow)}catch(e){r.vazia="fechada"}
var n=document.createElement("iframe");addEventListener("message",function(e){if(e.source===n.contentWindow&&e.data&&e.data.neta){r.neta=e.data.neta;parent.postMessage({sonda:r},"*")}});
n.srcdoc="<script>parent.postMessage({neta:typeof RTCPeerConnection+','+typeof webkitRTCPeerConnection},'*')<\\/script>";h.appendChild(n)})()</script>`;

let sonda: Promise<boolean> | null = null;

/** `true`: nas molduras com script não há WebRTC. Na dúvida (sem resposta), `false`, e o simulador não roda. */
export function semWebRTC(): Promise<boolean> {
  return (sonda ??= new Promise((responder) => {
    const nada = "undefined,undefined";
    const m = moldura(SONDA, "", true);
    const f = document.createElement("iframe");
    f.setAttribute("sandbox", m.sandbox);
    f.setAttribute("aria-hidden", "true");
    f.tabIndex = -1;
    f.style.cssText = "position:fixed;left:0;top:0;width:1px;height:1px;border:0;opacity:0;pointer-events:none";
    f.srcdoc = m.srcDoc;
    const fim = (v: boolean) => { window.clearTimeout(prazo); window.removeEventListener("message", ouvir); f.remove(); responder(v); };
    const ouvir = (e: MessageEvent) => {
      const r = e.source === f.contentWindow ? (e.data?.sonda as { dentro: string; vazia: string; neta: string } | undefined) : undefined;
      if (r) fim(r.dentro === nada && r.neta === nada && (r.vazia === nada || r.vazia === "fechada"));
    };
    // sem resposta não quer dizer que há: da próxima vez pergunta de novo
    const prazo = window.setTimeout(() => { sonda = null; fim(false); }, 8000);
    window.addEventListener("message", ouvir);
    document.body.append(f);
  }));
}
