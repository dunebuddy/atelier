// O painel padrão: o jeito como nasce um workspace novo (o Paulo gosta de começar com o documento e um agente).
// É um modelo do painel, sem nada desta sessão: os painéis (grupos de abas) e o arranjo deles, e em cada aba uma
// "peça" que vira a coisa de verdade na hora de montar. Peças especiais (o documento do workspace, a pasta dele)
// valem para qualquer workspace; visão vai pelo nome e documento pelo código, para servir em qualquer bancada.
// Guardado nas preferências (config.toml, `painel_padrao`) como JSON.
import * as P from "./painel";
import type { Rota } from "./ui";

export type Peca =
  /** o documento do workspace (no workspace da bancada, o Início) */
  | { t: "documento" }
  /** uma visão, pelo nome */
  | { t: "visao"; nome: string }
  /** um documento específico, pelo código */
  | { t: "doc"; codigo: string; titulo?: string }
  /** a pasta do workspace (a do documento, criada se preciso; no da bancada, a raiz), ou um caminho fixo; `arvore`:
   *  a árvore de pastas em vez da lista de arquivos */
  | { t: "pasta"; caminho?: string; arvore?: boolean }
  /** um terminal novo na pasta do workspace: um shell (`shell`, ou o padrão) ou um agente (`programa`) */
  | { t: "terminal"; programa?: string; shell?: string; nome?: string }
  /** o resto, como está (Início, Cofre, Favoritos, Lixeira, um site...) */
  | { t: "rota"; rota: Rota; nome?: string };

export interface GrupoModelo {
  id: string;
  abas: Peca[];
  /** qual aba fica à frente (índice em `abas`) */
  ativa: number;
  modo: P.Modo;
}

export interface ModeloPainel {
  grupos: GrupoModelo[];
  /** a árvore do arranjo, com os ids dos grupos daqui */
  arranjo: P.No;
  /** o grupo com o foco */
  foco?: string;
}

/** O modelo guardado nas preferências (ou nada, se não há ou não se lê). */
export function lerModelo(texto: string | undefined | null): ModeloPainel | null {
  if (!texto) return null;
  try {
    const m = JSON.parse(texto) as ModeloPainel;
    return m && Array.isArray(m.grupos) && m.grupos.length && m.arranjo ? m : null;
  } catch {
    return null;
  }
}

export const escreverModelo = (m: ModeloPainel | null) => (m ? JSON.stringify(m) : "");

/** Um modelo simples para começar: o documento numa coluna e, se der, um agente ao lado. */
export function modeloInicial(agente?: { id: string; nome: string }): ModeloPainel {
  const doc: GrupoModelo = { id: "a", abas: [{ t: "documento" }], ativa: 0, modo: "abas" };
  if (!agente) return { grupos: [doc], arranjo: { g: "a" }, foco: "a" };
  const ag: GrupoModelo = { id: "b", abas: [{ t: "terminal", programa: agente.id, nome: agente.nome }], ativa: 0, modo: "abas" };
  return { grupos: [doc, ag], arranjo: { d: "h", f: [{ g: "a" }, { g: "b" }], t: [0.5, 0.5] }, foco: "a" };
}

let seq = 0;
export const novoIdGrupo = () => `m${Date.now().toString(36)}${(seq++).toString(36)}`;

/** Os grupos na ordem de leitura do arranjo (o que não está nele fica de fora). */
export function gruposEmOrdem(m: ModeloPainel): GrupoModelo[] {
  return P.gruposEmOrdem(m.arranjo).map((id) => m.grupos.find((g) => g.id === id)).filter((g): g is GrupoModelo => !!g);
}

/** Divide o grupo `id` do modelo: um grupo novo, vazio, ao lado dele. */
export function dividirNoModelo(m: ModeloPainel, id: string, lado: P.Lado): ModeloPainel {
  const novo: GrupoModelo = { id: novoIdGrupo(), abas: [], ativa: 0, modo: m.grupos.find((g) => g.id === id)?.modo ?? "abas" };
  return { ...m, grupos: [...m.grupos, novo], arranjo: P.limparNo(P.dividirGrupo(m.arranjo, id, novo.id, lado), () => true)! };
}

/** Um grupo novo, vazio, numa coluna ou linha inteira na borda do modelo. */
export function bordaNoModelo(m: ModeloPainel, lado: P.Lado): ModeloPainel {
  const novo: GrupoModelo = { id: novoIdGrupo(), abas: [], ativa: 0, modo: "abas" };
  return { ...m, grupos: [...m.grupos, novo], arranjo: P.limparNo(P.colocar(m.arranjo, novo.id, lado), () => true)! };
}

