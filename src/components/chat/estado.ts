// O estado do chat, um só para a janela inteira: o ícone da barra, a tela do chat e as conversas leem daqui. Chega pelo
// WebSocket e muda na hora; o que o Paulo faz vai por HTTP e volta pelo mesmo caminho.
import { useSyncExternalStore } from "react";
import { BASE } from "../../api";
import { abrirJanelaDoWorkspace, workspaceNaQuery } from "../../janela";
import { falhou, mostrar } from "../../ui";
import { nomear, type Nomes } from "./nomes";
import { esperaVoce, grupo, temNova, type Agente, type CandidatoEnderecoAmbiguo, type Canal, type Mensagem } from "./tipos";

interface Estado {
  /** "abrindo": ainda não chegou nada; "caiu": o que está na tela é de antes */
  ligacao: "abrindo" | "ligado" | "caiu";
  /** o caminho do workspace desta janela */
  workspace: string;
  agentes: Agente[];
  canais: Canal[];
  /** as mensagens do canal que está na tela, sem buraco no meio; as mais antigas, só quando o Paulo pede */
  mensagens: Record<number, Mensagem[]>;
  nomes: Nomes;
  /** um canal (e uma mensagem dele) que a tela do chat deve mostrar */
  ir: { canal: number; mensagem?: number } | null;
}

const VAZIO: Estado = { ligacao: "abrindo", workspace: "", agentes: [], canais: [], mensagens: {}, nomes: nomear([]), ir: null };
let estado = VAZIO;
const ouvintes = new Set<() => void>();

function mudar(d: Partial<Estado>) {
  estado = { ...estado, ...d };
  if (d.agentes) estado.nomes = nomear(d.agentes);
  ouvintes.forEach((f) => f());
}

// ---------- a ligação ----------

let ws: WebSocket | null = null;
let timer = 0;
let espera = 500;

function ligar() {
  const s = new WebSocket(`${BASE.replace(/^http/, "ws")}/chat/ws${workspaceNaQuery() && `?${workspaceNaQuery()}`}`);
  ws = s;
  s.onmessage = (m) => { if (ws === s) receber(JSON.parse(String(m.data))); };
  s.onclose = () => {
    if (ws !== s) return;
    if (estado.ligacao !== "caiu") mudar({ ligacao: "caiu" });
    timer = window.setTimeout(ligar, espera);
    espera = Math.min(espera * 2, 8000);
  };
}

function desligar() {
  clearTimeout(timer);
  const s = ws;
  ws = null;
  s?.close();
}

/** O workspace da janela mudou: tudo o que está aqui é da outra. */
export function religarChat() {
  if (!ouvintes.size) return;
  desligar();
  mudar(VAZIO);
  ligar();
}

/** Os abertos na ordem em que nasceram; depois as conversas entre dois, e os encerrados, o mais recente primeiro. */
const ordenar = (l: Canal[]) => l.sort((a, b) => grupo(a) - grupo(b) || (a.encerrado && b.encerrado ? b.encerrado.em.localeCompare(a.encerrado.em) : a.id - b.id));

type Recado =
  | { op: "tudo"; bancada: string; agentes: Agente[]; canais: Canal[] }
  | { op: "agente"; agente: Agente }
  | { op: "saiu"; id: string; ficou: Agente | null }
  | { op: "canal"; canal: Canal }
  | { op: "mensagem"; canal: number; mensagem: Mensagem }
  | { op: "atrasou" };

function receber(d: Recado) {
  switch (d.op) {
    case "tudo":
      espera = 500;
      mudar({ ligacao: "ligado", workspace: d.bancada, agentes: d.agentes, canais: ordenar(d.canais) });
      relerMensagens();
      return;
    case "agente": {
      const i = estado.agentes.findIndex((a) => a.id === d.agente.id);
      if (i >= 0) mudar({ agentes: estado.agentes.with(i, d.agente) });
      // os de outro workspace só interessam se já estão em algum canal, e aí vieram na foto
      else if (d.agente.bancada.caminho === estado.workspace) mudar({ agentes: [d.agente, ...estado.agentes] });
      return;
    }
    case "saiu":
      mudar({ agentes: [...estado.agentes.filter((a) => a.id !== d.id), ...(d.ficou ? [d.ficou] : [])] });
      return;
    case "canal": {
      mudar({ canais: ordenar([...estado.canais.filter((c) => c.id !== d.canal.id), d.canal]) });
      const l = estado.mensagens[d.canal.id];
      if (l && (l.at(-1)?.id ?? 0) < d.canal.ultima) lerMensagens(d.canal.id).catch(() => {});
      // alguém que a foto não trazia (de outro workspace): pede outra
      if (d.canal.membros.some((m) => !estado.agentes.some((a) => a.id === m))) ws?.close();
      return;
    }
    case "mensagem": {
      const l = estado.mensagens[d.canal];
      if (l) mudar({ mensagens: { ...estado.mensagens, [d.canal]: juntar(l, [d.mensagem]) } });
      return;
    }
    // ficou para trás, ou os workspaces mudaram de nome: a foto de novo
    case "atrasou": ws?.close();
  }
}

