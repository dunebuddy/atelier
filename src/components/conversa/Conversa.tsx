// A conversa com os agentes (Claude Code, Codex, Antigravity) pelo ACP. Mora numa aba do painel, na bancada do
// documento. Três colunas, pensadas para metade da tela: conversas da árvore à esquerda (escondível), o papo no
// meio (da borda esquerda à direita) e, com espaço, tarefas e arquivos mudados à direita. O núcleo (core/src/conversa)
// é dono do processo do agente e dos eventos; a tela só desenha e manda pedidos pelo WebSocket.
import { createPortal } from "react-dom";
import { createContext, Fragment, lazy, memo, Suspense, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle, Hand, Archive, Bookmark, Columns2, ExternalLink, ArrowDown, ArrowDownToLine, ArrowRight, Folder, FolderOpen, Hash, Bot, Brain, Check, ChevronDown, ChevronRight, Circle, Clock, Copy, Download, FileDiff, FileText, GitBranch,
  Globe, Hammer, History, Hourglass, Image as IconeImagem, KeyRound, ListChecks, Loader2, Lock, Maximize2, MessageSquare, MessageSquarePlus, MessagesSquare, MonitorCog, MoreHorizontal, PanelLeftClose, PanelLeftOpen,
  PanelRight, PanelRightDashed, Paperclip, AtSign, Slash, Package, Power, Puzzle, Plug, Pencil, Reply, RotateCw, Search, Send, ShieldCheck, Sparkles, Square, SquareTerminal, Timer, Trash2, Undo2, Wrench,
  X, Zap, Waypoints, MessageSquareDot } from "lucide-react";
import {
  api, BASE, formatarBytes, urlDaMiniatura, urlDoArquivo,
  type AcaoConversaRemota, type AnaliseAposentarConversa, type ConversaMetaBastao, type EstadoRedeUi, type EventoRedeTela, type OpcoesAposentarConversa, type PreChecagemAssumirUi,
} from "../../api";
import {
  assinarEstadoRede,
  obterEstadoRede,
  obterSnapshotEstadoRede,
} from "../../redeEstadoCompartilhado";
import { Popover, usePopover } from "../Popover";
import { verImagem, type ImagemVista } from "../VerImagem";
import { AposentarConversa } from "../AposentarConversa";
import { CartaoSugestaoAssunto, DivisorAssunto } from "./Assunto";
import { FaixaBastaoRemoto } from "./FaixaBastaoRemoto";
import { McpLogin, type EvMcpLogin } from "./McpLogin";
import { Formulario, Pergunta, PerguntaRecolhida } from "./Formulario";
import { Copiar } from "./componentes/Copiar";
import { WORKSPACE_DA_JANELA } from "../../janela";
import { useVisivel, VisivelContext } from "../../visivel";
import { lerEstadoHibernado, salvarEstadoHibernado, type EstadoAtividade } from "./cacheConversa";
import { cronometro } from "../../telemetria";
import { Lateral, useGuardada, type SecaoLateral } from "./Lateral";
import { conversaVista, notificar } from "../../notificacoes";
import { abrir, avisar, falhou, ler, lerBase64, quando } from "../../ui";
import { confirmar } from "../../dialogo";
import { BotaoDitado, encaixarDitado, useCampoDitado } from "../Ditado";
import { Marca } from "../Marca";
import { Colado, colarEspecial } from "../../colar";
import { ehTextoGrande, extensaoDoTexto, formatarLinhas, formatarTamanho, TAMANHO_MAXIMO_COLADO, type ExtensaoColada } from "../../colarTexto";
import { useSoltarArquivos } from "../../soltar";
import { bate, combinacao } from "../../atalhos";
import { AGENTES, IDS, nomeDo, Pontinhos, Selo, Trabalhando, type AgenteId } from "./agentes";
import { calcularDiffCompleto, consolidarEdicoes, contarLinhasDiff, type DiffConsolidado } from "./diff";
import {
  aplicarPaginaAnterior,
  calcularRecorteJanela,
  expandirAposPrepend,
  expandirJanela,
  expandirParaIncluirSeq,
  janelaInicial,
  localParaSeq,
  seqParaLocal,
  totalOcultosComServidor,
  type EstadoJanelaEventos,
} from "./janelaEventos";
import { Stat, VistaDiff } from "./VistaDiff";
import { hora, nomeDoDia } from "./hora";
import { abrirChamada, IdDaConversa } from "./daConversa";
import { abrirArquivo, Markdown } from "./Markdown";
import { ativa, contaDaEquipe, Equipe, Esperas, FaixaEquipe, Retorno, type Espera, type Relato, type Trabalho } from "./Trabalhos";
import { correspondeAoTrabalho, trabalhosDaTarefa } from "./tarefas";
import { cicloDe, separar } from "./ciclo";
import { GrupoRecolhido } from "./GrupoRecolhido";
import { Indicador, Pendente, PendenciasDaConversa, resumoDe, usePendencias, type Pendencia } from "./Pendencias";
import { desmarcarNaoLida, ehNaoLida, estadoDaSessao, marcarNaoLida, marcarPendencias } from "../../agentes";
import { SeletorModelo, SeletorOpcao, type EstadoOpcoes, type OpcaoModo } from "./Seletores";
import { CartaoChamado, type Chamado, Publicada, SemMensagem, calado } from "../chat/CartaoChamado";
import { tampaoAposPergunta, tevePerguntaAntes } from "./tampaoAposPergunta";
import { ehExecutarDoAtelier, resumoDoExecutar } from "./resumoExecutar";
import { CartaoAjuda } from "../chat/CartaoAjuda";
import { normalizarOpcoesPergunta } from "./normalizarPergunta";
import { irAoCanal, useAgenteDaConversa } from "../chat/estado";
import { Ficha } from "../chat/Ficha";
import { Papel } from "../chat/Papel";
import { TextoDoChat } from "../chat/TextoDoChat";
import "./conversa.css";
import { menuDe } from "../../menuContexto";
import {
  guardarReferencias, juntarReferencia, lerReferenciasGuardadas, OrigemMensagemContext, primeiraLinha,
  ReferenciaContext, rotuloAutorReferencia, selecaoDentroDe, tituloReferencia, type Referencia,
} from "./referencias";

// o desenhista do `mostrar`: só carrega quando aparece um
const Programa = lazy(() => import("./componentes/Programa"));
const WS = BASE.replace(/^http/, "ws");

// ---------- o que vem do núcleo ----------

/** `incerto`: mudou por um comando (ou o agente não disse o que havia antes): mostra, mas não desfaz. */
interface Mudanca { caminho: string; antes?: string | null; depois: string; incerto?: boolean }
/** `arquivo`: o caminho inteiro; `caminho`: como o agente escreveu; `atual`: conteúdo atual no disco (na última edição). */
type MudancaDaTarefa = Mudanca & { arquivo: string; atual?: string | null };

export interface Ev {
  tipo: "usuario" | "texto" | "pensamento" | "ferramenta" | "troca" | "componente" | "pergunta" | "permissao" | "aviso" | "imagem" | "formulario" | "mcp_login" | "retorno" | "chamado" | "assunto" | "sugestao_assunto";
  hora?: string;
  agente?: string;
  texto?: string;
  fim?: string;
  /** divisor de assunto (#72): marcação de desfeito */
  desfeito?: boolean;
  /** sugestão de assunto (#72): motivo opcional e estado ("aberta" | "aceita" | "recusada") */
  motivo?: string;
  estado?: string;
  /** no último evento do turno: a hora em que ele acabou */
  acabou?: string;
  /** a mensagem foi empurrada (Ctrl+Enter, "enviar agora") e interrompeu o agente: quantas da fila ela junta */
  empurrada?: number;
  anexos?: { nome?: string; tipo?: string; caminho?: string; tamanho?: number; linhas?: number }[];
  /** referências citadas pelo usuário ao responder mensagens, trechos ou imagens (#81) */
  referencias?: Referencia[];
  // ferramenta
  id?: string; titulo?: string; kind?: string; status?: string; nome?: string; entrada?: string; saida?: string;
  /** o texto era maior do que o que o evento guarda: o núcleo tem o inteiro */
  entrada_arquivo?: string; saida_arquivo?: string;
  diffs?: Mudanca[]; locais?: string[];
  /** a ferramenta lança um subagente (o núcleo junta o jeito de cada agente nisto) */
  sub?: Sub;
  /** passo de dentro de um subagente: o id da ferramenta que o lançou */
  pai?: string;
  /** imagens que a ferramenta trouxe (caminhos na pasta da conversa); `caminho`: o evento "imagem" */
  imagens?: string[]; caminho?: string;
  /** arquivos (caminho como veio do agente) cujas mudanças o Paulo desfez */
  desfeitos?: string[];
  /** ferramenta de bastidor (a espera do Codex pelos subagentes, o "Complete subagent"): não aparece */
  oculta?: boolean;
  /** o agente começou a falar fora de um turno: abre um bloco novo */
  novo_bloco?: boolean;
  // troca
  de?: string; para?: string;
  // componente / pergunta / permissão
  /** pergunta feita num canal do chat: responde-se lá (`mensagem`: a do canal) */
  canal?: number;
  cid?: number; spec?: Record<string, unknown>; resposta?: unknown; usado?: boolean;
  /** o que o Paulo respondeu no componente (`mostrar`) */
  valores?: unknown;
  /** formulário do agente (elicitation) */
  modo?: string; mensagem?: string; esquema?: unknown; url?: string;
  /** você tirou da contagem sem responder */
  ignorada?: boolean;
  /** a pergunta que o agente recolheu porque a mensagem do Paulo a respondeu ou a superou */
  dispensada?: boolean;
  dispensada_motivo?: string;
  /** pedido para sair do modo Planejar: o plano que o agente fez */
  plano?: string;
  opcoes?: { id: string; nome: string; tipo: string }[];
  /** permissão: o comando que ele quer rodar, quando é um */
  comando?: string | null;
  nivel?: string;
  /** aviso de erro: o texto técnico, recolhido, e se ele oferece "Reiniciar sessão", guardar bancos do Codex ou entrar */
  detalhes?: string | null; reiniciar?: boolean; reparar_codex?: boolean; codex_npm?: boolean; precisa_login?: boolean; agente_login?: string;
  /** o relato de tarefas que o orquestrador passou a outros modelos */
  tarefas?: Relato[];
}

interface Sub {
  nome?: string; tipo?: string; pedido?: string; estado: "rodando" | "feito" | "erro" | "parado";
  resultado?: string; ms?: number; tokens?: number; passos?: number;
}

interface Tarefa { texto: string; estado: "pendente" | "fazendo" | "feito" | "cancelado"; /** quem faz, quando o orquestrador passou a outro */ quem?: { agente: string; modelo: string };
  /** quantas vezes a equipe já rodou este item (o mesmo título pedido de novo): só aparece com mais de uma */ execucoes?: number;
  /** o que acontece com o item agora (calculado na tela): só "trabalhando" pisca */ sit?: { como: "trabalhando" | "aguardando" | "fila"; motivo?: string } }
interface Estado extends EstadoOpcoes {
  uso?: { usado: number; total: number; custo?: { amount: number; currency: string } | null };
  /** `inicio` e `inicio_em`: onde começa o ciclo desta lista no fio, e quando (ciclo.ts) */
  plano?: { agente: string; itens: Tarefa[]; inicio?: number | null; inicio_em?: string | null; evento?: number | null; desde?: string | null };
  /** as listas de tarefas que já terminaram, a mais nova no fim; `evento`: a mensagem que deu origem */
  tarefas_antes?: { agente: string; itens: Tarefa[]; desde?: string; ate?: string; evento?: number | null }[];
  /** origem: de onde vem o comando (o ícone ao lado dele na lista do "/") */
  comandos?: { nome: string; descricao?: string; dica?: string; origem?: "agente" | "skill" | "plugin" | "mcp" | "atelier" }[];
  importada?: { agente: string; sessao: string };
  /** modo Planejar ligado: o agente planeja e espera você aprovar */
  planejar?: boolean;
  /** modo Orquestrar ligado: o agente divide o trabalho entre outros modelos */
  orquestrar?: boolean;
  /** o que a conversa aguarda de fora ou timers agendados */
  esperas?: Espera[];
  /** assunto ativo atual (#72), mantido no resumo mesmo com paginação baseSeq > 0 */
  assunto_atual?: { indice?: number; nome: string; inicio_seq?: number; fim_seq?: number; divisor_seq?: number | null } | null;
}
interface InfoConversa extends ConversaMetaBastao { id: number; item_id: number | null; pai_id?: number | null; titulo: string; agente: AgenteId; cwd: string | null; yolo: boolean; arquivada: boolean }
interface ExecucaoDiretaOrq { ativo: boolean; chamadas: number; segundos: number; edicao: boolean }
interface Meta { execucao_direta_orq?: ExecucaoDiretaOrq | null; conversa: InfoConversa; estado: Estado; trabalhando: boolean; iniciando: boolean; fila: NaFila[]; sugestao?: string | null; equipe?: Trabalho[]; pendencias?: Pendencia[]; assunto_atual?: Estado["assunto_atual"] }

const MOTIVO_SO_LOCAL = "Disponível apenas localmente — clique em Assumir aqui primeiro";
const MOTIVO_ALLOW_ALWAYS_REMOTO = "Permitir sempre é bloqueado via controle remoto — clique em Assumir aqui primeiro";

function gerarRequestUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (c) => {
    const r = (Math.random() * 16) | 0;
    return (c === "x" ? r : (r & 0x3) | 0x8).toString(16);
  });
}

async function sha256Hex(texto: string): Promise<string> {
  try {
    if (typeof crypto !== "undefined" && crypto.subtle) {
      const data = new TextEncoder().encode(texto);
      const buf = await crypto.subtle.digest("SHA-256", data);
      return [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");
    }
  } catch { /* fallback abaixo */ }
  return "";
}

function ehOpcaoAllowAlways(o: { id: string; tipo: string }): boolean {
  return o.tipo === "allow_always" || /\b(always|sempre|bypass)\b/i.test(o.id);
}

const SEM_PENDENCIAS: Pendencia[] = [];
/** Uma mensagem que espera a vez. `oculto`: é do atelier, não de quem escreve. */
interface NaFila { id: number; texto: string; anexos?: Anexo[]; referencias?: Referencia[]; oculto?: boolean; /** relatos da equipe: não aparecem na fila */ retorno?: unknown }
/** O que a conversa avisa fora do fio: o fim de um turno, ou a mensagem que saiu da fila para edição. */
interface AvisoWs { op: string; motivo?: string; /** o turno era de um chamado do chat */ chamado?: boolean; quem?: string; mensagem?: NaFila }

interface Resumo extends InfoConversa {
  atualizada_em: string; mensagens: number; trabalhando?: boolean; pendencias?: number;
  documento: { id: number | null; codigo: string | null; titulo: string | null };
}

export interface SituacaoAgente {
  id: AgenteId; nome: string; instalado: boolean; pronto: boolean; falta: string | null; preparavel: boolean;
  /** ação recomendada: pronto, preparar (baixar adaptador), instalar (CLI) ou login (entrar na conta) */
  acao?: "pronto" | "preparar" | "instalar" | "login";
  instalavel?: boolean;
  precisa_login?: boolean;
  comando_login?: string | null;
  /** o atelier baixa um adaptador para este agente (os outros falam ACP direto) */
  adaptador?: boolean; versao?: string | null; esperada?: string | null; desatualizado?: boolean;
}

export function abrirLoginAgente(agente: string, cwd?: string | null) {
  window.dispatchEvent(new CustomEvent("atelier:terminal", {
    detail: { cwd: cwd ?? undefined, programa: agente, titulo: `Entrar · ${nomeDo(agente)}`, login: true },
  }));
}

export function seloSituacaoAgente(s?: SituacaoAgente): { texto: string; classe: "ok" | "falta" } | null {
  if (!s) return null;
  const acao = s.acao ?? (s.pronto ? "pronto" : !s.instalado ? "instalar" : "preparar");
  if (acao === "pronto") return { texto: "pronto", classe: "ok" };
  if (acao === "instalar") return { texto: "precisa instalar", classe: "falta" };
  if (acao === "login") return { texto: "precisa entrar", classe: "falta" };
  return { texto: "baixar adaptador", classe: "falta" };
}

class ErroApi extends Error {
  detalhes?: string | null;
  reparar_codex?: boolean;
  codex_npm?: boolean;
  constructor(d: { erro?: string; detalhes?: string | null; reparar_codex?: boolean; codex_npm?: boolean }, status: number) {
    super(d.erro ?? `erro ${status}`);
    this.detalhes = d.detalhes ?? null;
    this.reparar_codex = !!d.reparar_codex;
    this.codex_npm = !!d.codex_npm;
  }
}

interface ErroExplicado {
  texto: string;
  detalhes?: string | null;
  reparar_codex?: boolean;
  codex_npm?: boolean;
}

async function req<T>(metodo: string, caminho: string, corpo?: unknown): Promise<T> {
  const r = await fetch(BASE + caminho, {
    method: metodo,
    headers: corpo !== undefined ? { "Content-Type": "application/json" } : undefined,
    body: corpo !== undefined ? JSON.stringify(corpo) : undefined,
  });
  const d = await r.json().catch(() => ({}));
  if (!r.ok) throw new ErroApi(d, r.status);
  return d as T;
}

async function reqStreamAgente(caminho: string, aoProgresso?: (msg: string) => void): Promise<SituacaoAgente[]> {
  const r = await fetch(`${BASE}${caminho}?stream=1`, { method: "POST" });
  if (!r.ok) {
    const d = await r.json().catch(() => ({}));
    throw new ErroApi(d, r.status);
  }
  if (!r.body) {
    return await apiConversa.agentes();
  }
  const reader = r.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  let situacao: SituacaoAgente[] | null = null;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += dec.decode(value, { stream: true });
    let idx: number;
    while ((idx = buf.indexOf("\n")) >= 0) {
      const linha = buf.slice(0, idx).trim();
      buf = buf.slice(idx + 1);
      if (!linha) continue;
      let ev: { etapa?: string; ok?: boolean; erro?: string; situacao?: SituacaoAgente[] };
      try { ev = JSON.parse(linha); } catch { continue; }
      if (ev.etapa) aoProgresso?.(ev.etapa);
      if (ev.ok === false) throw new Error(ev.erro ?? "Não foi possível concluir a operação.");
      if (ev.ok === true && ev.situacao) situacao = ev.situacao;
    }
  }
  if (buf.trim()) {
    try {
      const ev = JSON.parse(buf.trim()) as { ok?: boolean; erro?: string; situacao?: SituacaoAgente[] };
      if (ev.ok === false) throw new Error(ev.erro ?? "Não foi possível concluir a operação.");
      if (ev.ok === true && ev.situacao) situacao = ev.situacao;
    } catch (e) {
      if (e instanceof Error && !(e instanceof SyntaxError)) throw e;
    }
  }
  return situacao ?? await apiConversa.agentes();
}

export const apiConversa = {
  listar: (item: number | null, arvore = true, arquivadas = false) => req<Resumo[]>("GET", `/conversas?${item != null ? `item=${item}&` : ""}arvore=${arvore ? 1 : 0}${arquivadas ? "&arquivadas=1" : ""}`),
  criar: (item_id: number | null, agente: string) => req<{ id: number }>("POST", "/conversas", { item_id, agente }),
  mudar: (id: number, d: Partial<{ titulo: string; arquivada: boolean; yolo: boolean; item_id: number | null }>) => req("PATCH", `/conversas/${id}`, d),
  /** tira o agente da memória agora, mesmo trabalhando (a conversa fica) */
  encerrar: (id: number) => req("POST", `/conversas/${id}/encerrar`),
  /** avisa o núcleo que o usuário fechou explicitamente a aba desta conversa */
  abaFechada: (id: number) => fetch(`${BASE}/conversas/${id}/aba-fechada`, { method: "POST", keepalive: true }).catch(() => {}),
  apagar: (id: number) => req("DELETE", `/conversas/${id}`),
  /** para uma tarefa da equipe, ou responde o pedido de permissão dela */
  mudancas: (id: number, tarefa: number) => req<MudancaDaTarefa[]>("GET", `/conversas/${id}/tarefas/${tarefa}`),
  tarefa: (id: number, tarefa: number, d: { acao: "parar" | "reiniciar" | "entregar" } | { acao: "desfazer"; caminho: string } | { acao: "permitir"; evento: number; opcao: string }) => req("POST", `/conversas/${id}/tarefas/${tarefa}`, d),
  markdown: (id: number) => req<{ titulo: string; markdown: string }>("GET", `/conversas/${id}/markdown`),
  agentes: () => req<SituacaoAgente[]>("GET", "/conversas/agentes"),
  preparar: (id: string) => req<SituacaoAgente[]>("POST", `/conversas/agentes/${id}/preparar`),
  prepararStream: (id: string, aoProgresso?: (msg: string) => void) => reqStreamAgente(`/conversas/agentes/${id}/preparar`, aoProgresso),
  instalar: (id: string) => req<SituacaoAgente[]>("POST", `/conversas/agentes/${id}/instalar`),
  instalarStream: (id: string, aoProgresso?: (msg: string) => void) => reqStreamAgente(`/conversas/agentes/${id}/instalar`, aoProgresso),
  guardarBancosCodex: () => req<{ movidos: number; pasta: string | null; arquivos: string[]; mensagem: string; codex_npm: boolean }>("POST", "/conversas/codex/guardar-bancos"),
  importaveis: (agente: string) => req<{ sessao: string; titulo: string | null; cwd: string; atualizada: string; importada: boolean }[]>("GET", `/conversas/importaveis?agente=${agente}`),
  importar: (d: { agente: string; sessao: string; cwd: string; titulo: string; item_id: number | null }) => req<{ id: number }>("POST", "/conversas/importar", d),
  anexarTexto: async (id: number, texto: string, ext: ExtensaoColada) => {
    const r = await fetch(`${BASE}/conversas/${id}/anexo?ext=${encodeURIComponent(ext)}`, {
      method: "POST",
      headers: { "Content-Type": "text/plain; charset=utf-8" },
      body: texto,
    });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(d.erro ?? `erro ${r.status}`);
    return d as { nome: string; caminho: string; tamanho: number; linhas: number };
  },
};

/** A primeira mensagem de uma conversa que acabou de nascer (`/nova texto`): sai quando ela conectar. */
const primeiras = new Map<number, string>();

/** Abre uma conversa nova do documento `item` (com o agente escolhido por último, ou `agente`), já com a `primeira`
 *  mensagem, se houver. */
export async function novaConversa(item: number | null, agente: string, nova = true, primeira = "") {
  try {
    const { id } = await apiConversa.criar(item, agente);
    if (primeira) primeiras.set(id, primeira);
    abrir({ v: "conversa", id }, nova);
    return id;
  } catch (e) {
    falhou(e);
  }
}

/** Abre a conversa mais recente da bancada; só cria uma nova se ela ainda não tem nenhuma (inclusive as
 *  sincronizadas de outro PC). */
export async function abrirConversaDaBancada(item: number | null, agente: string) {
  try {
    const lista = (await apiConversa.listar(item, false)).filter((c) => !c.arquivada && !c.aposentada_em);
    if (lista.length > 0) { abrir({ v: "conversa", id: lista[0].id }, true); return lista[0].id; }
    return await novaConversa(item, agente);
  } catch (e) {
    falhou(e);
  }
}

// ---------- ligação ao vivo ----------

/** Intervalo mínimo entre flushes de streaming (`ev`) com a conversa visível (~15 fps de texto). */
const FLUSH_STREAM_VISIVEL_MS = 64;
/** Intervalo de flush de streaming (`ev`) com a conversa oculta ou o app minimizado. */
const FLUSH_STREAM_OCULTO_MS = 1000;

/** Eventos que precisam aparecer na hora, sem esperar o próximo lote de streaming. */
function eventoCritico(ev: Ev | undefined): boolean {
  if (!ev) return false;
  switch (ev.tipo) {
    case "usuario":
    case "pergunta":
    case "permissao":
    case "formulario":
    case "mcp_login":
    case "aviso":
    case "troca":
    case "chamado":
    case "assunto":
    case "sugestao_assunto":
      return true;
    default:
      return false;
  }
}

interface DeltaVivo {
  texto: string;
  fim?: string;
}

/**
 * Canal reativo leve para chunks `op: "anexa"` em eventos de texto/pensamento já existentes.
 * Evita clonar o array `eventos` e re-executar todos os `useMemo` O(N) da conversa a cada delta de streaming;
 * ao final do turno (ou ao chegar um evento estrutural novo), o texto acumulado é consolidado no array `eventos`.
 */
class StreamTextoStore {
  private mapa = new Map<number, DeltaVivo>();
  private ouvintes = new Map<number, Set<() => void>>();
  private aoCrescer = new Set<() => void>();

  obter(i: number): DeltaVivo | undefined {
    return this.mapa.get(i);
  }

  tem(): boolean {
    return this.mapa.size > 0;
  }

  anexar(i: number, trecho: string, fim?: string) {
    const ant = this.mapa.get(i);
    this.mapa.set(i, {
      texto: (ant?.texto ?? "") + trecho,
      fim: fim ?? ant?.fim,
    });
    this.ouvintes.get(i)?.forEach((f) => f());
    this.aoCrescer.forEach((f) => f());
  }

  consumirTodos(): Map<number, DeltaVivo> {
    if (this.mapa.size === 0) return new Map();
    const copia = this.mapa;
    this.mapa = new Map();
    for (const i of copia.keys()) this.ouvintes.get(i)?.forEach((f) => f());
    return copia;
  }

  limpar() {
    if (this.mapa.size === 0) return;
    const ids = [...this.mapa.keys()];
    this.mapa.clear();
    for (const i of ids) this.ouvintes.get(i)?.forEach((f) => f());
  }

  assinar(i: number, cb: () => void): () => void {
    let s = this.ouvintes.get(i);
    if (!s) {
      s = new Set();
      this.ouvintes.set(i, s);
    }
    s.add(cb);
    return () => {
      s!.delete(cb);
      if (s!.size === 0) this.ouvintes.delete(i);
    };
  }

  assinarCrescimento(cb: () => void): () => void {
    this.aoCrescer.add(cb);
    return () => {
      this.aoCrescer.delete(cb);
    };
  }
}

const StreamTextoContext = createContext<StreamTextoStore | null>(null);

function useDeltaTexto(i: number): DeltaVivo | undefined {
  const stream = useContext(StreamTextoContext);
  const [, setTick] = useState(0);
  useEffect(() => (stream ? stream.assinar(i, () => setTick((n) => n + 1)) : undefined), [stream, i]);
  return stream?.obter(i);
}

