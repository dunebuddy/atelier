// Links atelier://: o "endereço" de qualquer coisa do atelier, para colar no Teams, numa nota ou na busca.
//   atelier://doc/<código>                 um documento (o código é único no atelier inteiro, em qualquer workspace)
//   atelier://doc/<código>/<caminho>       um arquivo dentro da pasta do documento
//   atelier://visao/<nome>                 uma visão do workspace aberto
//   atelier://workspace/<nome>             um workspace (o contêiner: abre a janela dele)
//   atelier://bancada/<nome>               o mesmo que o de cima: é o endereço da v0.7.x e continua valendo para sempre
//                                          (nunca significa a mesa interna de painéis)
//   atelier://cofre/<id>                   um segredo do cofre do workspace aberto (o valor nunca vai no link)
// `?workspace=<nome>` no fim é opcional: desempata e diz onde procurar primeiro (`?bancada=<nome>`, da v0.7.x, vale igual).
import { avisar, falhou } from "./ui";

export const RE_LINK = /^atelier:\/\/\S+$/i;
export const RE_CODIGO_SOLTO = /^#?([0-9a-f]{7})$/i;

export const linkDoc = (codigo: string) => `atelier://doc/${codigo.toLowerCase()}`;
export const linkVisao = (nome: string) => `atelier://visao/${encodeURIComponent(nome)}`;
export const linkWorkspace = (nome: string) => `atelier://workspace/${encodeURIComponent(nome)}`;
export const linkSegredo = (id: number) => `atelier://cofre/${id}`;

/** O link de um arquivo que mora na pasta de um documento (`.../itens/<código>-<título>/...`), ou null. */
export function linkDoArquivo(caminho: string): string | null {
  const m = caminho.match(/[\\/]itens[\\/]([0-9a-f]{7})-[^\\/]*[\\/](.+)$/i);
  return m ? `${linkDoc(m[1])}/${m[2].split(/[\\/]/).map(encodeURIComponent).join("/")}` : null;
}

/** Com o cursor dentro de uma moldura (botão direito num arquivo aberto) a tela do app não pode escrever na área de
 *  transferência: traz o foco de volta antes. */
export function sairDaMoldura() {
  if (!(document.activeElement instanceof HTMLIFrameElement)) return;
  document.activeElement.blur();
  window.focus();
}

/** Copia um texto de qualquer lugar da tela, inclusive com o cursor numa moldura. */
export function copiarTexto(texto: string): Promise<void> {
  sairDaMoldura();
  let posto = false;
  const por = (e: ClipboardEvent) => {
    e.clipboardData?.setData("text/plain", texto);
    e.preventDefault();
    e.stopImmediatePropagation();
    posto = true;
  };
  window.addEventListener("copy", por, true);
  document.execCommand("copy");
  window.removeEventListener("copy", por, true);
  return posto ? Promise.resolve() : navigator.clipboard.writeText(texto);
}

export function copiarLink(url: string) {
  copiarTexto(url).then(() => avisar(`Link copiado: ${url}`)).catch(falhou);
}

/** O caminho de verdade no disco (para colar no Explorer, no Teams, num e-mail), não o link do atelier. */
export function copiarCaminho(caminho: string) {
  navigator.clipboard.writeText(caminho).then(() => avisar(`Caminho copiado: ${caminho}`)).catch(falhou);
}

/** Segue um link. No app, pelo núcleo: ele acha o workspace do documento e abre a janela dele se for outro. No
 *  navegador de teste (sem o núcleo do app), a própria tela abre. */
export async function seguirLink(url: string) {
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("seguir_link", { url: url.trim() });
  } catch {
    window.dispatchEvent(new CustomEvent("atelier:link-local", { detail: url.trim() }));
  }
}

/** Separa um link de documento: o código, o caminho de arquivo (se houver) e o workspace pedido (se houver). */
export function partesDoLink(url: string): { tipo: string; valor: string; codigo?: string; caminho?: string; workspace?: string } {
  const [semQuery, query = ""] = url.trim().replace(/^atelier:\/\//i, "").split("?");
  const [tipoBruto, ...resto] = semQuery.replace(/\/+$/, "").split("/");
  // `atelier://bancada/<nome>` é o endereço antigo do workspace (contêiner externo), nunca da mesa interna
  const tipo = tipoBruto === "bancada" ? "workspace" : tipoBruto;
  const q = new URLSearchParams(query);
  const workspace = q.get("workspace") ?? q.get("bancada") ?? undefined;
  const dec = (s: string) => { try { return decodeURIComponent(s); } catch { return s; } };
  if (tipo === "doc" || tipo === "item") {
    const [codigo, ...cam] = resto;
    return { tipo: "doc", valor: codigo ?? "", codigo: (codigo ?? "").replace(/^#/, "").toLowerCase(), caminho: cam.length ? cam.map(dec).join("/") : undefined, workspace };
  }
  return { tipo, valor: dec(resto.join("/")), workspace };
}
