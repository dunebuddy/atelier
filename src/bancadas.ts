// Bancadas: cada documento tem a sua (vazia até ser usada), além da fixa do workspace ("Geral", chave "geral"), cuja
// pasta é a raiz do workspace (o agente aberto ali coordena tudo). Terminal aberto numa bancada nasce na pasta dela.
// Uma bancada é o estado do painel de trabalho (metades, janelas, terminais). Fica guardada por workspace: ao reabrir
// o app, as janelas voltam (os terminais voltam parados). As bancadas abertas nesta sessão ficam vivas por trás quando
// se troca de uma para outra.
//
// As chaves de localStorage (`atelier.workspaces:<caminho>`, `atelier.workspaces.autoArquivar`,
// `atelier.workspaces.geral.arquivados`) são CONGELADAS da v0.7.x: mudar perderia as abas e os painéis abertos de cada
// máquina e quebraria o downgrade para a v0.7.5. Por isso o nome "workspaces" nelas é de propósito.
import { EntradaBancadaSync, BancadaRemota } from "./api";
import * as P from "./painel";
import { EstadoPainel } from "./painel";
import { guardar, ler, Rota } from "./ui";

export const GERAL = "geral";
/** Rótulos que a bancada fixa (`GERAL`) já teve por padrão: valem como "sem nome próprio" e nunca vão ao núcleo como
 *  nome customizado (o núcleo recebe `null`). Espelha `SENTINELAS_BANCADA_GERAL` de `core/src/contratos_v1.rs`. */
export const SENTINELAS_BANCADA_GERAL = new Set(["Bancada", "Workspace", "Geral"]);
/** O que a bancada fixa mostra enquanto não tem nome próprio. */
export const ROTULO_PADRAO_BANCADA_GERAL = "Geral";
/** O nome próprio da bancada fixa, ou null se vazio ou igual a um rótulo padrão. */
export const nomeProprioDaGeral = (nome?: string | null): string | null => {
  const n = nome?.trim();
  return n && !SENTINELAS_BANCADA_GERAL.has(n) ? n : null;
};
export const chaveItem = (id: number) => `item:${id}`;
export const itemDa = (chave: string) => (chave.startsWith("item:") ? Number(chave.slice(5)) : null);

export interface InfoBancada {
  /** o nome que aparece: o dado à mão (`nome`) ou, sem ele, o título do documento (`doc`) */
  titulo: string;
  /** nome dado à mão (renomear); vale mais que o título do documento */
  nome?: string;
  /** o título atual do documento (a bancada acompanha quando o documento muda de nome) */
  doc?: string;
  codigo?: string;
  icone?: string;
  /** quando foi aberta pela última vez (para a poda do que fica guardado e o arquivar sozinho) */
  usado?: number;
  /** arquivada em (sai das listas; as janelas ficam guardadas; abrir de novo desarquiva) */
  arquivado?: number;
}

/** O que fica guardado entre uma sessão e outra: as bancadas de documento usadas por último e, em cada janela, os
 *  últimos passos do histórico. Na sessão o histórico vai até 50 passos; guardado, até este tanto. */
const GUARDAR_BANCADAS = 40;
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

export interface Bancadas {
  ativo: string;
  estados: Record<string, EstadoPainel>;
  info: Record<string, InfoBancada>;
  /** vivas nesta sessão (os terminais delas estão rodando); as outras só têm o estado guardado */
  abertos: string[];
}

const chaveGuardada = (workspace: string) => `workspaces:${workspace}`;

