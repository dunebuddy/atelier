// Workspaces: cada item tem o seu (vazio até ser usado), além do da bancada ("Bancada", chave "geral"), cuja
// pasta é a raiz da bancada (o agente aberto ali coordena tudo). Terminal aberto num workspace nasce na pasta dele. Um workspace é o estado do painel de
// trabalho (metades, janelas, terminais). Fica guardado por bancada: ao reabrir o app, as janelas voltam (os
// terminais voltam parados). Os workspaces abertos nesta sessão ficam vivos por trás quando se troca de um para outro.
import { EntradaWorkspaceSync, WorkspaceRemoto } from "./api";
import * as P from "./painel";
import { EstadoPainel } from "./painel";
import { guardar, ler, Rota } from "./ui";

export const GERAL = "geral";
export const chaveItem = (id: number) => `item:${id}`;
export const itemDa = (chave: string) => (chave.startsWith("item:") ? Number(chave.slice(5)) : null);

export interface InfoWorkspace {
  /** o nome que aparece: o dado à mão (`nome`) ou, sem ele, o título do documento (`doc`) */
  titulo: string;
  /** nome dado à mão (renomear); vale mais que o título do documento */
  nome?: string;
  /** o título atual do documento (o workspace acompanha quando o documento muda de nome) */
  doc?: string;
  icone?: string;
  /** quando foi aberto pela última vez (para a poda do que fica guardado e o arquivar sozinho) */
  usado?: number;
  /** arquivado em (sai das listas; as janelas ficam guardadas; abrir de novo desarquiva) */
  arquivado?: number;
}

/** O que fica guardado entre uma sessão e outra: os workspaces de item usados por último e, em cada janela, os
 *  últimos passos do histórico. Na sessão o histórico vai até 50 passos; guardado, até este tanto. */
const GUARDAR_WORKSPACES = 40;
const GUARDAR_PASSOS = 15;

function podarJanelas(e: EstadoPainel): EstadoPainel {
  return {
    ...e,
    novo: undefined,
    metades: e.metades.map((m) => ({
      ...m,
      janelas: m.janelas.map((j) => {
        const ini = Math.max(0, j.pos - (GUARDAR_PASSOS - 1));
        const hist = j.hist.slice(ini, j.pos + 1);
        const chaves = new Set(hist.map(P.chaveRota));
        const rotulos = j.rotulos && Object.fromEntries(Object.entries(j.rotulos).filter(([k]) => chaves.has(k)));
        return { ...j, hist, pos: hist.length - 1, rotulos };
      }),
    })),
  };
}

export interface Workspaces {
  ativo: string;
  estados: Record<string, EstadoPainel>;
  info: Record<string, InfoWorkspace>;
  /** vivos nesta sessão (os terminais deles estão rodando); os outros só têm o estado guardado */
  abertos: string[];
}

const chaveGuardada = (bancada: string) => `workspaces:${bancada}`;

export function carregar(bancada: string): Workspaces {
  const g = ler<Omit<Workspaces, "abertos"> | null>(chaveGuardada(bancada), null);
  if (!g?.estados?.[GERAL]) {
    // primeira vez: o painel de antes vira o "Geral"
    const geral = P.restaurar(ler<EstadoPainel | null>("painel", null), ler<Rota>("rota", { v: "inicio" }));
    return { ativo: GERAL, estados: { [GERAL]: geral }, info: { [GERAL]: { titulo: "Bancada" } }, abertos: [GERAL] };
  }
  const estados: Record<string, EstadoPainel> = {};
  for (const [k, e] of Object.entries(g.estados)) estados[k] = P.restaurar(e, k === GERAL ? { v: "inicio" } : { v: "item", id: itemDa(k) ?? 0 });
  const ativo = estados[g.ativo] ? g.ativo : GERAL;
  // os de antes do "usado" começam a contar agora (senão o arquivar sozinho levaria todos de uma vez)
  for (const [k, i] of Object.entries(g.info ?? {})) if (i && i.usado == null) g.info[k] = { ...i, usado: Date.now() };
  return { ativo, estados, info: { ...g.info, [GERAL]: { ...g.info?.[GERAL], titulo: g.info?.[GERAL]?.nome || "Bancada", arquivado: undefined } }, abertos: [ativo] };
}

