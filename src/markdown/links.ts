// Links, caminhos de arquivo, imagens, configuração de lista ao vivo e cofre para o editor de Markdown (sem Tiptap).
import type { EditorView } from "@codemirror/view";
import { abrirNoNavegador, api, urlDoArquivo } from "../api";
import { abrirSite } from "../components/Site";
import { falhou } from "../ui";

/** Documento ligado a este, oferecido na raiz do autocomplete de caminho (para pegar arquivo da pasta dele). */
export type DocComPasta = { codigo: string; titulo: string; icone?: string; pasta: string };

/** Inserir imagens/arquivos de fora no texto (o soltar de arquivos do sistema, na página): caminhos relativos à pasta. */
export type InserirArquivos = (caminhos: string[], ponto?: { x: number; y: number }) => void;

export const EH_IMAGEM = /\.(png|jpe?g|gif|webp|bmp|svg|avif|ico)$/i;

export const ehAbsoluto = (c: string) => /^([a-z]:[\\/]|[\\/])/i.test(c);

export const barra = (c: string) => c.replace(/\\/g, "/");

/** `base` + `rel` com `..` resolvido (tudo com `/`). */
export function juntarCaminho(base: string, rel: string): string {
  const partes = barra(base).replace(/\/+$/, "").split("/");
  for (const p of barra(rel).split("/")) {
    if (!p || p === ".") continue;
    if (p === "..") {
      if (partes.length > 1) partes.pop();
    } else {
      partes.push(p);
    }
  }
  const resultado = partes.join("/");
  // caminho POSIX que subiu até a raiz fica com "/" (em vez de string vazia)
  if (!resultado && barra(base).startsWith("/")) return "/";
  return resultado;
}

/** Caminho de `alvo` visto a partir de `base` (com `../` se for preciso; absoluto se não têm nada em comum). */
export function relativo(base: string, alvo: string): string {
  const b = barra(base).replace(/\/+$/, "").split("/");
  const a = barra(alvo).replace(/\/+$/, "").split("/");
  if (!base || b[0].toLowerCase() !== a[0].toLowerCase()) return barra(alvo);
  let i = 0;
  while (i < b.length && i < a.length && b[i].toLowerCase() === a[i].toLowerCase()) i++;
  // no Linux todo caminho começa em "/" (primeira parte vazia): só a raiz em comum é como outro disco
  if (!b[0] && i < 2) return barra(alvo);
  return [...Array(b.length - i).fill(".."), ...a.slice(i)].join("/");
}

/** Site (http/https) abre numa aba do atelier (lá tem o botão para o navegador do sistema); o resto (mailto...) vai
 *  para o sistema. */
