// Colar imagem e arquivo. O WebKitGTK que vai no AppImage (2.50) dispara o "paste" com a lista de arquivos vazia quando
// há uma imagem na área de transferência; a imagem só sai pelo navigator.clipboard.read(). E, com arquivos copiados no
// gerenciador, ele esconde o caminho: quem lê é o app (comando arquivos_copiados).

export interface Colado { imagens: File[]; caminhos: string[] }

/** Só uma imagem em HTML (o que o navegador copia junto da imagem), sem texto nenhum. */
function soImagem(html: string) {
  if (!html) return false;
  const c = new DOMParser().parseFromString(html, "text/html").body;
  return !!c.querySelector("img") && !c.textContent?.trim();
}

/** Há uma imagem copiada, e nenhum texto, que o "paste" não entregou? */
export function imagemEscondida(d: DataTransfer): boolean {
  if (d.files.length || d.getData("text/plain")) return false;
  return !d.types.length || ([...d.types].every((t) => t === "text/html") && soImagem(d.getData("text/html")));
}

async function lerImagens(): Promise<File[]> {
  const l: File[] = [];
  for (const i of await navigator.clipboard.read()) {
    const t = i.types.find((x) => x.startsWith("image/"));
    // o nome que os navegadores dão à imagem colada: quem guarda em disco troca por um único (PaginaItem)
    if (t) l.push(new File([await i.getType(t)], `image.${t.slice(6).replace("jpeg", "jpg").replace(/\+.*/, "")}`, { type: t }));
  }
  return l;
}

/**
 * O que colar além de texto: imagens e, com `arquivos`, os caminhos dos arquivos copiados no gerenciador. null: é texto,
 * segue o colar normal. Tem de ser chamada dentro do evento (depois dele a área de transferência fecha). A promessa
 * falha com um motivo para mostrar.
 */
export function colarEspecial(d: DataTransfer | null, arquivos = false): Promise<Colado> | null {
  if (!d) return null;
  const imagens = [...d.files].filter((f) => f.type.startsWith("image/"));
  if (imagens.length) return Promise.resolve({ imagens, caminhos: [] });
  // endereço de arquivo: o tipo aparece, o valor vem vazio (link de site vem com o valor)
  if (arquivos && d.types.includes("text/uri-list") && !d.getData("text/uri-list")) {
    return import("@tauri-apps/api/core").then(({ invoke }) => invoke<string[]>("arquivos_copiados")).then((caminhos) => {
      if (!caminhos.length) throw new Error("Não consegui ler os arquivos copiados. Use o clipe para anexar.");
      return { imagens: [], caminhos };
    });
  }
  if (!imagemEscondida(d)) return null;
  return lerImagens().then(
    (l) => { if (!l.length) throw new Error("Não há texto nem imagem para colar."); return { imagens: l, caminhos: [] }; },
    (e) => { throw new Error(`Não consegui ler a imagem copiada (${e instanceof Error ? e.message : e}).`); },
  );
}