export function salvar(bancada: string, w: Workspaces) {
  // ficam: o da bancada, os abertos agora, os arquivados (guardar é o motivo de arquivar) e os de item usados por último
  const arquivados = Object.keys(w.estados).filter((k) => w.info[k]?.arquivado);
  const deItem = Object.keys(w.estados).filter((k) => k !== GERAL && !w.abertos.includes(k) && !w.info[k]?.arquivado);
  deItem.sort((a, b) => (w.info[b]?.usado ?? 0) - (w.info[a]?.usado ?? 0));
  const ficam = new Set([GERAL, ...w.abertos, ...arquivados, ...deItem.slice(0, GUARDAR_WORKSPACES)]);
  const estados = Object.fromEntries(Object.entries(w.estados).filter(([k]) => ficam.has(k)).map(([k, e]) => [k, podarJanelas(e)]));
  // os abertos agora contam como usados agora (a lista dos fechados vem do último usado para o mais antigo)
  const agora = Date.now();
  const info = Object.fromEntries(Object.entries(w.info).filter(([k]) => ficam.has(k))
    .map(([k, i]) => [k, w.abertos.includes(k) ? { ...i, usado: agora } : i]));
  guardar(chaveGuardada(bancada), { ativo: w.ativo, estados, info });
}

/** Extrai o resumo sincronizável dos workspaces locais para backfill/sync em `atelier.db`. */
export function extrairParaSync(w: Workspaces): EntradaWorkspaceSync[] {
  const chaves = new Set([...Object.keys(w.estados), ...Object.keys(w.info)]);
  const out: EntradaWorkspaceSync[] = [];
  for (const chave of chaves) {
    if (chave !== GERAL && itemDa(chave) == null) continue;
    const i = w.info[chave];
    const nomeLimpo = i?.nome?.trim();
    const nome = nomeLimpo && !(chave === GERAL && nomeLimpo === "Bancada") ? nomeLimpo : null;
    const usado_em = typeof i?.usado === "number" && Number.isFinite(i.usado) ? Math.trunc(i.usado) : 0;
    const arquivado_em =
      chave === GERAL
        ? null
        : typeof i?.arquivado === "number" && Number.isFinite(i.arquivado)
          ? Math.trunc(i.arquivado)
          : null;
    out.push({ chave, nome, usado_em, arquivado_em });
  }
  return out;
}

/** Mescla a lista vinda de `atelier.db` no estado local de workspaces sem interromper os abertos.
 *  Retorna a mesma referência `w` quando nada mudou (evita re-renders e gravações redundantes no localStorage). */
export function mesclarRemotos(w: Workspaces, remotos: WorkspaceRemoto[], podarAusentes: boolean): Workspaces {
  let estados: Record<string, EstadoPainel> | null = null;
  let info: Record<string, InfoWorkspace> | null = null;
  const chavesRemotas = new Set<string>();

  for (const r of remotos) {
    chavesRemotas.add(r.chave);
    if (!w.estados[r.chave]) {
      const id = r.item_id ?? itemDa(r.chave);
      if (!estados) estados = { ...w.estados };
      estados[r.chave] = { ...P.inicial(id != null ? { v: "item", id } : { v: "inicio" }), novo: true };
    }

    const atual = w.info[r.chave];
    const nomeRemoto = r.nome?.trim() || undefined;
    const nomeFinal = r.chave === GERAL && nomeRemoto === "Bancada" ? undefined : nomeRemoto;
    const docFinal = r.doc_titulo ?? atual?.doc;
    const iconeFinal = r.doc_icone ?? atual?.icone;
    const tituloFinal = nomeFinal || docFinal || (r.chave === GERAL ? "Bancada" : atual?.titulo ?? r.chave);
    const usadoMax = Math.max(atual?.usado ?? 0, r.usado_em ?? 0);
    const usadoFinal = usadoMax > 0 ? usadoMax : undefined;
    const arquivadoFinal =
      r.chave === GERAL
        ? undefined
        : desligado(w, r.chave)
          ? (r.arquivado_em ?? undefined)
          : atual?.arquivado;

    const mudouInfo =
      !atual ||
      atual.titulo !== tituloFinal ||
      atual.nome !== nomeFinal ||
      atual.doc !== docFinal ||
      atual.icone !== iconeFinal ||
      atual.usado !== usadoFinal ||
      atual.arquivado !== arquivadoFinal;

    if (mudouInfo) {
      if (!info) info = { ...w.info };
      const prox: InfoWorkspace = { titulo: tituloFinal };
      if (nomeFinal !== undefined) prox.nome = nomeFinal;
      if (docFinal !== undefined) prox.doc = docFinal;
      if (iconeFinal !== undefined) prox.icone = iconeFinal;
      if (usadoFinal !== undefined) prox.usado = usadoFinal;
      if (arquivadoFinal !== undefined) prox.arquivado = arquivadoFinal;
      info[r.chave] = prox;
    }
  }

  if (podarAusentes) {
    const todasChaves = new Set([...Object.keys(estados ?? w.estados), ...Object.keys(info ?? w.info)]);
    for (const k of todasChaves) {
      if (k === GERAL || chavesRemotas.has(k) || !desligado(w, k)) continue;
      if (!estados) estados = { ...w.estados };
      if (!info) info = { ...w.info };
      delete estados[k];
      delete info[k];
    }
  }

  if (!estados && !info) return w;
  return {
    ...w,
    estados: estados ?? w.estados,
    info: info ?? w.info,
  };
}