export function carregar(workspace: string): Bancadas {
  const g = ler<Omit<Bancadas, "abertos"> | null>(chaveGuardada(workspace), null);
  if (!g?.estados?.[GERAL]) {
    // primeira vez: o painel de antes vira o "Geral"
    const geral = P.restaurar(ler<EstadoPainel | null>("painel", null), ler<Rota>("rota", { v: "inicio" }));
    return { ativo: GERAL, estados: { [GERAL]: geral }, info: { [GERAL]: { titulo: ROTULO_PADRAO_BANCADA_GERAL } }, abertos: [GERAL] };
  }
  const estados: Record<string, EstadoPainel> = {};
  for (const [k, e] of Object.entries(g.estados)) estados[k] = P.restaurar(e, k === GERAL ? { v: "inicio" } : { v: "item", id: itemDa(k) ?? 0 });
  const ativo = estados[g.ativo] ? g.ativo : GERAL;
  // os de antes do "usado" começam a contar agora (senão o arquivar sozinho levaria todos de uma vez)
  for (const [k, i] of Object.entries(g.info ?? {})) if (i && i.usado == null) g.info[k] = { ...i, usado: Date.now() };
  return { ativo, estados, info: { ...g.info, [GERAL]: { ...g.info?.[GERAL], titulo: nomeProprioDaGeral(g.info?.[GERAL]?.nome) ?? ROTULO_PADRAO_BANCADA_GERAL, arquivado: undefined } }, abertos: [ativo] };
}

export function salvar(workspace: string, w: Bancadas) {
  // ficam: a do workspace, as abertas agora, as arquivadas (guardar é o motivo de arquivar) e as de documento usadas por último
  const arquivados = Object.keys(w.estados).filter((k) => w.info[k]?.arquivado);
  const deItem = Object.keys(w.estados).filter((k) => k !== GERAL && !w.abertos.includes(k) && !w.info[k]?.arquivado);
  deItem.sort((a, b) => (w.info[b]?.usado ?? 0) - (w.info[a]?.usado ?? 0));
  const ficam = new Set([GERAL, ...w.abertos, ...arquivados, ...deItem.slice(0, GUARDAR_BANCADAS)]);
  const estados = Object.fromEntries(Object.entries(w.estados).filter(([k]) => ficam.has(k)).map(([k, e]) => [k, podarJanelas(e)]));
  // as abertas agora contam como usadas agora (a lista das fechadas vem da última usada para a mais antiga)
  const agora = Date.now();
  const info = Object.fromEntries(Object.entries(w.info).filter(([k]) => ficam.has(k))
    .map(([k, i]) => [k, w.abertos.includes(k) ? { ...i, usado: agora } : i]));
  guardar(chaveGuardada(workspace), { ativo: w.ativo, estados, info });
}