/** Tira o grupo `id` (com um só, nada). */
export function tirarDoModelo(m: ModeloPainel, id: string): ModeloPainel {
  if (m.grupos.length < 2) return m;
  const grupos = m.grupos.filter((g) => g.id !== id);
  const arranjo = P.limparNo(m.arranjo, (g) => g !== id) ?? { g: grupos[0].id };
  return { grupos, arranjo, foco: m.foco === id ? grupos[0].id : m.foco };
}

export function mudarGrupo(m: ModeloPainel, id: string, f: (g: GrupoModelo) => GrupoModelo): ModeloPainel {
  return { ...m, grupos: m.grupos.map((g) => (g.id === id ? f(g) : g)) };
}

// ---------- do painel para o modelo ----------

export interface Contexto {
  /** o documento do workspace (null = o da bancada) */
  itemDoWorkspace: number | null;
  /** a pasta do workspace, se já se sabe (para reconhecer a pasta e o terminal "do workspace") */
  pastaDoWorkspace?: string | null;
  visoes: { id: number; nome: string }[];
}

/** O painel de agora vira modelo: o formato (painéis à vista, arranjo, modos, tamanhos) e o que cada aba mostra.
 *  `codigos`: o código e o título de cada documento aberto (para guardar pelo código). */
export function capturar(e: P.EstadoPainel, ctx: Contexto, codigos: Map<number, { codigo: string; titulo: string }>): ModeloPainel {
  const visiveis = e.metades.filter((m) => !m.escondida && m.id);
  const ids = new Set(visiveis.map((m) => m.id!));
  const arv = e.arranjo ? P.limparNo(e.arranjo, (g) => ids.has(g)) : null;
  const mesmaPasta = (a?: string | null) => !!a && !!ctx.pastaDoWorkspace && semBarra(a) === semBarra(ctx.pastaDoWorkspace);
  const peca = (r: Rota, titulo?: string): Peca | null => {
    switch (r.v) {
      case "item":
        if (r.id === ctx.itemDoWorkspace) return { t: "documento" };
        { const c = codigos.get(r.id); return c ? { t: "doc", codigo: c.codigo, titulo: c.titulo } : null; }
      case "visao": {
        const v = ctx.visoes.find((x) => x.id === r.id);
        return v ? { t: "visao", nome: v.nome } : null;
      }
      case "terminal":
        return { t: "terminal", programa: r.programa, shell: r.shell, nome: r.programa || r.shell ? titulo ?? r.titulo : undefined };
      case "arquivos": case "pastas":
        return mesmaPasta(r.raiz) ? { t: "pasta", arvore: r.v === "pastas" } : { t: "pasta", caminho: r.raiz, arvore: r.v === "pastas" };
      case "inicio":
        return ctx.itemDoWorkspace == null ? { t: "documento" } : { t: "rota", rota: r, nome: "Início" };
      default:
        return { t: "rota", rota: r, nome: titulo };
    }
  };
  const grupos: GrupoModelo[] = visiveis.map((m) => {
    const abas: Peca[] = [];
    let ativa = 0;
    for (const j of m.janelas) {
      const p = peca(P.rotaDe(j), j.titulo);
      if (!p) continue;
      if (j.id === m.ativa) ativa = abas.length;
      abas.push(p);
    }
    return { id: m.id!, abas, ativa, modo: m.modo };
  });
  return { grupos, arranjo: arv ?? { g: grupos[0].id }, foco: e.metades[e.foco]?.id };
}

const semBarra = (s: string) => s.replace(/[\\/]+$/, "").toLowerCase();

// ---------- do modelo para o painel ----------

export interface Montagem {
  itemDoWorkspace: number | null;
  /** a pasta do workspace (cria a do documento, se ainda não tem) */
  pastaDoWorkspace: () => Promise<string | undefined>;
  visoes: { id: number; nome: string }[];
  /** id dos documentos pelos códigos */
  idsDe: (codigos: string[]) => Promise<Map<string, number>>;
  /** um terminal novo (sessão nova) */
  terminal: (cwd: string | undefined, programa?: string, titulo?: string, shell?: string) => Promise<Rota>;
}

/** Monta o painel do modelo. O que não dá para abrir (visão que não existe nesta bancada, documento apagado) fica de
 *  fora; painel que fica sem nada continua, vazio. */