/** Vai para o workspace (criando o do item, se ainda não existe: começa com o próprio item aberto). */
export function abrir(w: Workspaces, chave: string, info?: InfoWorkspace): Workspaces {
  const id = itemDa(chave);
  // nasce marcado como novo: o App troca pelo painel padrão (Configurações → Painel padrão), se houver
  const estados = w.estados[chave] ? w.estados : { ...w.estados, [chave]: { ...P.inicial(id != null ? { v: "item", id } : { v: "inicio" }), novo: true } };
  return {
    ...w,
    ativo: chave,
    estados,
    info: { ...w.info, [chave]: { ...juntarInfo(w.info[chave] ?? { titulo: chave }, info), usado: Date.now(), arquivado: undefined } },
    abertos: w.abertos.includes(chave) ? w.abertos : [...w.abertos, chave],
  };
}

/** O título que vem do documento entra em `doc`; o que aparece só muda se não houver nome dado à mão. */
function juntarInfo(antes: InfoWorkspace, novo?: Partial<InfoWorkspace>): InfoWorkspace {
  if (!novo) return antes;
  const doc = novo.titulo ?? antes.doc;
  return { ...antes, ...novo, doc, titulo: antes.nome || novo.titulo || antes.titulo };
}

/** Renomeia à mão; nome vazio volta ao título do documento (ou "Bancada"). */
export function renomear(w: Workspaces, chave: string, nome: string): Workspaces {
  const i = w.info[chave];
  if (!i && !w.estados[chave]) return w;
  const n = nome.trim();
  const base = i ?? { titulo: chave };
  const titulo = n || base.doc || (chave === GERAL ? "Bancada" : base.titulo);
  const { nome: _n, ...resto } = base;
  return { ...w, info: { ...w.info, [chave]: n ? { ...resto, nome: n, titulo } : { ...resto, titulo } } };
}

/** O documento mudou de título (ou de ícone): o workspace dele acompanha. */
export function seguirDocumento(w: Workspaces, id: number, titulo: string, icone?: string): Workspaces {
  const k = chaveItem(id);
  const i = w.info[k];
  if (!i || (i.doc === titulo && (icone == null || i.icone === icone))) return w;
  return { ...w, info: { ...w.info, [k]: { ...i, doc: titulo, titulo: i.nome || titulo, ...(icone != null ? { icone } : {}) } } };
}

/** Fecha (desliga): os terminais dele param, as janelas ficam guardadas. Desligar o atual leva ao da bancada (que
 *  abre, se estava desligado): sempre há um workspace na tela, e ele está aberto. O da bancada, sendo o atual, não
 *  desliga (não há para onde ir). */
export function fechar(w: Workspaces, chave: string): Workspaces {
  if (chave === GERAL && w.ativo === GERAL) return w;
  const abertos = w.abertos.filter((k) => k !== chave);
  const ativo = w.ativo === chave ? GERAL : w.ativo;
  // usado até agora: desligado, ele entra no topo dos fechados
  const info = w.info[chave] ? { ...w.info, [chave]: { ...w.info[chave], usado: Date.now() } } : w.info;
  return { ...w, info, abertos: abertos.includes(ativo) ? abertos : [...abertos, ativo], ativo };
}

/** Desligado = fora da lista dos abertos (e, portanto, não é o atual). Só desligado se arquiva ou esquece. */
export const desligado = (w: Workspaces, chave: string) => !w.abertos.includes(chave) && w.ativo !== chave;

/** Esquece: some da lista (o do item volta a ser vazio). Só desligado; o da bancada não sai. */
export function esquecer(w: Workspaces, chave: string): Workspaces {
  if (chave === GERAL || !desligado(w, chave)) return w;
  const { [chave]: _e, ...estados } = w.estados;
  const { [chave]: _i, ...info } = w.info;
  return { ...w, estados, info };
}

/** Arquiva: tira das listas; as janelas ficam guardadas. Só desligado; o da bancada não arquiva. */
export function arquivar(w: Workspaces, chave: string, quando = Date.now()): Workspaces {
  if (chave === GERAL || !w.estados[chave] || !desligado(w, chave)) return w;
  return { ...w, info: { ...w.info, [chave]: { ...(w.info[chave] ?? { titulo: chave }), arquivado: quando } } };
}

/** Volta para as listas (fechado; abrir é outra coisa). */
export function desarquivar(w: Workspaces, chave: string): Workspaces {
  const i = w.info[chave];
  if (!i?.arquivado) return w;
  return { ...w, info: { ...w.info, [chave]: { ...i, arquivado: undefined, usado: Date.now() } } };
}

