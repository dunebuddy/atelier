// O workspace desta janela. A janela principal segue o workspace ativo; as outras (abertas por "abrir em nova janela")
// nascem com `?workspace=<caminho codificado>` e mandam o workspace em todo pedido à API: cada janela é de um workspace.
// `?bancada=` é o seletor da v0.7.5 (e de links antigos): continua aceito, como segunda opção.

const params = new URLSearchParams(location.search);

/** O caminho codificado (como a API recebe no cabeçalho `x-atelier-workspace`), ou null na janela principal. */
export const WORKSPACE_DA_JANELA: string | null = params.get("workspace") ?? params.get("bancada");

/** Documento para abrir quando a janela carregar (veio de um link atelier://doc/... de outro workspace). */
export const ABRIR_AO_CARREGAR: string | null = params.get("abrir");

/** O caminho de verdade (a codificação é a do núcleo: `%` + hexa dos bytes UTF-8). */
export function decodificarWorkspace(c: string): string {
  try {
    return decodeURIComponent(c);
  } catch {
    return c;
  }
}

export function codificarWorkspace(caminho: string): string {
  return [...new TextEncoder().encode(caminho)]
    .map((b) => (/[A-Za-z0-9\-_.:/\\]/.test(String.fromCharCode(b)) && b < 128 ? String.fromCharCode(b) : `%${b.toString(16).toUpperCase().padStart(2, "0")}`))
    .join("");
}

/** Mesmo caminho de workspace (o Windows não liga para maiúsculas nem para / ou \). */
export function mesmoWorkspace(a?: string | null, b?: string | null): boolean {
  const n = (x: string) => x.trim().replace(/[\\/]+$/, "").replace(/\//g, "\\").toLowerCase();
  return !!a && !!b && n(a) === n(b);
}

let ultimaTrocaLocal: { caminho: string | null; em: number } | null = null;

/** Esta janela vai trocar de workspace por conta própria (e já roda o `aposTrocarWorkspace`): o aviso `workspace_ativo` que o
 *  núcleo manda em seguida não pode recarregar tudo de novo. `caminho` null = ainda não se sabe qual (criar com `ativar`). */
export function marcarTrocaLocal(caminho: string | null) {
  ultimaTrocaLocal = { caminho, em: Date.now() };
}

/** O aviso `workspace_ativo` de `caminho` é eco de uma troca que esta janela mesma fez há pouco? */
export function eraTrocaLocal(caminho?: string | null): boolean {
  const u = ultimaTrocaLocal;
  return !!u && Date.now() - u.em < 1500 && (!caminho || !u.caminho || mesmoWorkspace(caminho, u.caminho));
}

/** Abre o workspace numa janela nova (no app; no navegador de teste, uma aba). */
export async function abrirJanelaDoWorkspace(caminho: string, nome: string, abrir?: string) {
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("abrir_janela_workspace", { caminho, nome, abrir: abrir ?? null });
  } catch {
    const q = new URLSearchParams({ workspace: codificarWorkspace(caminho) });
    if (abrir) q.set("abrir", abrir);
    window.open(`${location.pathname}?${q}`, "_blank");
  }
}

// todo pedido à API desta janela leva o workspace dela (inclusive os fetch soltos dos componentes)
if (WORKSPACE_DA_JANELA) {
  const original = window.fetch.bind(window);
  window.fetch = (entrada: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof entrada === "string" ? entrada : entrada instanceof URL ? entrada.href : entrada.url;
    if (/\/api(\/|$|\?)/.test(url)) {
      const headers = new Headers(init?.headers ?? (entrada instanceof Request ? entrada.headers : undefined));
      headers.set("x-atelier-workspace", WORKSPACE_DA_JANELA!);
      return original(entrada, { ...init, headers });
    }
    return original(entrada, init);
  };
}

/** O pedaço de query com o workspace, para os websockets (que não levam cabeçalho). */
export function workspaceNaQuery(): string {
  return WORKSPACE_DA_JANELA ? `workspace=${encodeURIComponent(WORKSPACE_DA_JANELA)}` : "";
}
