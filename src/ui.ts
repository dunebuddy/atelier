import type { FiltroVisao, Layout, Visao } from "./api";
// Pequenos utilitários de interface compartilhados.

export type Rota =
  | { v: "inicio" }
  | { v: "lixeira" }
  /** quanto demora cada etapa do app e quanta memória e processador ele usa */
  | { v: "desempenho" }
  /** o cofre de segredos do workspace */
  | { v: "cofre"; segredo?: number | string }
  | { v: "visao"; id: number }
  /** visão avulsa, não salva: o filtro vem junto (ex.: "Filhos de X", aberta do "Apontado por" de um item) */
  | { v: "consulta"; titulo: string; icone?: string; filtro: FiltroVisao; layout?: Layout; config?: Visao["config"] }
  | { v: "lista"; tipo: number | null }
  /** consulta SQL (salva, com id; ou nova) */
  | { v: "sql"; id?: number }
  | { v: "item"; id: number }
  | { v: "tipo"; id: number }
  /** janela de terminal: `sessao` identifica o processo (muda = outro terminal) */
  | { v: "terminal"; sessao: number; cwd?: string; programa?: string; shell?: string; mcp?: string; login?: boolean; titulo?: string; apelido?: string }
  /** janela de arquivos: navega a partir de `raiz` */
  | { v: "arquivos"; raiz: string; arquivo?: string; titulo?: string }
  /** árvore de pastas: clicar num arquivo abre ele numa janela ao lado */
  | { v: "pastas"; raiz: string; titulo?: string }
  /** a entrada ou o resultado de uma chamada de ferramenta, no visualizador (o texto inteiro vem do núcleo) */
  | { v: "dados"; conversa: number; evento: number; ferramenta: string; campo: "entrada" | "saida"; titulo: string }
  /** um site (http/https) dentro do atelier, com botão para o navegador do sistema */
  | { v: "site"; url: string; titulo?: string }
  /** conversa com os agentes (ACP), da bancada de um documento */
  | { v: "conversa"; id: number }
  /** o chat dos agentes: os canais em que o Paulo e eles conversam */
  | { v: "chat" }
  /** Portal Remoto de Tela/Janela (#150): visor Canvas 2D de outro PC da rede */
  | { v: "tela"; peer: string; nome: string };

/** Abre uma rota de qualquer lugar (um chip de relação, a barra lateral, o MCP). `nova`: ao lado, sem trocar a atual.
 *  `outro`: na outra metade do painel (a referência fica à vista ao lado do que você está fazendo). */
export function abrir(rota: Rota, nova = false, outro = false) {
  window.dispatchEvent(new CustomEvent("atelier:abrir", { detail: { rota, nova, outro } }));
}

/** Leva à janela que já mostra esta rota, em qualquer bancada; se não há, abre uma ao lado. */
export function mostrar(rota: Rota) {
  window.dispatchEvent(new CustomEvent("atelier:abrir", { detail: { rota, nova: true, achar: true } }));
}

/** "claro" | "escuro" | "nord" ou o id de um tema em arquivo (~/atelier/temas) */
export type Tema = string;

/** Mostra um aviso embaixo. Com `desfazer`, o aviso ganha o botão "Desfazer" (e Ctrl+Z, enquanto estiver na tela). */
export function avisar(msg: string, desfazer?: () => Promise<unknown> | void, erro = false) {
  window.dispatchEvent(new CustomEvent("atelier:aviso", { detail: { msg, desfazer, erro } }));
}

export function falhou(e: unknown) {
  avisar(e instanceof Error ? e.message : String(e), undefined, true);
}

/** Arquivo do clipboard → base64 (sem o prefixo data:). */
export function lerBase64(f: File): Promise<string> {
  return new Promise((ok, erro) => {
    const r = new FileReader();
    r.onload = () => ok(String(r.result).split(",")[1] ?? "");
    r.onerror = () => erro(r.error);
    r.readAsDataURL(f);
  });
}

export function ler<T>(chave: string, padrao: T): T {
  try {
    const s = localStorage.getItem("atelier." + chave);
    return s ? (JSON.parse(s) as T) : padrao;
  } catch {
    return padrao;
  }
}

export function guardar(chave: string, valor: unknown) {
  try {
    localStorage.setItem("atelier." + chave, JSON.stringify(valor));
  } catch {
    /* sem storage: só não lembra */
  }
}

export function quando(iso: string) {
  const d = new Date(iso);
  const hoje = new Date();
  const hh = d.toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === hoje.toDateString()) return `hoje ${hh}`;
  const ontem = new Date(hoje);
  ontem.setDate(hoje.getDate() - 1);
  if (d.toDateString() === ontem.toDateString()) return `ontem ${hh}`;
  return d.toLocaleDateString("pt-BR", { day: "2-digit", month: "short" }) + " " + hh;
}

/** Os passos do zoom (Ctrl+/Ctrl−, os botões da barra): o próximo acima (dir 1) ou abaixo (−1) do atual. */
const PASSOS_ZOOM = [80, 85, 90, 100, 110, 125, 140, 160];
export function passoZoom(zoom: number, dir: 1 | -1): number {
  const i = PASSOS_ZOOM.findIndex((p) => p >= zoom);
  if (dir > 0) return PASSOS_ZOOM[Math.min(PASSOS_ZOOM.length - 1, (PASSOS_ZOOM[i] === zoom ? i : i - 1) + 1)];
  return PASSOS_ZOOM[Math.max(0, i - 1)];
}