export async function montar(m: ModeloPainel, ctx: Montagem): Promise<P.EstadoPainel> {
  const precisaPasta = m.grupos.some((g) => g.abas.some((a) => a.t === "terminal" || (a.t === "pasta" && !a.caminho)));
  const pasta = precisaPasta ? await ctx.pastaDoWorkspace().catch(() => undefined) : undefined;
  const codigos = m.grupos.flatMap((g) => g.abas.flatMap((a) => (a.t === "doc" ? [a.codigo] : [])));
  const ids = codigos.length ? await ctx.idsDe(codigos).catch(() => new Map<string, number>()) : new Map<string, number>();
  const rota = async (a: Peca): Promise<{ r: Rota; titulo?: string } | null> => {
    switch (a.t) {
      case "documento": return { r: ctx.itemDoWorkspace != null ? { v: "item", id: ctx.itemDoWorkspace } : { v: "inicio" } };
      case "visao": {
        const v = ctx.visoes.find((x) => x.nome.toLowerCase() === a.nome.toLowerCase());
        return v ? { r: { v: "visao", id: v.id }, titulo: v.nome } : null;
      }
      case "doc": { const id = ids.get(a.codigo); return id != null ? { r: { v: "item", id }, titulo: a.titulo } : null; }
      case "pasta": {
        const raiz = a.caminho ?? pasta;
        return raiz ? { r: a.arvore ? { v: "pastas", raiz } : { v: "arquivos", raiz } } : null;
      }
      case "terminal": {
        const r = await ctx.terminal(pasta, a.programa, a.nome, a.shell);
        return { r, titulo: a.nome ?? (r.v === "terminal" ? r.titulo : undefined) };
      }
      case "rota": return { r: a.rota, titulo: a.nome };
    }
  };
  const metades: P.Metade[] = [];
  for (const g of gruposEmOrdem(m)) {
    const janelas: P.Janela[] = [];
    let ativa: string | null = null;
    for (const [i, a] of g.abas.entries()) {
      const x = await rota(a);
      if (!x) continue;
      const j = { ...P.novaJanela(x.r), titulo: x.titulo };
      if (i === g.ativa || !ativa) ativa = j.id;
      janelas.push(j);
    }
    metades.push({ id: g.id, janelas, ativa: janelas.some((j) => j.id === ativa) ? ativa : janelas[0]?.id ?? null, modo: g.modo, proporcao: 0.6 });
  }
  if (!metades.length || metades.every((x) => !x.janelas.length)) {
    return P.inicial(ctx.itemDoWorkspace != null ? { v: "item", id: ctx.itemDoWorkspace } : { v: "inicio" });
  }
  // os ids do modelo ficam: o arranjo aponta para eles (e não se repetem, cada workspace tem o seu estado)
  const n = P.normalizar({ metades, arranjo: m.arranjo, foco: 0, divisao: 0.5 });
  const foco = Math.max(0, n.metades.findIndex((x) => x.id === m.foco));
  return { ...n, foco };
}

/** Uma linha curta para cada peça (Configurações, e o título enquanto não abre). */
export function nomeDaPeca(a: Peca, programas?: { id: string; nome: string }[]): string {
  switch (a.t) {
    case "documento": return "Documento do workspace";
    case "visao": return `Visão: ${a.nome}`;
    case "doc": return `#${a.codigo}${a.titulo ? ` ${a.titulo}` : ""}`;
    case "pasta": return `${a.arvore ? "Árvore" : "Arquivos"}: ${a.caminho ?? "pasta do workspace"}`;
    case "terminal":
      if (a.programa) return `Agente: ${programas?.find((p) => p.id === a.programa)?.nome ?? a.nome ?? a.programa}`;
      return a.shell ? `Shell: ${programas?.find((p) => p.id === a.shell)?.nome ?? a.nome ?? a.shell}` : "Terminal (shell padrão)";
    case "rota": return a.nome ?? ROTULO_ROTA[a.rota.v] ?? a.rota.v;
  }
}

const ROTULO_ROTA: Record<string, string> = {
  inicio: "Início", chat: "Swarm", cofre: "Cofre", lixeira: "Lixeira", desempenho: "Desempenho", site: "Site", consulta: "Consulta", lista: "Lista", sql: "Consulta SQL", tipo: "Tipo",
};

export function iconeDaPeca(a: Peca): string {
  switch (a.t) {
    case "documento": return "📄";
    case "visao": return "🗂️";
    case "doc": return "📌";
    case "pasta": return a.arvore ? "🌳" : "📁";
    case "terminal": return a.programa ? "🤖" : "›_";
    case "rota": return a.rota.v === "chat" ? "💬" : a.rota.v === "cofre" ? "🔒" : a.rota.v === "lixeira" ? "🗑️" : a.rota.v === "desempenho" ? "📈" : a.rota.v === "site" ? "🌐" : a.rota.v === "consulta" ? "⭐" : "🏠";
  }
}