/** `novas` valem sobre as que já estavam. */
function juntar(l: Mensagem[], novas: Mensagem[]) {
  const ids = new Set(novas.map((m) => m.id));
  return [...l.filter((m) => !ids.has(m.id)), ...novas].sort((a, b) => a.id - b.id);
}

const relerMensagens = () => Object.keys(estado.mensagens).forEach((id) => void lerMensagens(Number(id)).catch(() => {}));

/** Quantas mensagens o núcleo manda de cada vez (`PAGINA` em tela.rs). */
const PAGINA = 200;

/** Os canais que estão na tela: só as mensagens deles ficam na memória. */
const naTela = new Map<number, number>();

/** O canal entrou na tela. Devolve como tirar. */
export function verCanal(canal: number) {
  naTela.set(canal, (naTela.get(canal) ?? 0) + 1);
  return () => {
    const restam = naTela.get(canal)! - 1;
    if (restam) return void naTela.set(canal, restam);
    naTela.delete(canal);
    const { [canal]: _, ...mensagens } = estado.mensagens;
    mudar({ mensagens });
  };
}

/** Traz as últimas mensagens de um canal, ou todas a partir de `de`; daí em diante, as novas chegam sozinhas. */
export async function lerMensagens(canal: number, de?: number) {
  const l = await pedir<Mensagem[]>("GET", `/canais/${canal}/mensagens${de ? `?de=${de}` : ""}`);
  if (!naTela.has(canal)) return;
  const tinha = estado.mensagens[canal] ?? [];
  // ficou tanto tempo sem ligação que faltam mensagens entre as que tinha e as que vieram: valem as que vieram
  const buraco = !de && l.length === PAGINA && (tinha.at(-1)?.id ?? 0) < l[0].id;
  mudar({ mensagens: { ...estado.mensagens, [canal]: buraco ? l : juntar(tinha, l) } });
}

/** Traz as que vieram antes das que estão aqui. */
export async function lerAnteriores(canal: number) {
  const l = await pedir<Mensagem[]>("GET", `/canais/${canal}/mensagens?antes=${estado.mensagens[canal][0].id}`);
  const tem = estado.mensagens[canal];
  if (tem) mudar({ mensagens: { ...estado.mensagens, [canal]: juntar(tem, l) } });
}

/** O Paulo está no fim do canal: as antigas saem da memória. */
export function aliviar(canal: number) {
  const l = estado.mensagens[canal];
  if (l && l.length > PAGINA * 2) mudar({ mensagens: { ...estado.mensagens, [canal]: l.slice(-PAGINA) } });
}

// ---------- o que o Paulo faz ----------

/** O erro do núcleo; `candidatos` vem quando um endereço citado serve para mais de um agente. */
export class ErroDoChat extends Error {
  constructor(mensagem: string, readonly candidatos: CandidatoEnderecoAmbiguo[] = []) { super(mensagem); }
}

const ENDERECO_COM_SUFIXO = /[a-z0-9-]+\/\d+-[0-9a-f]{3,}/gi;

/** Os candidatos de uma resposta de erro: `{ candidatos: [...] }`, ou, na falta, os endereços com sufixo que o texto cita. */
function lerCandidatos(d: unknown, texto: string): CandidatoEnderecoAmbiguo[] {
  const l = (d as { candidatos?: unknown } | null)?.candidatos;
  if (Array.isArray(l)) {
    const bons = l.filter((c): c is CandidatoEnderecoAmbiguo => !!c && typeof c === "object" && typeof c.endereco === "string" && c.endereco !== "")
      .map((c) => ({ ...c, endereco: c.endereco.replace(/^@/, ""), nome: typeof c.nome === "string" && c.nome ? c.nome : c.endereco }));
    if (bons.length) return bons;
  }
  if (!/amb[ií]gu/i.test(texto)) return [];
  return [...new Set(texto.match(ENDERECO_COM_SUFIXO) ?? [])].map((endereco) => ({ endereco, nome: endereco }));
}