export function abrirLink(url: string, pasta?: string) {
  if (/^https?:\/\//i.test(url)) {
    abrirSite(url);
    return;
  }
  // atelier://doc/..., atelier://cofre/...: dentro do próprio atelier
  if (/^atelier:\/\//i.test(url)) {
    import("../links").then(({ seguirLink }) => seguirLink(url));
    return;
  }
  // arquivo: `insumos/x.pdf` sai da pasta do documento; `file:///...` é o caminho completo. Abre no programa padrão
  const inteiro = /^file:\/\/\//i.test(url);
  if (inteiro || !/^([a-z][a-z0-9+.-]*:|#)/i.test(url)) {
    let c = inteiro ? url.slice(8) : url;
    try { c = decodeURIComponent(c); } catch { /* nome com % solto: vai como está */ }
    if (inteiro && !ehAbsoluto(c)) c = "/" + c;
    if (!ehAbsoluto(c)) {
      if (!pasta) {
        falhou("Este documento ainda não tem pasta: não sei onde está o arquivo.");
        return;
      }
      c = juntarCaminho(pasta, c);
    }
    api.abrirArquivo(/^[a-z]:/i.test(c) || c.startsWith("//") ? c.replace(/\//g, "\\") : c).catch(falhou);
    return;
  }
  abrirNoNavegador(url);
}

/** Raiz da árvore do documento para `pasta`: pasta `itens/<código>-<nome>` ou o pai de uma subpasta padrão do documento (`artefatos`, `rascunho`, `insumos`). */
function raizDoDocumento(pasta: string): string {
  const norm = barra(pasta).replace(/\/+$/, "");
  const docItem = norm.match(/^(.*\/itens\/[0-9a-f]{7}-[^/]+)(?:\/.*)?$/i);
  if (docItem) return docItem[1];
  const subDoc = norm.match(/^(.+)\/(?:artefatos|rascunho|insumos)(?:\/.*)?$/i);
  if (subDoc && subDoc[1] && !/^[a-z]:$/i.test(subDoc[1])) return subDoc[1];
  return norm;
}

function dentroDe(raiz: string, alvoAbs: string): boolean {
  const r = barra(raiz).replace(/\/+$/, "").toLowerCase();
  const a = barra(alvoAbs).replace(/\/+$/, "").toLowerCase();
  return a === r || a.startsWith(r + "/");
}

/** O link de um arquivo: relativo se ele mora na árvore do documento (abre em qualquer computador), completo se não. */
export function linkDeArquivo(caminho: string, pasta?: string): string {
  const codificar = (c: string) => encodeURI(c).replace(/[#?]/g, encodeURIComponent);
  const paraFileUrl = (p: string) => (p.startsWith("/") && !p.startsWith("//") ? "file://" : "file:///") + codificar(p);
  const c = barra(caminho);
  if (!pasta) return ehAbsoluto(c) ? paraFileUrl(c) : codificar(c);
  const raiz = raizDoDocumento(pasta);
  const abs = ehAbsoluto(c) ? c : juntarCaminho(pasta, c);
  if (dentroDe(raiz, abs)) {
    const rel = relativo(pasta, abs);
    return ehAbsoluto(rel) ? paraFileUrl(abs) : codificar(rel);
  }
  return paraFileUrl(abs);
}

/** Caminho da imagem como o navegador consegue mostrar: link da web fica; arquivo local passa pela API. */
export function srcDaImagem(src: string, pasta?: string): string {
  if (!src || /^(https?:|data:|blob:)/i.test(src)) return src;
  const inteiro = /^file:\/\/\//i.test(src);
  let caminho = inteiro ? src.slice(8) : src.replace(/^file:\/\//i, "");
  try { caminho = decodeURIComponent(caminho); } catch { /* nome com % solto: vai como está */ }
  if (inteiro && !ehAbsoluto(caminho)) caminho = "/" + caminho;
  if (!ehAbsoluto(caminho)) {
    if (!pasta) return src;
    caminho = juntarCaminho(pasta, caminho);
  }
  return urlDoArquivo(caminho);
}

/** As linhas `chave: valor` do bloco `atelier-lista` (tipos, relacao, ordenar, colunas). */
export function lerBlocoLista(texto: string): Record<string, string> {
  const c: Record<string, string> = {};
  for (const l of texto.split("\n")) {
    const i = l.indexOf(":");
    if (i > 0) c[l.slice(0, i).trim().toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "")] = l.slice(i + 1).trim();
  }
  return c;
}

/** Leva o trecho selecionado no CodeMirror para o cofre: abre a janelinha de segredo com ele no valor e, criado o
 *  segredo, troca o trecho por um link 🔒 com o nome (o valor sai do texto). */
export function guardarNoCofre(view: EditorView, documento?: string) {
  const { from, to } = view.state.selection.main;
  const valor = view.state.sliceDoc(from, to).trim();
  if (!valor) return;
  import("../components/Cofre").then(({ novoSegredo }) => novoSegredo({
    documento,
    valorInicial: valor,
    aoCriar: (id, nome, uuid) => {
      if (!view.dom.isConnected) return;
      // o texto pode ter mudado enquanto a janelinha estava aberta: só troca se o trecho ainda está lá
      const t = view.state.sliceDoc(from, Math.min(to, view.state.doc.length)).trim();
      if (t !== valor) return;
      const rotulo = `🔒 ${nome.replace(/\]/g, "\\]")}`;
      const insercao = `[${rotulo}](atelier://cofre/${uuid || id})`;
      view.focus();
      view.dispatch({
        changes: { from, to, insert: insercao },
        selection: { anchor: from + insercao.length },
        userEvent: "input",
      });
    },
  }));
}
