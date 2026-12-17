import { armarDoisTempos, comboDe, PREFIXO } from "./atalhos";
import { verImagem } from "./components/VerImagem";
// o botão direito de dentro da moldura (o mesmo script que o núcleo põe no HTML que ele serve)
import menuDaMoldura from "../core/src/moldura_menu.js?raw";
import { copiarTexto, sairDaMoldura } from "./links";
import { abrirEndereco, abrirMenu, colar, itensDaImagem, itensDoLink } from "./menuContexto";

// Leitores em moldura (iframe isolado: Markdown, Word): o foco de teclado vai para dentro dela, e as teclas não chegam
// ao app (F11, Ctrl+P, Ctrl+W...); o clique também não, e o painel não sabia que a janela ganhou o foco.
// A moldura ganha um script mínimo, o único que roda nela (CSP com nonce: o resto do documento segue sem script), que
// repassa ao app as teclas de atalho e o clique; o app as recebe como se fossem dele, no próprio <iframe>.

/** Vai no <head> da moldura: a política (só o nosso script roda) e o repasse. Precisa de `sandbox="allow-scripts"`
 *  sem `allow-same-origin` (assim a moldura não alcança o app). */
// um por sessão do app (o mesmo em todo desenho: senão o srcDoc muda e a moldura recarrega a cada tecla)
const nonce = Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) => b.toString(16).padStart(2, "0")).join("");

export function repasseDaMoldura(): string {
  const js = `(function(){var p=parent;
addEventListener("keydown",function(e){var f=/^F\\d+$/.test(e.key);
if(!(e.ctrlKey||e.altKey||e.metaKey||f||e.key==="Escape"))return;
if((e.ctrlKey||e.metaKey)&&!e.altKey&&!e.shiftKey&&/^[ac]$/i.test(e.key))return;
var t=e.target;if(t&&(t.tagName==="TEXTAREA"||t.tagName==="INPUT"||t.isContentEditable)&&(e.ctrlKey||e.metaKey)&&!e.altKey&&/^[vxzy]$/i.test(e.key))return;
if(f||e.ctrlKey||e.metaKey)e.preventDefault();
p.postMessage({atelier:"tecla",key:e.key,code:e.code,ctrlKey:e.ctrlKey,altKey:e.altKey,shiftKey:e.shiftKey,metaKey:e.metaKey},"*")},true);
addEventListener("mousedown",function(){p.postMessage({atelier:"clique"},"*")},true);
addEventListener("click",function(e){var t=e.target;if(!t||t.tagName!=="IMG")return;e.preventDefault();
var l=Array.prototype.map.call(document.images,function(x){return x.src});p.postMessage({atelier:"imagem",lista:l,i:l.indexOf(t.src)},"*")},true);})();`;
  return `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src * data: blob:; media-src * data: blob:; style-src 'unsafe-inline' *; font-src * data:; script-src 'nonce-${nonce}'"><script nonce="${nonce}">${js}</script>${scriptDaMoldura(menuDaMoldura)}`;
}

/** Um script a mais na moldura (ex.: o de comentar, do núcleo), embutido e com o nonce. */
export function scriptDaMoldura(codigo: string): string {
  return codigo ? `<script nonce="${nonce}">${codigo.replace(/<\/script/gi, "<\\/script")}</script>` : "";
}

/** O pedido de menu que veio de dentro de uma moldura. */
interface MenuDaMoldura {
  x: number;
  y: number;
  selecao: string;
  link: { bruto: string; inteiro: string } | null;
  imagem: string | null;
  campo: { leitura: boolean; senha: boolean } | null;
}

function menuDaJanelinha(moldura: HTMLIFrameElement, d: MenuDaMoldura) {
  const r = moldura.getBoundingClientRect();
  const dizer = (acao: string, texto?: string) => {
    moldura.focus(); // o teclado saiu dela para o menu
    moldura.contentWindow?.postMessage({ atelier: "menu-acao", acao, texto }, "*");
  };
  const sel = typeof d.selecao === "string" ? d.selecao : "";
  const escrever = () => copiarTexto(sel);
  const texto = d.campo
    ? [
        { rotulo: "Recortar", desligado: !sel || d.campo.leitura || d.campo.senha, ao: () => escrever().then(() => dizer("recortar")) },
        { rotulo: "Copiar", desligado: !sel || d.campo.senha, ao: escrever },
        // no app do Linux o WebKit cola direto na caixa que está com o cursor, mesmo dentro da moldura; nos outros o
        // app lê a área de transferência e manda o texto para lá
        {
          rotulo: "Colar",
          desligado: d.campo.leitura,
          ao: async () => {
            dizer("focar"); // a colagem vai para onde o cursor está: ele volta para a caixa antes
            await new Promise((r) => setTimeout(r, 30));
            await colar(async () => dizer("inserir", await navigator.clipboard.readText()));
          },
        },
        { rotulo: "Selecionar tudo", ao: () => dizer("selecionar") },
      ]
    : sel ? [{ rotulo: "Copiar", ao: escrever }] : [];
  const link = d.link && typeof d.link.bruto === "string" && typeof d.link.inteiro === "string" ? d.link : null;
  const imagem = typeof d.imagem === "string" && /^(https?:|data:image\/|blob:)/i.test(d.imagem) ? d.imagem : null;
  // com o teclado no app, o Esc fecha o menu (e não chega à caixinha de comentar, que se cancelaria); depois ele volta
  sairDaMoldura();
  abrirMenu(r.left + (Number(d.x) || 0), r.top + (Number(d.y) || 0), [
    // endereço relativo (dentro da pasta): o app não tem como abrir daqui, só copiar
    link ? itensDoLink(link.bruto, abrirEndereco(link.bruto) ?? undefined) : [],
    imagem ? itensDaImagem(imagem) : [],
    texto,
  ], () => dizer("focar"));
}

window.addEventListener("message", (ev) => {
  const d = ev.data as { atelier?: string; lista?: string[]; i?: number; key?: string; code?: string; ctrlKey?: boolean; altKey?: boolean; shiftKey?: boolean; metaKey?: boolean } | null;
  if (!d || typeof d !== "object" || !d.atelier) return;
  const moldura = Array.from(document.querySelectorAll("iframe")).find((f) => f.contentWindow === ev.source);
  if (!moldura) return;
  if (d.atelier === "clique") moldura.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
  else if (d.atelier === "menu") menuDaJanelinha(moldura, d as unknown as MenuDaMoldura);
  else if (d.atelier === "menu-fechar") abrirMenu(0, 0, []);
  // clique numa imagem do leitor: o visualizador em tela cheia (só endereços que a tela já mostraria)
  else if (d.atelier === "imagem" && Array.isArray(d.lista)) {
    const lista = d.lista.filter((s) => typeof s === "string" && /^(https?:|data:image\/|blob:)/i.test(s)).map((src) => ({ src }));
    verImagem(lista, Math.max(0, d.i ?? 0));
  }
  else if (d.atelier === "tecla") {
    const tecla = new KeyboardEvent("keydown", {
      key: d.key, code: d.code, ctrlKey: d.ctrlKey, altKey: d.altKey, shiftKey: d.shiftKey, metaKey: d.metaKey, bubbles: true, cancelable: true,
    });
    // os dois tempos só ouvem tecla de verdade: o Ctrl+K da moldura arma por aqui
    if (comboDe(tecla) === PREFIXO) armarDoisTempos(moldura);
    else moldura.dispatchEvent(tecla);
  }
});