async function pedir<T>(metodo: string, caminho: string, corpo?: unknown): Promise<T> {
  const r = await fetch(`${BASE}/chat${caminho}`, {
    method: metodo, headers: corpo ? { "Content-Type": "application/json" } : undefined, body: corpo ? JSON.stringify(corpo) : undefined,
  });
  const bruto = await r.text().catch(() => "");
  let d: any = {};
  try { d = JSON.parse(bruto) ?? {}; } catch { /* sem JSON: erro comum */ }
  if (!r.ok) throw new ErroDoChat(typeof d.erro === "string" ? d.erro : `erro ${r.status}`, lerCandidatos(d, `${d.erro ?? ""} ${bruto}`));
  return d as T;
}

type Acao = { acao: "convidar"; quem: string[] } | { acao: "tirar"; quem: string } | { acao: "encerrar"; texto: string } | { acao: "parar" | "lido" } | { acao: "de_novo"; mensagem: number }
  | { acao: "permitir"; quem: string; evento: number; opcao: string };

export const apiChat = {
  criar: (d: { nome: string; assunto: string; membros: string[] }) => pedir<{ id: number }>("POST", "/canais", d),
  /** `para`: os endereços de quem a mensagem chama, nunca os nomes */
  /** `todos`: escreveu @todos, e o núcleo confere de novo quem está conectado. `responde`: o pedido de ajuda da opção clicada */
  falar: (canal: number, texto: string, para: string[], d: { todos?: boolean; responde?: number } = {}) => pedir<{ id: number }>("POST", `/canais/${canal}/mensagens`, { texto, para, ...d }),
  mexer: (canal: number, d: Acao) => pedir("POST", `/canais/${canal}`, d),
  papel: (conversa: number, papel: string) => pedir("PATCH", `/agentes/${conversa}`, { papel }),
};

/** O canal de um chamado: pelo uuid, que vale entre máquinas; sem ele (ou se não chegou aqui), pelo número de antes. */
export function encontrarCanalPorUuidOuId(canais: Canal[], canalUuid?: string | null, canalId?: number): Canal | undefined {
  return (canalUuid ? canais.find((c) => c.uuid === canalUuid) : undefined) ?? (canalId !== undefined ? canais.find((c) => c.id === canalId) : undefined);
}

/** O número que uma mensagem tem nesta máquina, pelo uuid (que vale entre máquinas). Sem uuid, ou se ela não está entre as lidas, o `padrao`. */
export async function numeroDaMensagem(canal: number, uuid: string | undefined, padrao: number) {
  if (!uuid) return padrao;
  const achar = () => estado.mensagens[canal]?.find((m) => m.uuid === uuid)?.id;
  if (achar() === undefined && !estado.mensagens[canal]) await lerMensagens(canal).catch(() => undefined);
  return achar() ?? padrao;
}

/** Leva à tela do chat, neste canal. */
export function irAoCanal(canal: number, mensagem?: number) {
  mudar({ ir: { canal, mensagem } });
  mostrar({ v: "chat" });
}
export const jaFoi = () => mudar({ ir: null });

let vendo: number | null = null;
/** A tela do chat diz que canal está na frente do Paulo; null, nenhum. */
export const estaVendo = (canal: number | null) => { vendo = canal; };
export const vendoCanal = (canal: number) => vendo === canal && document.hasFocus();

/** Abre a conversa do agente: na aba em que ela já está, ou na janela do workspace dele. */
export function falarDireto(a: Agente) {
  if (a.bancada.caminho === estado.workspace) mostrar({ v: "conversa", id: a.conversa! });
  else abrirJanelaDoWorkspace(a.bancada.caminho, a.bancada.nome, `conversa/${a.conversa}`).catch(falhou);
}

// ---------- para os componentes ----------

function assinar(f: () => void) {
  ouvintes.add(f);
  if (ouvintes.size === 1 && !ws) ligar();
  return () => {
    ouvintes.delete(f);
    if (!ouvintes.size) { desligar(); estado = VAZIO; }
  };
}

/** `ler` devolve um pedaço do estado que já existe (o componente só redesenha quando ele muda). */
export const useChat = <T,>(ler: (e: Estado) => T): T => useSyncExternalStore(assinar, () => ler(estado));
export const useNomes = () => useChat((e) => e.nomes);
export const useAgente = (id: string) => useChat((e) => e.agentes.find((a) => a.id === id));
/** O agente que é esta conversa, no workspace da janela. */
export const useAgenteDaConversa = (conversa: number) => useChat((e) => e.agentes.find((a) => a.conversa === conversa && a.bancada.caminho === e.workspace));
/** O sinal do ícone: alguém espera o Paulo, há mensagem nova, ou nada. */
export const useSinal = () => useChat((e) => (e.canais.some((c) => esperaVoce(c, e.agentes)) ? "espera" : e.canais.some(temNova) ? "novo" : null));