function useConversa(id: number, visivel: boolean, reconectarSeq = 0) {
  const [meta, setMeta] = useState<Meta | null>(null);
  useEffect(() => { setMeta((m) => m && m.conversa.id !== id ? { ...m, execucao_direta_orq: null } : m); }, [id]);
  const metaRef = useRef<Meta | null>(null);
  metaRef.current = meta;
  const turnoRemotoConfirmadoRef = useRef(0);
  const [eventos, setEventos] = useState<Ev[]>([]);
  const eventosAtualRef = useRef<Ev[]>([]);
  eventosAtualRef.current = eventos;
  const [baseSeq, setBaseSeq] = useState(0);
  const baseSeqRef = useRef(0);
  baseSeqRef.current = baseSeq;
  const [temMaisServidor, setTemMaisServidor] = useState(false);
  const temMaisServidorRef = useRef(false);
  temMaisServidorRef.current = temMaisServidor;
  const [totalEventosServidor, setTotalEventosServidor] = useState(0);
  const [carregandoAnteriores, setCarregandoAnteriores] = useState(false);
  const carregandoAnterioresRef = useRef(false);
  const geracaoFotoRef = useRef(0);
  const streamStore = useMemo(() => new StreamTextoStore(), [id]);
  const [conectado, setConectado] = useState(false);
  const [apagada, setApagada] = useState(false);
  const [erroAbertura, setErroAbertura] = useState<string | null>(null);
  const ws = useRef<WebSocket | null>(null);
  const ouvintes = useRef(new Set<(d: AvisoWs) => void>());
  const eventosLenRef = useRef(0);
  const aVista = useRef(visivel);
  aVista.current = visivel;

  // O último ev substitui o valor e os deltas anteriores. Os trechos seguintes se juntam no flush.
  // Chave do mapa e do `streamStore` é SEMPRE o `seq` absoluto no servidor (invariante imune a prepend).
  const pendentesRef = useRef(new Map<number, { ev?: Ev; trechos: string[]; fim?: string }>());
  const timerFlushRef = useRef<number | null>(null);
  const rafFlushRef = useRef<number | null>(null);
  const ultimoFlushRef = useRef(0);

  const cancelarFlush = useCallback(() => {
    if (timerFlushRef.current != null) {
      clearTimeout(timerFlushRef.current);
      timerFlushRef.current = null;
    }
    if (rafFlushRef.current != null) {
      cancelAnimationFrame(rafFlushRef.current);
      rafFlushRef.current = null;
    }
  }, []);

  const flushEventos = useCallback((forcarConsolidar = false) => {
    cancelarFlush();
    const lote = pendentesRef.current;
    if (lote.size === 0 && (!forcarConsolidar || !streamStore.tem())) return;
    pendentesRef.current = new Map();
    ultimoFlushRef.current = performance.now();

    // Caminho rápido: lote contém apenas deltas de texto (`op: "anexa"`) em eventos existentes de texto/pensamento.
    // Atualiza apenas o componente assinante via `streamStore` (indexado por `seq` absoluto), sem recriar `eventos`.
    if (!forcarConsolidar && lote.size > 0) {
      const atual = eventosAtualRef.current;
      const baseAtual = baseSeqRef.current;
      let somenteAnexaTexto = true;
      for (const [seq, item] of lote) {
        if (item.ev !== undefined) {
          somenteAnexaTexto = false;
          break;
        }
        const existente = atual[seqParaLocal(seq, baseAtual)];
        if (!existente || (existente.tipo !== "texto" && existente.tipo !== "pensamento")) {
          somenteAnexaTexto = false;
          break;
        }
      }
      if (somenteAnexaTexto) {
        for (const [seq, item] of lote) {
          if (item.trechos.length > 0 || item.fim !== undefined) {
            streamStore.anexar(seq, item.trechos.join(""), item.fim);
          }
        }
        return;
      }
    }

    const vivos = streamStore.consumirTodos();
    const baseAtual = baseSeqRef.current;
    const n = eventosAtualRef.current.slice();
    for (const [seq, delta] of vivos) {
      const idx = seqParaLocal(seq, baseAtual);
      if (idx < 0 || idx >= n.length) continue;
      if (lote.get(seq)?.ev) continue;
      const base = n[idx];
      if (!base) continue;
      n[idx] = { ...base, texto: (base.texto ?? "") + delta.texto, fim: delta.fim ?? base.fim };
    }
    const chaves = [...lote.keys()].sort((a, b) => a - b);
    for (const seq of chaves) {
      const idx = seqParaLocal(seq, baseAtual);
      if (idx < 0 || idx > n.length) continue;
      const { ev, trechos, fim } = lote.get(seq)!;
      const base = ev ?? n[idx];
      if (!base) continue;
      n[idx] = trechos.length
        ? { ...base, texto: (base.texto ?? "") + trechos.join(""), fim: fim ?? base.fim }
        : base;
    }
    eventosAtualRef.current = n;
    eventosLenRef.current = n.length;
    setEventos(n);
  }, [cancelarFlush, streamStore]);

  const agendarFlush = useCallback(() => {
    if (timerFlushRef.current != null || rafFlushRef.current != null) return;
    if (!aVista.current || document.hidden) {
      timerFlushRef.current = window.setTimeout(() => {
        timerFlushRef.current = null;
        flushEventos();
      }, FLUSH_STREAM_OCULTO_MS);
      return;
    }
    const falta = Math.max(0, FLUSH_STREAM_VISIVEL_MS - (performance.now() - ultimoFlushRef.current));
    if (falta === 0) {
      rafFlushRef.current = requestAnimationFrame(() => {
        rafFlushRef.current = null;
        flushEventos();
      });
    } else {
      timerFlushRef.current = window.setTimeout(() => {
        timerFlushRef.current = null;
        if (aVista.current && !document.hidden) {
          rafFlushRef.current = requestAnimationFrame(() => {
            rafFlushRef.current = null;
            flushEventos();
          });
        } else {
          flushEventos();
        }
      }, falta);
    }
  }, [flushEventos]);

  // Ao voltar a ficar visível (troca de aba/bancada ou volta do app), drena na hora o que acumulou oculto.
  useEffect(() => {
    if (visivel && pendentesRef.current.size > 0) flushEventos();
  }, [visivel, flushEventos]);
  useEffect(() => {
    let vivo = true;
    let espera = 500;
    let timer = 0;
    setErroAbertura(null);
    setApagada(false);
    // telemetria: da abertura até a conversa na tela (as reconexões não contam)
    const medir = cronometro("abrir.conversa", aVista.current);
    const ligar = () => {
      let recebeuNaTentativa = false;
      const q = WORKSPACE_DA_JANELA ? `?workspace=${encodeURIComponent(WORKSPACE_DA_JANELA)}` : "";
      const s = new WebSocket(`${WS}/conversas/${id}/ws${q}`);
      ws.current = s;
      s.onopen = () => { espera = 500; setConectado(true); };
      s.onmessage = (m) => {
        const d = JSON.parse(m.data);
        switch (d.op) {
          case "tudo": {
            recebeuNaTentativa = true;
            setErroAbertura(null);
            cancelarFlush();
            pendentesRef.current.clear();
            streamStore.limpar();
            ultimoFlushRef.current = performance.now();
            geracaoFotoRef.current += 1;
            const lista = Array.isArray(d.eventos) ? (d.eventos as Ev[]) : [];
            const novoBase = typeof d.primeiro_seq === "number" && d.primeiro_seq >= 0 ? Math.trunc(d.primeiro_seq) : 0;
            const mais = Boolean(d.tem_mais) && novoBase > 0;
            const totalSrv = typeof d.total_eventos === "number" && d.total_eventos >= lista.length
              ? Math.trunc(d.total_eventos)
              : novoBase + lista.length;
            baseSeqRef.current = novoBase;
            temMaisServidorRef.current = mais;
            eventosLenRef.current = lista.length;
            eventosAtualRef.current = lista;
            setBaseSeq(novoBase);
            setTemMaisServidor(mais);
            setTotalEventosServidor(totalSrv);
            setEventos(lista);
            setMeta({ ...d, execucao_direta_orq: d.trabalhando ? (d.execucao_direta_orq ?? null) : null });
            if (d.conversa?.aposentada_em) {
              vivo = false;
              s.close();
            }
            medir(`eventos=${lista.length}`);
            break;
          }
          case "ev": {
            const fimAtual = baseSeqRef.current + eventosLenRef.current;
            if (typeof d.i !== "number" || d.i < 0 || d.i > fimAtual) {
              cancelarFlush();
              pendentesRef.current.clear();
              streamStore.limpar();
              s.close();
              break;
            }
            // Evento anterior à janela carregada do servidor: ainda será lido atualizado quando a página vier
            if (d.i < baseSeqRef.current) break;
            if (d.i === fimAtual) {
              eventosLenRef.current += 1;
              setTotalEventosServidor((t) => Math.max(t, fimAtual + 1));
            }
            pendentesRef.current.set(d.i, { ev: d.ev, trechos: [] });
            if (eventoCritico(d.ev)) flushEventos(true);
            else agendarFlush();
            break;
          }
          case "anexa": {
            // Texto e pensamento têm tipos distintos, mas ambos guardam o conteúdo em texto.
            const fimAtual = baseSeqRef.current + eventosLenRef.current;
            // índice fora do intervalo superior: o trecho não tem onde entrar; fecha como o `ev` e reconecta com foto limpa
            if (!Number.isInteger(d.i) || d.i < 0 || d.i >= fimAtual) {
              cancelarFlush();
              pendentesRef.current.clear();
              streamStore.limpar();
              s.close();
              break;
            }
            if (d.i < baseSeqRef.current) break;
            if (d.campo !== "texto" || typeof d.trecho !== "string") break;
            const anterior = pendentesRef.current.get(d.i) ?? { trechos: [] };
            anterior.trechos.push(d.trecho);
            if (typeof d.fim === "string") anterior.fim = d.fim;
            pendentesRef.current.set(d.i, anterior);
            agendarFlush();
            break;
          }
          case "meta":
            if (!d.trabalhando && (pendentesRef.current.size > 0 || streamStore.tem())) flushEventos(true);
            setMeta({ ...d, execucao_direta_orq: d.trabalhando ? (d.execucao_direta_orq ?? null) : null });
            if (d.conversa?.aposentada_em) {
              vivo = false;
              s.close();
            }
            break;
          case "equipe":
            setMeta((m) => (m ? { ...m, equipe: d.equipe } : m));
            break;
          case "pendencias":
            if (pendentesRef.current.size > 0 || streamStore.tem()) flushEventos(true);
            setMeta((m) => (m ? { ...m, pendencias: d.pendencias } : m));
            break;
          case "erro":
            flushEventos(true);
            break;
          case "atrasou":
            cancelarFlush();
            pendentesRef.current.clear();
            streamStore.limpar();
            s.close();
            break;
          case "apagada":
            cancelarFlush();
            pendentesRef.current.clear();
            streamStore.limpar();
            setApagada(true);
            vivo = false;
            s.close();
            break;
        }
        if (d.op === "fim" || d.op === "editar_da_fila") {
          flushEventos(true);
          ouvintes.current.forEach((f) => f(d));
        }
      };
      s.onclose = () => {
        setConectado(false);
        if (!vivo) return;
        if (!recebeuNaTentativa) {
          api.conversa(id)
            .then((c) => {
              if (!vivo) return;
              if (c.aposentada_em) {
                vivo = false;
                setErroAbertura(null);
                const estadoBruto = (c.estado && typeof c.estado === "object" ? c.estado : {}) as Estado;
                setMeta({
                  conversa: {
                    id: c.id,
                    uuid: c.uuid,
                    item_id: c.item_id ?? null,
                    pai_id: c.pai_id ?? null,
                    titulo: c.titulo ?? "",
                    agente: (c.agente || "claude") as AgenteId,
                    cwd: c.cwd ?? c.pasta ?? null,
                    yolo: Boolean(c.yolo),
                    arquivada: Boolean(c.arquivada),
                    mandatario_device_id: c.mandatario_device_id,
                    mandatario_geracao: c.mandatario_geracao,
                    mandatario_turno_ativo: c.mandatario_turno_ativo,
                    mandatario_turno_id: c.mandatario_turno_id,
                    ultimo_os: c.ultimo_os,
                    aposentada_em: c.aposentada_em,
                    aposentada_zip: c.aposentada_zip ?? null,
                  },
                  estado: estadoBruto,
                  trabalhando: false,
                  iniciando: false,
                  fila: [],
                  equipe: [],
                  pendencias: [],
                });
                medir("aposentada");
                return;
              }
              timer = window.setTimeout(ligar, espera);
              espera = Math.min(espera * 2, 8000);
            })
            .catch((err: Error & { status?: number }) => {
              if (!vivo) return;
              if (err?.status === 404) {
                vivo = false;
                setErroAbertura("Esta conversa não existe mais ou foi apagada.");
                medir("nao_encontrada");
                return;
              }
              timer = window.setTimeout(ligar, espera);
              espera = Math.min(espera * 2, 8000);
            });
          return;
        }
        timer = window.setTimeout(ligar, espera);
        espera = Math.min(espera * 2, 8000);
      };
    };
    ligar();
    return () => {
      vivo = false;
      clearTimeout(timer);
      cancelarFlush();
      pendentesRef.current.clear();
      streamStore.limpar();
      ws.current?.close();
    };
  }, [id, reconectarSeq, cancelarFlush, flushEventos, agendarFlush, streamStore]);
  const recarregarWs = useCallback(() => {
    if (ws.current && ws.current.readyState === WebSocket.OPEN) {
      ws.current.close();
    }
  }, []);
  const mandar = useCallback((d: Record<string, unknown>, calado = false) => {
    if (ws.current?.readyState === WebSocket.OPEN) ws.current.send(JSON.stringify(d));
    else if (!calado) avisar("A conversa está reconectando; tente de novo em um instante.");
  }, []);
  const aplicarStreamingRemoto = useCallback((d: Record<string, unknown>, aoPrecisarRecarregar?: () => void) => {
    const op = typeof d.op === "string" ? d.op : "";
    const mesclarMeta = (prev: Meta | null): Meta | null => {
      if (!prev) return prev;
      const convRem = (d.conversa ?? {}) as Partial<InfoConversa>;
      return {
        ...prev,
        conversa: {
          ...prev.conversa,
          agente: (convRem.agente ?? prev.conversa.agente) as AgenteId,
          titulo: convRem.titulo ?? prev.conversa.titulo,
          mandatario_geracao: convRem.mandatario_geracao ?? prev.conversa.mandatario_geracao,
          mandatario_turno_ativo: convRem.mandatario_turno_ativo ?? prev.conversa.mandatario_turno_ativo,
          mandatario_turno_id: convRem.mandatario_turno_id !== undefined ? convRem.mandatario_turno_id : prev.conversa.mandatario_turno_id,
          aposentada_em: convRem.aposentada_em !== undefined ? convRem.aposentada_em : prev.conversa.aposentada_em,
          aposentada_zip: convRem.aposentada_zip !== undefined ? convRem.aposentada_zip : prev.conversa.aposentada_zip,
        },
        estado: (d.estado as Estado | undefined) ?? prev.estado,
        trabalhando: typeof d.trabalhando === "boolean" ? d.trabalhando : prev.trabalhando,
        execucao_direta_orq: (typeof d.trabalhando === "boolean" ? d.trabalhando : prev.trabalhando) ? (d.execucao_direta_orq as ExecucaoDiretaOrq | null | undefined) ?? null : null,
        iniciando: typeof d.iniciando === "boolean" ? d.iniciando : prev.iniciando,
        fila: Array.isArray(d.fila) ? (d.fila as NaFila[]) : prev.fila,
        sugestao: d.sugestao !== undefined ? (d.sugestao as string | null) : prev.sugestao,
        equipe: Array.isArray(d.equipe) ? (d.equipe as Trabalho[]) : prev.equipe,
        pendencias: Array.isArray(d.pendencias) ? (d.pendencias as Pendencia[]) : prev.pendencias,
        assunto_atual: d.assunto_atual !== undefined ? (d.assunto_atual as Meta["assunto_atual"]) : prev.assunto_atual,
      };
    };
    switch (op) {
      case "tudo": {
        const convRem = (d.conversa ?? {}) as Partial<InfoConversa>;
        if (d.trabalhando === true || convRem.mandatario_turno_ativo === "executando") {
          turnoRemotoConfirmadoRef.current += 1;
        }
        if (Array.isArray(d.eventos)) {
          cancelarFlush();
          pendentesRef.current.clear();
          streamStore.limpar();
          geracaoFotoRef.current += 1;
          const lista = d.eventos as Ev[];
          const novoBase = typeof d.primeiro_seq === "number" && d.primeiro_seq >= 0 ? Math.trunc(d.primeiro_seq) : 0;
          const mais = Boolean(d.tem_mais) && novoBase > 0;
          const totalSrv = typeof d.total_eventos === "number" && d.total_eventos >= lista.length
            ? Math.trunc(d.total_eventos)
            : novoBase + lista.length;
          baseSeqRef.current = novoBase;
          temMaisServidorRef.current = mais;
          eventosLenRef.current = lista.length;
          eventosAtualRef.current = lista;
          setBaseSeq(novoBase);
          setTemMaisServidor(mais);
          setTotalEventosServidor(totalSrv);
          setEventos(lista);
        }
        setMeta(mesclarMeta);
        break;
      }
      case "ev": {
        const ev = d.ev as (Ev & { seq?: number }) | undefined;
        const seq = typeof d.i === "number" ? d.i : typeof ev?.seq === "number" ? ev.seq : -1;
        if (ev) {
          turnoRemotoConfirmadoRef.current += 1;
          const fimAtual = baseSeqRef.current + eventosLenRef.current;
          // M7: nunca indexa além do tamanho atual (evita buracos `undefined`); recarrega o quadro!
          if (seq < 0 || seq > fimAtual) {
            aoPrecisarRecarregar?.();
            break;
          }
          if (seq < baseSeqRef.current) break;
          const idx = seqParaLocal(seq, baseSeqRef.current);
          const n = eventosAtualRef.current.slice();
          if (idx < 0 || idx > n.length) {
            aoPrecisarRecarregar?.();
            break;
          }
          n[idx] = ev;
          eventosAtualRef.current = n;
          eventosLenRef.current = n.length;
          if (seq === fimAtual) {
            setTotalEventosServidor((t) => Math.max(t, fimAtual + 1));
          }
          setEventos(n);
        }
        break;
      }
      case "atrasou":
        // M7: recarrega foto completa do mandatário/quadro ao detectar atraso no stream remoto
        aoPrecisarRecarregar?.();
        break;
      case "meta": {
        const convRem = (d.conversa ?? {}) as Partial<InfoConversa>;
        if (d.trabalhando === true || convRem.mandatario_turno_ativo === "executando") {
          turnoRemotoConfirmadoRef.current += 1;
        }
        setMeta(mesclarMeta);
        break;
      }
      case "fim":
        setMeta((prev) =>
          prev
            ? {
                ...prev,
                trabalhando: false,
                execucao_direta_orq: null,
                iniciando: false,
                conversa: {
                  ...prev.conversa,
                  mandatario_turno_ativo:
                    prev.conversa.mandatario_turno_ativo === "executando"
                      ? "ocioso"
                      : prev.conversa.mandatario_turno_ativo,
                },
              }
            : prev,
        );
        ouvintes.current.forEach((f) => f(d as unknown as AvisoWs));
        break;
      case "equipe":
        if (Array.isArray(d.equipe)) setMeta((m) => (m ? { ...m, equipe: d.equipe as Trabalho[] } : m));
        break;
      case "pendencias":
        if (Array.isArray(d.pendencias)) setMeta((m) => (m ? { ...m, pendencias: d.pendencias as Pendencia[] } : m));
        break;
    }
  }, [cancelarFlush]);
  const marcarTrabalhandoRemotoOtimista = useCallback(() => {
    const idConversa = id;
    const versaoConfirmada = turnoRemotoConfirmadoRef.current;
    const metaAtual = metaRef.current;
    const jaTrabalhando = Boolean(metaAtual?.trabalhando);
    const turnoAnterior = metaAtual?.conversa.mandatario_turno_ativo;

    if (!jaTrabalhando) {
      setMeta((prev) => {
        if (!prev || prev.conversa.id !== idConversa) return prev;
        return {
          ...prev,
          trabalhando: true,
          conversa: {
            ...prev.conversa,
            mandatario_turno_ativo: "executando",
          },
        };
      });
    }

    return () => {
      if (jaTrabalhando) return;
      if (turnoRemotoConfirmadoRef.current !== versaoConfirmada) return;
      setMeta((prev) => {
        if (!prev || prev.conversa.id !== idConversa) return prev;
        return {
          ...prev,
          trabalhando: false,
          execucao_direta_orq: null,
          conversa: {
            ...prev.conversa,
            mandatario_turno_ativo: turnoAnterior ?? "ocioso",
          },
        };
      });
    };
  }, [id]);
  const carregarPaginaAnterior = useCallback(async (limite = 100): Promise<{ adicionados: number; baseSeq: number; temMais: boolean }> => {
    if (carregandoAnterioresRef.current || !temMaisServidorRef.current || baseSeqRef.current <= 0) {
      return { adicionados: 0, baseSeq: baseSeqRef.current, temMais: temMaisServidorRef.current };
    }
    carregandoAnterioresRef.current = true;
    setCarregandoAnteriores(true);
    const geracaoInicio = geracaoFotoRef.current;
    const cursor = baseSeqRef.current;
    try {
      const pag = await api.eventosAnterioresConversa(id, cursor, limite);
      if (geracaoFotoRef.current !== geracaoInicio) {
        return { adicionados: 0, baseSeq: baseSeqRef.current, temMais: temMaisServidorRef.current };
      }
      // Drena pendentes e streamStore antes do prepend para não sobrescrever eventos recentes nem regredir `eventosLenRef`
      flushEventos(true);
      const aplicado = aplicarPaginaAnterior(
        eventosAtualRef.current,
        baseSeqRef.current,
        {
          eventos: pag.eventos as unknown as Ev[],
          primeiro_seq: pag.primeiro_seq,
          tem_mais: pag.tem_mais,
        },
      );
      baseSeqRef.current = aplicado.baseSeq;
      temMaisServidorRef.current = aplicado.temMaisServidor;
      eventosAtualRef.current = aplicado.eventos;
      eventosLenRef.current = aplicado.eventos.length;
      setBaseSeq(aplicado.baseSeq);
      setTemMaisServidor(aplicado.temMaisServidor);
      if (typeof pag.total === "number" && pag.total >= aplicado.eventos.length) {
        setTotalEventosServidor(pag.total);
      }
      if (aplicado.adicionados > 0) {
        setEventos(aplicado.eventos);
      }
      return {
        adicionados: aplicado.adicionados,
        baseSeq: aplicado.baseSeq,
        temMais: aplicado.temMaisServidor,
      };
    } catch (e) {
      falhou(e);
      return { adicionados: 0, baseSeq: baseSeqRef.current, temMais: temMaisServidorRef.current };
    } finally {
      carregandoAnterioresRef.current = false;
      setCarregandoAnteriores(false);
    }
  }, [id, flushEventos]);

  const carregarAteSeq = useCallback(async (seqAlvo: number): Promise<boolean> => {
    const MAX_PAGINAS = 50;
    for (let tentativa = 0; tentativa < MAX_PAGINAS; tentativa++) {
      if (seqAlvo >= baseSeqRef.current) {
        return seqAlvo < baseSeqRef.current + eventosAtualRef.current.length;
      }
      if (!temMaisServidorRef.current || baseSeqRef.current <= 0) return false;
      const baseAntes = baseSeqRef.current;
      const res = await carregarPaginaAnterior(100);
      if (res.adicionados <= 0 || res.baseSeq >= baseAntes) {
        return seqAlvo >= baseSeqRef.current && seqAlvo < baseSeqRef.current + eventosAtualRef.current.length;
      }
    }
    return seqAlvo >= baseSeqRef.current && seqAlvo < baseSeqRef.current + eventosAtualRef.current.length;
  }, [carregarPaginaAnterior]);

  return {
    meta,
    eventos,
    baseSeq,
    baseSeqRef,
    temMaisServidor,
    temMaisServidorRef,
    totalEventosServidor,
    carregandoAnteriores,
    carregarPaginaAnterior,
    carregarAteSeq,
    streamStore,
    conectado,
    apagada,
    erroAbertura,
    mandar,
    recarregarWs,
    aplicarStreamingRemoto,
    marcarTrabalhandoRemotoOtimista,
    ouvintes: ouvintes.current,
  };
}

// ---------- peças ----------

/** Fecha um popover ao clicar fora. */
function useFora(aberto: boolean, fechar: () => void) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!aberto) return;
    const f = (e: MouseEvent) => { if (ref.current && !ref.current.contains(e.target as Node)) fechar(); };
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape") fechar(); };
    window.addEventListener("mousedown", f);
    window.addEventListener("keydown", esc);
    return () => { window.removeEventListener("mousedown", f); window.removeEventListener("keydown", esc); };
  }, [aberto, fechar]);
  return ref;
}

function porcento(uso?: Estado["uso"]) {
  if (!uso?.total) return null;
  return Math.min(1, uso.usado / uso.total);
}

function Contexto({ uso, compactar, trabalhando }: { uso?: Estado["uso"]; compactar: () => void; trabalhando: boolean }) {
  const [aberto, setAberto] = useState(false);
  const ref = useFora(aberto, useCallback(() => setAberto(false), []));
  const p = porcento(uso);
  if (p == null || !uso) return null;
  // as faixas do ACP: normal até 75%, atenção até 90, alerta até 95, crítico acima
  const tom = p > 0.9 ? "ruim" : p > 0.75 ? "atencao" : "bom";
  const r = 7, c = 2 * Math.PI * r;
  const mil = (n: number) => (n >= 100_000 ? `${Math.round(n / 1000)} mil` : `${(n / 1000).toFixed(1).replace(".", ",")} mil`);
  return (
    <div className="cv-contexto-caixa" ref={ref}>
      <button className={`cv-contexto ${tom}`} onClick={() => setAberto(!aberto)} title="Contexto usado nesta conversa">
        <svg width="18" height="18" viewBox="0 0 18 18">
          <circle cx="9" cy="9" r={r} className="trilho" />
          <circle cx="9" cy="9" r={r} className="cheio" strokeDasharray={`${c * p} ${c}`} transform="rotate(-90 9 9)" />
        </svg>
        {Math.round(p * 100)}%
      </button>
      {aberto && (
        <div className="cv-pop cv-contexto-pop">
          <div className="cv-pop-titulo">Contexto</div>
          <div className="cv-barra"><span className={tom} style={{ width: `${p * 100}%` }} /></div>
          <div className="cv-linha-num"><span>{mil(uso.usado)} de {mil(uso.total)} tokens</span><b>{Math.round(p * 100)}%</b></div>
          {uso.custo && <div className="cv-linha-num"><span>Custo desta sessão</span><b>{uso.custo.currency === "USD" ? "US$" : uso.custo.currency} {uso.custo.amount.toFixed(2).replace(".", ",")}</b></div>}
          <p className="cv-dica">{tom === "bom" ? "Folgado. Compacte quando passar de 75%." : "Está enchendo: compactar resume a conversa e libera espaço."}</p>
          <button className="cv-botao" disabled={trabalhando} onClick={() => { compactar(); setAberto(false); }}><Zap size={14} /> Compactar agora</button>
        </div>
      )}
    </div>
  );
}

/** O provedor da conversa. O modelo, o esforço e as opções dele ficam na barra da caixa de texto (Seletores.tsx). */
function SeletorAgente({ agente, agentes, aoAbrir, trocar }: {
  agente: AgenteId;
  agentes: SituacaoAgente[] | null;
  aoAbrir: () => void;
  trocar: (a: AgenteId) => void;
}) {
  const [aberto, setAberto] = useState(false);
  const ref = useFora(aberto, useCallback(() => setAberto(false), []));
  const alternar = () => {
    const proximo = !aberto;
    setAberto(proximo);
    if (proximo) aoAbrir();
  };
  const visiveis = agentes
    ? IDS.filter((id) => id === agente || agentes.find((x) => x.id === id)?.pronto === true)
    : [agente];
  const temPronto = !!agentes?.some((x) => x.pronto === true);
  return (
    <div className="cv-agente-caixa" ref={ref}>
      <button className="cv-agente" onClick={alternar}>
        <Selo agente={agente} tamanho={18} /> <span className="cv-agente-nome">{AGENTES[agente].nome}</span> <ChevronDown size={13} />
      </button>
      {aberto && (
        <div className="cv-pop cv-agente-pop">
          <div className="cv-pop-titulo">Continuar com</div>
          {visiveis.map((id) => {
            const s = agentes?.find((x) => x.id === id);
            const atualNaoPronto = id === agente && s != null && !s.pronto;
            return (
              <button
                key={id}
                className={`cv-pop-item${id === agente ? " atual" : ""}`}
                title={atualNaoPronto ? (s.falta ?? "Não configurado") : "Pronto"}
                onClick={() => { trocar(id); setAberto(false); }}
              >
                <Selo agente={id} tamanho={20} />
                <span className="cv-pop-texto">
                  <b>{AGENTES[id].nome}</b>
                  {atualNaoPronto && <span className="cv-ag-selo falta">não configurado</span>}
                </span>
                {id === agente && <Check size={14} />}
              </button>
            );
          })}
          {agentes === null && <div className="cv-pop-nota">Verificando agentes…</div>}
          {agentes !== null && !temPronto && (
            <div className="cv-pop-nota">Nenhum agente pronto nesta máquina.</div>
          )}
          <div className="cv-pop-sep" />
          <button
            type="button"
            className="cv-pop-item"
            onClick={() => {
              setAberto(false);
              window.dispatchEvent(new CustomEvent("atelier:config", { detail: "agentes" }));
            }}
          >
            <Plug size={15} />
            <span className="cv-pop-texto"><span>Configurar agentes…</span></span>
          </button>
        </div>
      )}
    </div>
  );
}

type Modo = "auto" | "compacto" | "expandido";

