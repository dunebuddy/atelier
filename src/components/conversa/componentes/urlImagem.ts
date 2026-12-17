// Classifica endereços de imagem na conversa: o que é da internet não carrega sozinho (#117).

const LOCAIS = new Set(["127.0.0.1", "localhost", "::1", "[::1]"]);

export interface InfoImagemExterna {
  /** Endereço pronto para carregar ou abrir (`//...` vira `https://...`). */
  url: string;
  /** Domínio para mostrar no cartão de confirmação. */
  dominio: string;
}

/** Se o endereço aponta para fora (`http://`, `https://` ou `//` fora de `127.0.0.1`/`localhost`/`::1`),
 *  devolve `{ url, dominio }`. Para imagens locais, `/api/...`, `atelier://`, `data:` e `blob:`, devolve `null`. */
export function imagemExterna(src: string): InfoImagemExterna | null {
  const s = src.trim();
  if (!s) return null;
  const relativa = /^[/\\]{2}/.test(s);
  if (!relativa && !/^https?:\/\//i.test(s)) return null;
  const normalizada = relativa ? `https://${s.slice(2)}` : s;
  try {
    const u = new URL(normalizada);
    if (u.protocol !== "http:" && u.protocol !== "https:") return null;
    const host = u.hostname.toLowerCase();
    if (!host) return { url: normalizada, dominio: "endereço externo" };
    if (LOCAIS.has(host)) return null;
    return { url: normalizada, dominio: host };
  } catch {
    return { url: normalizada, dominio: "endereço externo" };
  }
}