/** Extrai o resumo sincronizável das bancadas locais para backfill/sync em `atelier.db`. */
export function extrairParaSync(w: Bancadas): EntradaBancadaSync[] {
  const chaves = new Set([...Object.keys(w.estados), ...Object.keys(w.info)]);
  const out: EntradaBancadaSync[] = [];
  for (const chave of chaves) {
    if (chave !== GERAL && itemDa(chave) == null) continue;
    const i = w.info[chave];
    const nomeLimpo = i?.nome?.trim();
    const nome = chave === GERAL ? nomeProprioDaGeral(nomeLimpo) : nomeLimpo || null;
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

/** Mescla a lista vinda de `atelier.db` no estado local de bancadas sem interromper as abertas.
 *  Retorna a mesma referência `w` quando nada mudou (evita re-renders e gravações redundantes no localStorage). */
export function mesclarRemotos(w: Bancadas, remotos: BancadaRemota[], podarAusentes: boolean): Bancadas {
  let estados: Record<string, EstadoPainel> | null = null;
  let info: Record<string, InfoBancada> | null = null;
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
    const nomeFinal = r.chave === GERAL ? nomeProprioDaGeral(nomeRemoto) ?? undefined : nomeRemoto;
    const docFinal = r.doc_titulo ?? atual?.doc;
    const iconeFinal = r.doc_icone ?? atual?.icone;
    const tituloFinal = nomeFinal || docFinal || (r.chave === GERAL ? ROTULO_PADRAO_BANCADA_GERAL : atual?.titulo ?? r.chave);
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
      const prox: InfoBancada = { titulo: tituloFinal };
      if (nomeFinal !== undefined) prox.nome = nomeFinal;
      if (docFinal !== undefined) prox.doc = docFinal;
      if (atual?.codigo !== undefined) prox.codigo = atual.codigo;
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

/** Vai para a bancada (criando a do documento, se ainda não existe: começa com o próprio documento aberto). */
export function abrir(w: Bancadas, chave: string, info?: InfoBancada): Bancadas {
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
function juntarInfo(antes: InfoBancada, novo?: Partial<InfoBancada>): InfoBancada {
  if (!novo) return antes;
  const doc = novo.titulo ?? antes.doc;
  return { ...antes, ...novo, doc, titulo: antes.nome || novo.titulo || antes.titulo };
}

/** Renomeia à mão; nome vazio volta ao título do documento (ou "Geral", na fixa). */
export function renomear(w: Bancadas, chave: string, nome: string): Bancadas {
  const i = w.info[chave];
  if (!i && !w.estados[chave]) return w;
  const n = chave === GERAL ? nomeProprioDaGeral(nome) ?? "" : nome.trim();
  const base = i ?? { titulo: chave };
  const titulo = n || base.doc || (chave === GERAL ? ROTULO_PADRAO_BANCADA_GERAL : base.titulo);
  const { nome: _n, ...resto } = base;
  return { ...w, info: { ...w.info, [chave]: n ? { ...resto, nome: n, titulo } : { ...resto, titulo } } };
}

/** O documento mudou de título (ou de ícone): a bancada dele acompanha. */
export function seguirDocumento(w: Bancadas, id: number, titulo: string, icone?: string, codigo?: string): Bancadas {
  const k = chaveItem(id);
  const i = w.info[k];
  if (!i || (i.doc === titulo && (icone == null || i.icone === icone) && (codigo == null || codigo === i.codigo))) return w;
  return { ...w, info: { ...w.info, [k]: { ...i, doc: titulo, titulo: i.nome || titulo, ...(icone != null ? { icone } : {}), ...(codigo != null ? { codigo } : {}) } } };
}

/** Fecha (desliga): os terminais dela param, as janelas ficam guardadas. Desligar a atual leva à do workspace (que
 *  abre, se estava desligada): sempre há uma bancada na tela, e ela está aberta. A do workspace, sendo a atual, não
 *  desliga (não há para onde ir). */
export function fechar(w: Bancadas, chave: string): Bancadas {
  if (chave === GERAL && w.ativo === GERAL) return w;
  const abertos = w.abertos.filter((k) => k !== chave);
  const ativo = w.ativo === chave ? GERAL : w.ativo;
  // usada até agora: desligada, ela entra no topo das fechadas
  const info = w.info[chave] ? { ...w.info, [chave]: { ...w.info[chave], usado: Date.now() } } : w.info;
  return { ...w, info, abertos: abertos.includes(ativo) ? abertos : [...abertos, ativo], ativo };
}

/** Desligada = fora da lista das abertas (e, portanto, não é a atual). Só desligada se arquiva ou esquece. */
export const desligado = (w: Bancadas, chave: string) => !w.abertos.includes(chave) && w.ativo !== chave;

/** Esquece: some da lista (a do documento volta a ser vazia). Só desligada; a do workspace não sai. */
export function esquecer(w: Bancadas, chave: string): Bancadas {
  if (chave === GERAL || !desligado(w, chave)) return w;
  const { [chave]: _e, ...estados } = w.estados;
  const { [chave]: _i, ...info } = w.info;
  return { ...w, estados, info };
}

/** Arquiva: tira das listas; as janelas ficam guardadas. Só desligada; a do workspace não arquiva. */
export function arquivar(w: Bancadas, chave: string, quando = Date.now()): Bancadas {
  if (chave === GERAL || !w.estados[chave] || !desligado(w, chave)) return w;
  return { ...w, info: { ...w.info, [chave]: { ...(w.info[chave] ?? { titulo: chave }), arquivado: quando } } };
}

/** Volta para as listas (fechada; abrir é outra coisa). */
export function desarquivar(w: Bancadas, chave: string): Bancadas {
  const i = w.info[chave];
  if (!i?.arquivado) return w;
  return { ...w, info: { ...w.info, [chave]: { ...i, arquivado: undefined, usado: Date.now() } } };
}

export const arquivado = (w: Bancadas, chave: string) => !!w.info[chave]?.arquivado;

/** Ordem das fechadas: a usada por último primeiro. */
export const porUso = (w: Bancadas) => (a: string, b: string) => (w.info[b]?.usado ?? 0) - (w.info[a]?.usado ?? 0);

/** O nome bate com a busca (sem diferenciar maiúscula nem acento). */
const semAcento = (t: string) => t.normalize("NFD").replace(/[̀-ͯ]/g, "").toLowerCase();
export const casaBusca = (w: Bancadas, chave: string, busca: string) =>
  semAcento(w.info[chave]?.titulo ?? chave).includes(semAcento(busca.trim()));

/** Arquivar sozinho as paradas há `dias` (0 = nunca): só as fechadas, nunca a do workspace nem a atual. */
export function autoArquivar(w: Bancadas, dias: number): { w: Bancadas; arquivados: string[] } {
  if (!dias || dias <= 0) return { w, arquivados: [] };
  const limite = Date.now() - dias * 86_400_000;
  const quais = Object.keys(w.estados).filter((k) =>
    k !== GERAL && k !== w.ativo && !w.abertos.includes(k) && !w.info[k]?.arquivado && (w.info[k]?.usado ?? 0) < limite);
  let novo = w;
  for (const k of quais) novo = arquivar(novo, k);
  return { w: novo, arquivados: quais.map((k) => w.info[k]?.titulo ?? k) };
}

/** Os agentes de uma bancada, para o status (a carinha, a fila): as sessões de terminal e as conversas abertas
 * nela, estas com a sessão `-id` (o núcleo avisa assim). */
export function agentesDe(e: EstadoPainel): { sessao: number; programa?: string }[] {
  const conversas = e.metades.flatMap((m) => m.janelas).map((j) => P.rotaDe(j))
    .flatMap((r) => (r.v === "conversa" ? [{ sessao: -r.id, programa: "conversa" }] : []));
  return [...sessoesDe(e), ...conversas];
}

/** Onde está o terminal (ou a conversa, sessão negativa) desta sessão (qual bancada). */
export function bancadaDaSessao(w: Bancadas, sessao: number): string | undefined {
  return Object.keys(w.estados).find((k) => agentesDe(w.estados[k]).some((t) => t.sessao === sessao));
}

/** A janela é deste agente (terminal da sessão, ou a conversa `-sessao`)? */
export function janelaDoAgente(r: Rota, sessao: number) {
  return sessao < 0 ? r.v === "conversa" && r.id === -sessao : r.v === "terminal" && r.sessao === sessao;
}

/** Vai para a bancada do agente e põe o foco no terminal dele. */
export function irAoAgente(w: Bancadas, sessao: number): Bancadas {
  const k = bancadaDaSessao(w, sessao);
  if (!k) return w;
  const aberto = abrir(w, k);
  const e = aberto.estados[k];
  const mi = e.metades.findIndex((m) => m.janelas.some((j) => janelaDoAgente(P.rotaDe(j), sessao)));
  if (mi < 0) return aberto;
  const j = e.metades[mi].janelas.find((x) => janelaDoAgente(P.rotaDe(x), sessao))!;
  return { ...aberto, estados: { ...aberto.estados, [k]: P.ativar(e, mi, j.id) } };
}

/** Vai à janela que já mostra a rota (na bancada ativa, ou em outra aberta); se não há, abre uma na ativa. */
export function mostrar(w: Bancadas, r: Rota): Bancadas {
  for (const k of [w.ativo, ...w.abertos]) {
    const achada = w.estados[k] && P.janelaCom(w.estados[k], r);
    if (achada) return { ...w, ativo: k, estados: { ...w.estados, [k]: P.ativar(w.estados[k], achada.mi, achada.j.id) } };
  }
  return { ...w, estados: { ...w.estados, [w.ativo]: P.abrirNova(w.estados[w.ativo], r) } };
}

/** Próxima/anterior entre as abertas. */
export function vizinho(w: Bancadas, passo: number): Bancadas {
  const i = w.abertos.indexOf(w.ativo);
  const k = w.abertos[(i + passo + w.abertos.length) % w.abertos.length];
  return { ...w, ativo: k };
}

/** Sessões de terminal de cada bancada (para a barra de status somar a memória). */
export function sessoesDe(e: EstadoPainel): { sessao: number; titulo: string; programa?: string; cwd?: string }[] {
  return e.metades.flatMap((m) => m.janelas).map((j) => ({ r: P.rotaDe(j), j }))
    .filter((x) => x.r.v === "terminal")
    .map((x) => ({ sessao: (x.r as { sessao: number }).sessao, titulo: x.j.titulo ?? "terminal", programa: (x.r as { programa?: string }).programa, cwd: (x.r as { cwd?: string }).cwd }));
}

type TipoAbaTela = "documento" | "conversa" | "terminal" | "visao" | "mapa" | "arquivo" | "outro";

export interface AbaAbertaTela {
  tipo: TipoAbaTela;
  titulo: string;
  ref_id: string;
  ativa: boolean;
  arquivo_caminho?: string;
  arquivo_legivel?: boolean;
  /** Caminho real no disco (enviado só ao núcleo em `/api/tela`; nunca sai no fio para o Companion). */
  arquivo_real?: string;
}

export interface MesaAbertaTela {
  chave: string;
  titulo: string;
  doc_codigo: string | null;
  ativa: boolean;
  abas: AbaAbertaTela[];
}

function referenciaDaAba(rota: Rota, id: string): [TipoAbaTela, string] {
  switch (rota.v) {
    case "item": return ["documento", chaveItem(rota.id)];
    case "conversa": return ["conversa", String(rota.id)];
    case "terminal": return ["terminal", String(rota.sessao)];
    case "visao": return ["visao", String(rota.id)];
    case "consulta": return ["visao", id];
    case "arquivos":
    case "pastas": return ["arquivo", id];
    default: return ["outro", id];
  }
}

function exibirCaminhoAba(raiz: string, arquivo: string): string {
  const arqNorm = arquivo.trim().replaceAll("\\", "/");
  const raizNorm = raiz.trim().replaceAll("\\", "/").replace(/\/+$/, "");
  if (raizNorm && arqNorm.length > raizNorm.length + 1) {
    const pref = `${raizNorm}/`;
    if (arqNorm.toLowerCase().startsWith(pref.toLowerCase())) {
      const rel = arqNorm.slice(pref.length).replace(/^\/+/, "");
      if (rel) return rel;
    }
  }
  return arqNorm.split("/").filter(Boolean).pop() ?? arqNorm;
}

export function fotografarAbertas(w: Bancadas): MesaAbertaTela[] {
  return w.abertos.flatMap((chave) => {
    const e = w.estados[chave];
    if (!e) return [];
    const emFoco = P.janelaAtiva(e)?.id;
    return [{
      chave,
      titulo: w.info[chave]?.titulo ?? chave,
      doc_codigo: w.info[chave]?.codigo ?? null,
      ativa: chave === w.ativo,
      abas: e.metades.flatMap((m) => m.janelas.map((j) => {
        const rota = P.rotaDe(j);
        const [tipo, ref_id] = referenciaDaAba(rota, j.id);
        const titulo = rota.v === "cofre" ? "Cofre" : j.titulo ?? tipo;
        const aba: AbaAbertaTela = { tipo, ref_id, titulo, ativa: j.id === emFoco };
        if (rota.v === "arquivos") {
          const arquivoReal = rota.arquivo?.trim();
          if (arquivoReal) {
            aba.arquivo_caminho = exibirCaminhoAba(rota.raiz, arquivoReal);
            aba.arquivo_legivel = true;
            aba.arquivo_real = arquivoReal;
          } else {
            aba.arquivo_legivel = false;
          }
        } else if (rota.v === "pastas") {
          aba.arquivo_legivel = false;
        }
        return aba;
      })),
    }];
  });
}