function SeletorModo({ modo, setModo, expandido }: { modo: Modo; setModo: (m: Modo) => void; expandido: boolean }) {
  const [aberto, setAberto] = useState(false);
  const ref = useFora(aberto, useCallback(() => setAberto(false), []));
  const op: [Modo, string, string, typeof PanelRight][] = [
    ["auto", "Automático", "expandido quando o painel tem 2/3 da janela ou mais", MonitorCog],
    ["compacto", "Compacto", "tarefas e o resto dentro do chat", PanelRightDashed],
    ["expandido", "Expandido", "tarefas e o resto na barra da direita", PanelRight],
  ];
  return (
    <div className="cv-agente-caixa" ref={ref}>
      <button className="cv-icone" title={`Layout: ${op.find((o) => o[0] === modo)![1].toLowerCase()}${modo === "auto" ? ` (agora ${expandido ? "expandido" : "compacto"})` : ""}`} onClick={() => setAberto(!aberto)}>
        {expandido ? <PanelRight size={16} /> : <PanelRightDashed size={16} />}
      </button>
      {aberto && (
        <div className="cv-pop">
          <div className="cv-pop-titulo">Layout</div>
          {op.map(([v, nome, nota, Icone]) => (
            <button key={v} className={`cv-pop-item${v === modo ? " atual" : ""}`} onClick={() => { setModo(v); setAberto(false); }}>
              <Icone size={16} />
              <span className="cv-pop-texto"><b>{nome}</b><span>{nota}</span></span>
              {v === modo && <Check size={14} />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** Fecha o processo do agente e abre de novo. No meio de um turno, pede a confirmação. */
async function reiniciarSessao(mandar: (d: Record<string, unknown>) => void, ocupado: boolean) {
  if (ocupado && !(await confirmar("Reiniciar a sessão agora?\n\nO que o agente está fazendo é interrompido. A conversa continua.", { confirmar: "Reiniciar", perigo: true }))) return;
  mandar({ op: "reiniciar" });
}

async function guardarBancosCodexComConfirmacao(codexNpm: boolean, acaoDepois: string, avisoDepois: string, depois: () => void) {
  const avisoNpm = codexNpm
    ? "\n\nAtenção: o Codex em uso nesta máquina veio do npm. Vale instalar a versão avulsa oficial e remover a do npm (npm uninstall -g @openai/codex) para o conflito não voltar."
    : "";
  const ok = await confirmar(
    `Guardar os bancos antigos do Codex e tentar de novo?\n\n` +
    `Nada será apagado: os arquivos .sqlite, .sqlite-wal e .sqlite-shm da pasta .codex (ou de $CODEX_HOME, se definido) serão movidos para uma pasta datada ao lado (backup-sqlite-YYYYMMDD-HHMMSS), e depois o atelier vai ${acaoDepois}.` +
    avisoNpm,
    { confirmar: "Guardar e tentar de novo" },
  );
  if (!ok) return;
  try {
    const r = await apiConversa.guardarBancosCodex();
    if (r.movidos > 0) {
      avisar(`${r.mensagem} ${avisoDepois}`);
      depois();
    } else {
      avisar(r.mensagem);
    }
  } catch (e) {
    falhou(e);
  }
}

/** Um aviso no fio. O de erro traz o texto técnico recolhido em "detalhes" e, quando ajuda, o "Reiniciar sessão" ou "Entrar". */
function AvisoDoFio({ e, mandar, ocupado, cwd }: { e: Ev; mandar: (d: Record<string, unknown>) => void; ocupado: boolean; cwd?: string | null }) {
  const [guardando, setGuardando] = useState(false);
  const classe = `cv-aviso ${e.nivel ?? "info"}`;
  if (!e.detalhes && !e.reiniciar && !e.reparar_codex && !e.precisa_login) return <div className={classe}>{e.texto}</div>;
  return (
    <div className={`${classe} cv-aviso-cartao`}>
      <span>{e.texto}</span>
      {(e.reparar_codex || e.reiniciar || e.precisa_login) && (
        <div className="cv-aviso-acoes">
          {e.precisa_login && e.agente_login && (
            <button className="cv-aviso-botao" onClick={() => abrirLoginAgente(e.agente_login!, cwd)}>
              <KeyRound size={12} /> Entrar no {nomeDo(e.agente_login)}
            </button>
          )}
          {e.reparar_codex && (
            <button
              className="cv-aviso-botao"
              disabled={guardando}
              onClick={async () => {
                setGuardando(true);
                try {
                  await guardarBancosCodexComConfirmacao(!!e.codex_npm, "reiniciar a sessão", "Reiniciando a sessão…", () => mandar({ op: "reiniciar" }));
                } finally {
                  setGuardando(false);
                }
              }}
            >
              <Archive size={12} /> Guardar bancos antigos do Codex e tentar de novo
            </button>
          )}
          {e.reiniciar && <button className="cv-aviso-botao" onClick={() => reiniciarSessao(mandar, ocupado)}><RotateCw size={12} /> Reiniciar sessão</button>}
        </div>
      )}
      {e.detalhes && (
        <details>
          <summary>detalhes</summary>
          <pre>{e.detalhes}</pre>
          <button className="cv-aviso-botao" onClick={() => navigator.clipboard.writeText(e.detalhes!).then(() => avisar("Copiado.")).catch(falhou)}><Copy size={12} /> Copiar</button>
        </details>
      )}
    </div>
  );
}

function Mais({ meta, renomear, aposentar, sair, mandar, ehRemota }: { meta: Meta; renomear: () => void; aposentar: () => void; sair: () => void; mandar: (d: Record<string, unknown>) => void; ehRemota: boolean }) {
  const [aberto, setAberto] = useState(false);
  const ref = useFora(aberto, useCallback(() => setAberto(false), []));
  const c = meta.conversa;
  const noChat = useAgenteDaConversa(c.id);
  const [papel, setPapel] = useState(false);
  const [naoLida, setNaoLida] = useState(() => ehNaoLida(-c.id));
  // `marcarNaoLida` não faz nada com o agente esperando você: nesse estado o botão some
  const [esperando, setEsperando] = useState(() => estadoDaSessao(-c.id) === "esperando");
  const temFila = meta.fila.some((m) => !m.retorno);
  const ocupadaAposentar = meta.trabalhando || meta.iniciando || Boolean(meta.equipe?.some(ativa)) || temFila;
  const ehRaizNaoAposentada = c.pai_id == null && !c.aposentada_em;
  const podeAposentar = ehRaizNaoAposentada && !ehRemota && !ocupadaAposentar;
  useEffect(() => {
    const f = () => { setNaoLida(ehNaoLida(-c.id)); setEsperando(estadoDaSessao(-c.id) === "esperando"); };
    f();
    window.addEventListener("atelier:agentes", f);
    return () => window.removeEventListener("atelier:agentes", f);
  }, [c.id]);
  const exportar = async () => {
    try {
      const { markdown } = await apiConversa.markdown(c.id);
      await navigator.clipboard.writeText(markdown);
      avisar("Conversa copiada em markdown.");
    } catch (e) { falhou(e); }
  };
  const item = (Icone: typeof Copy, texto: string, f: () => void, nota?: string, desabilitado = false, titulo?: string) => (
    <button className="cv-pop-item" disabled={desabilitado} title={titulo} onClick={() => { if (desabilitado) return; setAberto(false); f(); }}>
      <Icone size={15} /><span className="cv-pop-texto"><b>{texto}</b>{nota && <span>{nota}</span>}</span>
    </button>
  );
  return (
    <>
      {!meta.trabalhando && !esperando && (
        <button className="cv-icone" title={naoLida ? "Marcar como lida" : "Marcar como não lida (volta para a barra de status)"}
          onClick={() => (naoLida ? desmarcarNaoLida(-c.id) : marcarNaoLida(-c.id))}>
          {naoLida ? <MessageSquare size={16} /> : <MessageSquareDot size={16} />}
        </button>
      )}
    <div className="cv-agente-caixa" ref={ref}>
      <button className="cv-icone" title="Mais" onClick={() => setAberto(!aberto)}><MoreHorizontal size={16} /></button>
      {aberto && (
        <div className="cv-pop">
          {item(Pencil, "Renomear", renomear)}
          {noChat && item(MessagesSquare, "Papel no Swarm", () => setPapel(true), noChat.papel ?? "sem papel")}
          {item(
            Zap,
            c.yolo ? "Desligar o YOLO" : "Ligar o YOLO",
            () => apiConversa.mudar(c.id, { yolo: !c.yolo }).catch(falhou),
            ehRemota ? MOTIVO_SO_LOCAL : c.yolo ? "o agente passa a pedir licença antes de agir" : "o agente roda tudo sem pedir licença",
            ehRemota,
            ehRemota ? MOTIVO_SO_LOCAL : undefined,
          )}
          {item(
            RotateCw,
            "Reiniciar sessão",
            () => reiniciarSessao(mandar, meta.trabalhando),
            ehRemota ? MOTIVO_SO_LOCAL : "abre o agente de novo; a conversa continua",
            ehRemota,
            ehRemota ? MOTIVO_SO_LOCAL : undefined,
          )}
          {item(Copy, "Copiar em markdown", exportar)}
          {c.cwd && item(
            SquareTerminal,
            "Terminal na pasta",
            () => window.dispatchEvent(new CustomEvent("atelier:terminal", { detail: { cwd: c.cwd } })),
            ehRemota ? MOTIVO_SO_LOCAL : undefined,
            ehRemota,
            ehRemota ? MOTIVO_SO_LOCAL : undefined,
          )}
          <div className="cv-pop-sep" />
          {item(Archive, c.arquivada ? "Desarquivar" : "Arquivar", () => apiConversa.mudar(c.id, { arquivada: !c.arquivada }).catch(falhou))}
          {ehRaizNaoAposentada && item(
            Package,
            "Aposentar…",
            aposentar,
            ehRemota
              ? MOTIVO_SO_LOCAL
              : ocupadaAposentar
                ? "aguarde o turno e a fila terminarem"
                : "compacta em aposentados/ e libera espaço no banco",
            !podeAposentar,
            ehRemota
              ? MOTIVO_SO_LOCAL
              : ocupadaAposentar
                ? "Aguarde o turno e a fila terminarem para aposentar"
                : undefined,
          )}
          {item(Trash2, "Apagar a conversa", async () => {
            if (!(await confirmar("Apagar esta conversa do atelier? (a sessão continua guardada no agente)", { confirmar: "Apagar", perigo: true }))) return;
            try { await apiConversa.apagar(c.id); sair(); } catch (e) { falhou(e); }
          })}
        </div>
      )}
      {papel && noChat && <Popover ancora={ref.current} aoFechar={() => setPapel(false)} largura={290}><div className="ch-ficha"><Papel agente={noChat} salvo={() => setPapel(false)} /></div></Popover>}
    </div>
    </>
  );
}

/** Diffs: recolhidos por padrão e abertos no próprio fio, na largura toda. A lista "Arquivos mudados" da direita é
 *  atalho: clicar num arquivo rola o fio até a última edição dele e abre a mudança ali. */
const Pedido = createContext<{ evento: number; vez: number } | null>(null);
/** Abre o que uma tarefa da equipe mudou num arquivo. */
const VerArquivo = createContext<(tarefa: number, arquivo: string) => void>(() => {});

interface MetaImagem { caminho: string; evento?: number; autor?: string; hora?: string; nome?: string }

/** Todas as imagens da conversa, na ordem (o visualizador passa por elas com ← →). */
const ImagensDaConversa = createContext<MetaImagem[]>([]);

function imagensDe(eventos: Ev[], baseSeq = 0): MetaImagem[] {
  const vistas = new Set<string>();
  const l: MetaImagem[] = [];
  const por = (caminho: string, evento: number, autor?: string, hora?: string) => {
    if (vistas.has(caminho)) return;
    vistas.add(caminho);
    l.push({ caminho, evento, autor, hora });
  };
  eventos.forEach((e, i) => {
    const seq = localParaSeq(i, baseSeq);
    if (e?.tipo === "imagem" && e.caminho) por(e.caminho, seq, e.agente, e.hora);
    for (const c of e?.imagens ?? []) por(c, seq, e.agente, e.hora);
  });
  return l;
}

type AnexoDito = NonNullable<Ev["anexos"]>[number];
const ehImagem = (a: AnexoDito) => a.tipo === "imagem" || /\.(png|jpe?g|gif|webp|svg|bmp|avif)$/i.test(a.caminho ?? "");
/** Abre um anexo: a imagem no visualizador (← → passam pelas outras de `juntos`), o resto numa aba. */
function abrirAnexo(a: AnexoDito, juntos: (AnexoDito & { i?: number; hora?: string })[], responder?: (r: Referencia) => void, evento?: number, hora?: string) {
  if (!a.caminho) return;
  if (ehImagem(a)) {
    const vistas = new Set<string>();
    const lista: MetaImagem[] = [];
    for (const x of juntos) {
      if (!x.caminho || !ehImagem(x) || vistas.has(x.caminho)) continue;
      vistas.add(x.caminho);
      lista.push({ caminho: x.caminho, nome: x.nome, evento: x.i ?? evento, autor: "usuario", hora: x.hora ?? hora });
    }
    abrirImagem(a.caminho, lista.length ? lista : [{ caminho: a.caminho, nome: a.nome, evento, autor: "usuario", hora }], responder);
  } else abrirArquivo(a.caminho);
}
/** A figurinha de uma imagem, do tamanho de um ícone. Com o mouse em cima do que está em volta (o botão), a prévia abre
 *  junto do ponteiro. Se o arquivo não existir mais no disco, cai para um ícone sem quebrar. */
function Figurinha({ mini, previa }: { mini: string; previa: string }) {
  const eu = useRef<HTMLImageElement>(null);
  const [onde, setOnde] = useState<{ x: number; y: number } | null>(null);
  const [erro, setErro] = useState(false);
  useEffect(() => { setErro(false); }, [mini]);
  useEffect(() => {
    if (erro) return;
    const alvo = eu.current?.parentElement;
    if (!alvo) return;
    const mexeu = (e: PointerEvent) => setOnde({ x: e.clientX, y: e.clientY });
    const saiu = () => setOnde(null);
    alvo.addEventListener("pointermove", mexeu);
    for (const n of ["pointerleave", "pointerdown"]) alvo.addEventListener(n, saiu);
    return () => { alvo.removeEventListener("pointermove", mexeu); for (const n of ["pointerleave", "pointerdown"]) alvo.removeEventListener(n, saiu); };
  }, [erro]);
  if (erro) return <IconeImagem size={12} className="cv-figurinha-fallback" />;
  // abre para o lado em que há mais espaço, sem ficar debaixo do ponteiro
  const direita = onde && onde.x > window.innerWidth / 2, baixo = onde && onde.y > window.innerHeight / 2;
  return (
    <>
      <img ref={eu} className="cv-figurinha" src={mini} alt="" loading="lazy" decoding="async" onError={() => { setErro(true); setOnde(null); }} />
      {onde && createPortal(
        <img className="cv-previa" src={previa} alt="" style={{
          ...(direita ? { right: window.innerWidth - onde.x + 14 } : { left: onde.x + 14 }),
          ...(baixo ? { bottom: window.innerHeight - onde.y + 14 } : { top: onde.y + 14 }),
        }} />, document.body)}
    </>
  );
}
function resumoAnexo(a: { tamanho?: number; linhas?: number }) {
  const partes: string[] = [];
  if (a.tamanho != null) partes.push(formatarTamanho(a.tamanho));
  if (a.linhas != null) partes.push(formatarLinhas(a.linhas));
  return partes.length ? partes.join(" · ") : null;
}

/** O que o Paulo mandou com uma mensagem: figurinha (ou ícone) e nome; clicar abre. */
function AnexoDaMensagem({ a, juntos, evento, hora: horaEv }: { a: AnexoDito; juntos: AnexoDito[]; evento?: number; hora?: string }) {
  const refAcoes = useContext(ReferenciaContext);
  const meta = resumoAnexo(a);
  if (!a.caminho) {
    return <span className="cv-chip" title={a.tipo === "imagem" ? "Colada antes de o atelier guardar uma cópia: não há o que abrir" : undefined}><Paperclip size={11} /> {a.nome}</span>;
  }
  const img = ehImagem(a);
  const nome = a.nome ?? nomeDoArquivo(a.caminho);
  const responderImagem = () => refAcoes?.adicionar({ tipo: "imagem", evento, autor: "usuario", hora: horaEv, caminho: a.caminho, nome });
  if (img && refAcoes) {
    return (
      <span
        className="cv-chip cv-chip-abre cv-chip-img"
        data-ref-imagem={a.caminho}
        onContextMenu={menuDe(() => [
          { rotulo: "Responder a isto", icone: <Reply size={14} />, ao: responderImagem },
          { rotulo: "Abrir imagem", icone: <Maximize2 size={14} />, ao: () => abrirAnexo(a, juntos, refAcoes.adicionar, evento, horaEv) },
        ])}
      >
        <button className="cv-chip-ver" onClick={() => abrirAnexo(a, juntos, refAcoes.adicionar, evento, horaEv)}>
          <Figurinha mini={urlDaMiniatura(a.caminho, 120)} previa={urlDaMiniatura(a.caminho, 720)} />
          <span>{nome}</span>
          {meta && <span className="cv-chip-meta">{meta}</span>}
        </button>
        <button className="cv-chip-resp" title="Responder a isto" onMouseDown={(e) => e.preventDefault()} onClick={(e) => { e.stopPropagation(); responderImagem(); }}>
          <Reply size={11} />
        </button>
      </span>
    );
  }
  return <button className="cv-chip cv-chip-abre" onClick={() => abrirAnexo(a, juntos, refAcoes?.adicionar, evento, horaEv)} title={img ? undefined : `Abrir ${a.caminho}`}>
    {img ? <Figurinha mini={urlDaMiniatura(a.caminho, 120)} previa={urlDaMiniatura(a.caminho, 720)} /> : <FileText size={12} />}
    <span>{nome}</span>
    {meta && <span className="cv-chip-meta">{meta}</span>}
  </button>;
}

const abrirImagem = (c: string, l: (string | MetaImagem)[], adicionarRef?: (r: Referencia) => void) => {
  const itens: ImagemVista[] = l.map((x) => {
    const m: MetaImagem = typeof x === "string" ? { caminho: x } : x;
    const nome = m.nome ?? nomeDoArquivo(m.caminho);
    return {
      src: urlDoArquivo(m.caminho),
      nome,
      responder: adicionarRef ? () => adicionarRef({ tipo: "imagem", evento: m.evento, autor: m.autor, hora: m.hora, caminho: m.caminho, nome }) : undefined,
    };
  });
  const idx = l.findIndex((x) => (typeof x === "string" ? x : x.caminho) === c);
  verImagem(itens, idx >= 0 ? idx : 0);
};

/** Miniaturas: clicar abre grande no visualizador do atelier; hover ou botão direito permitem "Responder a isto". */
function Miniaturas({ lista, evento, autor, hora: horaEv }: { lista: string[]; evento?: number; autor?: string; hora?: string }) {
  const todas = useContext(ImagensDaConversa);
  const refAcoes = useContext(ReferenciaContext);
  if (!lista.length) return null;
  const metaDe = (c: string): MetaImagem => todas.find((x) => x.caminho === c) ?? { caminho: c, evento, autor, hora: horaEv };
  const abrir = (c: string) => abrirImagem(c, todas.some((x) => x.caminho === c) ? todas : lista.map(metaDe), refAcoes?.adicionar);
  const responder = (c: string) => {
    const m = metaDe(c);
    refAcoes?.adicionar({
      tipo: "imagem",
      evento: evento ?? m.evento,
      autor: autor ?? m.autor,
      hora: horaEv ?? m.hora,
      caminho: c,
      nome: m.nome ?? nomeDoArquivo(c),
    });
  };
  return (
    <div className="cv-imagens">
      {lista.map((c) => (
        <div key={c} className="cv-miniatura-wrap" data-ref-imagem={c}>
          <button
            className="cv-miniatura"
            onClick={() => abrir(c)}
            title="Abrir a imagem"
            onContextMenu={menuDe(() => [
              refAcoes && { rotulo: "Responder a isto", icone: <Reply size={14} />, ao: () => responder(c) },
            ])}
          >
            <img src={urlDaMiniatura(c, 360)} alt="" loading="lazy" decoding="async" />
          </button>
          {refAcoes && (
            <button
              type="button"
              className="cv-miniatura-resp"
              title="Responder a isto"
              onMouseDown={(e) => e.preventDefault()}
              onClick={(e) => { e.stopPropagation(); responder(c); }}
            >
              <Reply size={12} /> <span>Responder</span>
            </button>
          )}
        </div>
      ))}
    </div>
  );
}

const GRADE = { largura: 72, altura: 58, vao: 6, folga: 3 };
/** Todas as imagens da conversa, na lateral. Lista virtual: só as fileiras à vista (e umas de folga) existem na tela; as
 *  outras entram ao rolar. Quem rola é o corpo da seção (`.cvs-corpo`). */
function GradeDeImagens({ lista }: { lista: MetaImagem[] }) {
  const refAcoes = useContext(ReferenciaContext);
  const caixa = useRef<HTMLDivElement>(null);
  const [v, setV] = useState({ colunas: 3, de: 0, ate: 8 });
  const passo = GRADE.altura + GRADE.vao;
  useLayoutEffect(() => {
    const el = caixa.current, rola = el?.closest<HTMLElement>(".cvs-corpo");
    if (!el || !rola) return;
    const medir = () => {
      // escondida mede zero: fica como estava
      if (!rola.clientHeight || !el.clientWidth) return;
      const colunas = Math.max(1, Math.floor((el.clientWidth + GRADE.vao) / (GRADE.largura + GRADE.vao)));
      const topo = rola.getBoundingClientRect().top - el.getBoundingClientRect().top;
      const de = Math.max(0, Math.floor(topo / passo) - GRADE.folga), ate = Math.max(0, Math.ceil((topo + rola.clientHeight) / passo) + GRADE.folga);
      setV((a) => (a.colunas === colunas && a.de === de && a.ate === ate ? a : { colunas, de, ate }));
    };
    medir();
    const ro = new ResizeObserver(medir);
    ro.observe(rola);
    ro.observe(el);
    rola.addEventListener("scroll", medir, { passive: true });
    return () => { ro.disconnect(); rola.removeEventListener("scroll", medir); };
  }, [passo]);
  const fileiras = Math.ceil(lista.length / v.colunas);
  // a lista pode ter encolhido desde a última medida
  const de = Math.min(v.de, Math.max(0, fileiras - 1));
  const responder = (m: MetaImagem) => refAcoes?.adicionar({ tipo: "imagem", evento: m.evento, autor: m.autor, hora: m.hora, caminho: m.caminho, nome: m.nome ?? nomeDoArquivo(m.caminho) });
  return (
    <div ref={caixa} className="cv-grade" style={{ height: fileiras * passo - GRADE.vao }}>
      <div className="cv-grade-vista" style={{ top: de * passo, gridTemplateColumns: `repeat(${v.colunas}, minmax(0, 1fr))`, gridAutoRows: GRADE.altura, gap: GRADE.vao }}>
        {lista.slice(de * v.colunas, v.ate * v.colunas).map((m) => (
          <div key={m.caminho} className="cv-miniatura-wrap">
            <button
              className="cv-miniatura"
              onClick={() => abrirImagem(m.caminho, [...lista].reverse(), refAcoes?.adicionar)}
              title="Abrir a imagem"
              onContextMenu={menuDe(() => [
                refAcoes && { rotulo: "Responder a isto", icone: <Reply size={14} />, ao: () => responder(m) },
              ])}
            >
              <img src={urlDaMiniatura(m.caminho, 120)} alt="" decoding="async" />
            </button>
            {refAcoes && (
              <button
                type="button"
                className="cv-miniatura-resp compacto"
                title="Responder a isto"
                onMouseDown={(e) => e.preventDefault()}
                onClick={(e) => { e.stopPropagation(); responder(m); }}
              >
                <Reply size={11} />
              </button>
            )}
          </div>
        ))}
      </div>
    </div>
  );
}

/** As ferramentas da própria conversa (MCP atelier-conversa), em português. */
const NOMES: Record<string, string> = {
  plano: "Atualizou as tarefas", como_mostrar: "Leu o manual de componentes", mostrar: "Desenhou um componente",
  atualizar: "Atualizou um componente", perguntar: "Perguntou a você", conversas: "Olhou as conversas da árvore",
  ler_conversa: "Leu outra conversa", buscar_conversas: "Buscou nas conversas", esperando: "Anotou o que está esperando",
};
function nomeDaFerramenta(t: string) {
  const m = /^(?:MCP Tool:?\s*|mcp__atelier-conversa__|atelier-conversa\s*[.:/_]+\s*)(\w+)$/i.exec(t.trim());
  return m && NOMES[m[1]] ? NOMES[m[1]] : null;
}

/** Título curto da ferramenta: sem os "../../" do Antigravity e com o caminho relativo à pasta da conversa. */
function tituloCurto(t: string, cwd: string | null, nomeFerramenta?: string) {
  const nome = nomeDaFerramenta(t);
  if (nome) return nome;
  // o título pode vir livre (ex.: a descrição do código); o nome da ferramenta também identifica o `executar`
  if (ehExecutarDoAtelier(t, nomeFerramenta)) return "Executou código no atelier";
  let s = t.replace(/(\.\.\/)+/g, "…/");
  if (cwd) s = s.split(cwd.replace(/\/$/, "") + "/").join("");
  return s;
}

/** As ferramentas internas do Antigravity (ler o esquema do MCP, os passos dele): ruído no fio. */
const interna = (e: Ev) => /\.gemini\/antigravity-cli\//.test(e.titulo ?? "") || /^ToolSearch$/.test(e.titulo ?? "");

function iconeDa(e: Ev) {
  if (/^mcp__|^MCP Tool|call_mcp_tool/.test(e.titulo ?? "") || /^mcp__|call_mcp_tool/.test(e.nome ?? "")) return Sparkles;
  return ({ read: FileText, edit: Pencil, delete: Trash2, move: ArrowRight, search: Search, execute: SquareTerminal, think: Brain, fetch: Globe } as Record<string, typeof Wrench>)[e.kind ?? ""] ?? Wrench;
}

const ItemFerramenta = memo(function ItemFerramenta({ e, i, cwd }: { e: Ev; i: number; cwd: string | null }) {
  const pedido = useContext(Pedido);
  const [aberto, setAberto] = useState(false);
  const [destacado, setDestacado] = useState(false);
  const caixa = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (pedido?.evento !== i) return;
    setAberto(true);
    setDestacado(true);
    requestAnimationFrame(() => caixa.current?.scrollIntoView({ behavior: "smooth", block: "center" }));
    const t = setTimeout(() => setDestacado(false), 1600);
    return () => clearTimeout(t);
  }, [pedido, i]);
  const listaDiffs = e.diffs ?? [];
  // Recolhido: calcula só `+N −M` com algoritmo leve O(min(n,m)), sem montar linhas nem intra-linha.
  // Aberto: calcula o diff completo sob demanda e repassa o resultado pronto para `VistaDiff` (sem duplicar).
  const total = useMemo(() => {
    let mais = 0;
    let menos = 0;
    for (const d of listaDiffs) {
      const c = contarLinhasDiff(d.antes, d.depois);
      mais += c.mais;
      menos += c.menos;
    }
    return { mais, menos };
  }, [listaDiffs]);
  const diffsAbertos = useMemo(
    () => (aberto && listaDiffs.length > 0
      ? listaDiffs.map((d) => ({ caminho: d.caminho, antes: d.antes, depois: d.depois, calc: calcularDiffCompleto(d.antes, d.depois) }))
      : null),
    [aberto, listaDiffs],
  );
  const estado = e.status === "failed" ? "erro" : e.status === "completed" ? "ok" : "rodando";
  const Icone = iconeDa(e);
  const temCorpo = !!(listaDiffs.length || e.saida || e.entrada);
  const titulo = tituloCurto(e.titulo || e.nome || "ferramenta", cwd, e.nome);
  // `executar` do MCP atelier (Code Mode): "3 operações · 12 ms" na linha, em vez de só o JSON cru ao abrir
  const resumoExecutar = ehExecutarDoAtelier(e.titulo, e.nome) ? resumoDoExecutar(e.saida) : null;
  const conversa = useContext(IdDaConversa);
  const trecho = (campo: "entrada" | "saida") => e[campo] && (
    <div className="cv-trecho">
      <div className="cv-trecho-cab">
        <span>{campo === "entrada" ? "Entrada" : "Resultado"}{e[`${campo}_arquivo`] ? " · começo" : ""}</span>
        <button title="Abrir ao lado, no visualizador (árvore, procurar, jq)"
          onClick={() => abrirChamada({ conversa, evento: i, ferramenta: e.id ?? "", campo, titulo })}><ExternalLink size={11} /> Abrir</button>
      </div>
      <pre className={`cv-saida${campo === "entrada" ? " cv-entrada" : ""}`}>{e[campo]}</pre>
    </div>
  );
  return (
    <div ref={caixa} className={`cv-ferramenta ${estado}${destacado ? " destacado" : ""}`}>
      <button className="cv-ferr-linha" onClick={() => temCorpo && setAberto(!aberto)} title={titulo}>
        <span className="cv-ferr-icone">{estado === "rodando" ? <Pontinhos /> : <Icone size={13} />}</span>
        <span className="cv-ferr-titulo">{titulo}</span>
        {resumoExecutar && <span className="cv-ferr-resumo">{resumoExecutar}</span>}
        {listaDiffs.length > 0 && (e.desfeitos?.length && e.desfeitos.length >= listaDiffs.length ? <span className="cv-tag-desfeito">desfeito</span> : <Stat {...total} />)}
        {temCorpo && (aberto ? <ChevronDown size={13} /> : <ChevronRight size={13} />)}
      </button>
      {aberto && diffsAbertos && diffsAbertos.map((d) => (
        <div key={d.caminho} className={e.desfeitos?.includes(d.caminho) ? "cv-desfeito" : ""}>
          {(diffsAbertos.length > 1 || e.desfeitos?.includes(d.caminho)) && <div className="cv-diff-arq">{tituloCurto(d.caminho, cwd)}{e.desfeitos?.includes(d.caminho) && <span className="cv-tag-desfeito">desfeito</span>}</div>}
          <VistaDiff antes={d.antes} depois={d.depois} caminho={d.caminho} diffCalculado={d.calc} compacto />
        </div>
      ))}
      {aberto && !listaDiffs.length && trecho("entrada")}
      {aberto && !listaDiffs.length && trecho("saida")}
    </div>
  );
});

/** Os arquivos que o agente mudou nos eventos [desde, ate) e que ainda não foram desfeitos. `volta`: só os que dá para
 *  desfazer (o que mudou por comando não dá: pode ter mudança sua no meio). */
function arquivosDoTurno(eventos: Ev[], desde: number, ate: number, volta = false) {
  const l = new Set<string>(), nao = new Set<string>();
  for (let k = desde; k < ate; k++) {
    const e = eventos[k];
    if (e?.tipo !== "ferramenta") continue;
    for (const d of e.diffs ?? []) if (!e.desfeitos?.includes(d.caminho)) { l.add(d.caminho); if (d.incerto) nao.add(d.caminho); }
  }
  return volta ? [...l].filter((c) => !nao.has(c)) : [...l];
}

const nomeDoArquivo = (c: string) => c.split(/[\\/]/).pop() ?? c;

/** Pergunta e manda desfazer: o turno da mensagem `evento`, ou só `caminho` (na conversa toda). */
async function pedirDesfazer(mandar: (d: Record<string, unknown>) => void, arquivos: string[], o: { evento?: number; caminho?: string }) {
  const lista = arquivos.map((c) => `• ${nomeDoArquivo(c)}`).join("\n");
  const msg = o.caminho
    ? `Desfazer o que o agente mudou em ${nomeDoArquivo(o.caminho)} nesta conversa?\n\nO arquivo volta a ser como era antes (ou some, se foi o agente que criou).`
    : `Desfazer o que o agente mudou nos arquivos neste turno?\n\n${lista}\n\nCada arquivo volta a ser como era antes (ou some, se foi o agente que criou). O agente fica sabendo na próxima mensagem.`;
  if (await confirmar(msg, { confirmar: "Desfazer", perigo: true })) mandar({ op: "desfazer", ...o });
}

/** Um arquivo que uma tarefa da equipe mudou, consolidado numa vista única. */
type ArquivoDaEquipe = { arquivo: string; caminho: string; tarefa: Trabalho; consolidado: DiffConsolidado; mais: number; menos: number; volta: boolean };
const inteiro = (c: string, cwd: string | null) => (/^([\\/]|[A-Za-z]:)/.test(c) || !cwd ? c : `${cwd.replace(/[\\/]$/, "")}/${c}`);

/** Os arquivos da equipe: cada tarefa é lida de novo só quando muda mais alguma coisa. */
function useArquivosDaEquipe(id: number, equipe: Trabalho[] | undefined) {
  const [lidas, setLidas] = useState<Record<number, MudancaDaTarefa[]>>({});
  const vistas = useRef<Record<number, number>>({});
  useEffect(() => { vistas.current = {}; setLidas({}); }, [id]);
  useEffect(() => {
    for (const t of equipe ?? []) {
      if (!t.mudou || vistas.current[t.id] === t.mudou) continue;
      const vez = (vistas.current[t.id] = t.mudou);
      apiConversa.mudancas(id, t.id).then((l) => { if (vistas.current[t.id] === vez) setLidas((x) => ({ ...x, [t.id]: l })); }).catch(() => { if (vistas.current[t.id] === vez) delete vistas.current[t.id]; });
    }
  }, [id, equipe]);
  return useMemo(() => {
    const r: ArquivoDaEquipe[] = [];
    for (const t of equipe ?? []) {
      const m = new Map<string, { arquivo: string; caminho: string; edicoes: Mudanca[]; atual?: string | null; volta: boolean }>();
      for (const d of lidas[t.id] ?? []) {
        const a = m.get(d.arquivo) ?? { arquivo: d.arquivo, caminho: d.caminho, edicoes: [], atual: undefined, volta: true };
        a.edicoes.push(d);
        if (d.atual !== undefined) a.atual = d.atual;
        a.volta = a.volta && !d.incerto;
        m.set(d.arquivo, a);
      }
      for (const a of m.values()) {
        const consolidado = consolidarEdicoes(a.edicoes, a.atual);
        r.push({ arquivo: a.arquivo, caminho: a.caminho, tarefa: t, consolidado, mais: consolidado.mais, menos: consolidado.menos, volta: a.volta });
      }
    }
    return r;
  }, [equipe, lidas]);
}

async function desfazerDaEquipe(id: number, a: ArquivoDaEquipe) {
  if (await confirmar(`Desfazer o que o ${a.tarefa.modelo} mudou em ${nomeDoArquivo(a.arquivo)}, na tarefa "${a.tarefa.tarefa}"?\n\nO arquivo volta a ser como era antes (ou some, se foi ele que criou). O orquestrador fica sabendo na próxima mensagem.`, { confirmar: "Desfazer", perigo: true })) {
    apiConversa.tarefa(id, a.tarefa.id, { acao: "desfazer", caminho: a.caminho }).catch(falhou);
  }
}

/** O que uma tarefa da equipe mudou num arquivo: abre numa janela única consolidada. */
function VerMudanca({ vendo, lista, cwd, fechar }: { vendo: { tarefa: number; arquivo: string; consolidado?: DiffConsolidado }; lista: ArquivoDaEquipe[]; cwd: string | null; fechar: () => void }) {
  const a = lista.find((x) => x.tarefa.id === vendo.tarefa && (x.arquivo === vendo.arquivo || x.caminho === vendo.arquivo));
  const consolidado = a?.consolidado ?? vendo.consolidado;
  useEffect(() => {
    const f = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); fechar(); } };
    window.addEventListener("keydown", f, true);
    return () => window.removeEventListener("keydown", f, true);
  }, [fechar]);
  return createPortal(
    <div className="modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && fechar()}>
      <div className="modal cv-mudanca" role="dialog" aria-label="O que mudou no arquivo">
        <header>
          {a && <Selo agente={a.tarefa.agente} tamanho={18} />}
          <span className="cv-mudanca-nome"><b title={vendo.arquivo}>{tituloCurto(vendo.arquivo, cwd)}</b>{a && <span>{a.tarefa.modelo}: {a.tarefa.tarefa}</span>}</span>
          {consolidado && <Stat mais={consolidado.mais} menos={consolidado.menos} />}
          <button className="btn" onClick={() => abrirArquivo(a?.arquivo ?? inteiro(vendo.arquivo, cwd))}><FileText size={13} /> Abrir o arquivo</button>
          <button className="cv-icone" title="Fechar" onClick={fechar}><X size={16} /></button>
        </header>
        <div className="cv-mudanca-corpo">
          {consolidado ? (
            <VistaDiff consolidado={consolidado} caminho={a?.arquivo ?? vendo.arquivo} modalCheio />
          ) : (
            <p>Não há mudança de texto para mostrar: pode ser uma imagem, ou a mudança já foi desfeita.</p>
          )}
        </div>
      </div>
    </div>, document.body);
}

/** Pergunta se desfaz também os arquivos que o agente mudou de `desde` em diante (null: desistiu). */
async function desfazerDepois(eventos: Ev[], desde: number): Promise<boolean | null> {
  const depois = [...new Set([...arquivosDoTurno(eventos, desde, eventos.length, true), ...eventos.slice(desde).flatMap((e) => (e?.tipo === "retorno" ? (e.tarefas ?? []).flatMap((t) => t.arquivos) : []))])];
  if (!depois.length) return false;
  const lista = depois.slice(0, 12).map((c) => `• ${nomeDoArquivo(c)}`).join("\n") + (depois.length > 12 ? `\n… e mais ${depois.length - 12}` : "");
  return confirmar(`Depois deste ponto o agente mudou arquivos:\n\n${lista}\n\nDesfazer essas mudanças também? (Desfazer apaga as mudanças; Deixar mantém os arquivos como estão)`, { confirmar: "Desfazer", cancelar: "Deixar", perigo: true });
}

/** A conversa volta ao evento `i` (`seq` absoluto no servidor; o que veio depois sai). */
async function voltarAte(mandar: (d: Record<string, unknown>) => void, eventos: Ev[], i: number, baseSeq = 0) {
  if (!(await confirmar("Voltar a conversa até aqui?\n\nO que veio depois sai da conversa, e a próxima mensagem segue deste ponto.", { confirmar: "Voltar", perigo: true }))) return;
  const desfazer = await desfazerDepois(eventos, Math.max(0, seqParaLocal(i + 1, baseSeq)));
  mandar({ op: "voltar", evento: i, desfazer: !!desfazer });
}

/** Outra conversa com tudo até o evento `i`. */
async function ramoAte(id: number, i: number) {
  try {
    const r = await req<{ id: number }>("POST", `/conversas/${id}/ramo`, { evento: i });
    abrir({ v: "conversa", id: r.id }, true);
  } catch (e) {
    falhou(e);
  }
}

function listaItensIgual(a: { e: Ev; i: number }[], b: { e: Ev; i: number }[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let k = 0; k < a.length; k++) {
    if (a[k].i !== b[k].i || a[k].e !== b[k].e) return false;
  }
  return true;
}

const SEM_FILHOS: { e: Ev; i: number }[] = [];
const SEM_STRINGS: string[] = [];

/** Muitas ferramentas seguidas viram "N passos" recolhidos (abre se a lista de arquivos pedir um diff de dentro). */
const Passos = memo(function Passos({ itens, cwd, ativo }: { itens: { e: Ev; i: number }[]; cwd: string | null; ativo: boolean }) {
  const pedido = useContext(Pedido);
  const [aberto, setAberto] = useState(false);
  const dentro = pedido != null && itens.some((x) => x.i === pedido.evento);
  useEffect(() => { if (dentro) setAberto(true); }, [dentro, pedido]);
  const ultimo = itens[itens.length - 1].e;
  if (aberto || ativo) {
    return (
      <div className="cv-passos aberto">
        {!ativo && <button className="cv-passos-cab" onClick={() => setAberto(false)}><ChevronDown size={13} /> {itens.length} passos</button>}
        {itens.map(({ e, i }) => <ItemFerramenta key={i} e={e} i={i} cwd={cwd} />)}
      </div>
    );
  }
  return (
    <button className="cv-passos-cab fechado" onClick={() => setAberto(true)}>
      <ChevronRight size={13} /> {itens.length} passos <span className="cv-fraco">· {tituloCurto(ultimo.titulo || "", cwd)}</span>
    </button>
  );
}, (prev, next) => prev.cwd === next.cwd && prev.ativo === next.ativo && listaItensIgual(prev.itens, next.itens));

const tempo = (ms?: number) => (ms == null ? "" : ms < 60_000 ? `${Math.max(1, Math.round(ms / 1000))} s` : `${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`);
const ESTADO_SUB: Record<Sub["estado"], string> = { rodando: "trabalhando", feito: "terminou", erro: "falhou", parado: "parado" };

/** Um subagente: o que pediram a ele, os passos dele (quando o agente conta) e o resultado. */
const Subagente = memo(function Subagente({ e, i, filhos, cwd }: { e: Ev; i: number; filhos: { e: Ev; i: number }[]; cwd: string | null }) {
  const s = e.sub!;
  const pedido = useContext(Pedido);
  const [aberto, setAberto] = useState(false);
  const [verPedido, setVerPedido] = useState(false);
  const [destacado, setDestacado] = useState(false);
  const caixa = useRef<HTMLDivElement>(null);
  const alvo = pedido != null && (pedido.evento === i || filhos.some((f) => f.i === pedido.evento));
  useEffect(() => {
    if (!alvo) return;
    setAberto(true);
    if (pedido!.evento !== i) return; // o passo de dentro rola sozinho
    setDestacado(true);
    requestAnimationFrame(() => caixa.current?.scrollIntoView({ behavior: "smooth", block: "center" }));
    const t = setTimeout(() => setDestacado(false), 1600);
    return () => clearTimeout(t);
  }, [alvo, pedido, i]);
  const rodando = s.estado === "rodando";
  const ultimo = [...filhos].reverse().find((f) => f.e.titulo)?.e;
  const numeros = [tempo(s.ms), s.passos != null ? `${s.passos} ${s.passos === 1 ? "passo" : "passos"}` : filhos.length ? `${filhos.length} ${filhos.length === 1 ? "passo" : "passos"}` : "", s.tokens ? `${Math.round(s.tokens / 1000)} mil tokens` : ""].filter(Boolean).join(" · ");
  return (
    <div ref={caixa} className={`cv-sub ${s.estado}${destacado ? " destacado" : ""}`}>
      <button className="cv-sub-linha" onClick={() => setAberto(!aberto)}>
        <span className="cv-sub-icone">
          {rodando ? <Pontinhos /> : s.estado === "feito" ? <Check size={14} /> : s.estado === "erro" ? <X size={14} /> : <Square size={11} />}
        </span>
        <span className="cv-sub-nome">{s.nome || "Subagente"}</span>
        {s.tipo && <span className="cv-sub-tipo">{s.tipo}</span>}
        <span className="cv-sub-estado">
          {rodando && ultimo ? tituloCurto(ultimo.titulo ?? "", cwd) : numeros || ESTADO_SUB[s.estado]}
        </span>
        {aberto ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
      </button>
      {aberto && (
        <div className="cv-sub-corpo">
          {s.pedido && (
            <button className="cv-sub-pedido" onClick={() => setVerPedido(!verPedido)} title="O que o agente pediu a este subagente">
              {verPedido ? <ChevronDown size={12} /> : <ChevronRight size={12} />} Pedido
              {!verPedido && <span className="cv-fraco"> · {s.pedido.slice(0, 120)}</span>}
            </button>
          )}
          {verPedido && s.pedido && <div className="cv-sub-texto"><Markdown texto={s.pedido} /></div>}
          {filhos.map(({ e: f, i: fi }) => <ItemFerramenta key={fi} e={f} i={fi} cwd={cwd} />)}
          {!filhos.length && (rodando || !s.resultado) && (
            <div className="cv-fraco cv-sub-nota">
              {rodando ? "O agente não mostra os passos deste subagente enquanto ele trabalha." : "O agente não mostra os passos nem o resultado deste subagente; o que ele trouxe está na resposta do agente."}
            </div>
          )}
          {s.resultado && <div className="cv-sub-texto cv-sub-resultado"><Markdown texto={s.resultado} /></div>}
        </div>
      )}
    </div>
  );
}, (prev, next) => prev.e === next.e && prev.i === next.i && prev.cwd === next.cwd && listaItensIgual(prev.filhos, next.filhos));

function Pensamento({ e, i }: { e: Ev; i: number }) {
  const [aberto, setAberto] = useState(false);
  const delta = useDeltaTexto(i);
  const fim = delta?.fim ?? e.fim;
  const texto = delta ? (e.texto ?? "") + delta.texto : (e.texto ?? "");
  const seg = e.hora && fim ? Math.max(1, Math.round((new Date(fim).getTime() - new Date(e.hora).getTime()) / 1000)) : null;
  return (
    <div className="cv-pensamento">
      <button onClick={() => setAberto(!aberto)}><Brain size={13} /> {seg ? `Pensou por ${seg} s` : "Pensou"} {aberto ? <ChevronDown size={12} /> : <ChevronRight size={12} />}</button>
      {aberto && <p>{texto}</p>}
    </div>
  );
}

function Permissao({ e, i, mandar, yolo, ehRemota }: { e: Ev; i: number; mandar: (d: Record<string, unknown>) => void; yolo: boolean; ehRemota: boolean }) {
  if (e.plano != null) {
    const ops = e.opcoes ?? [];
    const recusa = ops.find((o) => o.tipo.startsWith("reject"));
    // aprovar: no YOLO (somente local), a opção que segue sem pedir licença; no remoto, nunca allow_always/bypass!
    const aprova = (ehRemota
      ? ops.find((o) => o.tipo === "allow_once") ?? ops.find((o) => o.tipo.startsWith("allow") && !ehOpcaoAllowAlways(o))
      : yolo
        ? ops.find((o) => /bypass/i.test(o.id)) ?? ops.find((o) => o.tipo === "allow_always")
        : ops.find((o) => o.tipo === "allow_once")) ?? ops.find((o) => o.tipo.startsWith("allow") && (!ehRemota || !ehOpcaoAllowAlways(o)));
    const respondida = e.resposta != null;
    const aprovado = respondida && e.resposta !== recusa?.id;
    return (
      <div className="cv-cartao cv-plano-aprovar">
        <div className="cv-cartao-titulo"><ListChecks size={14} /> Plano do {nomeDo(e.agente)}</div>
        <div className="cv-plano-texto"><Markdown texto={e.plano} /></div>
        {respondida ? (
          <div className="cv-fraco">{aprovado ? "Aprovado: o agente está executando." : "Você pediu para continuar planejando."}</div>
        ) : (
          <div className="cv-permissao-botoes">
            {aprova && <button className="cv-botao" onClick={() => mandar({ op: "permissao", evento: i, opcao: aprova.id })}><Check size={14} /> Aprovar e executar</button>}
            {recusa && <button className="cv-opcao" onClick={() => mandar({ op: "permissao", evento: i, opcao: recusa.id })}><span><b>Continuar planejando</b></span></button>}
          </div>
        )}
        {!respondida && <div className="cv-fraco cv-dica-plano">Para ajustar, clique em Continuar planejando e escreva o que mudar.</div>}
      </div>
    );
  }
  return (
    <div className="cv-cartao cv-pergunta">
      <div className="cv-cartao-titulo"><ShieldCheck size={14} /> {nomeDo(e.agente)} quer: {e.titulo}</div>
      {e.comando && <pre className="cv-saida">{e.comando}</pre>}
      <div className="cv-permissao-botoes">
        {(e.opcoes ?? []).map((o) => {
          const bloqueadaRemoto = ehRemota && ehOpcaoAllowAlways(o);
          return (
            <button
              key={o.id}
              className={`cv-opcao${e.resposta === o.id ? " escolhida" : ""}${bloqueadaRemoto ? " bloqueada-remoto" : ""}`}
              disabled={e.resposta != null || bloqueadaRemoto}
              title={bloqueadaRemoto ? MOTIVO_ALLOW_ALWAYS_REMOTO : undefined}
              onClick={() => !bloqueadaRemoto && mandar({ op: "permissao", evento: i, opcao: o.id })}
            >
              <span><b>{bloqueadaRemoto && <Lock size={11} style={{ marginRight: 4, verticalAlign: -1 }} />}{o.nome}</b></span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

function Componente({ e, i, mandar }: { e: Ev; i: number; mandar: (d: Record<string, unknown>) => void }) {
  const s = e.spec as { tipo: string; codigo?: string; titulo?: string | null };
  if (s.tipo !== "openui" || !s.codigo) return <pre className="cv-saida">{JSON.stringify(s, null, 1)}</pre>;
  return (
    <div className="cv-componente">
      <Suspense fallback={<div className="cv-fraco"><Loader2 size={13} className="cv-gira" /> desenhando…</div>}>
        <Programa codigo={s.codigo} quem={nomeDo(e.agente)} usado={e.usado} valores={e.valores}
          aoAgir={(texto, valores) => { mandar({ op: "usado", evento: i, valores }); mandar({ op: "enviar", texto, anexos: [] }); }} />
      </Suspense>
    </div>
  );
}

/** Começa um turno: uma mensagem do Paulo, ou um chamado do chat (os campos dele: CartaoChamado.tsx). */
const abreTurno = (e?: Ev) => e?.tipo === "usuario" || e?.tipo === "chamado";
const chamadoDe = (e?: Ev) => (e?.tipo === "chamado" ? (e as unknown as Chamado) : null);

type Grupo = { t: "solto"; e: Ev; i: number } | { t: "bloco"; agente: string; hora?: string; itens: { e: Ev; i: number }[]; parado?: boolean };

/** Tudo o que um agente faz entre duas mensagens do Paulo (ou uma troca) vira um bloco só. Também abre bloco novo:
 * a resposta a uma pergunta ou formulário (vai ao agente sem balão: o cartão já mostra) e o agente falando fora de
 * um turno (`novo_bloco`: um subagente em segundo plano que acabou), mesmo que o agente seja o mesmo. */
function agrupar(eventos: Ev[], inicial: string, pais: Set<string>, baseSeq = 0): Grupo[] {
  const grupos: Grupo[] = [];
  let atual = inicial;
  eventos.forEach((e, idx) => {
    const i = localParaSeq(idx, baseSeq);
    if (!e || e.oculta) return;
    if (e.pai && pais.has(e.pai)) return;
    // o turno foi interrompido: quem diz é a última linha do bloco dele (se ele chegou a falar)
    if (e.tipo === "aviso" && !e.agente && e.texto === "Parado.") {
      const g = grupos[grupos.length - 1];
      if (g?.t === "bloco") { g.parado = true; return; }
    }
    if (
      e.tipo === "usuario" ||
      e.tipo === "retorno" ||
      e.tipo === "chamado" ||
      e.tipo === "troca" ||
      e.tipo === "assunto" ||
      e.tipo === "sugestao_assunto" ||
      (e.tipo === "aviso" && !e.agente)
    ) {
      if (e.tipo === "troca" && e.para) atual = e.para;
      grupos.push({ t: "solto", e, i });
      return;
    }
    if (e.tipo === "ferramenta" && interna(e)) return;
    // a ferramenta de pergunta nativa vira o formulário (o cartão dela seria repetido)
    if (e.tipo === "ferramenta" && (e.nome === "AskUserQuestion" || e.nome === "request_user_input" || e.nome === "ask_user" || e.nome === "ask_question")) return;
    if (e.agente) atual = e.agente;
    const ultimo = grupos[grupos.length - 1];
    if (ultimo?.t === "bloco" && ultimo.agente === atual && !e.novo_bloco) ultimo.itens.push({ e, i });
    else grupos.push({ t: "bloco", agente: atual, hora: e.hora, itens: [{ e, i }] });
  });
  return grupos;
}

/** Etiquetas de referência dentro do balão de uma mensagem enviada: clicar leva ao original no chat;
 *  se o original sumiu, continua mostrando a cópia preservada (ou abre a imagem) sem quebrar. */
function ReferenciasNoBalao({ lista }: { lista: Referencia[] }) {
  const refAcoes = useContext(ReferenciaContext);
  const [aberta, setAberta] = useState<number | null>(null);
  if (!lista.length) return null;
  const clicar = (r: Referencia, k: number) => {
    if (refAcoes?.irPara(r)) {
      setAberta(null);
      return;
    }
    if (r.tipo === "imagem" && r.caminho) {
      const src = /^https?:|^data:|^blob:/.test(r.caminho) ? r.caminho : urlDoArquivo(r.caminho);
      verImagem([{ src, nome: r.nome ?? nomeDoArquivo(r.caminho), responder: refAcoes ? () => refAcoes.adicionar(r) : undefined }], 0);
      return;
    }
    setAberta((a) => (a === k ? null : k));
  };
  const imgUrl = (c: string) => (/^https?:|^data:|^blob:/.test(c) ? { mini: c, previa: c } : { mini: urlDaMiniatura(c, 120), previa: urlDaMiniatura(c, 720) });
  return (
    <div className="cv-refs-balao">
      {lista.map((r, k) => {
        const quem = rotuloAutorReferencia(r.autor);
        const rotulo = r.tipo === "imagem"
          ? (r.nome ?? (r.caminho ? nomeDoArquivo(r.caminho) : "Imagem"))
          : (primeiraLinha(r.texto, 68) || r.nome || "Mensagem");
        const u = r.tipo === "imagem" && r.caminho ? imgUrl(r.caminho) : null;
        return (
          <Fragment key={k}>
            <button
              type="button"
              className={`cv-ref-chip cv-ref-msg${aberta === k ? " aberta" : ""}`}
              title={tituloReferencia(r)}
              onClick={() => clicar(r, k)}
            >
              {u ? <Figurinha mini={u.mini} previa={u.previa} /> : r.tipo === "imagem" ? <IconeImagem size={12} /> : <Reply size={11} className="cv-ref-ic" />}
              {quem && <span className="cv-ref-autor">{quem}</span>}
              <span className="cv-ref-texto">{rotulo}</span>
            </button>
            {aberta === k && r.texto && (
              <div className="cv-ref-copia">
                <div className="cv-ref-copia-cab">
                  <span>{quem ? `${quem}${r.hora ? ` · ${hora(r.hora)}` : ""}` : hora(r.hora)}</span>
                  <span className="cv-fraco">original não está mais na conversa</span>
                </div>
                <div className="cv-ref-copia-texto">{r.texto}</div>
              </div>
            )}
          </Fragment>
        );
      })}
    </div>
  );
}

function MsgUsuario({ e, i, reusar, mandar, eventosRef, baseSeqRef }: { e: Ev; i: number; reusar: (t: string) => void; mandar: (d: Record<string, unknown>) => void; eventosRef: React.RefObject<Ev[]>; baseSeqRef: React.RefObject<number> }) {
  const refAcoes = useContext(ReferenciaContext);
  const raiz = useRef<HTMLDivElement>(null);
  const [editando, setEditando] = useState<string | null>(null);
  const caixa = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (editando == null || !caixa.current) return;
    caixa.current.style.height = "auto";
    caixa.current.style.height = `${caixa.current.scrollHeight}px`;
  }, [editando]);
  const reenviar = async () => {
    const t = editando?.trim();
    if (!t) return;
    const eventos = eventosRef.current;
    const localIdx = seqParaLocal(i, baseSeqRef.current);
    const depois = localIdx >= 0 && eventos.length > localIdx + 1;
    if (depois && !(await confirmar("Reenviar a mensagem editada?\n\nO que veio depois dela sai da conversa, e o agente responde à versão nova.", { confirmar: "Reenviar", perigo: true }))) return;
    const desfazer = depois ? await desfazerDepois(eventos, localIdx + 1) : false;
    mandar({ op: "editar", evento: i, texto: t, desfazer: !!desfazer });
    setEditando(null);
  };
  if (editando != null) {
    return (
      <div className="cv-msg cv-usuario cv-editando">
        <textarea ref={caixa} className="cv-balao cv-balao-edicao" value={editando} autoFocus
          onChange={(x) => { setEditando(x.target.value); x.target.style.height = "auto"; x.target.style.height = `${x.target.scrollHeight}px`; }}
          onKeyDown={(x) => {
            if (x.key === "Escape") setEditando(null);
            if (x.key === "Enter" && !x.shiftKey) { x.preventDefault(); reenviar(); }
          }} />
        <div className="cv-edicao-botoes">
          <button className="cv-opcao" onClick={() => setEditando(null)}><span><b>Cancelar</b></span></button>
          <button className="cv-botao" onClick={reenviar} disabled={!editando.trim()}><Check size={14} /> Reenviar</button>
        </div>
      </div>
    );
  }
  const temTexto = !!e.texto?.trim();
  const temRefs = !!e.referencias?.length;
  const temBalao = temTexto || temRefs;
  const aHora = <time className="cv-hora" dateTime={e.hora}>{hora(e.hora)}</time>;
  const anexos = !!e.anexos?.length && (
    <div className="cv-anexos cv-anexos-msg">
      {e.anexos.map((a, k) => <AnexoDaMensagem key={k} a={a} juntos={e.anexos!} evento={i} hora={e.hora} />)}
      {!temBalao && aHora}
    </div>
  );
  const copiarDita = () => navigator.clipboard.writeText(e.texto ?? "").then(() => avisar("Copiado."));
  const responderInteira = () => {
    if (!refAcoes) return;
    if (temTexto) {
      refAcoes.adicionar({ tipo: "mensagem", evento: i, autor: "usuario", hora: e.hora, texto: e.texto });
      return;
    }
    const primeiraImg = e.anexos?.find((a) => a.caminho && ehImagem(a));
    if (primeiraImg?.caminho) {
      refAcoes.adicionar({ tipo: "imagem", evento: i, autor: "usuario", hora: e.hora, caminho: primeiraImg.caminho, nome: primeiraImg.nome ?? nomeDoArquivo(primeiraImg.caminho) });
    }
  };
  const responderTrecho = (trecho: string) => {
    refAcoes?.adicionar({ tipo: "trecho", evento: i, autor: "usuario", hora: e.hora, texto: trecho });
    window.getSelection()?.removeAllRanges();
  };
  const responderHover = () => {
    const sel = selecaoDentroDe(raiz.current);
    if (sel) responderTrecho(sel);
    else responderInteira();
  };
  const podeResponder = !!refAcoes && (temTexto || !!e.anexos?.some((a) => a.caminho && ehImagem(a)));
  return (
    <div
      ref={raiz}
      className="cv-msg cv-usuario"
      data-ref-evento={i}
      data-ref-autor="usuario"
      data-ref-hora={e.hora ?? ""}
      onContextMenu={menuDe(() => {
        const sel = selecaoDentroDe(raiz.current);
        return [
          refAcoes && !!sel && { rotulo: "Responder ao trecho selecionado", icone: <Reply size={14} />, ao: () => responderTrecho(sel) },
          podeResponder && { rotulo: sel ? "Responder à mensagem inteira" : "Responder a isto", icone: <Reply size={14} />, ao: responderInteira },
          { rotulo: "Editar e reenviar", icone: <Pencil size={14} />, ao: () => setEditando(e.texto ?? "") },
          { rotulo: "Copiar para a caixa de escrever", icone: <ArrowDownToLine size={14} />, ao: () => reusar(e.texto ?? "") },
          { rotulo: "Copiar a mensagem", icone: <Copy size={14} />, ao: copiarDita },
        ];
      })}
    >
      <div className="cv-linha-balao">
        <div className="cv-acoes-msg">
          {podeResponder && <button title="Responder a isto" onMouseDown={(ev) => ev.preventDefault()} onClick={responderHover}><Reply size={12} /></button>}
          <button title="Editar aqui e reenviar (o que veio depois sai)" onClick={() => setEditando(e.texto ?? "")}><Pencil size={12} /></button>
          <button title="Copiar para a caixa de escrever" onClick={() => reusar(e.texto ?? "")}><ArrowDownToLine size={12} /></button>
          <button title="Copiar" onClick={copiarDita}><Copy size={12} /></button>
        </div>
        {temBalao ? <div className="cv-balao">
          {!!e.empurrada && <span className="cv-empurrada"><Zap size={11} /> {e.empurrada > 1 ? `Empurrada · ${e.empurrada} mensagens juntas` : "Empurrada"}</span>}
          {temRefs && <ReferenciasNoBalao lista={e.referencias!} />}
          {temTexto ? <>{e.texto}<span className="cv-hora-vao" aria-hidden /></> : <span className="cv-hora-vao" aria-hidden />}
          {aHora}</div> : anexos}
      </div>
      {temBalao && anexos}
    </div>
  );
}

function stringsIguais(a: string[], b: string[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let k = 0; k < a.length; k++) if (a[k] !== b[k]) return false;
  return true;
}

function mapasFilhosIguais(a: Map<string, { e: Ev; i: number }[]> | null, b: Map<string, { e: Ev; i: number }[]> | null): boolean {
  if (a === b) return true;
  if (!a || !b || a.size !== b.size) return false;
  for (const [k, v] of a) {
    const o = b.get(k);
    if (!o || !listaItensIgual(v, o)) return false;
  }
  return true;
}

interface BlocoAgenteProps {
  agente: string;
  horaInicio?: string;
  parado?: boolean;
  paradoPorEmpurrada: boolean;
  itens: { e: Ev; i: number }[];
  filhosSub: Map<string, { e: Ev; i: number }[]> | null;
  cwd: string | null;
  yolo: boolean;
  conversaId: number;
  ultimoBloco: boolean;
  ocupadoNoBloco: boolean;
  fimDoTurno: boolean;
  mostrarHora: boolean;
  ehUltimoNoFio: boolean;
  turnoInicio: number;
  ate: number;
  mudados: string[];
  voltam: string[];
  doChat: boolean;
  chamadoResposta?: number;
  chamadoCanal?: number;
  trab: React.ReactNode;
  mandar: (d: Record<string, unknown>) => void;
  eventosRef: React.RefObject<Ev[]>;
  baseSeqRef: React.RefObject<number>;
  ehRemota: boolean;
}

const BlocoAgente = memo(function BlocoAgente({
  agente, horaInicio, parado: foiParado, paradoPorEmpurrada, itens, filhosSub, cwd, yolo, conversaId,
  ultimoBloco, ocupadoNoBloco, fimDoTurno, mostrarHora, ehUltimoNoFio, turnoInicio, ate, mudados, voltam,
  doChat, chamadoResposta, chamadoCanal, trab, mandar, eventosRef, baseSeqRef, ehRemota,
}: BlocoAgenteProps) {
  const refAcoes = useContext(ReferenciaContext);
  // ferramentas seguidas: 3 ou mais viram "N passos"
  const partes: React.ReactNode[] = [];
  let k = 0;
  while (k < itens.length) {
    if (itens[k].e.sub) {
      let f = k;
      while (f < itens.length && itens[f].e.sub) f++;
      const seq = itens.slice(k, f);
      partes.push(
        <div key={`s${seq[0].i}`} className="cv-subagentes">
          {seq.length > 1 && <div className="cv-subagentes-cab"><Bot size={13} /> {seq.length} agentes em paralelo</div>}
          {seq.map(({ e, i }) => <Subagente key={i} e={e} i={i} filhos={filhosSub?.get(e.id ?? "") ?? SEM_FILHOS} cwd={cwd} />)}
        </div>,
      );
      k = f;
      continue;
    }
    if (itens[k].e.tipo === "ferramenta") {
      let f = k;
      while (f < itens.length && itens[f].e.tipo === "ferramenta" && !itens[f].e.sub) f++;
      const seq = itens.slice(k, f);
      const ativo = ultimoBloco && f === itens.length && ocupadoNoBloco;
      if (seq.length >= 3 && !ativo) partes.push(<Passos key={`p${seq[0].i}`} itens={seq} cwd={cwd} ativo={false} />);
      else seq.forEach(({ e, i }) => partes.push(<ItemFerramenta key={i} e={e} i={i} cwd={cwd} />));
      // as imagens que essas ferramentas trouxeram ficam à vista (mesmo com os passos recolhidos)
      const imgs = [...new Set(seq.flatMap(({ e }) => e.imagens ?? []))];
      const primeiraComImg = seq.find(({ e }) => e.imagens?.length);
      if (imgs.length) partes.push(<Miniaturas key={`m${seq[0].i}`} lista={imgs} evento={primeiraComImg?.i ?? seq[0].i} autor={primeiraComImg?.e.agente ?? seq[0].e.agente} hora={primeiraComImg?.e.hora ?? seq[0].e.hora} />);
      k = f;
      continue;
    }
    const { e, i } = itens[k];
    if (e.tipo === "texto" && tevePerguntaAntes(itens, k) && tampaoAposPergunta(e.texto)) {
      k++;
      continue;
    }
    const emStreaming = ultimoBloco && ocupadoNoBloco && k === itens.length - 1;
    partes.push(<EventoDoBloco key={i} e={e} i={i} mandar={mandar} yolo={yolo} doChat={doChat} conversa={conversaId} ehRemota={ehRemota} emStreaming={emStreaming} />);
    k++;
  }

  // a hora em que o bloco acabou, no canto direito embaixo (enquanto ele trabalha, ainda não há)
  const ultimoEv = itens[itens.length - 1].e;
  const acabou = ultimoEv.acabou ?? ultimoEv.hora;
  const horaDoFim = mostrarHora && <time className="cv-hora" dateTime={acabou} title={`Começou às ${hora(horaInicio)}`}>{hora(acabou)}</time>;
  const parado = foiParado && (
    <span className="cv-parado"><Square size={9} fill="currentColor" /> {paradoPorEmpurrada ? "Parado por outra mensagem" : "Parado"}</span>
  );
  const stream = useContext(StreamTextoContext);
  const textosBloco = itens.filter(({ e }, idx) =>
    e.tipo === "texto"
    && (e.texto?.trim() || (ultimoBloco && ocupadoNoBloco))
    && !(doChat && calado(e.texto))
    && !(tevePerguntaAntes(itens, idx) && tampaoAposPergunta(e.texto)),
  );
  const lerDito = () => textosBloco
    .map(({ e, i }) => ((e.texto ?? "") + (stream?.obter(i)?.texto ?? "")).trim())
    .filter(Boolean)
    .join("\n\n");
  const dito = lerDito();
  const primeiroTexto = textosBloco[0];
  const responderBloco = (blocoEl?: Element | null) => {
    const atualDito = lerDito();
    if (!refAcoes || !atualDito) return;
    const sel = blocoEl ? selecaoDentroDe(blocoEl) : "";
    if (sel) {
      refAcoes.adicionar({ tipo: "trecho", evento: primeiroTexto?.i ?? itens[0].i, autor: agente, hora: primeiroTexto?.e.hora ?? horaInicio, texto: sel });
      window.getSelection()?.removeAllRanges();
    } else {
      refAcoes.adicionar({ tipo: "mensagem", evento: primeiroTexto?.i ?? itens[0].i, autor: agente, hora: primeiroTexto?.e.hora ?? horaInicio, texto: atualDito });
    }
  };
  const botaoResponder = dito && refAcoes && (
    <button
      type="button"
      title="Responder a isto"
      onMouseDown={(ev) => ev.preventDefault()}
      onClick={(ev) => responderBloco(ev.currentTarget.closest(".cv-bloco"))}
    >
      <Reply size={12} /> Responder
    </button>
  );
  let rodape: React.ReactNode = (parado || horaDoFim || botaoResponder) && (
    <div className="cv-turno-rodape">{parado}{botaoResponder && <span className="cv-turno-acoes">{botaoResponder}</span>}{horaDoFim}</div>
  );
  if (fimDoTurno) {
    rodape = (
      <div className="cv-turno-rodape">
        {parado}
        {mudados.length > 0 && (
          <>
            <Pencil size={12} /> {mudados.length === 1 ? `mudou ${nomeDoArquivo(mudados[0])}` : `mudou ${mudados.length} arquivos`}
            {voltam.length > 0 && <button onClick={() => pedirDesfazer(mandar, voltam, turnoInicio >= 0 ? { evento: turnoInicio } : {})} title={voltam.length < mudados.length ? `Voltam a ser como eram antes deste turno: ${voltam.map(nomeDoArquivo).join(", ")}. Os outros mudaram por comando de terminal, e esses o atelier não desfaz` : "Os arquivos voltam a ser como eram antes deste turno"}>
              <Undo2 size={12} /> Desfazer
            </button>}
          </>
        )}
        <span className="cv-turno-acoes">
          {botaoResponder}
          {!ehUltimoNoFio && (
            <button onClick={() => voltarAte(mandar, eventosRef.current, ate - 1, baseSeqRef.current)} title="A conversa volta a este ponto: o que veio depois sai, e a próxima mensagem segue daqui">
              <History size={12} /> Voltar até aqui
            </button>
          )}
          <button onClick={() => ramoAte(conversaId, ate - 1)} title="Abre outra conversa com tudo até aqui; esta fica como está">
            <GitBranch size={12} /> Nova conversa daqui
          </button>
        </span>
        {horaDoFim}
      </div>
    );
  }
  // o botão direito na resposta: o que o alto e o rodapé dela já oferecem
  const acoesDoBloco = () => {
    const blocoEl = document.querySelector(`[data-ref-bloco="${itens[0].i}"]`);
    const sel = selecaoDentroDe(blocoEl);
    const atualDito = lerDito();
    return [
      refAcoes && !!sel && { rotulo: "Responder ao trecho selecionado", icone: <Reply size={14} />, ao: () => { refAcoes.adicionar({ tipo: "trecho", evento: primeiroTexto?.i ?? itens[0].i, autor: agente, hora: primeiroTexto?.e.hora ?? horaInicio, texto: sel }); window.getSelection()?.removeAllRanges(); } },
      refAcoes && !!atualDito && { rotulo: sel ? "Responder à resposta inteira" : "Responder a isto", icone: <Reply size={14} />, ao: () => refAcoes.adicionar({ tipo: "mensagem", evento: primeiroTexto?.i ?? itens[0].i, autor: agente, hora: primeiroTexto?.e.hora ?? horaInicio, texto: atualDito }) },
      !!atualDito && { rotulo: "Copiar a resposta inteira", icone: <Copy size={14} />, ao: () => navigator.clipboard.writeText(atualDito).then(() => avisar("Copiado.")) },
      fimDoTurno && voltam.length > 0 && { rotulo: "Desfazer o que mudou nos arquivos", icone: <Undo2 size={14} />, ao: () => pedirDesfazer(mandar, voltam, turnoInicio >= 0 ? { evento: turnoInicio } : {}) },
      fimDoTurno && !ehUltimoNoFio && { rotulo: "Voltar até aqui", icone: <History size={14} />, ao: () => voltarAte(mandar, eventosRef.current, ate - 1, baseSeqRef.current) },
      fimDoTurno && { rotulo: "Nova conversa daqui", icone: <GitBranch size={14} />, ao: () => ramoAte(conversaId, ate - 1) },
    ];
  };
  return (
    <div className={`cv-bloco ag-${agente}`} data-ref-bloco={itens[0].i} onContextMenu={menuDe(acoesDoBloco)}>
      <div className="cv-autor"><Selo agente={agente} /> <b>{nomeDo(agente)}</b>
        {dito && (
          <div className="cv-autor-acoes">
            <Copiar className="cv-copiar-tudo" titulo="Copiar a resposta inteira" texto={lerDito} />
          </div>
        )}
      </div>
      {partes}
      {fimDoTurno && chamadoResposta && chamadoCanal != null && <Publicada canal={chamadoCanal} mensagem={chamadoResposta} />}
      {trab}
      {rodape}
    </div>
  );
}, (prev, next) =>
  prev.agente === next.agente
  && prev.horaInicio === next.horaInicio
  && prev.parado === next.parado
  && prev.paradoPorEmpurrada === next.paradoPorEmpurrada
  && prev.cwd === next.cwd
  && prev.yolo === next.yolo
  && prev.conversaId === next.conversaId
  && prev.ultimoBloco === next.ultimoBloco
  && prev.ocupadoNoBloco === next.ocupadoNoBloco
  && prev.fimDoTurno === next.fimDoTurno
  && prev.mostrarHora === next.mostrarHora
  && prev.ehUltimoNoFio === next.ehUltimoNoFio
  && prev.turnoInicio === next.turnoInicio
  && prev.ate === next.ate
  && prev.doChat === next.doChat
  && prev.chamadoResposta === next.chamadoResposta
  && prev.chamadoCanal === next.chamadoCanal
  && prev.trab === next.trab
  && prev.mandar === next.mandar
  && prev.eventosRef === next.eventosRef
  && prev.baseSeqRef === next.baseSeqRef
  && prev.ehRemota === next.ehRemota
  && listaItensIgual(prev.itens, next.itens)
  && stringsIguais(prev.mudados, next.mudados)
  && stringsIguais(prev.voltam, next.voltam)
  && mapasFilhosIguais(prev.filhosSub, next.filhosSub),
);

/** As mensagens. `memo`: trocar de aba ou escrever na caixa não redesenha a conversa inteira, só o que chega nela. */
const Fio = memo(FioSolto);
function FioSolto({
  eventos,
  baseSeq = 0,
  temMaisServidor = false,
  carregandoAnteriores = false,
  meta,
  mandar,
  reusar,
  ehRemota,
  janelaVisiveis,
  carregarAnteriores,
}: {
  eventos: Ev[];
  baseSeq?: number;
  temMaisServidor?: boolean;
  carregandoAnteriores?: boolean;
  meta: Meta;
  mandar: (d: Record<string, unknown>) => void;
  reusar: (t: string) => void;
  ehRemota: boolean;
  janelaVisiveis: number;
  carregarAnteriores: () => void;
}) {
  const eventosRef = useRef(eventos);
  eventosRef.current = eventos;
  const baseSeqRef = useRef(baseSeq);
  baseSeqRef.current = baseSeq;
  const cwd = meta.conversa.cwd;
  const inicial = useMemo(() => eventos.find((e) => e?.agente)?.agente ?? meta.conversa.agente, [eventos, meta.conversa.agente]);
  // subagentes: os passos de dentro saem do fio e vão para o cartão do subagente que os lançou (sempre indexado por `seq` absoluto)
  const filhos = useMemo(() => {
    const m = new Map<string, { e: Ev; i: number }[]>();
    eventos.forEach((e, idx) => {
      if (!e?.pai || e.oculta) return;
      let l = m.get(e.pai);
      if (!l) { l = []; m.set(e.pai, l); }
      l.push({ e, i: localParaSeq(idx, baseSeq) });
    });
    return m;
  }, [eventos, baseSeq]);
  const pais = useMemo(() => {
    const s = new Set<string>();
    for (const e of eventos) if (e?.sub && e.id) s.add(e.id);
    return s;
  }, [eventos]);
  const grupos = useMemo(() => agrupar(eventos, inicial, pais, baseSeq), [eventos, inicial, pais, baseSeq]);
  // Janela inicial no DOM: recorta nos limites de grupo para nunca dividir um bloco do agente ao meio
  const recorte = calcularRecorteJanela(eventos.length, janelaVisiveis);
  const inicioSeq = localParaSeq(recorte.inicio, baseSeq);
  const primeiroGrupoIdx = useMemo(() => {
    if (recorte.inicio <= 0 || grupos.length === 0) return 0;
    const idx = grupos.findIndex((g) => (g.t === "solto" ? g.i : g.itens[g.itens.length - 1].i) >= inicioSeq);
    return idx < 0 ? grupos.length : idx;
  }, [grupos, recorte.inicio, inicioSeq]);
  const gruposVisiveis = useMemo(
    () => (primeiroGrupoIdx === 0 ? grupos : grupos.slice(primeiroGrupoIdx)),
    [grupos, primeiroGrupoIdx],
  );
  const ocultosLocais = primeiroGrupoIdx === 0 || gruposVisiveis.length === 0
    ? 0
    : Math.max(0, seqParaLocal(gruposVisiveis[0].t === "solto" ? gruposVisiveis[0].i : gruposVisiveis[0].itens[0].i, baseSeq));
  const totalOcultos = totalOcultosComServidor(ocultosLocais, baseSeq, temMaisServidor);
  const fim = grupos[grupos.length - 1];
  const ocupado = meta.trabalhando || meta.iniciando;
  const naEquipe = meta.equipe?.filter(ativa).length ?? 0;
  const continua = fim?.t === "bloco" && fim.agente === meta.conversa.agente;
  const fazendo = meta.estado.plano?.itens.find((t) => t.estado === "fazendo")?.texto;
  const trab = ocupado && (
    <div className="cv-trabalhando"><span className="pontos"><i /><i /><i /></span>
      {meta.iniciando ? `abrindo o ${nomeDo(meta.conversa.agente)}…` : fazendo ? <span className="cv-trab-tarefa" title={fazendo}>{fazendo}…</span> : `${nomeDo(meta.conversa.agente)} pensando…`}
      <button className="cv-parar" onClick={() => mandar({ op: "parar" })} title="Parar (Esc)"><Square size={10} fill="currentColor" /> Parar</button>
    </div>
  );
  let dia = "";
  /** o chamado do chat que o turno atende (recuperado dos grupos anteriores se a janela começou no meio do turno) */
  let chamado: Chamado | null = null;
  for (let p = primeiroGrupoIdx - 1; p >= 0; p--) {
    const gPrev = grupos[p];
    if (gPrev.t === "solto" && abreTurno(gPrev.e)) {
      chamado = chamadoDe(gPrev.e);
      break;
    }
  }
  return (
    <>
      {totalOcultos > 0 && (
        <div className="cv-anteriores">
          <button type="button" className="cv-anteriores-btn" disabled={carregandoAnteriores} onClick={carregarAnteriores}>
            {carregandoAnteriores ? <Loader2 size={13} className="cv-gira" /> : <History size={13} />}
            {" "}
            {carregandoAnteriores
              ? "Carregando anteriores…"
              : `Carregar anteriores (${totalOcultos} ${totalOcultos === 1 ? "oculto" : "ocultos"})`}
          </button>
        </div>
      )}
      {gruposVisiveis.map((g, offset) => {
        const k = primeiroGrupoIdx + offset;
        if (g.t === "solto" && abreTurno(g.e)) chamado = chamadoDe(g.e);
        // mudou o dia: uma linha com a data antes do que vem
        const inicio = new Date((g.t === "solto" ? g.e.hora : g.hora) ?? "");
        const mudouDia = !isNaN(inicio.getTime()) && inicio.toDateString() !== dia;
        if (mudouDia) dia = inicio.toDateString();
        const separador = mudouDia && <div className="cv-dia"><span>{nomeDoDia(inicio)}</span></div>;
        if (g.t === "solto") {
          return (
            <Fragment key={g.i}>
              {separador}
              <EventoSolto e={g.e} i={g.i} reusar={reusar} mandar={mandar} eventosRef={eventosRef} baseSeqRef={baseSeqRef} ocupado={g.e.tipo === "aviso" ? meta.trabalhando : false} />
            </Fragment>
          );
        }
        const ultimoBloco = k === grupos.length - 1;
        // fim do turno (o próximo é uma mensagem sua, ou é o último e o agente parou): o que ele mudou, e desfazer
        const prox = grupos[k + 1];
        const fimDoTurno = prox ? prox.t === "solto" && abreTurno(prox.e) : !ocupado;
        const fimAbsoluto = localParaSeq(eventos.length, baseSeq);
        const ate = prox && prox.t === "solto" ? prox.i : fimAbsoluto;
        const ehUltimoNoFio = ate >= fimAbsoluto;
        let turnoInicio = -1;
        let mudados = SEM_STRINGS;
        let voltam = SEM_STRINGS;
        if (fimDoTurno) {
          const inicioLocalBloco = Math.max(0, seqParaLocal(g.itens[0].i, baseSeq));
          let turnoInicioLocal = -1;
          for (let x = inicioLocalBloco; x >= 0; x--) if (abreTurno(eventos[x])) { turnoInicioLocal = x; break; }
          turnoInicio = turnoInicioLocal >= 0 ? localParaSeq(turnoInicioLocal, baseSeq) : -1;
          const ateLocal = Math.max(0, Math.min(eventos.length, seqParaLocal(ate, baseSeq)));
          mudados = arquivosDoTurno(eventos, turnoInicioLocal + 1, ateLocal);
          voltam = arquivosDoTurno(eventos, turnoInicioLocal + 1, ateLocal, true);
        }
        let filhosSub: Map<string, { e: Ev; i: number }[]> | null = null;
        for (const item of g.itens) {
          if (item.e.sub && item.e.id) {
            const lista = filhos.get(item.e.id);
            if (lista) {
              if (!filhosSub) filhosSub = new Map();
              filhosSub.set(item.e.id, lista);
            }
          }
        }
        return (
          <Fragment key={`b${g.itens[0].i}`}>
            {separador}
            <BlocoAgente
              agente={g.agente}
              horaInicio={g.hora}
              parado={g.parado}
              paradoPorEmpurrada={prox?.t === "solto" && !!prox.e.empurrada}
              itens={g.itens}
              filhosSub={filhosSub}
              cwd={cwd}
              yolo={meta.conversa.yolo}
              conversaId={meta.conversa.id}
              ultimoBloco={ultimoBloco}
              ocupadoNoBloco={ultimoBloco ? ocupado : false}
              fimDoTurno={fimDoTurno}
              mostrarHora={Boolean(prox) || !ocupado}
              ehUltimoNoFio={ehUltimoNoFio}
              turnoInicio={turnoInicio}
              ate={ate}
              mudados={mudados}
              voltam={voltam}
              doChat={!!chamado}
              chamadoResposta={chamado?.resposta}
              chamadoCanal={chamado ? (chamado.destino ?? chamado.canal) : undefined}
              trab={ultimoBloco && continua ? trab : null}
              mandar={mandar}
              eventosRef={eventosRef}
              baseSeqRef={baseSeqRef}
              ehRemota={ehRemota}
            />
          </Fragment>
        );
      })}
      {!ocupado && naEquipe > 0 && (
        <div className="cv-trabalhando cv-espera-equipe"><Pontinhos /> {naEquipe === 1 ? "1 tarefa com a equipe. O orquestrador volta quando ela terminar." : `${naEquipe} tarefas com a equipe. O orquestrador volta quando terminarem.`}</div>
      )}
      {!continua && trab && (
        <div className={`cv-bloco ag-${meta.conversa.agente}`}>
          <div className="cv-autor"><Selo agente={meta.conversa.agente} /> <b>{nomeDo(meta.conversa.agente)}</b></div>
          {trab}
        </div>
      )}
    </>
  );
}

const EventoSolto = memo(function EventoSolto({ e, i, reusar, mandar, eventosRef, baseSeqRef, ocupado }: { e: Ev; i: number; reusar: (t: string) => void; mandar: (d: Record<string, unknown>) => void; eventosRef: React.RefObject<Ev[]>; baseSeqRef: React.RefObject<number>; ocupado: boolean }) {
  if (e.tipo === "usuario") return <MsgUsuario e={e} i={i} reusar={reusar} mandar={mandar} eventosRef={eventosRef} baseSeqRef={baseSeqRef} />;
  if (e.tipo === "retorno") return <VerArquivo.Consumer>{(ver) => <Retorno verArquivo={ver} tarefas={e.tarefas ?? []} texto={(t) => <Markdown texto={t} />} hora={<time className="cv-hora" dateTime={e.hora}>{hora(e.hora)}</time>} />}</VerArquivo.Consumer>;
  if (e.tipo === "chamado") return <CartaoChamado c={chamadoDe(e)!} />;
  if (e.tipo === "troca") {
    return (
      <div className="cv-troca">
        <span className="linha" />
        <span className="cv-troca-texto"><Selo agente={e.de} tamanho={16} /> <ArrowRight size={12} /> <Selo agente={e.para} tamanho={16} /> Continuou no <b>{nomeDo(e.para)}</b></span>
        <span className="linha" />
      </div>
    );
  }
  if (e.tipo === "assunto") {
    return (
      <DivisorAssunto
        nome={String(e.nome ?? "")}
        desfeito={Boolean(e.desfeito)}
        onDesfazer={() => mandar({ op: "desfazer_assunto", evento: i })}
      />
    );
  }
  if (e.tipo === "sugestao_assunto") {
    return (
      <CartaoSugestaoAssunto
        nome={String(e.nome ?? "")}
        motivo={typeof e.motivo === "string" ? e.motivo : undefined}
        estado={String(e.estado ?? "aberta")}
        onDividir={() => mandar({ op: "dividir_assunto", nome: String(e.nome ?? ""), sugestao_evento: i })}
        onContinuarJunto={() => mandar({ op: "rejeitar_assunto", sugestao_evento: i })}
      />
    );
  }
  return <AvisoDoFio e={e} mandar={mandar} ocupado={ocupado} />;
});

/** O agente pediu ajuda num canal do chat: a resposta é lá. */
function AjudaNoCanal({ e, conversa }: { e: Ev; conversa: number }) {
  const s = e.spec as { pergunta: string; detalhe?: string | null; opcoes?: unknown[] | null; opcoes_descricoes?: (string | null)[] | null };
  const agente = useAgenteDaConversa(conversa);
  const [ficha, setFicha] = useState<{ id: string; ancora: HTMLElement } | null>(null);
  const mensagem = Number(e.mensagem);
  return <>
    <CartaoAjuda mensagem={mensagem} autor={agente?.id} quando={e.hora} texto={s.detalhe ? `${s.pergunta}\n\n${s.detalhe}` : s.pergunta} opcoes={normalizarOpcoesPergunta(s.opcoes, s.opcoes_descricoes).map((o) => o.titulo)}
      aberta={e.resposta == null} resposta={e.resposta ? String(e.resposta) : undefined} verAgente={(id, ancora) => setFicha({ id, ancora })} abrir={() => irAoCanal(e.canal!, mensagem)} />
    {ficha && <Ficha key={ficha.id} {...ficha} fechar={() => setFicha(null)} />}
  </>;
}

/** O que o agente diz num turno do chat: os endereços dos outros agentes viram nomes, e cada um abre a ficha. */
function TextoDoChamado({ texto }: { texto: string }) {
  const [ficha, setFicha] = useState<{ id: string; ancora: HTMLElement } | null>(null);
  return <>
    <TextoDoChat texto={texto} verAgente={(id, ancora) => setFicha({ id, ancora })} />
    {ficha && <Ficha key={ficha.id} {...ficha} fechar={() => setFicha(null)} />}
  </>;
}

function TextoAgente({ e, i, doChat, emStreaming }: { e: Ev; i: number; doChat: boolean; emStreaming: boolean }) {
  const refAcoes = useContext(ReferenciaContext);
  const caixa = useRef<HTMLDivElement>(null);
  const delta = useDeltaTexto(i);
  const texto = delta ? (e.texto ?? "") + delta.texto : (e.texto ?? "");
  const emAndamento = Boolean(emStreaming || delta);
  const autor = e.agente ?? "";
  const origem = useMemo(() => ({ evento: i, autor, hora: e.hora }), [i, autor, e.hora]);
  if (doChat && calado(texto)) return <SemMensagem />;
  const responderTrecho = (trecho: string) => {
    refAcoes?.adicionar({ tipo: "trecho", evento: i, autor, hora: e.hora, texto: trecho });
    window.getSelection()?.removeAllRanges();
  };
  const responderInteira = () => {
    if (!texto.trim()) return;
    refAcoes?.adicionar({ tipo: "mensagem", evento: i, autor, hora: e.hora, texto });
  };
  return (
    <OrigemMensagemContext.Provider value={origem}>
      <div
        ref={caixa}
        className="cv-msg cv-agente-msg"
        data-ref-evento={i}
        data-ref-autor={autor}
        data-ref-hora={e.hora ?? ""}
        onContextMenu={menuDe(() => {
          const sel = selecaoDentroDe(caixa.current);
          return [
            refAcoes && !!sel && { rotulo: "Responder ao trecho selecionado", icone: <Reply size={14} />, ao: () => responderTrecho(sel) },
            refAcoes && !!texto.trim() && { rotulo: sel ? "Responder à mensagem inteira" : "Responder a isto", icone: <Reply size={14} />, ao: responderInteira },
            !!texto.trim() && { rotulo: "Copiar a mensagem", icone: <Copy size={14} />, ao: () => navigator.clipboard.writeText(texto).then(() => avisar("Copiado.")) },
          ];
        })}
      >
        {doChat ? <TextoDoChamado texto={texto} /> : <Markdown texto={texto} emAndamento={emAndamento} />}
      </div>
    </OrigemMensagemContext.Provider>
  );
}

const EventoDoBloco = memo(function EventoDoBloco({ e, i, mandar, yolo, doChat, conversa, ehRemota, emStreaming = false }: { e: Ev; i: number; mandar: (d: Record<string, unknown>) => void; yolo: boolean; doChat: boolean; conversa: number; ehRemota: boolean; emStreaming?: boolean }) {
  switch (e.tipo) {
    case "texto":
      // um chamado encerrado com `[nada a dizer]`: nada foi para o canal, e o texto cru não é uma resposta
      if (doChat && calado(e.texto)) return <SemMensagem />;
      return <TextoAgente e={e} i={i} doChat={doChat} emStreaming={emStreaming} />;
    case "imagem": return e.caminho ? <div data-ref-evento={i} data-ref-autor={e.agente ?? ""} data-ref-hora={e.hora ?? ""}><Miniaturas lista={[e.caminho]} evento={i} autor={e.agente} hora={e.hora} /></div> : null;
    case "formulario": return <Pendente evento={i} ignorada={!!e.ignorada && e.resposta == null}><Formulario e={e} i={i} mandar={mandar} /></Pendente>;
    case "mcp_login": return <Pendente evento={i} ignorada={!!e.ignorada}><McpLogin e={e as EvMcpLogin} i={i} mandar={mandar} reiniciar={() => reiniciarSessao(mandar, false)} /></Pendente>;
    case "pensamento": return <Pensamento e={e} i={i} />;
    case "componente": return <Componente e={e} i={i} mandar={mandar} />;
    case "pergunta": if (e.dispensada && e.resposta == null) return <PerguntaRecolhida e={e} />; return <Pendente evento={i} ignorada={!!e.ignorada && e.resposta == null}>{e.canal != null ? <AjudaNoCanal e={e} conversa={conversa} /> : <Pergunta e={e} i={i} mandar={mandar} />}</Pendente>;
    case "permissao": return <Pendente evento={i} ignorada={!!e.ignorada && e.resposta == null}><Permissao e={e} i={i} mandar={mandar} yolo={yolo} ehRemota={ehRemota} /></Pendente>;
    case "aviso": return <AvisoDoFio e={e} mandar={mandar} ocupado={false} />;
    default: return null;
  }
});

const VEZ: Record<Tarefa["estado"], number> = { fazendo: 0, pendente: 1, feito: 2, cancelado: 2 };

function itensValidos(itens: unknown): Tarefa[] {
  if (!Array.isArray(itens)) return [];
  return itens.filter(
    (t): t is Tarefa =>
      Boolean(t && typeof t === "object" && typeof (t as Tarefa).texto === "string" && (t as Tarefa).texto.trim().length > 0),
  );
}

/** Em andamento no topo, depois as que faltam e as concluídas no fim; dentro de cada grupo vale a ordem do agente.
 *  Quando uma muda de lugar, ela desliza até lá. */
function ListaDeTarefas({ plano, esperas = [], aoCancelarEspera }: { plano: NonNullable<Estado["plano"]>; esperas?: Espera[]; aoCancelarEspera?: (id: number) => void }) {
  const lista = useRef<HTMLOListElement>(null);
  const lugares = useRef(new Map<string, number>());
  const vezes = new Map<string, number>();
  const itens = itensValidos(plano.itens).map((t) => {
    const n = (vezes.get(t.texto) ?? 0) + 1;
    vezes.set(t.texto, n);
    return { t, k: `${n}|${t.texto}` }; // o mesmo texto pode vir duas vezes
  }).sort((a, b) => (VEZ[a.t.estado] ?? 1) - (VEZ[b.t.estado] ?? 1));
  const ordem = itens.map((x) => x.k).join("\n");
  useLayoutEffect(() => {
    const parado = matchMedia("(prefers-reduced-motion: reduce)").matches;
    const novos = new Map<string, number>();
    for (const li of lista.current?.children as HTMLCollectionOf<HTMLElement>) {
      const k = li.dataset.k;
      if (!k) continue;
      const y = li.offsetTop, antes = lugares.current.get(k);
      novos.set(k, y);
      if (antes != null && antes !== y && !parado) li.animate([{ transform: `translateY(${antes - y}px)` }, { transform: "none" }], { duration: 220, easing: "ease-out" });
    }
    lugares.current = novos;
  }, [ordem]);
  let idxOrq = -1;
  for (let i = itens.length - 1; i >= 0; i--) {
    if (itens[i].t.estado === "fazendo" && !itens[i].t.quem) { idxOrq = i; break; }
  }
  // tudo que está ativo (esperas sem `fim`) aparece no topo; esperas encerradas ficam com as concluídas no fim
  const esperasAtivas = esperas.filter((e) => !e.fim);
  const esperasFim = esperas.filter((e) => Boolean(e.fim));
  return (
    <>
      {idxOrq < 0 && esperasAtivas.length > 0 && <Esperas lista={esperasAtivas} solo aoCancelarEspera={aoCancelarEspera} />}
      <ol className="cv-tarefas" ref={lista}>
        {itens.map(({ t, k }, i) => (
          <Fragment key={k}>
            <li data-k={k} className={t.sit?.como === "aguardando" ? `${t.estado} aguardando` : t.estado}>
              {t.quem ? (
                <span className="quem" title={t.quem.modelo}><Selo agente={t.quem.agente} tamanho={15} /></span>
              ) : t.estado === "fazendo" ? (
                <span className="quem" title="Orquestrador"><Selo agente={plano.agente} tamanho={15} /></span>
              ) : (
                <span className="quem" aria-hidden="true" />
              )}
              <span className="texto" title={t.sit?.como === "aguardando" ? t.sit.motivo : undefined}>{t.texto}</span>
              {!!t.execucoes && t.execucoes > 1 && <span className="cv-execucoes" title={`${t.execucoes} execuções com este título`}>×{t.execucoes}</span>}
              {t.sit?.como === "fila" && <span className="nota">na fila</span>}
              <span className="marca" title={t.sit?.motivo}>
                {t.estado === "feito" ? <Check size={12} strokeWidth={2.5} /> : t.estado === "cancelado" ? <X size={12} /> : t.sit?.como === "trabalhando" ? <Trabalhando /> : t.estado === "fazendo" ? <Clock size={12} /> : <Circle size={11} />}
              </span>
            </li>
            {i === idxOrq && esperasAtivas.length > 0 && (
              <li key="__esperas" data-k="__esperas" className="cv-tarefas-esperas">
                <Esperas lista={esperasAtivas} aoCancelarEspera={aoCancelarEspera} />
              </li>
            )}
          </Fragment>
        ))}
      </ol>
      {esperasFim.length > 0 && <Esperas lista={esperasFim} solo aoCancelarEspera={aoCancelarEspera} />}
    </>
  );
}

/** As listas que já terminaram, recolhidas embaixo da atual: a mais recente primeiro. */
function TarefasAntes({ lista, equipe, irAo }: { lista: NonNullable<Estado["tarefas_antes"]>; equipe: Trabalho[]; irAo: (evento: number) => void }) {
  const [quais, setQuais] = useState<string[]>([]);
  const lotes = lista
    .map((l) => ({ ...l, itens: itensValidos(l?.itens) }))
    .filter((l) => l.itens.length > 0);
  if (!lotes.length) return null;
  const comQuem = (l: NonNullable<Estado["plano"]>): NonNullable<Estado["plano"]> => ({
    ...l,
    itens: itensValidos(l.itens).map((t) => {
      const todas = trabalhosDaTarefa(equipe, t.texto);
      const execucoes = todas.length > 1 ? todas.length : undefined;
      if (t.quem) return execucoes ? { ...t, execucoes } : t;
      const q = todas[0];
      return q ? { ...t, quem: { agente: q.agente, modelo: q.modelo }, execucoes } : t;
    }),
  });
  return (
    <GrupoRecolhido titulo="Listas anteriores" n={lotes.length}>
      {[...lotes].reverse().map((l, i) => {
        const id = l.desde ?? String(lotes.length - i), abriu = quais.includes(id);
        const feitas = l.itens.filter((t) => t.estado === "feito").length;
        return (
          <div key={id} className={`cv-antes-lista${abriu ? " aberta" : ""}`}>
            <div>
              <button aria-expanded={abriu} onClick={() => setQuais(abriu ? quais.filter((x) => x !== id) : [...quais, id])}>
                <b>{l.itens[0].texto}</b>
                <span>{l.ate && `${quando(l.ate)} · `}{feitas === l.itens.length ? `${feitas} ${feitas === 1 ? "tarefa" : "tarefas"}` : `${feitas} de ${l.itens.length} feitas`}</span>
              </button>
              {l.evento != null && <button className="cv-antes-ir" title="Ver no chat a mensagem que começou isto" aria-label="Ver no chat" onClick={() => irAo(l.evento!)}><MessageSquare size={12} /></button>}
            </div>
            {abriu && <ListaDeTarefas plano={comQuem(l)} />}
          </div>
        );
      })}
    </GrupoRecolhido>
  );
}

/** A lista de tarefas em cima da caixa de escrever (janela estreita, sem a barra da direita). */
function Plano({ plano, esperas = [], aoCancelarEspera }: { plano: NonNullable<Estado["plano"]> | null; esperas?: Espera[]; aoCancelarEspera?: (id: number) => void }) {
  const [aberto, setAberto] = useState(true);
  const tarefas = plano?.itens ?? [];
  const feitas = tarefas.filter((t) => t.estado === "feito").length;
  const atual = tarefas.find((t) => t.sit?.como === "trabalhando") ?? tarefas.find((t) => t.estado === "fazendo");
  const esperaAberta = esperas.find((e) => !e.fim);
  const esperaEhTimer = Boolean(esperaAberta && (esperaAberta.tipo === "timer" || typeof esperaAberta.vence_em === "number"));
  const mostrarEsperaCab = !aberto && esperaAberta && (!atual || (atual.sit?.como === "aguardando" && !atual.quem));
  return (
    <div className={`cv-plano${aberto ? " aberto" : ""}`}>
      <button className="cv-plano-cab" onClick={() => setAberto(!aberto)}>
        {plano ? <ListChecks size={14} /> : esperaEhTimer ? <Timer size={14} /> : <Hourglass size={14} />}
        <b>{plano ? "Tarefas" : "Esperas"}</b>
        {plano ? (
          <>
            <span className="cv-plano-prog"><span style={{ width: `${tarefas.length ? (feitas / tarefas.length) * 100 : 0}%` }} /></span>
            <span className="cv-fraco">{feitas} de {tarefas.length}</span>
          </>
        ) : esperaAberta && (
          <span className="cv-fraco">aguardando</span>
        )}
        {mostrarEsperaCab ? (
          <span className="cv-plano-atual" title={esperaAberta.o_que}>
            {esperaEhTimer ? <Timer size={13} className="cv-espera-agora-ic" /> : <Hourglass size={13} className="cv-espera-agora-ic" />}
            <span>{esperaAberta.o_que}</span>
            <Clock size={12} />
          </span>
        ) : !aberto && atual && (
          <span className="cv-plano-atual" title={atual.sit?.motivo}>
            <Selo agente={atual.quem?.agente ?? plano?.agente} tamanho={13} />
            <span>{atual.texto}</span>
            {atual.sit?.como === "trabalhando" ? <Pontinhos /> : <Clock size={12} />}
          </span>
        )}
        <span style={{ marginLeft: "auto" }}>{aberto ? <ChevronDown size={14} /> : <ChevronRight size={14} />}</span>
      </button>
      {aberto && (plano ? <ListaDeTarefas plano={plano} esperas={esperas} aoCancelarEspera={aoCancelarEspera} /> : <Esperas lista={esperas} solo aoCancelarEspera={aoCancelarEspera} />)}
    </div>
  );
}

interface Anexo { tipo: "imagem" | "arquivo"; nome: string; caminho?: string; base64?: string; mime?: string; mencao?: string; tamanho?: number; linhas?: number }

type Mencao = { tipo: "arquivo"; rel: string; caminho: string } | { tipo: "documento"; codigo: string; titulo: string };

/** O `@algo` logo antes do cursor (o que está sendo citado), ou null. */
function mencaoAntes(texto: string, cursor: number) {
  const m = /(?:^|\s)@([^\s@]*)$/.exec(texto.slice(0, cursor));
  return m ? { busca: m[1], inicio: cursor - m[1].length - 1 } : null;
}

/** As sugestões do `@` (arquivos da pasta da conversa e documentos), buscadas no núcleo com um respiro. */
function useMencoes(id: number, busca: string | null) {
  const [l, setL] = useState<Mencao[]>([]);
  useEffect(() => {
    if (busca == null) { setL([]); return; }
    let vivo = true;
    const t = window.setTimeout(() => {
      req<{ arquivos: { rel: string; caminho: string }[]; documentos: { codigo: string; titulo: string }[] }>("GET", `/conversas/${id}/mencoes?q=${encodeURIComponent(busca)}`)
        .then((d) => vivo && setL([
          ...d.arquivos.map((a) => ({ tipo: "arquivo" as const, ...a })),
          ...d.documentos.map((x) => ({ tipo: "documento" as const, ...x })),
        ]))
        .catch(() => vivo && setL([]));
    }, 120);
    return () => { vivo = false; window.clearTimeout(t); };
  }, [id, busca]);
  return l;
}

/** até quantas linhas a caixa da conversa cresce antes da rolagem (Configurações → Conversa) */
export const LINHAS_PADRAO = 20;

/** Os comandos do próprio atelier no "/": valem com qualquer agente e não vão para ele. `apelidos` são os nomes que cada
 *  agente dá à mesma coisa no terminal, que não chegam pelo ACP. */
const COMANDOS_ATELIER: { nome: string; apelidos?: string[]; uso?: string; descricao: string; origem: "atelier" }[] = [
  { nome: "nova", apelidos: ["clear", "new", "limpar"], descricao: "Conversa nova no mesmo documento e com o mesmo agente. Esta continua na lista. O que vier depois do comando já vai como a primeira mensagem.", origem: "atelier" },
  { nome: "assunto", uso: "/assunto <nome>", descricao: "Dividir a conversa por assunto (contexto limpo para o agente)", origem: "atelier" },
];

/** O rascunho da caixa, por conversa: continua lá se a aba ou o app fechar. */
function guardarRascunho(id: number, t: string) {
  if (t) localStorage.setItem(`atelier.conversa.rascunho.${id}`, t);
  else localStorage.removeItem(`atelier.conversa.rascunho.${id}`);
}

const PERMISSOES: OpcaoModo[] = [
  { valor: "pede", nome: "Pede licença", nota: "Pergunta antes de agir", icone: <ShieldCheck size={13} />, cor: "blue" },
  { valor: "yolo", nome: "YOLO", nota: "Roda tudo sem perguntar", icone: <Zap size={13} />, cor: "orange" },
];
const MODOS: OpcaoModo[] = [
  { valor: "fazer", nome: "Fazer", nota: "Vai direto ao trabalho", icone: <Hammer size={13} />, cor: "blue" },
  { valor: "planejar", nome: "Planejar", nota: "Planeja e espera o seu ok", icone: <ListChecks size={13} />, cor: "purple" },
  { valor: "orquestrar", nome: "Orquestrar", nota: "Divide entre modelos e confere", icone: <Waypoints size={13} />, cor: "green" },
];
function Compositor({ meta, mandar, ouvintes, rascunho, setRascunho, referencias, setReferencias, irParaReferencia, caixa, ehRemota, mandatarioOnline }: {
  meta: Meta; ouvintes: Set<(d: AvisoWs) => void>; mandar: (d: Record<string, unknown>, calado?: boolean) => void | Promise<boolean>;
  rascunho: string; setRascunho: (t: string) => void;
  referencias: Referencia[]; setReferencias: (f: Referencia[] | ((l: Referencia[]) => Referencia[])) => void;
  irParaReferencia: (r: Referencia) => boolean;
  caixa: React.RefObject<HTMLTextAreaElement | null>;
  ehRemota: boolean;
  mandatarioOnline: boolean;
}) {
  const [anexos, setAnexos] = useState<Anexo[]>([]);
  const [sel, setSel] = useState(0);
  const refsAtuais = useRef(referencias);
  refsAtuais.current = referencias;
  const agente = meta.conversa.agente;
  // ditando: a caixa mostra o texto que vai saindo e fica só de leitura até o fim
  const ditado = useCampoDitado(caixa, rascunho, setRascunho, (t) => guardarRascunho(meta.conversa.id, t));
  // enquanto se escreve aqui, um chamado do chat espera a vez. O núcleo esquece em 2 minutos: quem segue escrevendo repete
  const escrevendo = useRef<{ antes: string; em: number }>({ antes: rascunho, em: 0 });
  useEffect(() => {
    const d = escrevendo.current, agora = Date.now();
    if (d.antes === rascunho) return;
    d.antes = rascunho;
    const sim = !!rascunho.trim();
    if (sim ? agora - d.em < 30_000 : !d.em) return;
    d.em = sim ? agora : 0;
    mandar({ op: "digitando", sim }, true);
  }, [rascunho, mandar]);
  useEffect(() => () => { if (escrevendo.current.em) mandar({ op: "digitando", sim: false }, true); }, [mandar]);
  // a caixa cresce com o texto até o limite de linhas (Configurações → Conversa), sem passar de 60% da conversa
  useEffect(() => {
    const c = caixa.current;
    if (!c) return;
    const linhas = ler<number>("conversa.linhas", LINHAS_PADRAO);
    const st = getComputedStyle(c);
    const linha = parseFloat(st.lineHeight) || 21;
    const sobra = parseFloat(st.paddingTop) + parseFloat(st.paddingBottom);
    const conversa = c.closest(".cv-tela")?.clientHeight ?? window.innerHeight;
    const max = Math.max(linha * 2 + sobra, Math.min(linhas * linha + sobra, conversa * 0.6));
    // para medir o texto a caixa encolhe um instante; o quadro em volta segura a altura, senão a conversa crescia junto
    // e o navegador puxava a rolagem para cima (no WebKitGTK ela não voltava, e o fim ficava atrás da caixa)
    const quadro = c.parentElement!;
    quadro.style.minHeight = getComputedStyle(quadro).height;
    c.style.height = "auto";
    c.style.height = `${Math.min(c.scrollHeight, max)}px`;
    c.style.overflowY = c.scrollHeight > max ? "auto" : "hidden";
    quadro.style.minHeight = "";
  }, [rascunho, caixa]);
  const doAgente = meta.estado.comandos ?? [];
  const comandos: { nome: string; apelidos?: string[]; uso?: string; descricao?: string; origem?: string }[] = [...COMANDOS_ATELIER, ...doAgente];
  // "/" no começo: os comandos do atelier e os que o agente anuncia
  const barra = /^\/(\S*)$/.exec(rascunho);
  // todos (com rolagem): cortar nos primeiros escondia os comandos do Claude Code atrás das skills. Os que começam
  // com o que foi digitado vêm antes; depois os que só contêm.
  const sugestoes = barra ? (() => {
    const q = barra[1].toLowerCase();
    const comeca = comandos.filter((c) => [c.nome, ...(c.apelidos ?? [])].some((n) => n.toLowerCase().startsWith(q)));
    // o nome exato vem primeiro: quem digitou o comando inteiro não manda outro mais comprido
    comeca.sort((a, b) => Number(b.nome.toLowerCase() === q) - Number(a.nome.toLowerCase() === q));
    return [...comeca, ...comandos.filter((c) => !comeca.includes(c) && c.nome.toLowerCase().includes(q))];
  })() : [];
  // "@": citar um arquivo da pasta ou um documento
  const [cursor, setCursor] = useState(0);
  const [semMencao, setSemMencao] = useState(false);
  const mencao = !barra && !semMencao ? mencaoAntes(rascunho, cursor) : null;
  const mencoes = useMencoes(meta.conversa.id, mencao ? mencao.busca : null);
  const listaAberta = mencao != null && mencoes.length > 0;
  const citar = (m: Mencao) => {
    if (!mencao) return;
    const fim = mencao.inicio + 1 + mencao.busca.length;
    const ref = m.tipo === "arquivo" ? `@${m.rel}` : `#${m.codigo} (${m.titulo})`;
    const novo = `${rascunho.slice(0, mencao.inicio)}${ref} ${rascunho.slice(fim)}`;
    setRascunho(novo);
    if (m.tipo === "arquivo" && !m.rel.endsWith("/")) setAnexos((a) => (a.some((x) => x.caminho === m.caminho) ? a : [...a, { tipo: "arquivo", nome: m.rel, caminho: m.caminho, mencao: ref }]));
    const pos = mencao.inicio + ref.length + 1;
    requestAnimationFrame(() => { caixa.current?.focus(); caixa.current?.setSelectionRange(pos, pos); setCursor(pos); });
    setSel(0);
  };
  // editar uma da fila: o núcleo tira ela de lá e devolve para cá; `daFila` guarda o lugar dela até mandar de novo
  const daFila = useRef<number | null>(null);
  const eu = useRef(Math.random().toString(36).slice(2));
  const editandoRemota = useRef(false);
  const vazio = !rascunho && !anexos.length && !referencias.length && !ditado.ditando;
  const receber = useRef<(m: NaFila) => void>(() => {});
  receber.current = (m) => {
    daFila.current = m.id;
    // o que foi digitado enquanto ela vinha continua, embaixo
    const t = rascunho ? `${m.texto}\n${rascunho}` : m.texto;
    setRascunho(t);
    // o arquivo citado com @ volta a depender da citação: tirou do texto, não vai
    setAnexos((a) => [...(m.anexos ?? []).map((x) => (x.tipo === "arquivo" && m.texto.includes(`@${x.nome}`) ? { ...x, mencao: `@${x.nome}` } : x)), ...a]);
    if (m.referencias?.length) {
      setReferencias((l) => m.referencias!.reduce((acc, r) => juntarReferencia(acc, r).lista, l));
    }
    requestAnimationFrame(() => { const c = caixa.current; c?.focus(); c?.setSelectionRange(m.texto.length, m.texto.length); setCursor(m.texto.length); setSemMencao(true); });
  };
  useEffect(() => {
    const f = (d: AvisoWs) => { if (d.op === "editar_da_fila" && d.quem === eu.current && d.mensagem) receber.current(d.mensagem); };
    ouvintes.add(f);
    return () => { ouvintes.delete(f); };
  }, [ouvintes]);
  const editarDaFila = async (id: number) => {
    if (!vazio) return;
    if (!ehRemota) {
      mandar({ op: "tirar_da_fila", id, editar: eu.current });
      return;
    }
    const mensagem = meta.fila.find((m) => m.id === id);
    if (!mensagem || editandoRemota.current) return;
    editandoRemota.current = true;
    try {
      if (await mandar({ op: "tirar_da_fila", id })) {
        if (mensagem.anexos?.length) avisar("Os anexos ficam no computador dono da conversa.");
        receber.current({ ...mensagem, anexos: [] });
      }
    } finally {
      editandoRemota.current = false;
    }
  };
  const enviar = (texto = rascunho) => {
    const t = texto.trim();
    const refs = refsAtuais.current;
    if (!t && !anexos.length && !refs.length) return;
    // comando do atelier: não vai para o agente (a não ser que ele tenha um com o mesmo nome)
    const cmd = /^\/(\S+)\s*([\s\S]*)$/.exec(t);
    const nome = cmd?.[1].toLowerCase() ?? "";
    if (cmd && nome === "assunto") {
      const nomeAssunto = cmd[2].trim();
      if (!nomeAssunto) {
        avisar("Use /assunto <nome do assunto>");
        return;
      }
      if (ehRemota) {
        avisar(MOTIVO_SO_LOCAL);
        return;
      }
      mandar({ op: "dividir_assunto", nome: nomeAssunto });
      setRascunho("");
      return;
    }
    if (cmd && COMANDOS_ATELIER.some((c) => c.nome === "nova" && (c.nome === nome || ((c.apelidos ?? []).includes(nome) && !doAgente.some((d) => d.nome.toLowerCase() === nome))))) {
      if (anexos.length || refs.length) { falhou(new Error("Os anexos e referências não vão para a conversa nova: abra com /nova e escreva lá.")); return; }
      setRascunho("");
      void novaConversa(meta.conversa.item_id ?? null, agente, false, cmd[2].trim());
      return;
    }
    // o arquivo citado com @ que saiu do texto não vai
    const vao = anexos.filter((a) => !a.mencao || t.includes(a.mencao)).map(({ mencao: _m, ...a }) => a);
    mandar({
      op: "enviar",
      texto: t,
      anexos: vao,
      ...(refs.length ? { referencias: refs } : {}),
      ...(daFila.current != null ? { da_fila: daFila.current } : {}),
    });
    daFila.current = null;
    desmarcarNaoLida(-meta.conversa.id);
    setRascunho("");
    setAnexos([]);
    if (refs.length) setReferencias([]);
  };
  const anexarTextoGrande = (texto: string) => {
    if (new Blob([texto]).size > TAMANHO_MAXIMO_COLADO) {
      falhou(new Error("O texto colado passa de 100 MB. Salve num arquivo e anexe pelo clipe."));
      return;
    }
    const ext = extensaoDoTexto(texto);
    apiConversa.anexarTexto(meta.conversa.id, texto, ext)
      .then((a) => {
        setAnexos((l) => [...l, { tipo: "arquivo", nome: a.nome, caminho: a.caminho, tamanho: a.tamanho, linhas: a.linhas }]);
        avisar(`Texto grande anexado como ${a.nome} (${formatarTamanho(a.tamanho)} · ${formatarLinhas(a.linhas)}).`);
      })
      .catch(falhou);
  };
  const colar = (e: React.ClipboardEvent) => {
    if (ditado.ditando) return;
    const c = colarEspecial(e.clipboardData);
    if (c) {
      e.preventDefault();
      c.then(juntar).catch(falhou);
      return;
    }
    const texto = e.clipboardData?.getData("text/plain") ?? "";
    if (!ehTextoGrande(texto)) return;
    e.preventDefault();
    anexarTextoGrande(texto);
  };
  const soltarTexto = (e: React.DragEvent) => {
    if (ditado.ditando || e.dataTransfer.files.length) return;
    const texto = e.dataTransfer.getData("text/plain") ?? "";
    if (!ehTextoGrande(texto)) return;
    e.preventDefault();
    anexarTextoGrande(texto);
  };
  // o que foi colado ou arrastado entra por aqui: conteúdo (imagem) ou só o caminho (como o clipe)
  const juntar = async ({ arquivos, caminhos }: Colado) => {
      const l: Anexo[] = caminhos.map((x) => ({ tipo: "arquivo", nome: x.split(/[\\/]/).pop() ?? x, caminho: x }));
      // vão dentro da mensagem, que tem limite; o clipe manda só o caminho
      let soma = anexos.reduce((n, a) => n + (a.base64?.length ?? 0), 0);
      for (const f of arquivos) {
        soma += f.size * 4 / 3;
        if (soma > 40 * 1024 * 1024) { falhou(new Error("Os arquivos colados passam de 30 MB. Use o clipe para anexar.")); break; }
        const imagem = f.type.startsWith("image/");
        l.push({ tipo: imagem ? "imagem" : "arquivo", nome: imagem && (!f.name || /^image\.\w+$/.test(f.name)) ? "imagem colada" : f.name || "arquivo colado", mime: f.type, base64: await lerBase64(f) });
      }
      setAnexos((a) => [...a, ...l]);
  };
  useSoltarArquivos(caixa, ".cv-chat", (c) => { juntar(c).catch(falhou); caixa.current?.focus(); });
  const anexar = async () => {
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const r = await open({ multiple: true, title: "Anexar à conversa" });
      const l = (Array.isArray(r) ? r : r ? [r] : []) as string[];
      await juntar({ arquivos: [], caminhos: l });
    } catch (e) { falhou(e); }
  };
  const p = porcento(meta.estado.uso) ?? 0;
  const ocupado = meta.trabalhando || meta.iniciando;
  const focar = () => caixa.current?.focus();
  // a próxima mensagem que o agente sugere: apagada na caixa vazia; Tab ou → aceita, e ela vira texto normal
  const sugerida = vazio && !ocupado ? meta.sugestao || null : null;
  const aceitar = () => {
    if (!sugerida) return;
    setRascunho(sugerida);
    const n = sugerida.length;
    requestAnimationFrame(() => { caixa.current?.focus(); caixa.current?.setSelectionRange(n, n); setCursor(n); });
  };
  return (
    <>
    <Fila meta={meta} mandar={mandar} editar={editarDaFila} podeEditar={vazio} />
    {meta.trabalhando && meta.execucao_direta_orq?.ativo && (
      <div className="cv-trabalhando cv-execucao-direta" title="Modo Orquestrar ligado: o orquestrador está executando ações diretas neste turno. Você pode enviar uma mensagem (ou usar Enviar agora) para redirecionar ou pedir para despachar.">
        <Pontinhos />
        <span>{meta.execucao_direta_orq.edicao ? "Orquestrador editando, já ele volta" : "Tarefa com o orquestrador, já ele volta"}{meta.execucao_direta_orq.chamadas > 0 && ` · ${meta.execucao_direta_orq.chamadas} ${meta.execucao_direta_orq.chamadas === 1 ? "chamada" : "chamadas"}`}{meta.execucao_direta_orq.segundos > 0 && ` · ${meta.execucao_direta_orq.segundos}s`}</span>
      </div>
    )}
    <div className={`cv-compositor${p > 0.9 ? " cheio" : ""}`} data-ditado>
      {listaAberta && (
        <div className="cv-sugestoes cv-mencoes">
          {mencoes.map((m, k) => (
            <button key={m.tipo === "arquivo" ? m.caminho : m.codigo} className={k === sel ? "atual" : ""} onMouseDown={(e) => { e.preventDefault(); citar(m); }}>
              {m.tipo === "arquivo"
                ? <>{m.rel.endsWith("/") ? <FolderOpen size={13} /> : <FileText size={13} />} <b>{m.rel}</b></>
                : <><Hash size={13} /> <b>{m.titulo || "(sem título)"}</b> <span>#{m.codigo}</span></>}
            </button>
          ))}
        </div>
      )}
      {sugestoes.length > 0 && (
        <div className="cv-sugestoes">
          {sugestoes.map((c, k) => (
            <button
              key={c.nome}
              ref={k === sel ? (el) => el?.scrollIntoView({ block: "nearest" }) : undefined}
              className={k === sel ? "atual" : ""}
              onMouseDown={(e) => {
                e.preventDefault();
                const textoCmd = `/${c.nome} `;
                setRascunho(textoCmd);
                setSel(0);
                requestAnimationFrame(() => {
                  caixa.current?.focus();
                  caixa.current?.setSelectionRange(textoCmd.length, textoCmd.length);
                  setCursor(textoCmd.length);
                });
              }}
            >
              <OrigemComando origem={c.origem} agente={agente} /> <b>{c.uso ?? `/${c.nome}`}</b> <span>{c.descricao}</span>
            </button>
          ))}
        </div>
      )}
      {referencias.length > 0 && (
        <div className="cv-refs-comp">
          {referencias.map((r, k) => {
            const quem = rotuloAutorReferencia(r.autor);
            const rotulo = r.tipo === "imagem"
              ? (r.nome ?? (r.caminho ? nomeDoArquivo(r.caminho) : "Imagem"))
              : (primeiraLinha(r.texto, 68) || r.nome || "Mensagem");
            const imgSrc = r.tipo === "imagem" && r.caminho
              ? (/^https?:|^data:|^blob:/.test(r.caminho) ? { mini: r.caminho, previa: r.caminho } : { mini: urlDaMiniatura(r.caminho, 120), previa: urlDaMiniatura(r.caminho, 720) })
              : null;
            return (
              <span key={k} className="cv-chip cv-ref-chip" title={tituloReferencia(r)}>
                <button
                  type="button"
                  className="cv-chip-ver"
                  onClick={() => {
                    if (!irParaReferencia(r) && r.tipo === "imagem" && r.caminho) {
                      const src = /^https?:|^data:|^blob:/.test(r.caminho) ? r.caminho : urlDoArquivo(r.caminho);
                      verImagem([{ src, nome: rotulo }], 0);
                    }
                  }}
                >
                  {imgSrc ? <Figurinha mini={imgSrc.mini} previa={imgSrc.previa} /> : r.tipo === "imagem" ? <IconeImagem size={12} /> : <Reply size={11} className="cv-ref-ic" />}
                  {quem && <span className="cv-ref-autor">{quem}</span>}
                  <span className="cv-ref-texto">{rotulo}</span>
                </button>
                <button
                  type="button"
                  onClick={() => setReferencias((l) => l.filter((_, x) => x !== k))}
                  title="Remover referência"
                >
                  <X size={11} />
                </button>
              </span>
            );
          })}
        </div>
      )}
      {anexos.length > 0 && (
        <div className="cv-anexos">
          {anexos.map((a, k) => {
            const meta = resumoAnexo(a);
            return (
              <span key={k} className="cv-chip">
                <button className="cv-chip-ver" disabled={!a.caminho && !(a.tipo === "imagem" && a.base64)}
                  title={ehImagem(a) ? undefined : a.caminho ? "Abrir para ver" : "Dá para abrir depois de enviar"}
                  onClick={() => (a.tipo === "imagem" && a.base64 ? verImagem([{ src: `data:${a.mime};base64,${a.base64}`, nome: a.nome }]) : abrirAnexo(a, anexos))}>
                  {a.tipo === "imagem" && a.base64 ? <Figurinha mini={`data:${a.mime};base64,${a.base64}`} previa={`data:${a.mime};base64,${a.base64}`} />
                    : a.caminho && ehImagem(a) ? <Figurinha mini={urlDaMiniatura(a.caminho, 120)} previa={urlDaMiniatura(a.caminho, 720)} />
                    : meta ? <FileText size={12} /> : <Paperclip size={12} />}
                  <span>{a.nome}</span>
                  {meta && <span className="cv-chip-meta">{meta}</span>}
                </button>
                <button onClick={() => setAnexos((l) => l.filter((_, x) => x !== k))} title="Tirar"><X size={11} /></button>
              </span>
            );
          })}
        </div>
      )}
      <textarea
        ref={caixa} rows={2} value={rascunho} className={sugerida ? "sugerida" : undefined} onPaste={colar} onDrop={soltarTexto}
        onChange={(e) => { if (!e.target.value) daFila.current = null; setRascunho(e.target.value); setSel(0); setCursor(e.target.selectionStart); setSemMencao(false); }}
        onSelect={(e) => setCursor((e.target as HTMLTextAreaElement).selectionStart)}
        placeholder={sugerida ?? (ocupado ? `Escreva: vai para a fila do ${nomeDo(agente)}…` : `Fale com o ${nomeDo(agente)}…  ( / comandos, @ arquivos e documentos )`)}
        onKeyDown={(e) => {
          if (listaAberta) {
            if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setSel((s) => (s + (e.key === "ArrowDown" ? 1 : -1) + mencoes.length) % mencoes.length); return; }
            if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) { e.preventDefault(); citar(mencoes[Math.min(sel, mencoes.length - 1)]); return; }
            if (e.key === "Escape") { e.preventDefault(); setSemMencao(true); return; }
          }
          if (sugestoes.length && (e.key === "ArrowDown" || e.key === "ArrowUp")) { e.preventDefault(); setSel((s) => (s + (e.key === "ArrowDown" ? 1 : -1) + sugestoes.length) % sugestoes.length); return; }
          if (sugestoes.length) {
            // Enter manda o comando selecionado (não o que foi digitado pela metade); Tab, ou → no fim do texto, só copia
            const nome = sugestoes[Math.min(sel, sugestoes.length - 1)].nome;
            const semTecla = !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey;
            const noFim = e.currentTarget.selectionStart === rascunho.length;
            if (semTecla && (e.key === "Tab" || (e.key === "ArrowRight" && noFim))) { e.preventDefault(); setRascunho(`/${nome} `); return; }
            if (semTecla && e.key === "Enter" && !e.nativeEvent.isComposing) {
              e.preventDefault();
              if (nome === "assunto") {
                const textoAssunto = "/assunto ";
                setRascunho(textoAssunto);
                setSel(0);
                requestAnimationFrame(() => {
                  caixa.current?.focus();
                  caixa.current?.setSelectionRange(textoAssunto.length, textoAssunto.length);
                  setCursor(textoAssunto.length);
                });
                return;
              }
              enviar(`/${nome}`);
              setSel(0);
              return;
            }
          }
          if (sugerida && (e.key === "Tab" || e.key === "ArrowRight") && !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey) { e.preventDefault(); aceitar(); return; }
          // ↑ com a caixa vazia: a última da fila volta para edição
          const ultima = e.key === "ArrowUp" && vazio && !e.shiftKey && !e.ctrlKey && !e.altKey ? meta.fila.filter((m) => !m.oculto && !m.retorno).pop() : undefined;
          if (ultima) { e.preventDefault(); editarDaFila(ultima.id); return; }
          // com fila: Ctrl+Enter empurra a próxima; com Shift, todas juntas numa mensagem só. O texto da caixa fica
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && meta.fila.some((m) => !m.retorno) && !e.nativeEvent.isComposing) { e.preventDefault(); mandar({ op: "empurrar", tudo: e.shiftKey }); return; }
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); enviar(); }
          if (e.key === "Escape" && ocupado && !rascunho) { e.preventDefault(); mandar({ op: "parar" }); }
        }}
      />
      {sugerida && <button className="cv-aceitar" tabIndex={-1} title="Usar a sugestão do agente (Tab ou →)" onMouseDown={(e) => { e.preventDefault(); aceitar(); }}>Tab</button>}
      <div className="cv-comp-barra">
        <button className="cv-icone" disabled={ehRemota} title={ehRemota ? MOTIVO_SO_LOCAL : "Anexar arquivo (ou cole uma imagem na caixa)"} onClick={anexar}><Paperclip size={16} /></button>
        <button className="cv-icone" title="Citar um arquivo da pasta ou um documento (ou digite @)" onClick={() => {
          const el = caixa.current;
          const pos = el?.selectionStart ?? rascunho.length;
          const antes = rascunho.slice(0, pos);
          const ins = antes && !/\s$/.test(antes) ? " @" : "@";
          setRascunho(antes + ins + rascunho.slice(pos));
          setSemMencao(false);
          setCursor(pos + ins.length);
          requestAnimationFrame(() => { el?.focus(); el?.setSelectionRange(pos + ins.length, pos + ins.length); });
        }}><AtSign size={16} /></button>
        <button className="cv-icone" title="Comandos do agente (ou digite / no começo)" disabled={!comandos.length} onClick={() => {
          if (!rascunho.startsWith("/")) setRascunho(rascunho.trim() ? `/ ${rascunho}` : "/");
          setSel(0);
          requestAnimationFrame(() => { caixa.current?.focus(); caixa.current?.setSelectionRange(1, 1); });
        }}><Slash size={16} /></button>
        <SeletorOpcao
          titulo="Permissão"
          opcoes={PERMISSOES}
          atual={meta.conversa.yolo ? "yolo" : "pede"}
          aoFechar={focar}
          desabilitado={ehRemota}
          motivoDesabilitado={MOTIVO_SO_LOCAL}
          mudar={(v) => {
            if (ehRemota) return;
            apiConversa.mudar(meta.conversa.id, { yolo: v === "yolo" }).catch(falhou);
          }}
        />
        <SeletorOpcao
          titulo="Modo"
          opcoes={MODOS}
          atual={meta.estado.orquestrar ? "orquestrar" : meta.estado.planejar ? "planejar" : "fazer"}
          aoFechar={focar}
          desabilitado={ehRemota}
          motivoDesabilitado={MOTIVO_SO_LOCAL}
          mudar={(modo) => mandar({ op: "modo", modo })}
        />
        <span style={{ flex: 1 }} />
        {!ehRemota && (
          <SeletorModelo key={`${meta.conversa.id}-${agente}`} agente={agente} estado={meta.estado} aoFechar={focar}
            opcao={(config, valor) => mandar({ op: "opcao", config, valor })} />
        )}
        <BotaoDitado
          campo={ditado.campo}
          visitado={ditado.visitado}
          controle={ditado.controle}
          destino={meta.conversa.titulo || `Conversa com ${nomeDo(agente)}`}
          titulo={`Ditar (${combinacao("ditar")}; segure para falar). Diga “enviar” no fim para mandar`}
          aoEnviar={enviar}
          aoTexto={(t, lugar) => {
            // a palavra "enviar" no fim do ditado manda a mensagem
            const m = /^(.*?)[\s,.]*\benvia(r)?[.!]?\s*$/is.exec(t);
            if (!m) return false;
            const pos = lugar ?? { ini: rascunho.length, fim: rascunho.length };
            enviar(encaixarDitado(rascunho, pos, m[1]).texto);
            return true;
          }}
        />
        <button
          className="cv-enviar"
          onClick={() => { if (!ditado.enviarDitando()) enviar(); }}
          disabled={(ehRemota && !mandatarioOnline) || (!ditado.ditando && !rascunho.trim() && !anexos.length && !referencias.length)}
          title={ehRemota && !mandatarioOnline ? "Computador dono offline — clique em Assumir aqui" : ocupado ? "Pôr na fila (Enter)" : "Enviar (Enter)"}
        >
          <ArrowRight size={16} style={{ transform: "rotate(-90deg)" }} />
        </button>
      </div>
    </div>
    </>
  );
}

/** O ícone de onde vem um comando do "/": o do agente, uma skill (pacote), um plugin, um servidor MCP ou o atelier. */
function OrigemComando({ origem, agente }: { origem?: string; agente: AgenteId }) {
  const [Icone, titulo] = origem === "skill" ? [Package, "Skill"] : origem === "plugin" ? [Puzzle, "Plugin"] : origem === "mcp" ? [Plug, "De um servidor MCP"] : [null, ""];
  return (
    <i className="cv-cmd-origem" title={origem === "atelier" ? "Do atelier" : Icone ? titulo : `Do ${nomeDo(agente)}`}>
      {origem === "atelier" ? <Marca tamanho={14} /> : Icone ? <Icone size={14} /> : <Selo agente={agente} tamanho={14} />}
    </i>
  );
}

function Fila({ meta, mandar, editar, podeEditar }: { meta: Meta; mandar: (d: Record<string, unknown>) => void; editar: (id: number) => void; podeEditar: boolean }) {
  const fila = meta.fila.filter((m) => !m.retorno);
  if (!fila.length) return null;
  return (
    <div className="cv-fila">
      {fila.length > 1 && (
        <button className="cv-fila-todas" onClick={() => mandar({ op: "empurrar", tudo: true })}
          title="Junta as mensagens da fila numa só, na ordem, e manda agora">mandar as {fila.length} juntas <kbd>Ctrl Shift Enter</kbd></button>
      )}
      {fila.map((m, k) => (
        <div key={m.id} className="cv-fila-item" onContextMenu={menuDe(() => [
          !m.oculto && { rotulo: "Editar (volta para a caixa)", icone: <Pencil size={14} />, desligado: !podeEditar, ao: () => editar(m.id) },
          { rotulo: "Enviar agora", ao: () => mandar({ op: "enviar_agora", id: m.id }) },
          { rotulo: "Tirar da fila", icone: <X size={14} />, ao: () => mandar({ op: "tirar_da_fila", id: m.id }) },
        ])}>
          <History size={12} />
          {!!m.referencias?.length && <span className="cv-fila-ref" title={`${m.referencias.length} ${m.referencias.length === 1 ? "referência" : "referências"}`}><Reply size={11} /> {m.referencias.length}</span>}
          <span className="texto">{m.texto || (m.referencias?.[0] ? (primeiraLinha(m.referencias[0].texto) || m.referencias[0].nome || "Referência") : "")}</span>
          {!m.oculto && <button disabled={!podeEditar} onClick={() => editar(m.id)} title={podeEditar ? "Voltar para a caixa e editar (↑ com a caixa vazia traz a última)" : "Para editar esta, esvazie a caixa de texto antes"}><Pencil size={12} /></button>}
          <button onClick={() => mandar({ op: "enviar_agora", id: m.id })} title={`Para o que o agente está fazendo e manda esta agora${k === 0 ? " (Ctrl+Enter)" : ""}`}>enviar agora</button>
          <button onClick={() => mandar({ op: "tirar_da_fila", id: m.id })} title="Tirar da fila"><X size={12} /></button>
        </div>
      ))}
    </div>
  );
}

/** O chat nunca fica mais estreito que isto por causa das barras do lado. */
const CHAT_MINIMO = 400;

/** Largura de uma coluna que se arrasta pela borda (lembrada); a mesma alça e cursor do resto do app. */
function useLargura(chave: string, padrao: number, min: number, max: number) {
  const [l, setL] = useState(() => Number(localStorage.getItem(chave)) || padrao);
  useEffect(() => localStorage.setItem(chave, String(l)), [chave, l]);
  const arrastar = (sinal: 1 | -1) => (e: React.MouseEvent) => {
    e.preventDefault();
    const x0 = e.clientX, l0 = l;
    const mover = (ev: MouseEvent) => setL(Math.min(max, Math.max(min, l0 + sinal * (ev.clientX - x0))));
    const soltar = () => { window.removeEventListener("mousemove", mover); window.removeEventListener("mouseup", soltar); document.body.classList.remove("redimensionando"); };
    document.body.classList.add("redimensionando");
    window.addEventListener("mousemove", mover);
    window.addEventListener("mouseup", soltar);
  };
  return [l, arrastar] as const;
}

// ---------- lista de conversas (da árvore da bancada) e importação ----------

function Importar({ item, fechar, ir }: { item: number | null; fechar: () => void; ir: (id: number) => void }) {
  const [agente, setAgente] = useState<AgenteId>("claude");
  const [lista, setLista] = useState<Awaited<ReturnType<typeof apiConversa.importaveis>> | null>(null);
  const [erro, setErro] = useState<ErroExplicado | null>(null);
  const [tentativa, setTentativa] = useState(0);
  const [guardando, setGuardando] = useState(false);
  const [busca, setBusca] = useState("");
  const [indo, setIndo] = useState<string | null>(null);
  useEffect(() => {
    let cancelado = false;
    setLista(null);
    setErro(null);
    apiConversa.importaveis(agente)
      .then((l) => { if (!cancelado) setLista(l); })
      .catch((e) => {
        if (cancelado) return;
        setErro({
          texto: e?.message ?? String(e),
          detalhes: e instanceof ErroApi ? e.detalhes : null,
          reparar_codex: e instanceof ErroApi ? e.reparar_codex : false,
          codex_npm: e instanceof ErroApi ? e.codex_npm : false,
        });
      });
    return () => { cancelado = true; };
  }, [agente, tentativa]);
  const ref = useFora(true, fechar);
  const filtradas = (lista ?? []).filter((s) => !busca || `${s.titulo} ${s.cwd}`.toLowerCase().includes(busca.toLowerCase()));
  return (
    <div className="cv-modal-fundo">
      <div className="cv-modal" ref={ref}>
        <div className="cv-modal-cab"><b>Importar uma sessão</b><button className="cv-icone" onClick={fechar}><X size={15} /></button></div>
        <p className="cv-fraco">As conversas que você teve com o agente fora do atelier (no terminal). A escolhida vira uma conversa desta bancada e continua de onde parou.</p>
        <div className="cv-abas-agente">
          {IDS.map((id) => <button key={id} className={id === agente ? "ativo" : ""} onClick={() => setAgente(id)}><Selo agente={id} tamanho={16} /> {AGENTES[id].nome}</button>)}
        </div>
        <label className="cv-busca"><Search size={13} /><input autoFocus placeholder="Buscar pelo título ou pasta" value={busca} onChange={(e) => setBusca(e.target.value)} /></label>
        <div className="cv-modal-lista">
          {erro && (
            <div className="cv-aviso erro cv-aviso-cartao">
              <span>{erro.texto}</span>
              <div className="cv-aviso-acoes">
                {erro.reparar_codex && (
                  <button
                    className="cv-aviso-botao"
                    disabled={guardando}
                    onClick={async () => {
                      setGuardando(true);
                      try {
                        await guardarBancosCodexComConfirmacao(!!erro.codex_npm, "listar as sessões de novo", "Tentando de novo…", () => setTentativa((n) => n + 1));
                      } finally {
                        setGuardando(false);
                      }
                    }}
                  >
                    <Archive size={12} /> Guardar bancos antigos do Codex e tentar de novo
                  </button>
                )}
                <button className="cv-aviso-botao" onClick={() => setTentativa((n) => n + 1)}><RotateCw size={12} /> Tentar de novo</button>
              </div>
              {erro.detalhes && (
                <details>
                  <summary>detalhes</summary>
                  <pre>{erro.detalhes}</pre>
                  <button className="cv-aviso-botao" onClick={() => navigator.clipboard.writeText(erro.detalhes!).then(() => avisar("Copiado.")).catch(falhou)}><Copy size={12} /> Copiar</button>
                </details>
              )}
            </div>
          )}
          {!lista && !erro && <div className="cv-fraco"><Loader2 size={13} className="cv-gira" /> perguntando ao {AGENTES[agente].nome}…</div>}
          {lista && !filtradas.length && <div className="cv-fraco">Nenhuma sessão.</div>}
          {filtradas.map((s) => (
            <button key={s.sessao} className="cv-sessao" disabled={!!indo} onClick={async () => {
              setIndo(s.sessao);
              try {
                const { id } = await apiConversa.importar({ agente, sessao: s.sessao, cwd: s.cwd, titulo: (s.titulo ?? "").slice(0, 80), item_id: item });
                fechar();
                ir(id);
              } catch (e) { falhou(e); setIndo(null); }
            }}>
              <span className="titulo">{(s.titulo ?? "(sem título)").replace(/^\[atelier\][^\n]*/, "(continuação de uma conversa do atelier)").slice(0, 140)}</span>
              <span className="cv-fraco">{s.cwd} · {quando(s.atualizada)}{s.importada ? " · já importada" : ""}</span>
              {indo === s.sessao && <Loader2 size={13} className="cv-gira" />}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

function NovaConversa({ item, ir }: { item: number | null; ir: (id: number) => void }) {
  // flutua por cima de tudo: dentro da coluna, que rola, o menu saía cortado na borda dela
  const pop = usePopover();
  const [agentes, setAgentes] = useState<SituacaoAgente[] | null>(null);
  useEffect(() => {
    if (pop.ancora) apiConversa.agentes().then(setAgentes).catch(() => setAgentes([]));
  }, [pop.ancora]);
  const prontos = agentes
    ? IDS.filter((id) => agentes.find((x) => x.id === id)?.pronto === true)
    : [];
  return (
    <>
      <button className="cv-icone" title="Nova conversa" onClick={pop.abrir}><MessageSquarePlus size={15} /></button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={265}>
          <div className="cv-pop-titulo">Nova conversa com</div>
          {agentes === null ? (
            <div className="cv-pop-nota">Verificando agentes…</div>
          ) : prontos.length > 0 ? (
            prontos.map((id) => (
              <button key={id} className="cv-pop-item" onClick={async () => {
                pop.fechar();
                try { const { id: n } = await apiConversa.criar(item, id); ir(n); } catch (e) { falhou(e); }
              }}>
                <Selo agente={id} tamanho={20} />
                <span className="cv-pop-texto">
                  <b>{AGENTES[id].nome}</b>
                </span>
              </button>
            ))
          ) : (
            <div className="cv-pop-nota">Nenhum agente pronto nesta máquina.</div>
          )}
          <div className="cv-pop-sep" />
          <button
            type="button"
            className="cv-pop-item"
            onClick={() => {
              pop.fechar();
              window.dispatchEvent(new CustomEvent("atelier:config", { detail: "agentes" }));
            }}
          >
            <Plug size={15} />
            <span className="cv-pop-texto"><span>Configurar agentes…</span></span>
          </button>
        </Popover>
      )}
    </>
  );
}

/** O título da conversa em edição: Enter (ou clicar fora) salva, Esc desiste. */
function CampoTitulo({ id, titulo, fechar, aoMudar }: { id: number; titulo: string; fechar: () => void; aoMudar?: (t: string) => void }) {
  const [t, setT] = useState(titulo);
  const acabou = useRef(false);
  const acabar = (salvar: boolean) => {
    if (acabou.current) return;
    acabou.current = true;
    const novo = t.trim();
    if (salvar && novo && novo !== titulo) { aoMudar?.(novo); apiConversa.mudar(id, { titulo: novo }).catch(falhou); }
    fechar();
  };
  return <input className="cv-titulo-campo" autoFocus aria-label="Título da conversa" value={t} onFocus={(e) => e.target.select()} onChange={(e) => setT(e.target.value)} onBlur={() => acabar(true)}
    onKeyDown={(e) => { if (e.nativeEvent.isComposing) return; if (e.key === "Enter") acabar(true); if (e.key === "Escape") { e.stopPropagation(); acabar(false); } }} />;
}

function Lista({ meta, ir, abrirEmNovaAba, abrirAoLado, esconder, largura, arrastar, versao, visivel, conversasEmCache, atividadesEmCache, aoEncerrarSessao, aoRemoverDoCache, ehRemota, temFilaAtual, aposentadaSelecionadaId, aoSelecionarAposentada, aoLimparAposentada, aoPedirAposentar, aoRestaurarAposentada }: {
  meta: Meta;
  ir: (id: number) => void;
  abrirEmNovaAba?: (id: number) => void;
  abrirAoLado?: (id: number) => void;
  esconder: () => void;
  largura: number;
  arrastar: (e: React.MouseEvent) => void;
  versao: number;
  visivel: boolean;
  conversasEmCache?: ReadonlySet<number>;
  atividadesEmCache?: ReadonlyMap<number, EstadoAtividade>;
  aoEncerrarSessao?: (id: number) => void;
  aoRemoverDoCache?: (id: number) => void;
  ehRemota: boolean;
  temFilaAtual: boolean;
  aposentadaSelecionadaId: number | null;
  aoSelecionarAposentada: (c: Resumo) => void;
  aoLimparAposentada: () => void;
  aoPedirAposentar: (c: Pick<Resumo, "id" | "titulo">) => void;
  aoRestaurarAposentada: (c: Resumo) => void;
}) {
  const item = meta.conversa.item_id;
  const naTela = useVisivel() && visivel;
  const atividadeDe = (c: Resumo) => atividadesEmCache?.get(c.id);
  const trabalhandoDe = (c: Resumo) => {
    if (c.id === meta.conversa.id) return Boolean(meta.trabalhando || meta.iniciando || meta.equipe?.some(ativa));
    const act = atividadeDe(c);
    if (act) return Boolean(act.trabalhando || act.iniciando || act.equipeAtiva);
    return Boolean(c.trabalhando);
  };
  const esperam = (c: Resumo) => {
    if (c.id === meta.conversa.id) return meta.pendencias?.filter((p) => !p.ignorada).length ?? 0;
    const act = atividadeDe(c);
    if (act && act.pendencias != null) return act.pendencias;
    return c.pendencias ?? 0;
  };
  const [encerradasLocal, setEncerradasLocal] = useState<Set<number>>(() => new Set());
  // se a conversa atual voltar a trabalhar/iniciar, deixa de estar marcada como desligada
  useEffect(() => {
    if (meta.trabalhando || meta.iniciando) {
      setEncerradasLocal((s) => {
        if (!s.has(meta.conversa.id)) return s;
        const n = new Set(s);
        n.delete(meta.conversa.id);
        return n;
      });
    }
  }, [meta.conversa.id, meta.trabalhando, meta.iniciando]);
  const sessaoViva = (c: Resumo) => {
    if (trabalhandoDe(c)) return true;
    if (encerradasLocal.has(c.id)) return false;
    return c.id === meta.conversa.id || Boolean(conversasEmCache?.has(c.id));
  };
  const [lista, setLista] = useState<Resumo[]>([]);
  const [busca, setBusca] = useState("");
  const [importar, setImportar] = useState(false);
  const [arquivadas, setArquivadas] = useState(false);
  const [mostrarAposentadas, setMostrarAposentadas] = useState(false);
  const [editando, setEditando] = useState<number | null>(null);
  useEffect(() => {
    if (!naTela) return;
    let vivo = true;
    const ler = () => apiConversa.listar(item, true, true).then((l) => vivo && setLista(l)).catch(() => {});
    ler();
    const t = setInterval(ler, 5000);
    return () => { vivo = false; clearInterval(t); };
  }, [item, versao, naTela]);
  const encerrarConversa = async (c: Resumo) => {
    const trabalhando = trabalhandoDe(c);
    if (trabalhando && !(await confirmar(`Encerrar a sessão do agente em "${c.titulo || "Conversa nova"}" agora?\n\nO que ele está fazendo será interrompido. O histórico da conversa continua aqui.`, { confirmar: "Encerrar", perigo: true }))) {
      return;
    }
    try {
      await apiConversa.encerrar(c.id);
      if (c.id !== meta.conversa.id) aoEncerrarSessao?.(c.id);
      setEncerradasLocal((s) => { const n = new Set(s); n.add(c.id); return n; });
      setLista((l) => l.map((x) => (x.id === c.id ? { ...x, trabalhando: false } : x)));
      avisar("Sessão encerrada; o histórico continua aqui.");
    } catch (e) {
      falhou(e);
    }
  };
  const bateBusca = (c: Resumo) => !busca || c.titulo.toLowerCase().includes(busca.toLowerCase());
  const aposentadas = lista.filter((c) => Boolean(c.aposentada_em) && bateBusca(c));
  const filtradas = lista.filter((c) => !c.aposentada_em && bateBusca(c) && (arquivadas || !c.arquivada || c.id === meta.conversa.id));
  const nArquivadas = lista.filter((c) => !c.aposentada_em && c.arquivada && bateBusca(c)).length;
  const aposentadasAberta = Boolean(busca) || mostrarAposentadas;
  // esta bancada primeiro; depois um grupo por documento da árvore
  const grupos = new Map<string, Resumo[]>();
  for (const c of filtradas) {
    const k = c.item_id === item ? "Esta bancada" : c.documento.titulo ? `${c.documento.titulo}` : "Sem documento";
    grupos.set(k, [...(grupos.get(k) ?? []), c]);
  }
  // ativas (sessão ligada, as trabalhando primeiro) no topo; as desligadas abaixo; a ordem de atualização se mantém em cada parte
  const ordenarGrupo = (cs: Resumo[]) => [
    ...cs.filter((c) => sessaoViva(c) && trabalhandoDe(c)),
    ...cs.filter((c) => sessaoViva(c) && !trabalhandoDe(c)),
    ...cs.filter((c) => !sessaoViva(c)),
  ];
  const ordem = [...grupos.keys()].sort((a, b) => (a === "Esta bancada" ? -1 : b === "Esta bancada" ? 1 : a.localeCompare(b)));
  // os grupos recolhidos pelo título; buscando, tudo aparece
  const [recolhidos, setRecolhidos] = useGuardada("lista.recolhidos");
  const chaveDe = (g: string) => (g === "Esta bancada" ? "este" : grupos.get(g)?.[0].documento.codigo ?? "sem");
  const recolhido = (g: string) => !busca && recolhidos.includes(chaveDe(g));
  return (
    <aside className="cv-lista" style={{ width: largura }}>
      <div className="cv-alca direita" onMouseDown={arrastar} title="Arraste para mudar a largura" />
      <div className="cv-lista-cab">
        <b>Conversas</b>
        <NovaConversa item={item} ir={ir} />
        <button className="cv-icone" title="Importar uma sessão de um agente (Claude Code, Codex, Antigravity)" onClick={() => setImportar(true)}><Download size={15} /></button>
        <button className="cv-icone" title="Esconder as conversas" onClick={esconder}><PanelLeftClose size={15} /></button>
      </div>
      <label className="cv-busca"><Search size={13} /><input placeholder="Buscar nas conversas da árvore" value={busca} onChange={(e) => setBusca(e.target.value)} /></label>
      {ordem.map((g) => (
        <div key={g} className="cv-lista-grupo">
          <button className="cv-lista-rotulo cv-lista-recolhe" title={g} aria-expanded={!recolhido(g)}
            onClick={() => setRecolhidos(recolhido(g) ? recolhidos.filter((x) => x !== chaveDe(g)) : [...recolhidos, chaveDe(g)])}>
            <ChevronDown size={12} className="cvs-seta" /><span className="nome">{g}</span>{recolhido(g) && grupos.get(g)!.length}
          </button>
          {!recolhido(g) && ordenarGrupo(grupos.get(g)!).map((c, i, todas) => {
            const primeiraDesligada = !sessaoViva(c) && i > 0 && sessaoViva(todas[i - 1]);
            const sep = primeiraDesligada && (
              <div className="cv-lista-sep"><span>Desligadas</span><em>{todas.filter((x) => !sessaoViva(x)).length}</em></div>
            );
            if (c.id === editando) return (
              <Fragment key={c.id}>
                {sep}
                <div className="cv-lista-item editando">
                  <span className="cv-lista-selo">
                    <Selo agente={c.agente} tamanho={18} />
                    {c.arquivada && <span className="cv-arq-badge" title="Conversa arquivada" aria-label="Conversa arquivada"><Archive size={8} /></span>}
                  </span>
                  <CampoTitulo id={c.id} titulo={c.titulo} fechar={() => setEditando(null)} aoMudar={(t) => setLista((l) => l.map((x) => (x.id === c.id ? { ...x, titulo: t } : x)))} />
                </div>
              </Fragment>
            );
            const trabalhando = trabalhandoDe(c);
            const viva = sessaoViva(c);
            const nEsperam = esperam(c);
            const podeAposentarItem = !c.aposentada_em && c.pai_id == null && !trabalhando && !(c.id === meta.conversa.id && (ehRemota || temFilaAtual));
            return (
              <Fragment key={c.id}>
              {sep}
              <button
                className={`cv-lista-item${c.id === meta.conversa.id && aposentadaSelecionadaId == null ? " ativo" : ""}${c.arquivada ? " arquivada" : ""}${viva ? "" : " desligada"}`}
                onMouseDown={(e) => { if (e.button === 1) e.preventDefault(); }}
                onClick={(e) => {
                  if ((e.ctrlKey || e.metaKey) && e.altKey) {
                    e.preventDefault();
                    (abrirAoLado ?? abrirEmNovaAba ?? ir)(c.id);
                    return;
                  }
                  if (e.ctrlKey || e.metaKey) {
                    e.preventDefault();
                    (abrirEmNovaAba ?? ir)(c.id);
                    return;
                  }
                  if (aposentadaSelecionadaId != null) aoLimparAposentada();
                  if (c.id !== meta.conversa.id) ir(c.id);
                }}
                onAuxClick={(e) => {
                  if (e.button === 1) {
                    e.preventDefault();
                    (abrirEmNovaAba ?? ir)(c.id);
                  }
                }}
                title={c.titulo}
                onContextMenu={menuDe(() => [
                  c.id !== meta.conversa.id && { rotulo: "Abrir", icone: <Maximize2 size={14} />, ao: () => { aoLimparAposentada(); ir(c.id); } },
                  c.id !== meta.conversa.id && abrirEmNovaAba && { rotulo: "Abrir em nova aba", icone: <ExternalLink size={14} />, ao: () => abrirEmNovaAba(c.id) },
                  c.id !== meta.conversa.id && abrirAoLado && { rotulo: "Abrir ao lado", icone: <Columns2 size={14} />, ao: () => abrirAoLado(c.id) },
                  { rotulo: "Mudar o título", icone: <Pencil size={14} />, ao: () => setEditando(c.id) },
                  { rotulo: "Copiar em markdown", icone: <Copy size={14} />, ao: async () => {
                    const { markdown } = await apiConversa.markdown(c.id);
                    await navigator.clipboard.writeText(markdown);
                    avisar("Conversa copiada em markdown.");
                  } },
                  viva && { rotulo: "Encerrar sessão", icone: <Power size={14} />, ao: () => { void encerrarConversa(c); } },
                  "sep",
                  { rotulo: c.arquivada ? "Desarquivar" : "Arquivar", icone: <Archive size={14} />, ao: async () => {
                    await apiConversa.mudar(c.id, { arquivada: !c.arquivada });
                    setLista((l) => l.map((x) => (x.id === c.id ? { ...x, arquivada: !c.arquivada } : x)));
                  } },
                  podeAposentarItem && { rotulo: "Aposentar…", icone: <Package size={14} />, ao: () => aoPedirAposentar(c) },
                  c.id !== meta.conversa.id && { rotulo: "Apagar a conversa", icone: <Trash2 size={14} />, perigo: true, confirmar: "Apagar do atelier? Clique de novo", ao: async () => {
                    await apiConversa.apagar(c.id);
                    aoRemoverDoCache?.(c.id);
                    setLista((l) => l.filter((x) => x.id !== c.id));
                  } },
                ])}
              >
                <span className="cv-lista-selo">
                  <Selo agente={c.agente} tamanho={18} />
                  {c.arquivada && <span className="cv-arq-badge" title="Conversa arquivada" aria-label="Conversa arquivada"><Archive size={8} /></span>}
                </span>
                {viva && !trabalhando && !nEsperam && <i className="cv-viva-ponto" title="Sessão ligada" />}
                <span className="titulo">{c.titulo || "Conversa nova"}</span>
                <span role="button" className="cv-renomear" title="Mudar o título" onClick={(e) => { e.stopPropagation(); setEditando(c.id); }}><Pencil size={12} /></span>
                {viva && (
                  <span
                    role="button"
                    className="cv-encerrar"
                    title="Encerrar sessão do agente (mantém o histórico)"
                    aria-label="Encerrar sessão do agente"
                    onClick={(e) => { e.stopPropagation(); void encerrarConversa(c); }}
                  >
                    <Power size={12} />
                  </span>
                )}
                {nEsperam > 0 && <span className="cv-lista-espera" role="img" title={`${nEsperam} esperando você`} aria-label={`${nEsperam} esperando você`} data-dica={`${nEsperam} esperando você`}><Hand size={11} />{nEsperam}</span>}
                {trabalhando ? <Pontinhos /> : !nEsperam && <span className="quando">{quando(c.atualizada_em).replace(/^hoje /, "")}</span>}
              </button>
              </Fragment>
            );
          })}
        </div>
      ))}
      {aposentadas.length > 0 && (
        <div className="cv-lista-grupo cv-lista-aposentadas">
          <button
            type="button"
            className="cv-lista-rotulo cv-lista-recolhe"
            aria-expanded={aposentadasAberta}
            onClick={() => setMostrarAposentadas((a) => !a)}
          >
            <ChevronDown size={12} className="cvs-seta" />
            <Package size={11} />
            <span className="nome">Aposentadas ({aposentadas.length})</span>
          </button>
          {aposentadasAberta && aposentadas.map((c) => (
            <button
              key={c.id}
              type="button"
              className={`cv-lista-item aposentada${aposentadaSelecionadaId === c.id ? " ativo" : ""}`}
              onClick={() => aoSelecionarAposentada(c)}
              title={`${c.titulo || "Conversa nova"}${c.aposentada_zip ? `\n${c.aposentada_zip}` : ""}`}
              onContextMenu={menuDe(() => [
                { rotulo: "Ver detalhes", icone: <Package size={14} />, ao: () => aoSelecionarAposentada(c) },
                { rotulo: "Restaurar conversa", icone: <RotateCw size={14} />, ao: () => aoRestaurarAposentada(c) },
              ])}
            >
              <span className="cv-lista-selo">
                <Selo agente={c.agente} tamanho={18} />
                <span className="cv-arq-badge" title="Conversa aposentada" aria-label="Conversa aposentada"><Package size={8} /></span>
              </span>
              <span className="titulo">{c.titulo || "Conversa nova"}</span>
              {c.aposentada_em && <span className="quando">{quando(c.aposentada_em).replace(/^hoje /, "")}</span>}
            </button>
          ))}
        </div>
      )}
      <button className="cv-lista-rodape" onClick={() => setArquivadas(!arquivadas)}><Archive size={12} /><span>{arquivadas ? "Esconder as arquivadas" : "Mostrar as arquivadas"}</span><em>{nArquivadas}</em></button>
      {importar && <Importar item={item} fechar={() => setImportar(false)} ir={ir} />}
    </aside>
  );
}

/** Pílula flutuante discreta que aparece ao selecionar um trecho de texto numa mensagem do chat. */
function BotaoSelecao({ rolagem, aoResponder }: { rolagem: React.RefObject<HTMLDivElement | null>; aoResponder: (r: Referencia) => void }) {
  const [alvo, setAlvo] = useState<{ x: number; y: number; ref: Referencia } | null>(null);
  useEffect(() => {
    const el = rolagem.current;
    if (!el) return;
    const atualizar = () => {
      const s = window.getSelection();
      if (!s || s.isCollapsed || s.rangeCount === 0) { setAlvo(null); return; }
      const texto = s.toString().trim();
      if (!texto) { setAlvo(null); return; }
      const range = s.getRangeAt(0);
      const anc = range.commonAncestorContainer;
      const nodeEl = anc.nodeType === Node.ELEMENT_NODE ? (anc as Element) : anc.parentElement;
      if (!nodeEl || !el.contains(nodeEl) || nodeEl.closest("input, textarea, .cv-refs-balao")) { setAlvo(null); return; }
      const msgEl = nodeEl.closest<HTMLElement>("[data-ref-evento]");
      if (!msgEl || !el.contains(msgEl)) { setAlvo(null); return; }
      const rect = range.getBoundingClientRect();
      if (!rect.width && !rect.height) { setAlvo(null); return; }
      const evNum = Number(msgEl.dataset.refEvento);
      const x = Math.min(window.innerWidth - 96, Math.max(96, rect.left + rect.width / 2));
      const y = Math.max(44, rect.top - 8);
      setAlvo({
        x,
        y,
        ref: {
          tipo: "trecho",
          evento: Number.isFinite(evNum) ? evNum : undefined,
          autor: msgEl.dataset.refAutor || undefined,
          hora: msgEl.dataset.refHora || undefined,
          texto,
        },
      });
    };
    const limpar = () => setAlvo(null);
    const aoMudar = () => {
      const s = window.getSelection();
      if (!s || s.isCollapsed || !s.toString().trim()) setAlvo(null);
    };
    el.addEventListener("mouseup", atualizar);
    el.addEventListener("keyup", atualizar);
    el.addEventListener("scroll", limpar, { passive: true });
    el.addEventListener("contextmenu", limpar);
    document.addEventListener("selectionchange", aoMudar);
    return () => {
      el.removeEventListener("mouseup", atualizar);
      el.removeEventListener("keyup", atualizar);
      el.removeEventListener("scroll", limpar);
      el.removeEventListener("contextmenu", limpar);
      document.removeEventListener("selectionchange", aoMudar);
    };
  }, [rolagem]);
  if (!alvo) return null;
  return createPortal(
    <button
      type="button"
      className="cv-pilula-ref"
      style={{ left: alvo.x, top: alvo.y }}
      onMouseDown={(e) => e.preventDefault()}
      onClick={() => {
        aoResponder(alvo.ref);
        window.getSelection()?.removeAllRanges();
        setAlvo(null);
      }}
    >
      <Reply size={13} /> Responder a isto
    </button>,
    document.body,
  );
}

interface EstadoRestauracaoConversa {
  conversaId: number;
  fase: "restaurando" | "baixando" | "erro";
  mensagem?: string;
  arquivoUuid?: string;
  caminhoRelativo?: string;
  progressoPct?: number;
  tamanhoBytes?: number;
}

/** Cartão exibido no lugar do fio quando o usuário abre ou seleciona uma conversa aposentada (sem abrir WebSocket). */
function CartaoConversaAposentada({
  conversa,
  estadoRestauracao,
  onRestaurar,
  onVoltar,
}: {
  conversa: Pick<InfoConversa, "id" | "titulo" | "agente" | "aposentada_em" | "aposentada_zip">;
  estadoRestauracao?: EstadoRestauracaoConversa | null;
  onRestaurar: () => void;
  onVoltar?: () => void;
}) {
  const estado = estadoRestauracao && estadoRestauracao.conversaId === conversa.id ? estadoRestauracao : null;
  const restaurando = estado?.fase === "restaurando";
  const baixando = estado?.fase === "baixando";
  const erro = estado?.fase === "erro" ? estado.mensagem : null;
  const ocupado = restaurando || baixando;
  const detalheProgresso =
    baixando && (estado.tamanhoBytes ?? 0) > 0
      ? ` (${Math.max(0, Math.min(100, Math.round(estado.progressoPct ?? 0)))}% · ${formatarBytes(estado.tamanhoBytes!)})`
      : "";
  return (
    <div className="cv-aposentada-tela">
      <div className="cv-aposentada-cartao" role="region" aria-label="Conversa aposentada">
        <div className="cv-aposentada-icone">
          <Package size={26} />
          <Selo agente={conversa.agente} tamanho={20} />
        </div>
        <h3>{conversa.titulo || "Conversa sem título"}</h3>
        <p className="cv-aposentada-desc">
          Esta conversa está aposentada em arquivo compactado para liberar espaço no workspace
          {conversa.aposentada_em ? ` (desde ${quando(conversa.aposentada_em)})` : ""}.
        </p>
        {conversa.aposentada_zip && (
          <div className="cv-aposentada-zip" title={conversa.aposentada_zip}>
            <code>{conversa.aposentada_zip}</code>
          </div>
        )}
        {baixando && (
          <div className="cv-aposentada-desc" role="status" style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
            <Loader2 size={14} className="cv-gira" />
            <span>{(estado.mensagem ?? "Baixando arquivo da conversa de outro computador…") + detalheProgresso}</span>
          </div>
        )}
        {erro && (
          <div className="cv-bastao-alerta erro" role="alert" style={{ textAlign: "left" }}>
            <AlertTriangle size={14} style={{ flexShrink: 0 }} />
            <span>{erro}</span>
          </div>
        )}
        <div className="cv-aposentada-acoes">
          <button type="button" className="cv-botao" disabled={ocupado} onClick={onRestaurar}>
            {baixando ? (
              <><Loader2 size={14} className="cv-gira" /> Baixando arquivo…</>
            ) : restaurando ? (
              <><Loader2 size={14} className="cv-gira" /> Restaurando…</>
            ) : erro ? (
              <><RotateCw size={14} /> Tentar novamente</>
            ) : (
              <><RotateCw size={14} /> Restaurar conversa</>
            )}
          </button>
          {onVoltar && (
            <button type="button" className="cv-aviso-botao" disabled={restaurando} onClick={onVoltar}>
              Voltar à conversa aberta
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

// ---------- a tela ----------

export function ConversaJanela({ id, visivel, irPara, abrirEmNovaAba, abrirAoLado, rotular, fechar, conversasEmCache, atividadesEmCache, aoMudarAtividade, aoEncerrarSessao, aoRemoverDoCache }: {
  id: number;
  visivel: boolean;
  irPara: (id: number) => void;
  abrirEmNovaAba?: (id: number) => void;
  abrirAoLado?: (id: number) => void;
  rotular: (titulo: string) => void;
  fechar: () => void;
  conversasEmCache?: ReadonlySet<number>;
  atividadesEmCache?: ReadonlyMap<number, EstadoAtividade>;
  aoMudarAtividade?: (id: number, a: EstadoAtividade) => void;
  aoEncerrarSessao?: (id: number) => void;
  aoRemoverDoCache?: (id: number) => void;
}) {
  const estaVisivel = useVisivel() && visivel;
  const estaVisivelRef = useRef(estaVisivel);
  estaVisivelRef.current = estaVisivel;
  const [reconectarSeq, setReconectarSeq] = useState(0);
  const {
    meta,
    eventos,
    baseSeq,
    baseSeqRef,
    temMaisServidor,
    temMaisServidorRef,
    carregandoAnteriores,
    carregarPaginaAnterior,
    carregarAteSeq,
    streamStore,
    conectado,
    apagada,
    erroAbertura,
    mandar: mandarWs,
    recarregarWs,
    aplicarStreamingRemoto,
    marcarTrabalhandoRemotoOtimista,
    ouvintes,
  } = useConversa(id, estaVisivel, reconectarSeq);
  const eventosRef = useRef(eventos);
  eventosRef.current = eventos;
  // Janela inicial de eventos no DOM conectada à paginação real do servidor (`baseSeq` + `GET /api/conversas/{id}/eventos`)
  const [janelaEv, setJanelaEv] = useState<EstadoJanelaEventos>(() => janelaInicial());
  const janelaEvRef = useRef(janelaEv);
  janelaEvRef.current = janelaEv;
  const ancoraExpansaoRef = useRef<{ scrollHeight: number; scrollTop: number } | null>(null);
  useEffect(() => {
    setJanelaEv(janelaInicial());
    ancoraExpansaoRef.current = null;
  }, [id]);

  // Warp: Bastão remoto, pré-checagem, streaming efêmero e Handoff
  const [redeEstado, setRedeEstado] = useState<EstadoRedeUi | null>(() => obterSnapshotEstadoRede().estado);
  const [preChecagem, setPreChecagem] = useState<PreChecagemAssumirUi | null>(null);
  const [carregandoPre, setCarregandoPre] = useState(false);
  const [assumindo, setAssumindo] = useState(false);
  const [cwdMapeado, setCwdMapeado] = useState("");
  const [enviandoHandoff, setEnviandoHandoff] = useState(false);
  const [turnoOcupadoErro, setTurnoOcupadoErro] = useState(false);
  const [avisoAssumir, setAvisoAssumir] = useState<string | null>(null);
  const ultRecargaRemotaRef = useRef(0);

  useEffect(() => {
    setTurnoOcupadoErro(false);
    setAvisoAssumir(null);
  }, [id]);

  const carregarRedeEstado = useCallback((forcar = false) => {
    obterEstadoRede({ forcar }).then((r) => setRedeEstado(r)).catch(() => {});
  }, []);

  useEffect(() => {
    const desassinar = assinarEstadoRede(setRedeEstado);
    carregarRedeEstado();
    return desassinar;
  }, [carregarRedeEstado]);

  const mandatarioId = meta?.conversa.mandatario_device_id ?? "";
  const conversaUuid = meta?.conversa.uuid ?? "";
  const ehRemota = Boolean(
    redeEstado &&
      redeEstado.estado !== "desligada" &&
      redeEstado.device_id &&
      mandatarioId &&
      mandatarioId !== redeEstado.device_id,
  );
  const dispMandatario = useMemo(
    () => (mandatarioId && redeEstado ? redeEstado.dispositivos.find((d) => d.device_id === mandatarioId) ?? null : null),
    [mandatarioId, redeEstado],
  );
  const mandatarioOnline = preChecagem ? preChecagem.mandatario_online : Boolean(dispMandatario?.online);
  const temOutroParOnline = Boolean(
    redeEstado &&
      redeEstado.estado === "ativa" &&
      redeEstado.dispositivos.some(
        (d) => d.device_id !== redeEstado.device_id && d.status === "ativo" && d.papel === "par" && d.online,
      ),
  );

  const executarPreChecagem = useCallback(() => {
    setCarregandoPre(true);
    api
      .redePreChecarAssumir(id)
      .then((res) => {
        setPreChecagem(res);
      })
      .catch(() => {
        // Silencioso se a conversa já foi assumida ou rede indisponível
      })
      .finally(() => setCarregandoPre(false));
  }, [id]);

  useEffect(() => {
    if (!ehRemota) {
      setPreChecagem(null);
      setCwdMapeado("");
      return;
    }
    executarPreChecagem();
  }, [ehRemota, id, mandatarioId, meta?.conversa.mandatario_geracao, meta?.conversa.cwd, meta?.conversa.agente, executarPreChecagem]);

  // Assina streaming ao vivo efêmero enquanto a conversa remota está com mandatário online
  const assinarAtivo = ehRemota && redeEstado?.estado === "ativa" && mandatarioOnline;
  useEffect(() => {
    if (!assinarAtivo) return;
    let vivo = true;
    api.redeAssinarConversa(id).catch(() => {});
    return () => {
      if (vivo) {
        vivo = false;
        api.redeDesassinarConversa(id).catch(() => {});
      }
    };
  }, [assinarAtivo, id]);

  const recarregarQuadroRemoto = useCallback(() => {
    const agora = Date.now();
    if (agora - ultRecargaRemotaRef.current < 400) return;
    ultRecargaRemotaRef.current = agora;
    api.redeAssinarConversa(id).catch(() => {
      recarregarWs();
    });
  }, [id, recarregarWs]);

  // Escuta eventos WebSocket da rede (`conversa_streaming`, `par_offline`, mudanças de pares/estado)
  useEffect(() => {
    const aoRede = (e: Event) => {
      const ev = (e as CustomEvent<EventoRedeTela>).detail;
      if (!ev || ev.acao !== "rede") return;

      if (ev.evento === "conversa_streaming") {
        if (ehRemota && conversaUuid && ev.conversa_uuid === conversaUuid && ev.dados) {
          aplicarStreamingRemoto(ev.dados, recarregarQuadroRemoto);
        }
        return;
      }

      if (ev.evento === "par_offline") {
        if (ehRemota) executarPreChecagem();
        return;
      }

      if (
        ev.evento === "estado_mudou" ||
        ev.evento === "par_conectado" ||
        ev.evento === "par_desconectado" ||
        ev.evento === "config_mudou" ||
        ev.evento === "p1_em_dia"
      ) {
        if (ehRemota) executarPreChecagem();
      }
    };
    window.addEventListener("atelier:rede", aoRede);
    return () => window.removeEventListener("atelier:rede", aoRede);
  }, [ehRemota, conversaUuid, aplicarStreamingRemoto, recarregarQuadroRemoto, executarPreChecagem]);

  // Despacho unificado: local vai para WS; remoto vai para `POST /api/rede/conversas/{id}/cmd-remoto`
  const mandar = useCallback(
    (d: Record<string, unknown>, calado = false) => {
      if (!ehRemota) {
        mandarWs(d, calado);
        return;
      }
      const op = String(d.op ?? "");
      if (op === "digitando") return;
      if (!mandatarioOnline || redeEstado?.estado !== "ativa") {
        if (!calado) avisar("O computador dono desta conversa está offline — clique em Assumir aqui para continuar localmente.");
        return;
      }

      const despacharRemoto = async (acao: AcaoConversaRemota) => {
        const reverterOtimista =
          acao.acao === "enviar" || acao.acao === "responder"
            ? marcarTrabalhandoRemotoOtimista()
            : null;
        try {
          const resp = await api.redeCmdRemotoConversa(id, acao, gerarRequestUuid());
          if (!resp.ok) {
            reverterOtimista?.();
            falhou(new Error(resp.erro ?? resp.codigo ?? "Comando remoto recusado pelo outro computador."));
          }
          return resp.ok;
        } catch (err) {
          reverterOtimista?.();
          falhou(err);
          return false;
        }
      };

      if (op === "enviar") {
        const anexosEnv = Array.isArray(d.anexos) ? d.anexos : [];
        if (anexosEnv.length > 0) {
          avisar("Anexos locais não são enviados no controle remoto; assumindo a conversa ou enviando só o texto.");
        }
        void despacharRemoto({
          acao: "enviar",
          texto: String(d.texto ?? ""),
          anexos_uuids: [],
          referencias: Array.isArray(d.referencias) ? d.referencias : [],
        });
        return;
      }
      if (op === "tirar_da_fila") {
        return despacharRemoto({ acao: "tirar_da_fila", id: Number(d.id) });
      }
      if (op === "parar") {
        void despacharRemoto({ acao: "parar" });
        return;
      }
      if (op === "responder") {
        void despacharRemoto({
          acao: "responder",
          evento: Number(d.evento),
          valor: d.valor,
        });
        return;
      }
      if (op === "permissao") {
        const evIdx = Number(d.evento);
        const opcaoId = String(d.opcao ?? "");
        const evAlvo = eventosRef.current[seqParaLocal(evIdx, baseSeqRef.current)];
        const opObj = evAlvo?.opcoes?.find((o) => o.id === opcaoId);
        if (opObj && ehOpcaoAllowAlways(opObj)) {
          avisar(MOTIVO_ALLOW_ALWAYS_REMOTO);
          return;
        }
        void (async () => {
          const hash = await sha256Hex(evAlvo?.comando ?? "");
          const expira = Math.floor(Date.now() / 1000) + 300;
          await despacharRemoto({
            acao: "permissao",
            evento: evIdx,
            opcao: opcaoId,
            sha256_comando: hash,
            expira_em: expira,
          });
        })();
        return;
      }
      if (op === "trocar") {
        void despacharRemoto({ acao: "trocar", agente: String(d.agente ?? "") });
        return;
      }

      if (!calado) avisar(MOTIVO_SO_LOCAL);
    },
    [ehRemota, mandarWs, mandatarioOnline, redeEstado?.estado, id, marcarTrabalhandoRemotoOtimista],
  );

  const escolherPastaLocal = useCallback(async () => {
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const r = await open({ directory: true, multiple: false, title: "Escolher pasta local equivalente" });
      if (typeof r === "string" && r.trim()) {
        setCwdMapeado(r.trim());
      }
    } catch (e) {
      falhou(e);
    }
  }, []);

  const assumirAqui = useCallback(
    async (cwdLocal?: string, opcoes?: { forcar_parar?: boolean; forcar_offline?: boolean }) => {
      setAssumindo(true);
      try {
        const dados: { cwd_local?: string; forcar_parar?: boolean; forcar_offline?: boolean } = {};
        if (cwdLocal) dados.cwd_local = cwdLocal;
        if (opcoes?.forcar_parar) dados.forcar_parar = true;
        if (opcoes?.forcar_offline) dados.forcar_offline = true;
        const res = await api.redeAssumirConversa(id, dados);
        setPreChecagem(null);
        setCwdMapeado("");
        setTurnoOcupadoErro(false);
        setAvisoAssumir(res.aviso ?? null);
        avisar(
          res.modo === "offline"
            ? "Conversa assumida neste computador (modo offline)."
            : "Conversa assumida neste computador.",
        );
        if (res.avisos_cross_os.length > 0) {
          notificar({
            msg: res.avisos_cross_os.join(" · "),
            nivel: "aviso",
            assunto: "app",
            de: "Troca de SO",
          });
        }
        carregarRedeEstado(true);
      } catch (e) {
        const msg = e instanceof Error ? e.message.toLowerCase() : String(e).toLowerCase();
        if (
          msg.includes("executando") ||
          msg.includes("turno") ||
          msg.includes("ocupad") ||
          msg.includes("forcar_parar") ||
          msg.includes("forçar parada")
        ) {
          setTurnoOcupadoErro(true);
        }
        falhou(e);
        executarPreChecagem();
      } finally {
        setAssumindo(false);
      }
    },
    [id, carregarRedeEstado, executarPreChecagem],
  );

  const enviarHandoffConversa = useCallback(async () => {
    setEnviandoHandoff(true);
    try {
      await api.redeEnviarHandoff({
        item_id: meta?.conversa.item_id ?? undefined,
        conversa_id: id,
      });
      avisar("Conversa enviada para outro PC (Handoff).");
    } catch (e) {
      falhou(e);
    } finally {
      setEnviandoHandoff(false);
    }
  }, [id, meta?.conversa.item_id]);
  useEffect(() => {
    const t = conectado ? primeiras.get(id) : undefined;
    if (t === undefined) return;
    primeiras.delete(id);
    mandar({ op: "enviar", texto: t, anexos: [] });
  }, [conectado, id, mandar]);
  const [lista, setLista] = useState(() => localStorage.getItem("atelier.conversa.lista") !== "0");
  useEffect(() => localStorage.setItem("atelier.conversa.lista", lista ? "1" : "0"), [lista]);
  const [modo, setModo] = useState<Modo>(() => (localStorage.getItem("atelier.conversa.modo") as Modo) ?? "auto");
  useEffect(() => localStorage.setItem("atelier.conversa.modo", modo), [modo]);
  const [lEsq, arrastarEsq] = useLargura("atelier.conversa.lEsq", 240, 180, 420);
  const [lDir, arrastarDir] = useLargura("atelier.conversa.lDir", 280, 220, 480);
  const janela = useRef<HTMLDivElement>(null);
  const [ampla, setAmpla] = useState(false);
  const [larg, setLarg] = useState(Infinity);
  const [listaPorCima, setListaPorCima] = useState(false);
  // antes do primeiro desenho: senão ela nascia sem a lateral, que entrava depois apertando o texto
  useLayoutEffect(() => {
    // escondida ela mede zero: fica a última medida, senão a lateral sumia e, na volta, reaparecia empurrando o texto
    const medir = () => { const l = janela.current?.offsetWidth; if (l && window.innerWidth) { setAmpla(l / window.innerWidth >= 2 / 3 - 0.01); setLarg(l); } };
    medir();
    const ro = new ResizeObserver(medir);
    if (janela.current) ro.observe(janela.current);
    window.addEventListener("resize", medir);
    return () => { ro.disconnect(); window.removeEventListener("resize", medir); };
  }, [meta == null]);
  // o chat vem primeiro: se não sobra largura para ele, sai a barra da direita e depois a lista (que abre por cima)
  const listaCabe = larg - lEsq >= CHAT_MINIMO;
  const listaAberta = listaCabe ? lista : listaPorCima;
  const mostrarLista = (v: boolean) => { if (listaCabe) setLista(v); else setListaPorCima(v); };
  const largo = (modo === "expandido" || (modo === "auto" && ampla)) && larg - (listaCabe && lista ? lEsq : 0) - lDir >= CHAT_MINIMO;
  const [pedido, setPedido] = useState<{ evento: number; vez: number } | null>(null);
  const estadoHibernadoInicial = useRef(lerEstadoHibernado(id));
  const [rascunho, setRascunhoEstado] = useState(
    () => estadoHibernadoInicial.current?.rascunho ?? localStorage.getItem(`atelier.conversa.rascunho.${id}`) ?? "",
  );
  const rascunhoRef = useRef(rascunho);
  rascunhoRef.current = rascunho;
  const setRascunho = (t: string) => {
    rascunhoRef.current = t;
    setRascunhoEstado(t);
    guardarRascunho(id, t);
    salvarEstadoHibernado(id, { scrollTop: ultimoTopo.current, colado: coladoRef.current, rascunho: t });
  };
  const [referencias, setReferenciasEstado] = useState<Referencia[]>(() => lerReferenciasGuardadas(id));
  const setReferencias = useCallback((f: Referencia[] | ((l: Referencia[]) => Referencia[])) => {
    setReferenciasEstado((antes) => {
      const prox = typeof f === "function" ? f(antes) : f;
      guardarReferencias(id, prox);
      return prox;
    });
  }, [id]);
  const caixa = useRef<HTMLTextAreaElement>(null);
  const adicionarReferencia = useCallback((ref: Referencia) => {
    setReferencias((antes) => juntarReferencia(antes, ref).lista);
    requestAnimationFrame(() => caixa.current?.focus({ preventScroll: true }));
  }, [setReferencias]);
  const reusar = useCallback((t: string) => {
    rascunhoRef.current = t;
    setRascunhoEstado(t);
    guardarRascunho(id, t);
    caixa.current?.focus();
  }, [id]);
  const rolagem = useRef<HTMLDivElement>(null);
  // no fim da conversa: ela segue o que chega. O ref vale na hora, entre um desenho e outro
  const [colado, setColadoEstado] = useState(() => estadoHibernadoInicial.current?.colado ?? true);
  const coladoRef = useRef(estadoHibernadoInicial.current?.colado ?? true);
  const setColado = useCallback((v: boolean) => { coladoRef.current = v; setColadoEstado(v); }, []);
  // chegou algo enquanto você lia lá em cima
  const [novidade, setNovidade] = useState(false);
  const [agentes, setAgentes] = useState<SituacaoAgente[] | null>(null);
  const [preparando, setPreparando] = useState(false);
  const [progressoAgente, setProgressoAgente] = useState<string | null>(null);
  const [erroAgente, setErroAgente] = useState<string | null>(null);
  const [conferindoAgente, setConferindoAgente] = useState(false);
  const [versaoLista, setVersaoLista] = useState(0);
  const [renomeando, setRenomeando] = useState(false);
  const [modalAposentar, setModalAposentar] = useState<{ id: number; titulo: string; analise: AnaliseAposentarConversa } | null>(null);
  const [aposentadaSelecionada, setAposentadaSelecionada] = useState<Resumo | null>(null);
  const [estadoRestauracao, setEstadoRestauracao] = useState<EstadoRestauracaoConversa | null>(null);
  const montadoRef = useRef(true);
  useEffect(() => {
    montadoRef.current = true;
    return () => { montadoRef.current = false; };
  }, []);

  useEffect(() => {
    setAposentadaSelecionada(null);
    setEstadoRestauracao(null);
  }, [id]);

  const cancelarEspera = useCallback(
    (esperaId: number) => {
      mandar({ op: "cancelar_espera", id: esperaId });
    },
    [mandar],
  );

  const abrirAposentarConversa = useCallback(async (alvo: { id: number; titulo: string }) => {
    try {
      const analise = await api.analisarAposentarConversa(alvo.id);
      setModalAposentar({ id: alvo.id, titulo: alvo.titulo || analise.titulo || "Conversa", analise });
    } catch (e) {
      falhou(e);
    }
  }, []);

  const confirmarAposentarConversa = useCallback(
    async (alvoId: number, opcoes: OpcoesAposentarConversa) => {
      const r = await api.aposentarConversa(alvoId, opcoes);
      const antes = r.bytes_banco + r.bytes_pasta;
      const economizado = Math.max(0, antes - r.bytes_zip);
      const lixo = r.lixeira ? ` · ${r.lixeira} arquivo${r.lixeira > 1 ? "s" : ""} para a Lixeira` : "";
      const detalhe = economizado > 0
        ? `${formatarBytes(antes)} → ${formatarBytes(r.bytes_zip)} (economizou ${formatarBytes(economizado)})`
        : `${formatarBytes(antes)} → ${formatarBytes(r.bytes_zip)}`;
      avisar(`Conversa aposentada em ${r.zip}: ${detalhe}${lixo}.${r.aviso ? ` ${r.aviso}` : ""}`);
      setVersaoLista((v) => v + 1);
      if (alvoId === id) {
        const itemAtual = metaRef.current?.conversa.item_id ?? null;
        try {
          const restantes = await apiConversa.listar(itemAtual, true, false);
          const proxima = restantes.find((x) => x.id !== alvoId && !x.aposentada_em);
          if (proxima) {
            irPara(proxima.id);
            aoRemoverDoCache?.(alvoId);
            return;
          }
        } catch { /* se falhar a listagem, fecha a aba */ }
        fechar();
      } else {
        aoRemoverDoCache?.(alvoId);
      }
    },
    [id, irPara, fechar, aoRemoverDoCache],
  );

  const restaurarConversaAposentada = useCallback(
    async (alvo: { id: number; titulo?: string }) => {
      setEstadoRestauracao({ conversaId: alvo.id, fase: "restaurando" });
      try {
        const res = await api.restaurarConversa(alvo.id);
        if (!montadoRef.current) return;
        if (!res.local) {
          const h = res.hidratacao;
          if (h.status === "baixando") {
            setEstadoRestauracao({
              conversaId: alvo.id,
              fase: "baixando",
              mensagem: "Baixando arquivo da conversa de outro computador…",
              arquivoUuid: h.arquivo_uuid,
              caminhoRelativo: h.caminho_relativo,
              progressoPct: h.progresso_pct,
              tamanhoBytes: h.tamanho_bytes,
            });
          } else {
            const msg =
              h.status === "rede_inativa"
                ? "O arquivo desta conversa está em outro computador e o Warp está inativo. Ative a rede para restaurar."
                : "O arquivo desta conversa está em outro computador que está offline. Conecte o outro computador e tente novamente.";
            setEstadoRestauracao({ conversaId: alvo.id, fase: "erro", mensagem: msg });
          }
          return;
        }
        setEstadoRestauracao(null);
        avisar(
          `Conversa restaurada (${res.total_eventos} evento${res.total_eventos === 1 ? "" : "s"}${res.arquivos ? `, ${res.arquivos} arquivo${res.arquivos === 1 ? "" : "s"}` : ""}).${res.aviso ? ` ${res.aviso}` : ""}`,
        );
        setAposentadaSelecionada(null);
        setVersaoLista((v) => v + 1);
        if (alvo.id === id) {
          setReconectarSeq((n) => n + 1);
        } else {
          irPara(alvo.id);
        }
      } catch (e) {
        if (!montadoRef.current) return;
        const msg = e instanceof Error ? e.message : String(e);
        setEstadoRestauracao({ conversaId: alvo.id, fase: "erro", mensagem: msg });
        falhou(e);
      }
    },
    [id, irPara],
  );

  useEffect(() => {
    if (!estadoRestauracao || estadoRestauracao.fase !== "baixando") return;
    const { conversaId, arquivoUuid, caminhoRelativo } = estadoRestauracao;
    let ativo = true;
    const armarTimeout = () =>
      window.setTimeout(() => {
        if (!ativo) return;
        setEstadoRestauracao((atual) =>
          atual && atual.conversaId === conversaId && atual.fase === "baixando"
            ? {
                conversaId,
                fase: "erro",
                mensagem: "O download do arquivo da conversa demorou demais. Verifique o outro computador e tente novamente.",
              }
            : atual,
        );
      }, 90_000);
    let timeoutId = armarTimeout();

    const aoRede = (ev: Event) => {
      if (!ativo) return;
      const d = (ev as CustomEvent<EventoRedeTela>).detail;
      if (!d || d.acao !== "rede") return;
      const bateUuid = Boolean(d.arquivo_uuid && arquivoUuid && d.arquivo_uuid === arquivoUuid);
      const bateCaminho = Boolean(d.caminho_relativo && caminhoRelativo && d.caminho_relativo === caminhoRelativo);
      if (!bateUuid && !bateCaminho) return;

      if (d.evento === "arquivo_pronto") {
        window.clearTimeout(timeoutId);
        void restaurarConversaAposentada({ id: conversaId });
        return;
      }
      if (d.evento === "arquivo_erro" || d.evento === "transferencia_erro") {
        window.clearTimeout(timeoutId);
        setEstadoRestauracao({
          conversaId,
          fase: "erro",
          mensagem: d.erro || "Não foi possível baixar o arquivo da conversa do outro computador. Tente novamente.",
        });
        return;
      }
      if (typeof d.progresso_pct === "number") {
        window.clearTimeout(timeoutId);
        timeoutId = armarTimeout();
        setEstadoRestauracao((atual) =>
          atual && atual.conversaId === conversaId && atual.fase === "baixando"
            ? {
                ...atual,
                progressoPct: d.progresso_pct,
                tamanhoBytes: typeof d.tamanho_bytes === "number" ? d.tamanho_bytes : atual.tamanhoBytes,
              }
            : atual,
        );
      }
    };

    window.addEventListener("atelier:rede", aoRede);
    return () => {
      ativo = false;
      window.clearTimeout(timeoutId);
      window.removeEventListener("atelier:rede", aoRede);
    };
  }, [estadoRestauracao?.conversaId, estadoRestauracao?.fase, estadoRestauracao?.arquivoUuid, estadoRestauracao?.caminhoRelativo, restaurarConversaAposentada]);

  const recarregarAgentes = useCallback(() => {
    return apiConversa.agentes().then((lista) => {
      setAgentes(lista);
      return lista;
    }).catch(() => null);
  }, []);

  useEffect(() => { void recarregarAgentes(); }, [recarregarAgentes]);
  // ao trocar de agente nesta conversa, limpa eventual erro/progresso do agente anterior
  useEffect(() => {
    setErroAgente(null);
    setProgressoAgente(null);
  }, [meta?.conversa.agente]);
  // se o agente atual ainda tem pendência (instalar, baixar adaptador ou entrar), recheca ao voltar para a aba ou janela
  const agenteAtual = meta?.conversa.agente;
  const sitAgenteAtual = agentes?.find((a) => a.id === agenteAtual);
  const agentePendente = !!sitAgenteAtual && (!sitAgenteAtual.pronto || sitAgenteAtual.acao === "login");
  useEffect(() => {
    if (!agenteAtual || !agentePendente) return;
    if (visivel) void recarregarAgentes();
    const aoFocar = () => { if (visivel) void recarregarAgentes(); };
    window.addEventListener("focus", aoFocar);
    return () => window.removeEventListener("focus", aoFocar);
  }, [agenteAtual, agentePendente, visivel, recarregarAgentes]);
  // título da aba
  const titulo = meta?.conversa.titulo || "Conversa nova";
  useEffect(() => { if (meta) rotular(titulo); }, [titulo, meta != null]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { if (meta) setVersaoLista((v) => v + 1); }, [meta?.conversa.titulo, meta?.conversa.agente, meta?.conversa.arquivada, meta?.conversa.aposentada_em]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { if (apagada) fechar(); }, [apagada]); // eslint-disable-line react-hooks/exhaustive-deps

  // se você estava no fim, continua no fim, seja qual for o motivo de a altura mudar: mensagem nova, imagem ou gráfico
  // que carrega depois, janela redimensionada, aba que volta a aparecer (escondida, ela mede zero e nada rola)
  const ultimoTopo = useRef(estadoHibernadoInicial.current?.scrollTop ?? 0);
  const restaurarScrollPendenteRef = useRef<number | null>(
    estadoHibernadoInicial.current && !estadoHibernadoInicial.current.colado
      ? estadoHibernadoInicial.current.scrollTop
      : null,
  );
  const mexeuEm = useRef(0);
  // preserva scrollTop + colado + rascunho em memória leve ao ocultar (`display: none`) ou hibernar (desmontar)
  useEffect(() => {
    if (!estaVisivel) {
      salvarEstadoHibernado(id, {
        scrollTop: ultimoTopo.current,
        colado: coladoRef.current,
        rascunho: rascunhoRef.current,
      });
    }
  }, [id, estaVisivel]);
  useEffect(() => () => {
    salvarEstadoHibernado(id, {
      scrollTop: ultimoTopo.current,
      colado: coladoRef.current,
      rascunho: rascunhoRef.current,
    });
  }, [id]);
  // lendo lá em cima: o trecho que está no alto da tela (o elemento e a altura dele, de 0 a 1, que encosta no alto; ou,
  // se ele começa logo abaixo, a distância em px). Com
  // outra largura o texto quebra em outros lugares e a mesma rolagem em px cai noutro ponto: volta-se ao trecho
  const trecho = useRef<{ el: Element; parte: number; px: number; topo: number } | null>(null);
  /** a última largura que o observador de baixo já tratou */
  const largura = useRef(0);
  const marcarTrecho = (r: HTMLElement) => {
    // a rolagem que nós mesmos fizemos para voltar ao trecho não escolhe outro
    if (trecho.current?.el.isConnected && Math.abs(trecho.current.topo - r.scrollTop) < 1) return;
    trecho.current = null;
    const c = r.getBoundingClientRect();
    // desce até o menor pedaço que ainda passa do alto (parágrafo, linha de código)
    let el: Element | undefined = r.firstElementChild ?? undefined;
    for (let dentro = el; dentro; dentro = [...dentro.children].find((f) => { const q = f.getBoundingClientRect(); return q.height > 0 && q.bottom > c.top + 1; })) el = dentro;
    if (!el) return;
    const e = el.getBoundingClientRect(), fora = c.top - e.top;
    trecho.current = { el, parte: fora > 0 ? fora / e.height : 0, px: Math.min(fora, 0), topo: r.scrollTop };
  };
  const voltarAoTrecho = (r: HTMLElement) => {
    const t = trecho.current;
    if (!t?.el.isConnected) { r.scrollTop = ultimoTopo.current; return; }
    const e = t.el.getBoundingClientRect();
    r.scrollTop += e.top + t.parte * e.height + t.px - r.getBoundingClientRect().top;
    ultimoTopo.current = t.topo = r.scrollTop;
  };
  useLayoutEffect(() => {
    const r = rolagem.current;
    if (!r) return;
    let escondida = r.clientHeight === 0 || !estaVisivelRef.current;
    let altura = r.clientHeight;
    largura.current = r.clientWidth;
    const ro = new ResizeObserver(() => {
      if (!estaVisivelRef.current || document.hidden || r.clientHeight === 0) { escondida = true; return; }
      const voltou = escondida;
      escondida = false;
      const outraLargura = r.clientWidth !== largura.current;
      largura.current = r.clientWidth;
      const outraAltura = r.clientHeight !== altura;
      altura = r.clientHeight;
      if (!coladoRef.current) {
        if (voltou || outraLargura) voltarAoTrecho(r);
        return;
      }
      // foi você que abriu um detalhe: o que clicou fica onde está. Se a altura da rolagem mudou, não foi um detalhe
      // (foi a caixa de escrever, uma faixa em cima dela ou a janela), e o fim continua à vista
      if (!voltou && !outraAltura && performance.now() - mexeuEm.current < 400) {
        if (r.scrollHeight - r.scrollTop - r.clientHeight >= 80) setColado(false);
        return;
      }
      r.scrollTop = r.scrollHeight;
      ultimoTopo.current = r.scrollTop;
    });
    ro.observe(r);
    if (r.firstElementChild) ro.observe(r.firstElementChild);
    return () => ro.disconnect();
  }, [meta == null, setColado]);
  // ao voltar a ficar visível (depois de `display: none` ou de remontar após hibernação), restaura a rolagem
  useLayoutEffect(() => {
    if (!estaVisivel) return;
    const r = rolagem.current;
    if (!r || !r.clientHeight) return;
    if (restaurarScrollPendenteRef.current != null && eventos.length > 0) {
      r.scrollTop = restaurarScrollPendenteRef.current;
      ultimoTopo.current = r.scrollTop;
      restaurarScrollPendenteRef.current = null;
      return;
    }
    if (coladoRef.current) {
      r.scrollTop = r.scrollHeight;
      ultimoTopo.current = r.scrollTop;
      return;
    }
    if (r.clientWidth !== largura.current) {
      largura.current = r.clientWidth;
      voltarAoTrecho(r);
    } else if (Math.abs(r.scrollTop - ultimoTopo.current) > 1) {
      // `display: none` pode zerar scrollTop no WebKitGTK: restaura a posição salva antes do paint
      r.scrollTop = ultimoTopo.current;
    }
  }, [estaVisivel, meta != null, eventos.length]);
  // preserva a posição visual quando "Carregar anteriores" expande a janela local ou faz prepend do servidor
  useLayoutEffect(() => {
    const ancora = ancoraExpansaoRef.current;
    const r = rolagem.current;
    if (!ancora || !r) return;
    const delta = r.scrollHeight - ancora.scrollHeight;
    r.scrollTop = Math.max(0, ancora.scrollTop + delta);
    ultimoTopo.current = r.scrollTop;
    ancoraExpansaoRef.current = null;
  }, [janelaEv.visiveis, baseSeq]);
  // o que cresce por causa de uma mensagem não conta como um detalhe que você abriu
  useLayoutEffect(() => { mexeuEm.current = 0; }, [eventos]);
  const rafScrollRef = useRef<number | null>(null);
  useEffect(() => {
    if (!estaVisivel || document.hidden || !coladoRef.current) return;
    if (rafScrollRef.current != null) cancelAnimationFrame(rafScrollRef.current);
    rafScrollRef.current = requestAnimationFrame(() => {
      rafScrollRef.current = null;
      if (!estaVisivelRef.current || document.hidden || !coladoRef.current) return;
      const r = rolagem.current;
      if (!r) return;
      r.scrollTo({ top: r.scrollHeight });
      ultimoTopo.current = r.scrollTop;
    });
    return () => {
      if (rafScrollRef.current != null) {
        cancelAnimationFrame(rafScrollRef.current);
        rafScrollRef.current = null;
      }
    };
  }, [eventos, meta?.trabalhando, colado, estaVisivel]);
  useEffect(() => { if (colado) setNovidade(false); }, [colado]);
  useEffect(() => { if (!coladoRef.current) setNovidade(true); }, [eventos]);
  useEffect(
    () => streamStore.assinarCrescimento(() => {
      if (!coladoRef.current) setNovidade(true);
    }),
    [streamStore],
  );
  const descer = useCallback(() => {
    rolagem.current?.scrollTo({ top: rolagem.current.scrollHeight });
    setColado(true);
  }, [setColado]);
  // o atalho vale para a conversa da janela ativa, com o cursor em qualquer lugar dela (a caixa continua com o foco)
  useEffect(() => {
    if (!visivel) return;
    const f = (e: KeyboardEvent) => {
      const j = janela.current?.closest(".janela");
      if (!bate("fim-da-conversa", e) || (j && !j.classList.contains("ativa"))) return;
      e.preventDefault();
      descer();
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [visivel, descer]);
  // o seu gesto de rolar (roda, toque, teclas, arrastar a barra ou uma seleção). O navegador também rola sozinho, quando
  // o conteúdo encolhe por um instante (a fonte carrega, o texto quebra de novo), e isso não é você saindo do fim
  const gesto = useRef({ em: -1e9, segurando: false });
  const gesticulou = () => { gesto.current.em = performance.now(); };
  useEffect(() => {
    const solta = (e: PointerEvent) => { if (e.type === "pointerup" || e.type === "pointercancel" || !e.buttons) gesto.current.segurando = false; };
    const tecla = (e: KeyboardEvent) => {
      if (["PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown", " ", "Tab"].includes(e.key) && !(e.target as Element | null)?.closest?.("input, textarea, [contenteditable=true]")) gesto.current.em = performance.now();
    };
    for (const t of ["pointerup", "pointercancel", "pointermove"] as const) window.addEventListener(t, solta, true);
    window.addEventListener("keydown", tecla, true);
    return () => { for (const t of ["pointerup", "pointercancel", "pointermove"] as const) window.removeEventListener(t, solta, true); window.removeEventListener("keydown", tecla, true); };
  }, []);
  const aoRolar = () => {
    const r = rolagem.current;
    // a largura acabou de mudar: quem rolou foi o texto que quebrou de outro jeito, não você; o observador acerta
    if (!r || !r.clientHeight || r.clientWidth !== largura.current) return;
    const subiu = r.scrollTop < ultimoTopo.current - 1;
    ultimoTopo.current = r.scrollTop;
    // só solta do fim quem sobe; o fim que se afasta (conteúdo que cresceu) é com o observador de cima
    if (r.scrollHeight - r.scrollTop - r.clientHeight < 80) setColado(true);
    else if (subiu && coladoRef.current) {
      if (gesto.current.segurando || performance.now() - gesto.current.em < 1000) setColado(false);
      else { r.scrollTop = r.scrollHeight; ultimoTopo.current = r.scrollTop; }
    }
    if (!coladoRef.current) marcarTrecho(r);
    salvarEstadoHibernado(id, { scrollTop: ultimoTopo.current, colado: coladoRef.current, rascunho: rascunhoRef.current });
  };

  // avisos: terminou ou espera você (com a conversa fora de vista)
  // à vista de verdade: `visivel` é só o lugar no painel, e a bancada dela pode estar escondida
  const naTela = useContext(VisivelContext) && visivel;
  const naTelaRef = useRef(naTela);
  naTelaRef.current = naTela;
  // abriu a conversa, por qualquer caminho: o aviso dela sai do canto
  useEffect(() => {
    if (!naTela) return;
    const f = () => { if (document.hasFocus()) conversaVista(id); };
    f();
    window.addEventListener("focus", f);
    return () => window.removeEventListener("focus", f);
  }, [naTela, id]);
  const metaRef = useRef(meta);
  metaRef.current = meta;
  useEffect(() => {
    const f = (d: AvisoWs) => {
      const m = metaRef.current;
      if (d.op !== "fim" || !m || (naTelaRef.current && document.hasFocus())) return;
      // o orquestrador parou para esperar a equipe: ainda não terminou
      if (d.motivo === "end_turn" && m.equipe?.some(ativa)) return;
      // a resposta de um chamado do chat aparece lá, e o pedido de ajuda é avisado de lá (useAvisosDoChat)
      if (d.chamado) return;
      const nome = nomeDo(m.conversa.agente);
      const msg = d.motivo === "pergunta" || d.motivo === "permissao" ? `${nome} está esperando você.` : d.motivo === "erro" ? `${nome} parou com erro.` : `${nome} terminou.`;
      notificar({ msg, nivel: d.motivo === "erro" ? "erro" : d.motivo === "pergunta" || d.motivo === "permissao" ? "aviso" : "info", assunto: "agente", de: m.conversa.titulo || "Conversa", rota: { v: "conversa", id } });
    };
    ouvintes.add(f);
    return () => { ouvintes.delete(f); };
  }, [id, ouvintes]);
  const pedindo = meta?.equipe?.find((t) => t.estado === "esperando");
  useEffect(() => {
    if (!pedindo || (naTelaRef.current && document.hasFocus())) return;
    notificar({ msg: `${pedindo.modelo} pede sua permissão: ${pedindo.espera?.titulo ?? pedindo.tarefa}`, nivel: "aviso", assunto: "agente", de: metaRef.current?.conversa.titulo || "Conversa", rota: { v: "conversa", id } });
  }, [pedindo?.id, pedindo?.espera?.evento]); // eslint-disable-line react-hooks/exhaustive-deps

  // ao aparecer, a caixa pega o teclado só se esta é a janela ativa do painel com foco (senão roubava o foco de
  // outro painel ao voltar à bancada)
  useEffect(() => {
    if (visivel) setTimeout(() => { if (caixa.current?.closest(".janela.ativa")) caixa.current.focus({ preventScroll: true }); }, 50);
  }, [visivel, id]);

  const todosSubs = useMemo(
    () => eventos.map((e, idx) => ({ e, i: localParaSeq(idx, baseSeq) })).filter(({ e }) => e?.sub && !e.oculta),
    [eventos, baseSeq],
  );
  // os subagentes da última mensagem para cá (e os que ainda rodam de antes)
  const subs = useMemo(() => {
    let desde = baseSeq;
    eventos.forEach((e, idx) => { if (abreTurno(e)) desde = localParaSeq(idx, baseSeq); });
    return todosSubs.filter(({ e, i }) => i >= desde || e.sub!.estado === "rodando");
  }, [eventos, baseSeq, todosSubs]);
  // o que o painel ao lado mostra em cima e o que vai para "Do ciclo anterior"
  const ciclo = useMemo(() => cicloDe(meta?.estado.plano, eventos, meta?.fila ?? [], baseSeq), [meta?.estado.plano, meta?.fila, eventos, baseSeq]);
  const subsRodando = subs.filter(({ e }) => e.sub!.estado === "rodando").length;
  const garantirEventoVisivel = useCallback((seqAlvo: number) => {
    setJanelaEv((j) => expandirParaIncluirSeq(j, eventosRef.current.length, baseSeqRef.current, seqAlvo));
  }, [baseSeqRef]);
  const carregarAnteriores = useCallback(() => {
    const r = rolagem.current;
    if (r) {
      ancoraExpansaoRef.current = { scrollHeight: r.scrollHeight, scrollTop: r.scrollTop };
    }
    gesticulou();
    mexeuEm.current = performance.now();
    setColado(false);
    const recorteAtual = calcularRecorteJanela(eventosRef.current.length, janelaEvRef.current.visiveis);
    if (recorteAtual.inicio > 0) {
      setJanelaEv((j) => expandirJanela(j));
      return;
    }
    if (!temMaisServidorRef.current || baseSeqRef.current <= 0) {
      ancoraExpansaoRef.current = null;
      return;
    }
    void carregarPaginaAnterior(100).then((res) => {
      if (res.adicionados > 0) {
        setJanelaEv((j) => expandirAposPrepend(j, res.adicionados));
      } else {
        ancoraExpansaoRef.current = null;
      }
    });
  }, [baseSeqRef, carregarPaginaAnterior, setColado, temMaisServidorRef]);
  const irAo = (i: number) => {
    const focarEvento = (seqAlvo: number) => {
      garantirEventoVisivel(seqAlvo);
      gesticulou();
      mexeuEm.current = performance.now();
      setColado(false);
      setPedido((p) => ({ evento: seqAlvo, vez: (p?.vez ?? 0) + 1 }));
      // para eventos soltos (ex.: mensagem do usuário vinda de `TarefasAntes` ou `Enviados`) que não consomem `Pedido`
      window.setTimeout(() => {
        const el = rolagem.current?.querySelector<HTMLElement>(`[data-ref-evento="${seqAlvo}"]`);
        if (!el) return;
        el.scrollIntoView({ behavior: "smooth", block: "center" });
        el.classList.remove("cv-ref-destaque");
        void el.offsetWidth;
        el.classList.add("cv-ref-destaque");
        window.setTimeout(() => el.classList.remove("cv-ref-destaque"), 1800);
      }, 40);
    };
    if (i < baseSeqRef.current && temMaisServidorRef.current) {
      void carregarAteSeq(i).then((achou) => {
        if (achou) focarEvento(i);
      });
      return;
    }
    focarEvento(i);
  };
  const irParaReferencia = useCallback((r: Referencia): boolean => {
    const raiz = rolagem.current;
    if (!raiz) return false;
    const acharAlvo = (container: HTMLElement): HTMLElement | null => {
      let alvo: HTMLElement | null = null;
      if (r.tipo === "imagem" && r.caminho) {
        const esc = CSS.escape(r.caminho);
        if (r.evento != null) {
          alvo = container.querySelector<HTMLElement>(`[data-ref-evento="${r.evento}"] [data-ref-imagem="${esc}"]`);
        }
        if (!alvo) {
          alvo = container.querySelector<HTMLElement>(`[data-ref-imagem="${esc}"]`);
        }
      }
      if (!alvo && r.evento != null) {
        alvo = container.querySelector<HTMLElement>(`[data-ref-evento="${r.evento}"]`);
      }
      return alvo;
    };
    const destacarAlvo = (alvo: HTMLElement) => {
      gesticulou();
      mexeuEm.current = performance.now();
      setColado(false);
      alvo.scrollIntoView({ behavior: "smooth", block: "center" });
      alvo.classList.remove("cv-ref-destaque");
      void alvo.offsetWidth;
      alvo.classList.add("cv-ref-destaque");
      window.setTimeout(() => alvo.classList.remove("cv-ref-destaque"), 1800);
    };
    const alvoAtual = acharAlvo(raiz);
    if (alvoAtual) {
      destacarAlvo(alvoAtual);
      return true;
    }
    const montarEDestacar = (seqAlvo: number) => {
      garantirEventoVisivel(seqAlvo);
      gesticulou();
      mexeuEm.current = performance.now();
      setColado(false);
      window.setTimeout(() => {
        const container = rolagem.current;
        if (!container) return;
        const montado = acharAlvo(container);
        if (montado) destacarAlvo(montado);
      }, 40);
    };
    // Se o evento alvo ainda está no servidor (antes de `baseSeq`), busca páginas anteriores até cobri-lo
    if (r.evento != null && r.evento >= 0 && r.evento < baseSeqRef.current && temMaisServidorRef.current) {
      const seqAlvo = r.evento;
      void carregarAteSeq(seqAlvo).then((achou) => {
        if (achou) montarEDestacar(seqAlvo);
      });
      return true;
    }
    // Se o evento alvo já está em memória mas fora da janela atual do Fio, expande a janela antes de rolar
    let seqAlvo = r.evento != null ? r.evento : -1;
    if (seqAlvo < 0 && r.tipo === "imagem" && r.caminho) {
      const localIdx = eventosRef.current.findIndex(
        (ev) => ev?.caminho === r.caminho
          || Boolean(ev?.imagens?.includes(r.caminho!))
          || Boolean(ev?.anexos?.some((a) => a.caminho === r.caminho)),
      );
      if (localIdx >= 0) seqAlvo = localParaSeq(localIdx, baseSeqRef.current);
    }
    const localAlvo = seqParaLocal(seqAlvo, baseSeqRef.current);
    if (seqAlvo >= 0 && localAlvo >= 0 && localAlvo < eventosRef.current.length) {
      montarEDestacar(seqAlvo);
      return true;
    }
    return false;
  }, [baseSeqRef, carregarAteSeq, garantirEventoVisivel, setColado, temMaisServidorRef]);
  const acoesReferencia = useMemo(() => ({ adicionar: adicionarReferencia, irPara: irParaReferencia }), [adicionarReferencia, irParaReferencia]);
  const imagens = useMemo(() => imagensDe(eventos, baseSeq), [eventos, baseSeq]);
  // o que espera por você: o indicador do cabeçalho leva de uma a outra
  const [fechadas, setFechadas] = useGuardada("lateral.fechadas");
  const nav = usePendencias(meta?.pendencias ?? SEM_PENDENCIAS, janela, (p) => {
    if (p.tarefa != null) { if (fechadas.includes("orquestracao")) setFechadas(fechadas.filter((x) => x !== "orquestracao")); return; }
    if (p.evento < baseSeqRef.current && temMaisServidorRef.current) {
      void carregarAteSeq(p.evento).then((achou) => {
        if (!achou) return;
        garantirEventoVisivel(p.evento);
        window.setTimeout(() => {
          const el = janela.current?.querySelector<HTMLElement>(`[data-pend="${p.evento}"]`);
          if (!el) return;
          el.scrollIntoView({ behavior: "instant", block: "center" });
        }, 40);
      });
    } else {
      garantirEventoVisivel(p.evento);
    }
    // solta do fim, senão a conversa que cresce puxaria a tela de volta
    gesticulou(); mexeuEm.current = performance.now(); setColado(false);
  });
  const ignorar = useCallback((p: Pendencia) => mandar({ op: "ignorar", evento: p.evento, tarefa: p.tarefa ?? null }), [mandar]);
  const ignorarTodas = useCallback(() => mandar({ op: "ignorar_todas" }), [mandar]);
  const resumir = (p: Pendencia) => resumoDe(p, eventos[seqParaLocal(p.evento, baseSeq)], meta?.equipe?.find((t) => t.id === p.tarefa));
  const pendencias = useMemo(() => ({ lista: meta?.pendencias ?? SEM_PENDENCIAS, ignorar }), [meta?.pendencias, ignorar]);
  // o sinal da aba e a proteção no cache LRU da aba
  useEffect(() => { if (meta) marcarPendencias(-id, nav.ativas.length); }, [id, meta != null, nav.ativas.length]); // eslint-disable-line react-hooks/exhaustive-deps
  const trabalhandoAgora = Boolean(meta?.trabalhando);
  const iniciandoAgora = Boolean(meta?.iniciando);
  const equipeAtivaAgora = Boolean(meta?.equipe?.some(ativa));
  const pendenciasAtivas = nav.ativas.length;
  useEffect(() => {
    aoMudarAtividade?.(id, {
      trabalhando: trabalhandoAgora,
      iniciando: iniciandoAgora,
      equipeAtiva: equipeAtivaAgora,
      pendencias: pendenciasAtivas,
    });
  }, [aoMudarAtividade, id, trabalhandoAgora, iniciandoAgora, equipeAtivaAgora, pendenciasAtivas]);
  const enviados = useMemo(
    () => eventos.flatMap((e, idx) => (e?.tipo === "usuario" ? e.anexos ?? [] : []).filter((a) => a.caminho).map((a) => ({ ...a, i: localParaSeq(idx, baseSeq), hora: e.hora }))).reverse(),
    [eventos, baseSeq],
  );
  const cacheArquivosRef = useRef<Map<string, { edicoes: Mudanca[]; consolidado: DiffConsolidado }>>(new Map());
  const arquivos = useMemo(() => {
    const m = new Map<string, { evento: number; edicoes: Mudanca[]; volta: boolean }>();
    eventos.forEach((e, idx) => {
      if (e?.tipo !== "ferramenta") return;
      const seq = localParaSeq(idx, baseSeq);
      for (const d of e.diffs ?? []) {
        if (e.desfeitos?.includes(d.caminho)) continue;
        const antes = m.get(d.caminho);
        if (antes) {
          antes.evento = seq;
          antes.edicoes.push(d);
          antes.volta = antes.volta && !d.incerto;
        } else {
          m.set(d.caminho, { evento: seq, edicoes: [d], volta: !d.incerto });
        }
      }
    });
    const prev = cacheArquivosRef.current;
    const prox = new Map<string, { edicoes: Mudanca[]; consolidado: DiffConsolidado }>();
    const res = [...m].map(([caminho, v]) => {
      const hit = prev.get(caminho);
      const mesmo = hit != null && hit.edicoes.length === v.edicoes.length && hit.edicoes.every((x, idx) => x === v.edicoes[idx]);
      const consolidado = mesmo ? hit.consolidado : consolidarEdicoes(v.edicoes);
      prox.set(caminho, { edicoes: v.edicoes, consolidado });
      return { caminho, evento: v.evento, consolidado, mais: consolidado.mais, menos: consolidado.menos, volta: v.volta };
    });
    cacheArquivosRef.current = prox;
    return res;
  }, [eventos, baseSeq]);
  const daEquipe = useArquivosDaEquipe(id, meta?.equipe);
  const [vendo, setVendo] = useState<{ tarefa: number; arquivo: string; consolidado?: DiffConsolidado } | null>(null);
  const verArquivo = useCallback((tarefa: number, arquivo: string) => setVendo({ tarefa, arquivo }), []);
  const fecharMudanca = useCallback(() => setVendo(null), []);

  if (!meta) {
    if (erroAbertura) {
      return (
        <div className="cv-tela cv-carregando">
          <AlertTriangle size={16} />
          <span>{erroAbertura}</span>
          <button type="button" className="cv-aviso-botao" onClick={fechar}>Fechar aba</button>
        </div>
      );
    }
    return <div className="cv-tela cv-carregando"><Loader2 size={16} className="cv-gira" /> {conectado ? "abrindo a conversa…" : "conectando…"}</div>;
  }
  const c = meta.conversa;
  const situacao = agentes?.find((a) => a.id === c.agente);
  const equipe = meta.equipe ?? [];
  const pararTarefa = (t: Trabalho) => { apiConversa.tarefa(c.id, t.id, { acao: "parar" }).catch(falhou); };
  const reiniciarTarefa = async (t: Trabalho) => {
    if (await confirmar(`Reiniciar a sessão do ${t.modelo}?\n\nO que ele está fazendo é interrompido, e ele continua a tarefa numa sessão nova do agente.`, { confirmar: "Reiniciar", perigo: true })) apiConversa.tarefa(c.id, t.id, { acao: "reiniciar" }).catch(falhou);
  };
  const entregarTarefa = async (t: Trabalho) => {
    if (await confirmar(`Entregar o que o ${t.modelo} já escreveu?\n\nO turno travado é fechado e a resposta que ele escreveu vai ao orquestrador como o relato de "${t.tarefa}". Se ele ainda estava trabalhando de verdade, o que faltava não será feito.`, { confirmar: "Entregar" })) apiConversa.tarefa(c.id, t.id, { acao: "entregar" }).catch(falhou);
  };
  const permitirTarefa = (t: Trabalho, opcao: string) => { apiConversa.tarefa(c.id, t.id, { acao: "permitir", evento: t.espera!.evento, opcao }).catch(falhou); };
  // o item da lista que o orquestrador passou a outro tem o mesmo texto da tarefa (inclusive em gerúndio ou renomeada): mostra quem faz
  const esperas = meta.estado.esperas ?? [];
  // o que cada item faz agora: quem é da equipe segue a tarefa; o resto é do orquestrador, que só trabalha num turno
  const daVez = equipe.find((t) => t.estado === "rodando") ?? equipe.find(ativa);
  const espera = esperas.find((e) => !e.fim);
  const esperaEhTimer = Boolean(espera && (espera.tipo === "timer" || typeof espera.vence_em === "number"));
  const assuntoAtualNome = (meta.estado.assunto_atual?.nome ?? meta.assunto_atual?.nome ?? "").trim();
  const temFilaAtual = meta.fila.some((m) => !m.retorno);
  const conversaAposentadaVisivel = aposentadaSelecionada ?? (c.aposentada_em ? c : null);
  const situar = (t: Tarefa): Tarefa => {
    const todas = trabalhosDaTarefa(equipe, t.texto);
    const q = todas[0];
    const item: Tarefa = q ? { ...t, quem: { agente: q.agente, modelo: q.modelo }, execucoes: todas.length > 1 ? todas.length : undefined } : t;
    if (t.estado === "feito" || t.estado === "cancelado") return item;
    if (q?.estado === "rodando") return { ...item, estado: "fazendo", sit: { como: "trabalhando" } };
    if (q?.estado === "esperando") return { ...item, estado: "fazendo", sit: { como: "aguardando", motivo: "aguardando você" } };
    if (q?.estado === "fila") return { ...item, estado: "pendente", sit: { como: "fila", motivo: "na fila" } };
    if (t.estado !== "fazendo") return item;
    if (meta.trabalhando) return { ...item, sit: { como: "trabalhando" } };
    const motivo = daVez ? `aguardando ${daVez.tarefa}` : espera ? `aguardando ${espera.o_que}` : "aguardando você";
    return { ...item, sit: { como: "aguardando", motivo } };
  };
  const itensPlano = itensValidos(meta.estado.plano?.itens);
  const plano = meta.estado.plano && itensPlano.length ? { ...meta.estado.plano, itens: itensPlano.map(situar) } : null;
  // os itens em que o orquestrador trabalha neste turno (os da equipe contam pela tarefa)
  const comOrquestrador = plano?.itens.filter((t) => t.sit?.como === "trabalhando" && !equipe.some((e) => ativa(e) && correspondeAoTrabalho(e, t.texto))).length ?? 0;
  const [esperasAgora, esperasAntes] = separar(esperas, ciclo.espera);
  const esperasAbertas = esperasAgora.filter((e) => !e.fim);
  // as seções da lateral: um card só para todas (Lateral.tsx); a que não tem o que mostrar fica de fora
  const feitas = plano?.itens.filter((t) => t.estado === "feito").length ?? 0;
  const fazendo = plano?.itens.find((t) => t.sit?.como === "trabalhando") ?? plano?.itens.find((t) => t.estado === "fazendo");
  const mostrarEsperaAgora = !!espera && (!fazendo || (fazendo.sit?.como === "aguardando" && !fazendo.quem && !daVez));
  const secoes: SecaoLateral[] = [{
    id: "tarefas", icone: <ListChecks size={14} />, titulo: "Tarefas",
    resumo: plano
      ? <><span className="cv-plano-prog"><span style={{ width: `${(feitas / plano.itens.length) * 100}%` }} /></span>{feitas} de {plano.itens.length}</>
      : esperasAbertas.length > 0
        ? <span className="cv-fraco">{esperasAbertas.length === 1 ? "aguardando" : `${esperasAbertas.length} aguardando`}</span>
        : undefined,
    agora: mostrarEsperaAgora ? (
      <>
        {esperaEhTimer ? <Timer size={13} className="cv-espera-agora-ic" /> : <Hourglass size={13} className="cv-espera-agora-ic" />}
        <span title={espera.o_que}>{espera.o_que}</span>
        <span className="cvs-agora-marca aguardando" title="Aguardando"><Clock size={12} /></span>
      </>
    ) : fazendo && (
      <>
        <Selo agente={fazendo.quem?.agente ?? plano?.agente} tamanho={14} />
        <span className={fazendo.sit?.como === "trabalhando" ? "cv-luz" : undefined} title={fazendo.sit?.motivo}>{fazendo.texto}</span>
        <span className={`cvs-agora-marca${fazendo.sit?.como === "aguardando" ? " aguardando" : ""}`} title={fazendo.sit?.motivo}>
          {fazendo.sit?.como === "trabalhando" ? <Trabalhando /> : <Clock size={12} />}
        </span>
      </>
    ),
    corpo: <>
      {plano ? (
        <ListaDeTarefas plano={plano} esperas={esperasAgora} aoCancelarEspera={cancelarEspera} />
      ) : esperasAgora.length > 0 ? (
        <Esperas lista={esperasAgora} solo aoCancelarEspera={cancelarEspera} />
      ) : !meta.estado.tarefas_antes?.length && !esperasAntes.length && (
        <div className="cvs-vazio">As tarefas do agente aparecem aqui.</div>
      )}
      {esperasAntes.length > 0 && (
        <GrupoRecolhido titulo="Do ciclo anterior" n={esperasAntes.length}>
          <Esperas lista={esperasAntes} solo aoCancelarEspera={cancelarEspera} />
        </GrupoRecolhido>
      )}
      {!!meta.estado.tarefas_antes?.length && <TarefasAntes lista={meta.estado.tarefas_antes} equipe={equipe} irAo={irAo} />}
    </>,
  }];
  // só conta o que anda ou está aberto, que é sempre do ciclo atual
  const conta = contaDaEquipe(equipe, comOrquestrador);
  if (meta.estado.orquestrar || equipe.length) secoes.push({
    id: "orquestracao", icone: <Waypoints size={14} />, titulo: "Orquestração", resumo: conta && <span className="orq-resumo-card" title={conta}>{conta}</span>,
    corpo: <Equipe lista={equipe} ciclo={ciclo} parar={pararTarefa} reiniciar={reiniciarTarefa} permitir={permitirTarefa} entregar={entregarTarefa} />,
  });
  // sem lista, o card fica como sempre: sem nenhum agora, os últimos de antes, para não sumir a cada mensagem
  const [subsAgora, subsAntes] = ciclo.temLista
    ? separar(todosSubs, ({ e, i }) => i >= ciclo.inicio || e.sub!.estado === "rodando")
    : [subs.length ? subs : todosSubs.slice(-5), []];
  const linhaDoSub = ({ e, i }: { e: Ev; i: number }) => (
    <button key={i} className={`cv-arq cv-sub-lado ${e.sub!.estado}`} onContextMenu={menuDe(() => [{ rotulo: "Ver no chat", ao: () => irAo(i) }])} title={`${e.sub!.nome ?? ""}${e.sub!.tipo ? ` (${e.sub!.tipo})` : ""}\nVer no chat`} onClick={() => irAo(i)}>
      {e.sub!.estado === "rodando" ? <Trabalhando /> : e.sub!.estado === "feito" ? <Check size={12} /> : <X size={12} />}
      <span className="nome">{e.sub!.nome || "subagente"}</span>
    </button>
  );
  if (subsAgora.length || subsAntes.length) secoes.push({
    id: "agentes", icone: <Bot size={14} />, titulo: "Subagentes", resumo: subsRodando > 0 ? `${subsRodando} trabalhando` : (ciclo.temLista ? subsAgora : subs).length || undefined,
    corpo: <>
      {subsAgora.map(linhaDoSub)}
      <GrupoRecolhido titulo="Do ciclo anterior" n={subsAntes.length}>{subsAntes.map(linhaDoSub)}</GrupoRecolhido>
    </>,
  });
  const [enviadosAgora, enviadosAntes] = separar(enviados, (a) => a.i >= ciclo.inicio);
  const linhaDoEnviado = (a: (typeof enviados)[number], k: number) => (
    <button key={`${a.i}-${k}`} className="cv-arq cv-enviado" title={ehImagem(a) ? undefined : `Abrir ${a.caminho}`} onClick={() => abrirAnexo(a, [...enviados].reverse(), adicionarReferencia, a.i, a.hora)}
      onContextMenu={menuDe(() => [
        ehImagem(a) && !!a.caminho && { rotulo: "Responder a isto", icone: <Reply size={14} />, ao: () => adicionarReferencia({ tipo: "imagem", evento: a.i, autor: "usuario", hora: a.hora, caminho: a.caminho, nome: a.nome ?? nomeDoArquivo(a.caminho!) }) },
        { rotulo: "Abrir", ao: () => abrirAnexo(a, [...enviados].reverse(), adicionarReferencia, a.i, a.hora) },
        { rotulo: "Ver a mensagem no chat", icone: <MessageSquare size={14} />, ao: () => irAo(a.i) },
      ])}>
      {ehImagem(a) ? <Figurinha mini={urlDaMiniatura(a.caminho!, 120)} previa={urlDaMiniatura(a.caminho!, 720)} /> : <FileText size={14} />}
      <span className="nome">{a.nome ?? nomeDoArquivo(a.caminho!)}</span>
      <span className="quando">{a.hora ? quando(a.hora) : ""}</span>
      <span role="button" className="cv-arq-desfazer" title="Ver a mensagem no chat" onClick={(ev) => { ev.stopPropagation(); irAo(a.i); }}><MessageSquare size={12} /></span>
    </button>
  );
  if (enviados.length) secoes.push({
    id: "enviados", icone: <Paperclip size={14} />, titulo: "Enviados por você", resumo: enviadosAgora.length || undefined,
    corpo: <>
      {enviadosAgora.map(linhaDoEnviado)}
      <GrupoRecolhido titulo="Do ciclo anterior" n={enviadosAntes.length}>{enviadosAntes.map(linhaDoEnviado)}</GrupoRecolhido>
    </>,
  });
  // a imagem que voltou a aparecer no ciclo atual é dele
  const caminhosAgora = new Set((ciclo.temLista ? imagens.filter((m) => (m.evento ?? 0) >= ciclo.inicio) : imagens).map((m) => m.caminho));
  const imagensAgora = ciclo.temLista ? imagens.filter((m) => caminhosAgora.has(m.caminho)) : imagens;
  const imagensAntes = imagens.filter((m) => !caminhosAgora.has(m.caminho));
  if (imagens.length) secoes.push({
    id: "imagens", icone: <IconeImagem size={14} />, titulo: "Imagens", resumo: imagensAgora.length || undefined,
    // a mais recente primeiro
    corpo: <>
      {imagensAgora.length > 0 && <GradeDeImagens lista={[...imagensAgora].reverse()} />}
      <GrupoRecolhido titulo="Do ciclo anterior" n={imagensAntes.length}><GradeDeImagens lista={[...imagensAntes].reverse()} /></GrupoRecolhido>
    </>,
  });
  // o arquivo mudado de novo no ciclo atual sobe inteiro; o +/− continua o da conversa toda (é o que o desfazer desfaz)
  const mudadosAgora = new Set([
    ...arquivos.filter((a) => a.evento >= ciclo.inicio).map((a) => inteiro(a.caminho, c.cwd)),
    ...daEquipe.filter((a) => ciclo.tarefa(a.tarefa)).map((a) => a.arquivo),
  ]);
  const [meusAgora, meusAntes] = separar(arquivos, (a) => mudadosAgora.has(inteiro(a.caminho, c.cwd)));
  const [equipeAgora, equipeAntes] = separar(daEquipe, (a) => mudadosAgora.has(a.arquivo));
  const linhaDoArquivo = (a: (typeof arquivos)[number]) => (
    <button key={a.caminho} className="cv-arq" title={`${a.caminho}\nVer o que mudou`}
      onClick={() => setVendo({ tarefa: -1, arquivo: inteiro(a.caminho, c.cwd), consolidado: a.consolidado })}
      onContextMenu={menuDe(() => [
        { rotulo: "Ver o que mudou", ao: () => setVendo({ tarefa: -1, arquivo: inteiro(a.caminho, c.cwd), consolidado: a.consolidado }) },
        { rotulo: "Ver a mudança no chat", ao: () => irAo(a.evento) },
        !!a.volta && { rotulo: "Desfazer o que o agente mudou", icone: <Undo2 size={14} />, ao: () => pedirDesfazer(mandar, [a.caminho], { caminho: a.caminho }) },
      ])}>
      <Pencil size={12} />
      <span className="nome">{tituloCurto(a.caminho, c.cwd)}</span>
      <Stat mais={a.mais} menos={a.menos} />
      {a.volta && <span role="button" className="cv-arq-desfazer" title="Desfazer o que o agente mudou neste arquivo"
        onClick={(ev) => { ev.stopPropagation(); pedirDesfazer(mandar, [a.caminho], { caminho: a.caminho }); }}>
        <Undo2 size={12} />
      </span>}
    </button>
  );
  const linhaDaEquipe = (a: ArquivoDaEquipe) => (
    <button key={`${a.tarefa.id} ${a.arquivo}`} className="cv-arq" title={`${a.arquivo}\n${a.tarefa.modelo}: ${a.tarefa.tarefa}\nVer o que mudou`} onClick={() => setVendo({ tarefa: a.tarefa.id, arquivo: a.arquivo })}
      onContextMenu={menuDe(() => [
        { rotulo: "Ver o que mudou", ao: () => setVendo({ tarefa: a.tarefa.id, arquivo: a.arquivo }) },
        !!a.volta && !ativa(a.tarefa) && { rotulo: "Desfazer o que mudou neste arquivo", icone: <Undo2 size={14} />, ao: () => desfazerDaEquipe(c.id, a) },
      ])}>
      <Selo agente={a.tarefa.agente} tamanho={14} />
      <span className="nome">{tituloCurto(a.arquivo, c.cwd)}</span>
      <Stat mais={a.mais} menos={a.menos} />
      {a.volta && !ativa(a.tarefa) && <span role="button" className="cv-arq-desfazer" title={`Desfazer o que o ${a.tarefa.modelo} mudou neste arquivo`}
        onClick={(ev) => { ev.stopPropagation(); desfazerDaEquipe(c.id, a); }}>
        <Undo2 size={12} />
      </span>}
    </button>
  );
  secoes.push({
    id: "arquivos", icone: <FileDiff size={14} />, titulo: "Arquivos mudados", resumo: mudadosAgora.size || undefined,
    corpo: arquivos.length || daEquipe.length ? <>
      {meusAgora.map(linhaDoArquivo)}{equipeAgora.map(linhaDaEquipe)}
      <GrupoRecolhido titulo="Do ciclo anterior" n={new Set([...meusAntes.map((a) => inteiro(a.caminho, c.cwd)), ...equipeAntes.map((a) => a.arquivo)]).size}>
        {meusAntes.map(linhaDoArquivo)}{equipeAntes.map(linhaDaEquipe)}
      </GrupoRecolhido>
    </> : <div className="cvs-vazio">Nenhum arquivo mudado ainda.</div>,
  });
  const resolverAgente = async (modo: "instalar" | "preparar") => {
    setPreparando(true);
    setErroAgente(null);
    setProgressoAgente(modo === "instalar" ? `Instalando ${nomeDo(c.agente)}…` : `Baixando adaptador do ${nomeDo(c.agente)}…`);
    try {
      const lista = modo === "instalar"
        ? await apiConversa.instalarStream(c.agente, setProgressoAgente)
        : await apiConversa.prepararStream(c.agente, setProgressoAgente);
      setAgentes(lista);
      const atual = lista.find((a) => a.id === c.agente);
      if (atual?.acao === "login") {
        avisar(`${nomeDo(c.agente)} instalado. Agora é só entrar na sua conta.`);
      } else if (atual?.pronto) {
        avisar(`${nomeDo(c.agente)} pronto para conversar.`);
        requestAnimationFrame(() => caixa.current?.focus({ preventScroll: true }));
      }
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setErroAgente(msg);
      falhou(e);
    } finally {
      setPreparando(false);
      setProgressoAgente(null);
    }
  };
  const conferirLogin = async () => {
    setConferindoAgente(true);
    setErroAgente(null);
    const lista = await recarregarAgentes();
    setConferindoAgente(false);
    const atual = lista?.find((a) => a.id === c.agente);
    if (atual?.pronto && atual?.acao !== "login") {
      avisar(`${nomeDo(c.agente)} pronto para conversar.`);
      requestAnimationFrame(() => caixa.current?.focus({ preventScroll: true }));
    } else {
      avisar(`O login do ${nomeDo(c.agente)} ainda não foi detectado. Termine no terminal e tente de novo.`);
    }
  };

  return (
    <IdDaConversa.Provider value={c.id}>
    <ReferenciaContext.Provider value={acoesReferencia}>
    <PendenciasDaConversa.Provider value={pendencias}>
    <div className={`cv-tela${largo ? " largo" : ""}${listaAberta && !listaCabe ? " por-cima" : ""}`} ref={janela}>
      {listaAberta && !listaCabe && <div className="cv-veu" onClick={() => setListaPorCima(false)} />}
      {listaAberta && (
        <Lista
          meta={meta}
          ir={irPara}
          abrirEmNovaAba={abrirEmNovaAba}
          abrirAoLado={abrirAoLado}
          esconder={() => mostrarLista(false)}
          largura={lEsq}
          arrastar={arrastarEsq(1)}
          versao={versaoLista}
          visivel={visivel}
          conversasEmCache={conversasEmCache}
          atividadesEmCache={atividadesEmCache}
          aoEncerrarSessao={aoEncerrarSessao}
          aoRemoverDoCache={aoRemoverDoCache}
          ehRemota={ehRemota}
          temFilaAtual={temFilaAtual}
          aposentadaSelecionadaId={conversaAposentadaVisivel?.id ?? null}
          aoSelecionarAposentada={(sel) => {
            setAposentadaSelecionada(sel);
            if (!listaCabe) setListaPorCima(false);
          }}
          aoLimparAposentada={() => setAposentadaSelecionada(null)}
          aoPedirAposentar={(alvo) => { void abrirAposentarConversa(alvo); }}
          aoRestaurarAposentada={(alvo) => {
            if (alvo.id !== id) setAposentadaSelecionada(alvo);
            void restaurarConversaAposentada(alvo);
          }}
        />
      )}
      <div className="cv-meio">
        {conversaAposentadaVisivel ? (
          <section className="cv-chat">
            <header className="cv-cab">
              {!listaAberta && <button className="cv-icone" title="Mostrar as conversas" onClick={() => mostrarLista(true)}><PanelLeftOpen size={16} /></button>}
              <div className="cv-titulo">
                <span className="cv-titulo-linha">
                  <b title={conversaAposentadaVisivel.titulo || "Conversa sem título"}>{conversaAposentadaVisivel.titulo || "Conversa sem título"}</b>
                  <span className="cv-assunto-atual" title="Conversa aposentada em arquivo compactado">
                    <Package size={11} />
                    <span>Aposentada</span>
                  </span>
                </span>
                {conversaAposentadaVisivel.aposentada_zip && (
                  <span className="cv-fraco">{conversaAposentadaVisivel.aposentada_zip}</span>
                )}
              </div>
              <span style={{ flex: 1 }} />
            </header>
            <CartaoConversaAposentada
              conversa={conversaAposentadaVisivel}
              estadoRestauracao={estadoRestauracao}
              onRestaurar={() => { void restaurarConversaAposentada(conversaAposentadaVisivel); }}
              onVoltar={aposentadaSelecionada && !c.aposentada_em ? () => setAposentadaSelecionada(null) : undefined}
            />
          </section>
        ) : (
        <section className="cv-chat">
          <header className="cv-cab">
            {!listaAberta && <button className="cv-icone" title="Mostrar as conversas" onClick={() => mostrarLista(true)}><PanelLeftOpen size={16} /></button>}
            <div className="cv-titulo">
              {renomeando
                ? <CampoTitulo id={c.id} titulo={c.titulo} fechar={() => setRenomeando(false)} />
                : <span className="cv-titulo-linha">
                    <b onDoubleClick={() => setRenomeando(true)} title={titulo}>{titulo}</b>
                    {assuntoAtualNome && (
                      <span className="cv-assunto-atual" title={`Assunto atual: ${assuntoAtualNome}`}>
                        <Bookmark size={11} />
                        <span>{assuntoAtualNome}</span>
                      </span>
                    )}
                    <button className="cv-renomear" title="Mudar o título" onClick={() => setRenomeando(true)}><Pencil size={12} /></button>
                  </span>}
              <span className="cv-fraco">
                {!conectado && <span className="cv-desligado">reconectando… </span>}
                {meta.estado.importada && <>importada do {nomeDo(meta.estado.importada.agente)} · </>}
                <Folder size={11} />{" "}
                <span
                  className={`cv-pasta${ehRemota ? " remota" : ""}`}
                  title={ehRemota ? MOTIVO_SO_LOCAL : c.cwd ? `O agente trabalha nesta pasta:\n${c.cwd}` : undefined}
                >
                  {c.cwd ? c.cwd.replace(/^\/home\/[^/]+|^[A-Za-z]:\\Users\\[^\\]+/, "~") : "sem pasta"}
                </span>
                <span className="cv-mcp" title="O agente desta conversa recebe as ferramentas do atelier (documentos, notas, visões, tela)"><Plug size={11} /> MCP do atelier</span>
              </span>
            </div>
            <span style={{ flex: 1 }} />
            <Indicador nav={nav} resumir={resumir} ignorar={ignorar} ignorarTodas={ignorarTodas} />
            {temOutroParOnline && (
              <button
                type="button"
                className="cv-icone"
                disabled={enviandoHandoff}
                title="Enviar para outro PC (Handoff)"
                aria-label="Enviar para outro PC"
                onClick={enviarHandoffConversa}
              >
                <Send size={15} />
              </button>
            )}
            <SeletorAgente agente={c.agente} agentes={agentes} aoAbrir={recarregarAgentes} trocar={(a) => mandar({ op: "trocar", agente: a })} />
            <SeletorModo modo={modo} setModo={setModo} expandido={largo} />
            <Contexto uso={meta.estado.uso} trabalhando={meta.trabalhando} compactar={() => mandar({ op: "compactar" })} />
            <Mais
              meta={meta}
              renomear={() => setRenomeando(true)}
              aposentar={() => { void abrirAposentarConversa({ id: c.id, titulo }); }}
              sair={fechar}
              mandar={mandar}
              ehRemota={ehRemota}
            />
          </header>
          {ehRemota && (
            <FaixaBastaoRemoto
              pre={preChecagem}
              carregandoPre={carregandoPre}
              assumindo={assumindo}
              fallbackNome={dispMandatario?.nome ?? mandatarioId.slice(0, 8)}
              fallbackOnline={Boolean(dispMandatario?.online)}
              turnoOcupado={c.mandatario_turno_ativo === "executando" || turnoOcupadoErro}
              cwdMapeado={cwdMapeado}
              setCwdMapeado={setCwdMapeado}
              onEscolherPasta={escolherPastaLocal}
              onAssumir={assumirAqui}
              mandatarioDeviceId={mandatarioId || null}
            />
          )}
          {avisoAssumir && (
            <div className="cv-bastao" role="status">
              <div className="cv-bastao-alerta aviso">
                <AlertTriangle size={12} />
                <span style={{ flex: 1 }}>{avisoAssumir}</span>
                <button
                  type="button"
                  className="cv-aviso-botao"
                  onClick={() => setAvisoAssumir(null)}
                  title="Dispensar aviso"
                >
                  <X size={12} />
                </button>
              </div>
            </div>
          )}
          <div className="cv-rolagem" ref={rolagem} onScroll={aoRolar} onWheel={gesticulou} onTouchMove={gesticulou} onPointerDown={() => { gesticulou(); gesto.current.segurando = true; }}
            onClickCapture={() => { mexeuEm.current = performance.now(); }}>
            <div className="cv-fio">
              {eventos.length === 0 && !meta.trabalhando && (
                <div className="cv-vazio">
                  <Selo agente={c.agente} tamanho={40} />
                  <b>{nomeDo(c.agente)}</b>
                  <span className="cv-fraco">na pasta {c.cwd ?? "do workspace"}. Pode falar (ou ditar).</span>
                </div>
              )}
              <StreamTextoContext.Provider value={streamStore}>
              <Pedido.Provider value={pedido}>
                <ImagensDaConversa.Provider value={imagens}>
                  <VerArquivo.Provider value={verArquivo}>
                    <Fio
                      eventos={eventos}
                      baseSeq={baseSeq}
                      temMaisServidor={temMaisServidor}
                      carregandoAnteriores={carregandoAnteriores}
                      meta={meta}
                      mandar={mandar}
                      reusar={reusar}
                      ehRemota={ehRemota}
                      janelaVisiveis={janelaEv.visiveis}
                      carregarAnteriores={carregarAnteriores}
                    />
                  </VerArquivo.Provider>
                </ImagensDaConversa.Provider>
              </Pedido.Provider>
              </StreamTextoContext.Provider>
            </div>
          </div>
          <div className="cv-base">
            {!colado && (
              <div className="cv-descer">
                <button onClick={descer} title={`${novidade ? "Chegou mensagem nova. " : ""}Descer até o fim (${combinacao("fim-da-conversa")})`}>
                  <ArrowDown size={16} />{novidade && <i />}
                </button>
              </div>
            )}
            {!ehRemota && situacao && (!situacao.pronto || situacao.acao === "login") && (
              <div className={`cv-falta${erroAgente ? " erro" : ""}`}>
                <div className="cv-falta-linha">
                  {preparando ? <Loader2 size={14} className="cv-gira" /> : situacao.acao === "login" ? <KeyRound size={14} /> : <Wrench size={14} />}
                  <span>{preparando && progressoAgente ? progressoAgente : situacao.falta}</span>
                  {situacao.acao === "instalar" && situacao.instalavel && (
                    <button className="cv-botao" disabled={preparando} onClick={() => resolverAgente("instalar")}>
                      {preparando ? <><Loader2 size={13} className="cv-gira" /> instalando…</> : <><Download size={13} /> {erroAgente ? "Tentar de novo" : "Instalar"}</>}
                    </button>
                  )}
                  {(situacao.acao === "preparar" || (situacao.preparavel && situacao.acao !== "instalar" && situacao.acao !== "login")) && (
                    <button className="cv-botao" disabled={preparando} onClick={() => resolverAgente("preparar")}>
                      {preparando ? <><Loader2 size={13} className="cv-gira" /> baixando…</> : <><Download size={13} /> {erroAgente ? "Tentar de novo" : "Baixar agora"}</>}
                    </button>
                  )}
                  {situacao.acao === "login" && (
                    <>
                      <button className="cv-botao" onClick={() => abrirLoginAgente(c.agente, c.cwd)}>
                        <KeyRound size={13} /> Entrar
                      </button>
                      <button className="cv-aviso-botao" disabled={conferindoAgente} onClick={conferirLogin} title="Conferir se o login já terminou">
                        {conferindoAgente ? <Loader2 size={12} className="cv-gira" /> : <RotateCw size={12} />} Já entrei
                      </button>
                    </>
                  )}
                </div>
                {erroAgente && !preparando && <div className="cv-falta-erro" role="alert">{erroAgente}</div>}
              </div>
            )}
            {!largo && subsRodando > 0 && (
              <div className="cv-subs-faixa">
                <Pontinhos /> {subsRodando} {subsRodando === 1 ? "agente trabalhando" : "agentes trabalhando"}:
                {subs.filter(({ e }) => e.sub!.estado === "rodando").map(({ e, i }) => (
                  <button key={i} onClick={() => irAo(i)}>{e.sub!.nome || "subagente"}</button>
                ))}
              </div>
            )}
            {!largo && <FaixaEquipe lista={equipe} ciclo={ciclo} orq={comOrquestrador} parar={pararTarefa} reiniciar={reiniciarTarefa} permitir={permitirTarefa} entregar={entregarTarefa} />}
            {!largo && (plano || esperasAbertas.length > 0) && <Plano plano={plano} esperas={esperasAgora} aoCancelarEspera={cancelarEspera} />}
            {meta.estado.planejar && !meta.trabalhando && !meta.iniciando && eventos.some((e) => e?.tipo === "texto") && !eventos.some((e) => e?.tipo === "permissao" && e.plano != null && e.resposta == null) && (
              <div className="cv-planejar-faixa">
                <ListChecks size={13} /> <span>Modo Planejar: o agente só planeja. Leia o plano acima e ajuste escrevendo, ou</span>
                <button className="cv-botao" onClick={() => mandar({ op: "executar_plano" })}><Check size={13} /> Executar o plano</button>
              </div>
            )}
            <Compositor meta={meta} mandar={mandar} ouvintes={ouvintes} rascunho={rascunho} setRascunho={setRascunho} referencias={referencias} setReferencias={setReferencias} irParaReferencia={irParaReferencia} caixa={caixa} ehRemota={ehRemota} mandatarioOnline={mandatarioOnline} />
            <BotaoSelecao rolagem={rolagem} aoResponder={adicionarReferencia} />
          </div>
        </section>
        )}
        {vendo && <VerMudanca vendo={vendo} lista={daEquipe} cwd={c.cwd} fechar={fecharMudanca} />}
        {modalAposentar && createPortal(
          <AposentarConversa
            titulo={modalAposentar.titulo}
            analise={modalAposentar.analise}
            aoConfirmar={(opcoes) => confirmarAposentarConversa(modalAposentar.id, opcoes)}
            aoFechar={() => setModalAposentar(null)}
          />,
          document.body,
        )}
        {largo && !conversaAposentadaVisivel && (
          <aside className="cv-lateral" style={{ width: lDir }}>
            <div className="cv-alca esquerda" onMouseDown={arrastarDir(-1)} title="Arraste para mudar a largura" />
            <Lateral secoes={secoes} />
          </aside>
        )}
      </div>
    </div>
    </PendenciasDaConversa.Provider>
    </ReferenciaContext.Provider>
    </IdDaConversa.Provider>
  );
}