export const arquivado = (w: Workspaces, chave: string) => !!w.info[chave]?.arquivado;

/** Ordem dos fechados: o usado por último primeiro. */
export const porUso = (w: Workspaces) => (a: string, b: string) => (w.info[b]?.usado ?? 0) - (w.info[a]?.usado ?? 0);

/** O nome bate com a busca (sem diferenciar maiúscula nem acento). */
const semAcento = (t: string) => t.normalize("NFD").replace(/[̀-ͯ]/g, "").toLowerCase();
export const casaBusca = (w: Workspaces, chave: string, busca: string) =>
  semAcento(w.info[chave]?.titulo ?? chave).includes(semAcento(busca.trim()));

/** Arquivar sozinho os parados há `dias` (0 = nunca): só os fechados, nunca o da bancada nem o atual. */
export function autoArquivar(w: Workspaces, dias: number): { w: Workspaces; arquivados: string[] } {
  if (!dias || dias <= 0) return { w, arquivados: [] };
  const limite = Date.now() - dias * 86_400_000;
  const quais = Object.keys(w.estados).filter((k) =>
    k !== GERAL && k !== w.ativo && !w.abertos.includes(k) && !w.info[k]?.arquivado && (w.info[k]?.usado ?? 0) < limite);
  let novo = w;
  for (const k of quais) novo = arquivar(novo, k);
  return { w: novo, arquivados: quais.map((k) => w.info[k]?.titulo ?? k) };
}

/** Os agentes de um workspace, para o status (a carinha, a fila): as sessões de terminal e as conversas abertas
 * nele, estas com a sessão `-id` (o núcleo avisa assim). */
export function agentesDe(e: EstadoPainel): { sessao: number; programa?: string }[] {
  const conversas = e.metades.flatMap((m) => m.janelas).map((j) => P.rotaDe(j))
    .flatMap((r) => (r.v === "conversa" ? [{ sessao: -r.id, programa: "conversa" }] : []));
  return [...sessoesDe(e), ...conversas];
}

/** Onde está o terminal (ou a conversa, sessão negativa) desta sessão (qual workspace). */
export function workspaceDaSessao(w: Workspaces, sessao: number): string | undefined {
  return Object.keys(w.estados).find((k) => agentesDe(w.estados[k]).some((t) => t.sessao === sessao));
}

/** A janela é deste agente (terminal da sessão, ou a conversa `-sessao`)? */
export function janelaDoAgente(r: Rota, sessao: number) {
  return sessao < 0 ? r.v === "conversa" && r.id === -sessao : r.v === "terminal" && r.sessao === sessao;
}

/** Vai para o workspace do agente e põe o foco no terminal dele. */
export function irAoAgente(w: Workspaces, sessao: number): Workspaces {
  const k = workspaceDaSessao(w, sessao);
  if (!k) return w;
  const aberto = abrir(w, k);
  const e = aberto.estados[k];
  const mi = e.metades.findIndex((m) => m.janelas.some((j) => janelaDoAgente(P.rotaDe(j), sessao)));
  if (mi < 0) return aberto;
  const j = e.metades[mi].janelas.find((x) => janelaDoAgente(P.rotaDe(x), sessao))!;
  return { ...aberto, estados: { ...aberto.estados, [k]: P.ativar(e, mi, j.id) } };
}

/** Vai à janela que já mostra a rota (no workspace ativo, ou em outro aberto); se não há, abre uma no ativo. */
export function mostrar(w: Workspaces, r: Rota): Workspaces {
  for (const k of [w.ativo, ...w.abertos]) {
    const achada = w.estados[k] && P.janelaCom(w.estados[k], r);
    if (achada) return { ...w, ativo: k, estados: { ...w.estados, [k]: P.ativar(w.estados[k], achada.mi, achada.j.id) } };
  }
  return { ...w, estados: { ...w.estados, [w.ativo]: P.abrirNova(w.estados[w.ativo], r) } };
}

/** Próximo/anterior entre os abertos. */
export function vizinho(w: Workspaces, passo: number): Workspaces {
  const i = w.abertos.indexOf(w.ativo);
  const k = w.abertos[(i + passo + w.abertos.length) % w.abertos.length];
  return { ...w, ativo: k };
}

/** Sessões de terminal de cada workspace (para a barra de status somar a memória). */
export function sessoesDe(e: EstadoPainel): { sessao: number; titulo: string; programa?: string; cwd?: string }[] {
  return e.metades.flatMap((m) => m.janelas).map((j) => ({ r: P.rotaDe(j), j }))
    .filter((x) => x.r.v === "terminal")
    .map((x) => ({ sessao: (x.r as { sessao: number }).sessao, titulo: x.j.titulo ?? "terminal", programa: (x.r as { programa?: string }).programa, cwd: (x.r as { cwd?: string }).cwd }));
}
