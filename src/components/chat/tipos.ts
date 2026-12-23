// O que o núcleo manda à tela do chat (core/src/conversa/chat/tela.rs).
import type { AgenteId } from "../conversa/agentes";

/** "remota": o agente é de um workspace que não foi baixada nesta máquina (Selective Sync) e roda em outro computador. */
export type Situacao = "parado" | "trabalhando" | "esperando" | "fechada" | "arquivada" | "apagada" | "remota";

/** O autor estruturado de uma mensagem; `local: false` é outro humano, não o dono desta máquina. */
export interface AutorInfo { tipo: "humano" | "agente"; id: string; handle: string; tag: string; local?: boolean }
/** Um endereço citado na mensagem, resolvido para o agente (uuid) que o núcleo escolheu. */
export interface CitacaoResolvida { endereco: string; agente_uuid: string }
/** Um dos agentes que o endereço citado pode ser, quando o núcleo recusa por ambiguidade. */
export interface CandidatoEnderecoAmbiguo { endereco: string; nome: string; bancada?: string; papel?: string | null }

export interface Agente {
  /** o endereço, único: `casa/12` */
  id: string;
  /** o número da conversa; null: foi apagada */
  conversa: number | null;
  /** o workspace do agente (campo do fio `bancada`, congelado da v0.7.5) */
  bancada: { nome: string; caminho: string };
  agente: AgenteId;
  papel: string | null;
  titulo: string;
  situacao: Situacao;
  uuid?: string;
  /** o computador em que ele roda, quando não é este */
  executor_device_id?: string | null;
  executor_nome?: string | null;
  executor_online?: boolean;
  controle_remoto_bloqueado?: boolean;
  /** como este PC o chama, quando o endereço canônico colide com outro */
  apelido_local?: string | null;
  conflito_endereco?: boolean;
}

export interface Permissao { agente: string; evento: number; titulo: string; comando: string | null; /** o pedido é para aprovar este plano */ plano?: string | null; opcoes: { id: string; nome: string; tipo: string }[]; /** a conversa dele não está aberta em nenhuma aba */ fechada?: boolean }

export interface Canal {
  id: number;
  uuid?: string;
  /** o canal não sai desta máquina */
  privado_local?: boolean;
  /** "direta": a conversa de dois agentes, aberta por um deles */
  especie: "geral" | "canal" | "direta";
  /** na direta, o assunto */
  nome: string;
  assunto: string;
  /** "paulo" ou um endereço, como em `Mensagem.autor` */
  criador: string;
  /** endereços; no geral estão todos, e aqui só vêm os que já foram chamados lá */
  membros: string[];
  trabalhando: string[];
  na_fila: string[];
  total: number;
  novas: number;
  /** os números da primeira e da última mensagem */
  primeira: number;
  ultima: number;
  /** quem responde a uma mensagem sem @ */
  sem_citar: string | null;
  permissoes: Permissao[];
  /** os pedidos de ajuda que esperam o Paulo; enquanto houver um, ninguém mais acorda no canal */
  ajudas?: { mensagem: number; agente: string }[];
  /** os agentes já falaram muito sem o Paulo, desde a última vez que ele olhou */
  longa?: boolean;
  encerrado: { por: string; em: string; texto: string } | null;
}

export interface Mensagem { id: number; tipo: "fala" | "aviso" | "ajuda"; autor: string; hora: string; texto: string; para: string[]; /** no pedido de ajuda */ opcoes?: string[]; /** no aviso de que o app fechou antes da resposta: dá para chamar de novo */ de_novo?: boolean;
  uuid?: string; autor_info?: AutorInfo | null; citacoes?: CitacaoResolvida[] }

/** Roda em outro computador que está no ar. Uma remota cujo computador não responde não conta: ela só aparece, sem estar conectada. */
export const remoto = (a: Agente) => a.executor_online === true;
/** Conectado: a conversa tem aba aberta, ou está trabalhando, ou esperando o Paulo; ou roda em outro computador que está no ar. */
export const conectado = (a: Agente) => a.situacao === "parado" || a.situacao === "trabalhando" || a.situacao === "esperando" || remoto(a);
/** Fechada também pode: acorda, responde e sai. */
export const chamavel = (a: Agente) => conectado(a) || a.situacao === "fechada";
/** Alguém parou por causa deste canal e só segue com o Paulo: um pedido de ajuda, uma permissão, ou uma pergunta na conversa dele. */
export const esperaVoce = (c: Canal, agentes: Agente[]) => !c.encerrado && (!!c.ajudas || c.permissoes.length > 0 || c.trabalhando.some((id) => agentes.find((a) => a.id === id)?.situacao === "esperando"));
/** Na ordem da lista: os canais, as conversas entre dois agentes, e os encerrados. */
export const grupo = (c: Canal) => (c.encerrado ? 2 : c.especie === "direta" ? 1 : 0);
export const temNova = (c: Canal) => c.novas > 0 && !c.encerrado;
