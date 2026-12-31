import type { MesaAbertaTela } from "./bancadas";
import type { CanalAtualizacao } from "./atualizador";
import type { AnaliseAposentarConversa, OpcoesAposentarConversa } from "./components/AposentarConversa";
// Cliente da API local do atelier (a mesma que o Claude e o MCP usam).

export type { AnaliseAposentarConversa, OpcoesAposentarConversa };

// o teste sem janela (`bun run teste`) aponta para outra porta, ao lado do app aberto
import { WORKSPACE_DA_JANELA, workspaceNaQuery, marcarTrocaLocal } from "./janela";

export const BASE: string = import.meta.env.VITE_ATELIER_API ?? "http://127.0.0.1:7477/api";

/** Endereço de um arquivo do workspace para `<img>`, `<iframe>`, `<video>`... Eles não mandam o cabeçalho do workspace, então
 * ela vai na query: sem isso, a janela que não é a principal procurava o arquivo no workspace errado. */
export const urlDoArquivo = (caminho: string) =>
  `${BASE}/arquivo?caminho=${encodeURIComponent(caminho)}${WORKSPACE_DA_JANELA ? `&${workspaceNaQuery()}` : ""}`;

/** A imagem pequena, feita pelo núcleo: `lado` é o lado menor em px (peça o dobro do que vai mostrar). */
export const urlDaMiniatura = (caminho: string, lado: number) => urlDoArquivo(caminho).replace("/arquivo?", `/arquivo/miniatura?lado=${lado}&`);

/** Uma imagem de qualquer pasta, só para exibir na conversa (o núcleo confere que é mesmo imagem). Com `lado`, vem reduzida. */
export const urlDaImagem = (caminho: string, lado?: number) => `${BASE}/imagem?caminho=${encodeURIComponent(caminho)}${lado ? `&lado=${lado}` : ""}`;

/** Áudio ou vídeo do computador, para os tocadores da conversa (aceita `Range`). */
export const urlDaMidia = (caminho: string) => `${BASE}/midia?caminho=${encodeURIComponent(caminho)}`;

/** Endereço do WebSocket local do Portal Remoto de Tela (#150), autenticado pelo `ws_token` efêmero de uso único. */
export const urlWsTela = (ponteId: string, wsToken: string) =>
  `${BASE.replace(/^http/, "ws")}/rede/tela/ws/${encodeURIComponent(ponteId)}?token=${encodeURIComponent(wsToken)}`;

/** De um endereço escrito num texto (markdown ou `file://`), o caminho no computador. `null`: é da internet, ou relativo. */
export function caminhoLocal(endereco: string): string | null {
  let c = endereco.replace(/^file:\/\/(localhost(?=\/))?/i, "");
  // o markdown entrega o endereço codificado (espaço vira %20)
  try { c = decodeURIComponent(c); } catch { /* um % solto: fica como está */ }
  c = c.replace(/^\/(?=[a-z]:[\\/])/i, "");
  return /^\/(?![\\/])/.test(c) || /^[a-z]:[\\/]/i.test(c) ? c : null;
}

export type Cor = "gray" | "brown" | "orange" | "yellow" | "green" | "blue" | "purple" | "pink" | "red";
export const CORES: Cor[] = ["gray", "brown", "orange", "yellow", "green", "blue", "purple", "pink", "red"];

export interface Opcao {
  nome: string;
  cor?: Cor;
  historico?: boolean;
}

export type Especie =
  | "texto" | "numero" | "data" | "checkbox" | "url" | "email" | "telefone" | "selecao" | "multisselecao" | "status"
  | "relacao" | "links" | "criado_em" | "atualizado_em" | "lista" | "formula";

export const ESPECIES: { id: Especie; nome: string }[] = [
  { id: "texto", nome: "Texto" },
  { id: "numero", nome: "Número" },
  { id: "data", nome: "Data" },
  { id: "checkbox", nome: "Sim/não" },
  { id: "url", nome: "Link (URL)" },
  { id: "email", nome: "E-mail" },
  { id: "telefone", nome: "Telefone" },
  { id: "selecao", nome: "Seleção" },
  { id: "multisselecao", nome: "Multisseleção" },
  { id: "status", nome: "Status" },
  { id: "relacao", nome: "Relação (aponta para documentos)" },
  { id: "links", nome: "Links (vários, por ferramenta)" },
  { id: "criado_em", nome: "Criado em (automática)" },
  { id: "atualizado_em", nome: "Atualizado em (automática)" },
  { id: "lista", nome: "Lista dinâmica (documentos ligados a este)" },
  { id: "formula", nome: "Fórmula (calculada de outras propriedades)" },
];

export interface Propriedade {
  id: number;
  nome: string;
  especie: Especie;
  opcoes: Opcao[];
  /** relação: inverso, um_so · número: inteiro, casas, formato · data: hora · texto/número/data/e-mail/telefone/url: lista */
  config: ConfigProp;
}

export interface ConfigProp {
  inverso?: string | null;
  um_so?: boolean;
  lista?: boolean;
  inteiro?: boolean;
  casas?: number | null;
  formato?: "numero" | "percentual" | "moeda";
  hora?: boolean;
  /** na tabela, o valor quebra linha em vez de cortar em "…" (desligado por padrão) */
  quebrar?: boolean;
  /** texto ou número que vira link: o valor entra no lugar de {valor} (ex.: https://chamados/{valor}) */
  molde?: string | null;
  /** relação: a lista de quem aponta aparece na página do apontado (sem a chave: sim, como era) */
  outro_lado?: boolean;
  /** lista dinâmica: tipos listados (vazio = qualquer), a relação que liga a este, a ordem */
  tipos?: number[];
  relacao?: number;
  ordenar?: number | "titulo" | "criado_em" | null;
  desc?: boolean;
  /** fórmula: ex. {Horas} * {Valor}, conta({Passos}), soma({Passos}, "Horas") */
  expressao?: string;
}

/** O link de um valor pelo molde da propriedade, ou null. */
export function linkDoMolde(c: ConfigProp | undefined, valor: unknown): string | null {
  const molde = c?.molde?.trim();
  if (!molde || valor == null || valor === "") return null;
  const v = encodeURIComponent(String(valor).trim().replace(/^#/, ""));
  return molde.includes("{valor}") ? molde.split("{valor}").join(v) : molde + v;
}

/** Espécies que aceitam vários valores (config.lista). */
export const LISTAVEIS: Especie[] = ["texto", "numero", "data", "email", "telefone", "url"];

/** Os jeitos de criar uma propriedade (espécie + config), como no Notion. */
export const MOLDES: { nome: string; especie: Especie; config?: ConfigProp }[] = [
  { nome: "Texto", especie: "texto" },
  { nome: "Lista de textos", especie: "texto", config: { lista: true } },
  { nome: "Número inteiro", especie: "numero", config: { inteiro: true } },
  { nome: "Número decimal", especie: "numero", config: { casas: 2 } },
  { nome: "Percentual", especie: "numero", config: { formato: "percentual" } },
  { nome: "Moeda (R$)", especie: "numero", config: { formato: "moeda", casas: 2 } },
  { nome: "Lista de números", especie: "numero", config: { lista: true } },
  { nome: "Data", especie: "data" },
  { nome: "Data e hora", especie: "data", config: { hora: true } },
  { nome: "Lista de datas", especie: "data", config: { lista: true } },
  { nome: "Sim/não", especie: "checkbox" },
  { nome: "Seleção", especie: "selecao" },
  { nome: "Multisseleção", especie: "multisselecao" },
  { nome: "Status", especie: "status" },
  { nome: "Documento (aponta para um)", especie: "relacao", config: { um_so: true } },
  { nome: "Lista de documentos", especie: "relacao" },
  { nome: "Link (URL)", especie: "url" },
  { nome: "Links por ferramenta", especie: "links" },
  { nome: "E-mail", especie: "email" },
  { nome: "Telefone", especie: "telefone" },
  { nome: "Lista dinâmica (documentos ligados a este)", especie: "lista" },
  { nome: "Fórmula (calculada)", especie: "formula" },
  { nome: "Criado em (automática)", especie: "criado_em" },
  { nome: "Atualizado em (automática)", especie: "atualizado_em" },
];

export interface TipoProp {
  propriedade_id: number;
  ordem: number;
  opcoes: Opcao[] | null;
}

export interface Tipo {
  id: number;
  nome: string;
  icone: string;
  cor: string | null;
  ordem: number;
  propriedades: TipoProp[];
}

export interface Modelo {
  id: number;
  tipo_id: number;
  nome: string;
  titulo: string;
  corpo: string;
  props: Props;
  padrao: boolean;
}

export interface Esquema {
  tipos: Tipo[];
  propriedades: Propriedade[];
  modelos: Modelo[];
}

export interface Link {
  url: string;
  rotulo?: string;
}

export type Valor = string | number | boolean | string[] | number[] | Link[] | null;
export type Props = Record<string, Valor>;

export interface Nota {
  id: number;
  texto: string;
  autor: string;
  criado_em: string;
  editado_em?: string | null;
  tem_conflito?: boolean;
}

export interface Versao {
  id: number;
  conteudo: string;
  autor: string;
  criado_em: string;
  conflito?: boolean;
  conflito_origem?: string | null;
}

export interface ConflitoTexto {
  id: number;
  alvo: "item" | "nota";
  alvo_id: number;
  item_id: number;
  item_codigo: string;
  item_titulo: string;
  conteudo: string;
  autor: string;
  conflito_origem: string | null;
  criado_em: string;
}

export interface Item {
  id: number;
  /** código visível, 7 hexadecimais (a3f9c21) */
  codigo: string;
  titulo: string;
  tipo_id: number | null;
  pasta: string | null;
  props: Props;
  criado_em: string;
  atualizado_em: string;
  /** a estrela: campo fixo de todo documento */
  favorito?: boolean;
  /** total de versões de conflito pendentes no documento e nas suas notas ativas */
  conflitos_count?: number;
  /** total de versões de conflito pendentes apenas no corpo do documento */
  conflitos_corpo?: number;
  corpo?: string;
  notas?: Nota[];
  /** na lixeira desde quando */
  apagado_em?: string | null;
  /** quem aponta para este item numa propriedade de relação (lido do lado dele) */
  referencias?: { prop_id: number; rotulo: string; outro_lado?: boolean; item: Resumo }[];
  /** listas dinâmicas do tipo, calculadas: id da propriedade → documentos */
  listas?: Record<string, Item[]>;
  /** resumo dos itens que este aponta */
  relacionados?: Resumo[];
  /** itens que citam #código deste */
  mencionado_em?: { id: number; codigo: string; titulo: string; tipo_id: number | null; props?: Props }[];
}

export interface Entrada {
  nome: string;
  caminho: string;
  pasta: boolean;
  tamanho: number;
  modificado: string | null;
  /** pasta · pdf · markdown · html · imagem · video · audio · texto · outro */
  especie: string;
  /** true quando o item existe apenas no manifesto do Warp (ainda não baixado) */
  remoto?: boolean;
  /** true quando o arquivo está sendo baixado pela fila de carga */
  baixando?: boolean;
  /** 0..=100 quando baixando == true */
  progresso_pct?: number | null;
  /** UUID do arquivo no manifesto sync_arquivos */
  arquivo_uuid?: string;
}

export interface InfoArquivo {
  caminho: string;
  nome: string;
  especie: string;
  tamanho: number;
  modificado: string | null;
  ver?: string | null;
}

export interface RespostaHidratacao202 {
  status: "baixando" | "offline" | "par_offline" | "rede_inativa";
  bancada_id: string;
  arquivo_uuid: string;
  caminho_relativo: string;
  tamanho_bytes: number;
  bytes_baixados: number;
  progresso_pct: number;
  par_online: boolean;
}

export type ResultadoInfoArquivo =
  | ({ local: true } & InfoArquivo)
  | { local: false; hidratacao: RespostaHidratacao202 };

export type ResultadoSyncHidratar =
  | { local: true; caminho: string; caminho_relativo: string }
  | { local: false; hidratacao: RespostaHidratacao202 };

export type ResultadoRestaurarPasta =
  | { local: true; restaurada: boolean; arquivos?: number }
  | { local: false; hidratacao: RespostaHidratacao202 };

export type RespostaRestaurarConversa =
  | { local: false; hidratacao: RespostaHidratacao202 }
  | ({ local: true } & ResultadoRestaurarConversa);

export interface TransferenciaAtivaUi {
  bancada_id: string;
  /** nome do workspace (campo do fio `bancada`, congelado da v0.7.5) */
  bancada: string;
  arquivo_uuid: string;
  caminho_relativo: string;
  prioridade: "p0" | "p2";
  bytes_baixados: number;
  tamanho_bytes: number;
  progresso_pct: number;
  direcao: "down" | "up";
}

/** Formatação legível de bytes (B, KB, MB, GB) para a UI de rede e downloads. */
export function formatarBytes(bytes: number): string {
  const b = Math.max(0, Number.isFinite(bytes) ? bytes : 0);
  if (b < 1024) return `${Math.round(b)} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(b >= 100 * 1024 ? 0 : 1)} KB`;
  if (b < 1024 * 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(b >= 100 * 1024 * 1024 ? 0 : 1)} MB`;
  return `${(b / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

/** Formatação legível de taxa de transferência (B/s, KB/s, MB/s). */
export function formatarTaxa(bps: number): string {
  const b = Math.max(0, Number.isFinite(bps) ? bps : 0);
  if (b < 1024) return `${Math.round(b)} B/s`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(b >= 100 * 1024 ? 0 : 1)} KB/s`;
  return `${(b / (1024 * 1024)).toFixed(1)} MB/s`;
}

export interface Arquivo {
  grupo: "insumos" | "artefatos" | "rascunho" | "raiz";
  nome: string;
  caminho: string;
  pasta: boolean;
  tamanho: number;
  modificado: string | null;
}

export interface Resumo {
  id: number;
  codigo: string;
  titulo: string;
  tipo_id: number | null;
  na_lixeira?: boolean;
  favorito?: boolean;
  /** as propriedades, para mostrar o status ao lado */
  props?: Props;
}

export interface BancadaRemota {
  uuid: string;
  chave: string;
  item_id: number | null;
  item_uuid: string | null;
  nome: string | null;
  doc_titulo: string | null;
  doc_icone: string | null;
  usado_em: number;
  arquivado_em: number | null;
}

export interface EntradaBancadaSync {
  chave: string;
  nome?: string | null;
  usado_em: number;
  arquivado_em?: number | null;
}

let tokenRedeCache: string | null = null;
let tokenRedePromessa: Promise<string | null> | null = null;

/** Obtém e mantém somente em RAM o token de sessão da janela (IPC Tauri `token_rede_janela`). */
async function obterTokenRedeJanela(): Promise<string | null> {
  if (tokenRedeCache) return tokenRedeCache;
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return null;
  if (!tokenRedePromessa) {
    tokenRedePromessa = import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke<string>("token_rede_janela"))
      .then((tok) => {
        tokenRedeCache = tok;
        return tok;
      })
      .catch((err) => {
        tokenRedePromessa = null;
        throw err;
      });
  }
  return tokenRedePromessa;
}

async function reqRedeMutante<T>(metodo: string, caminho: string, corpo?: unknown, signal?: AbortSignal): Promise<T> {
  const token = await obterTokenRedeJanela();
  const headers: Record<string, string> = {};
  if (corpo !== undefined) headers["Content-Type"] = "application/json";
  if (token) headers["x-atelier-rede-token"] = token;
  const r = await fetch(BASE + caminho, {
    method: metodo,
    signal,
    headers,
    body: corpo !== undefined ? JSON.stringify(corpo) : undefined,
  });
  const dados = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
  return dados as T;
}

async function req<T>(metodo: string, caminho: string, corpo?: unknown, signal?: AbortSignal): Promise<T> {
  const r = await fetch(BASE + caminho, {
    method: metodo,
    signal,
    headers: corpo !== undefined ? { "Content-Type": "application/json" } : undefined,
    body: corpo !== undefined ? JSON.stringify(corpo) : undefined,
  });
  const dados = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
  return dados as T;
}

interface RespostaEmCache {
  workspace: string | null;
  etag: string;
  dados: unknown;
}

const MAX_CACHE_LEITURAS = 64;

let cacheDeLeituras = new Map<string, RespostaEmCache>();

export function limparCacheDeLeituras() {
  cacheDeLeituras = new Map();
}

function registrarNoCache(cache: Map<string, RespostaEmCache>, chave: string, entrada: RespostaEmCache) {
  cache.delete(chave);
  cache.set(chave, entrada);
  if (cache.size > MAX_CACHE_LEITURAS) {
    const maisAntiga = cache.keys().next().value;
    if (maisAntiga !== undefined) cache.delete(maisAntiga);
  }
}

async function reqComCache<T>(rota: string, query = ""): Promise<T> {
  const cache = cacheDeLeituras;
  const chave = JSON.stringify([WORKSPACE_DA_JANELA, rota, query]);
  const anterior = cache.get(chave);
  const url = BASE + rota + query;
  let r = await fetch(url, {
    cache: "no-store",
    headers: anterior ? { "If-None-Match": anterior.etag } : undefined,
  });
  if (r.status === 304) {
    if (anterior && r.headers.get("x-atelier-workspace") === anterior.workspace) {
      if (cache !== cacheDeLeituras) return reqComCache(rota, query);
      registrarNoCache(cache, chave, anterior);
      return anterior.dados as T;
    }
    // A janela principal pode seguir outro workspace antes de receber workspace_ativo.
    r = await fetch(url, { cache: "no-store" });
  }
  const dados = await r.json().catch(() => ({}));
  if (cache !== cacheDeLeituras) return reqComCache(rota, query);
  if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
  const etag = r.headers.get("ETag");
  const workspace = r.headers.get("x-atelier-workspace");
  const atual = cache.get(chave);
  if (etag && workspace) {
    if (atual?.etag === etag && atual.workspace === workspace) {
      registrarNoCache(cache, chave, atual);
      return atual.dados as T;
    }
    if (atual === anterior) registrarNoCache(cache, chave, { workspace, etag, dados });
  } else if (atual === anterior) {
    cache.delete(chave);
  }
  return dados as T;
}

// ── Qualidade do orquestrador (#103): cada tarefa medida, a matriz tipo × modelo e as sugestões para a cartela ──
export type TipoTrabalhoOrq =
  | "correcao" | "funcionalidade" | "tela" | "teste"
  | "revisao" | "pesquisa" | "documento" | "edicao" | "outro";

export interface ResumoQualidadeOrq {
  total_tarefas: number;
  avaliadas: number;
  taxa_primeira_pct: number | null;
  voltas_medias: number | null;
  custo_equiv_total_usd: number | null;
  custo_efetivo_medio_usd: number | null;
  tarefas_com_custo: number;
  tarefas_sem_tokens: number;
  retornos_depois: number;
}

export interface LinhaMatrizOrq {
  modelo: string;
  provedor: string;
  nome_modelo: string;
  gasto: number;
  tipo: TipoTrabalhoOrq | string;
  esforco_comum: string | null;
  tarefas: number;
  avaliadas: number;
  aceitas_primeira: number;
  /** as tarefas com desfecho: o denominador de `aceitas_primeira` e de `taxa_primeira_pct` */
  desfechos?: number;
  taxa_primeira_pct: number | null;
  escalonadas: number;
  retornos_depois: number;
  voltas_medias: number | null;
  tempo_mediano_seg: number | null;
  nota_media: number | null;
  custo_equiv_medio_usd: number | null;
  custo_efetivo_medio_usd: number | null;
  tarefas_com_tokens: number;
  /** consumo médio de tokens por tarefa (só das que informaram); ausente ou `null`: desconhecido */
  tokens_entrada_medio?: number | null;
  tokens_saida_medio?: number | null;
  tokens_cache_medio?: number | null;
  cota_delta_medio_pct: number | null;
}

export interface SugestaoCartelaOrq {
  id: string;
  acao: "subir" | "baixar" | "retestar";
  modelo: string;
  provedor: string;
  nome_modelo: string;
  tipo: string;
  modelo_alvo: string | null;
  nome_modelo_alvo: string | null;
  amostra: number;
  taxa_primeira_pct: number | null;
  nota_media: number | null;
  resumo: string;
}

export interface RetesteOrq {
  tipo: string;
  modelo_sugerido: string;
  nome_modelo_sugerido: string;
  tarefas_desde_ultimo: number;
  motivo: string;
}

export interface RegistroTarefaOrq {
  id: number;
  tarefa_id: number;
  workspace: string;
  titulo: string;
  tipo: string;
  modelo: string;
  provedor: string;
  nome_modelo: string;
  esforco: string | null;
  estado: string;
  voltas: number;
  escalonada_de: number | null;
  escalonada_para: number | null;
  duracao_seg: number | null;
  tokens_entrada: number | null;
  tokens_saida: number | null;
  tokens_cache_leitura: number | null;
  tokens_cache_escrita: number | null;
  custo_equiv_usd: number | null;
  custo_cadeia_usd: number | null;
  cota_delta_pct: number | null;
  aceita_primeira: boolean | null;
  testes: "passou" | "falhou" | "nao_rodou" | null;
  nota_orquestrador: number | null;
  motivo_orquestrador: string | null;
  nota_paulo: number | null;
  motivo_paulo: string | null;
  voltou_depois: boolean;
  motivo_retorno: string | null;
  criada_em: string;
  concluida_em: string | null;
}

export interface RelatorioQualidadeOrq {
  dias: number;
  precos_atualizados_em: string | null;
  resumo: ResumoQualidadeOrq;
  tipos: string[];
  matriz: LinhaMatrizOrq[];
  sugestoes: SugestaoCartelaOrq[];
  retestes: RetesteOrq[];
  recentes: RegistroTarefaOrq[];
}

/** O que o Paulo pode dizer de uma tarefa: a nota (1 a 5) com o motivo, e se ela deu defeito depois. */
export interface AvaliacaoPauloOrq {
  nota_paulo?: number | null;
  motivo_paulo?: string | null;
  voltou_depois?: boolean;
  motivo_retorno?: string | null;
}

export interface PaginaEventosConversa {
  eventos: Record<string, unknown>[];
  primeiro_seq: number;
  tem_mais: boolean;
  total: number;
}

export const api = {
  esquema: () => reqComCache<Esquema>("/esquema"),

  bancadas: () => reqComCache<BancadaRemota[]>("/v2/bancadas"),
  salvarBancada: (entrada: EntradaBancadaSync) => req<{ ok: boolean; mudou: boolean }>("PUT", "/v2/bancadas", entrada),
  sincronizarBancadas: (bancadas: EntradaBancadaSync[]) =>
    req<BancadaRemota[]>("POST", "/v2/bancadas/sincronizar", { bancadas }),
  esquecerBancada: (chave: string) =>
    req<{ ok: boolean; removido: boolean }>("DELETE", `/v2/bancadas/${encodeURIComponent(chave)}`),

  criarTipo: (d: { nome: string; icone?: string }) => req<{ id: number }>("POST", "/tipos", d),
  atualizarTipo: (id: number, d: Partial<Pick<Tipo, "nome" | "icone" | "cor" | "ordem">>) => req("PATCH", `/tipos/${id}`, d),
  apagarTipo: (id: number) => req("DELETE", `/tipos/${id}`),
  porPropNoTipo: (tipo: number, prop: number, d: { ordem?: number; opcoes?: Opcao[] | null } = {}) =>
    req("PUT", `/tipos/${tipo}/propriedades/${prop}`, d),
  tirarPropDoTipo: (tipo: number, prop: number) => req("DELETE", `/tipos/${tipo}/propriedades/${prop}`),

  criarProp: (d: { nome: string; especie: Especie; opcoes?: Opcao[]; config?: Propriedade["config"] }) => req<{ id: number }>("POST", "/propriedades", d),
  atualizarProp: (id: number, d: Partial<Pick<Propriedade, "nome" | "especie" | "opcoes" | "config">>) => req("PATCH", `/propriedades/${id}`, d),
  apagarProp: (id: number) => req("DELETE", `/propriedades/${id}`),

  criarModelo: (d: Partial<Modelo> & { tipo_id: number }) => req<{ id: number }>("POST", "/modelos", d),
  atualizarModelo: (id: number, d: Partial<Modelo>) => req("PATCH", `/modelos/${id}`, d),
  apagarModelo: (id: number) => req("DELETE", `/modelos/${id}`),

  itens: (f: { tipo?: number | null; q?: string; props?: Record<number, string>; formulas?: number[] } = {}) => {
    const p = new URLSearchParams();
    if (f.tipo != null) p.set("tipo", String(f.tipo));
    if (f.q) p.set("q", f.q);
    for (const [k, v] of Object.entries(f.props ?? {})) p.set(`p.${k}`, v);
    aplicarParamFormulas(p, f.formulas);
    return reqComCache<Item[]>("/itens", p.size ? `?${p}` : "");
  },
  item: (id: number) => req<Item>("GET", `/itens/${id}`),
  criarItem: (d: { titulo?: string; tipo_id?: number | null; modelo_id?: number | null; props?: Props; corpo?: string }) =>
    req<Item>("POST", "/itens", d),
  atualizarItem: (id: number, d: Partial<Pick<Item, "titulo" | "tipo_id" | "corpo" | "pasta" | "favorito">> & { props?: Props }) =>
    req<Item>("PATCH", `/itens/${id}`, d),
  apagarItem: (id: number) => req("DELETE", `/itens/${id}`),
  anotar: (id: number, texto: string, autor = "Paulo") => req("POST", `/itens/${id}/notas`, { texto, autor }),
  editarNota: (id: number, texto: string) => req("PATCH", `/notas/${id}`, { texto }),
  apagarNota: (id: number) => req("DELETE", `/notas/${id}`),
  restaurarNota: (id: number) => req("POST", `/notas/${id}/restaurar`),
  versoesNota: (id: number) => req<Versao[]>("GET", `/notas/${id}/versoes`),
  versoesItem: (id: number) => req<Versao[]>("GET", `/itens/${id}/versoes`),
  restaurarVersao: (id: number) => req("POST", `/versoes/${id}/restaurar`),
  conflitosTexto: () => req<ConflitoTexto[]>("GET", "/conflitos"),
  dispensarConflito: (id: number) => req<{ ok: boolean }>("POST", `/versoes/${id}/dispensar`),
  restaurarItem: (id: number) => req("POST", `/itens/${id}/restaurar`),
  /** liga (ou desliga) o item `de` ao `para` numa propriedade de relação */
  ligar: (de: number, prop: number, para: number | string, desligar = false) => req("POST", `/itens/${de}/ligar`, { prop, para, desligar }),
  /** um nível da árvore: os itens que este aponta ("aponta") ou que apontam para ele ("apontado") na propriedade */
  ramo: (id: number, prop: number, sentido: Sentido) => req<Item[]>("GET", `/itens/${id}/ramo?prop=${prop}&sentido=${sentido}`),
  resumos: (codigos: string[]) => req<Resumo[]>("GET", `/resumos?codigos=${codigos.join(",")}`),
  lixeira: () => req<{ itens: Item[]; notas: any[] }>("GET", "/lixeira"),
  // cofre de segredos: listar nunca traz o valor; o valor só por cofreValor (a tela) ou pelo pedido do agente
  /** `de`: o documento e os descendentes; `familia`: sobe até o primeiro pai e pega a árvore inteira dele */
  cofre: (f: { de?: string; familia?: string; q?: string } = {}) => {
    const p = new URLSearchParams();
    if (f.de) p.set("de", f.de);
    if (f.familia) p.set("familia", f.familia);
    if (f.q) p.set("q", f.q);
    return req<Segredo[]>("GET", `/cofre${p.size ? `?${p}` : ""}`);
  },
  cofreCriar: (d: { nome: string; descricao?: string; chave?: string; valor: string; documento?: string | null }) => req<{ id: number; uuid: string }>("POST", "/cofre", d),
  cofreMudar: (id: number | string, d: Partial<{ nome: string; descricao: string; chave: string; valor: string; documento: string | null }>) => req("PATCH", `/cofre/${encodeURIComponent(String(id))}`, d),
  cofreApagar: (id: number | string) => req("DELETE", `/cofre/${encodeURIComponent(String(id))}`),
  cofreValor: (id: number | string) => req<{ valor: string }>("GET", `/cofre/${encodeURIComponent(String(id))}/valor`),
  pedirSegredo: (ref: number | string, agente = "Agente", motivo = "") =>
    req<{ id: number; uuid: string; nome: string; chave: string; valor: string }>(
      "POST",
      "/cofre/pedir",
      typeof ref === "number" ? { id: ref, agente, motivo } : { referencia: ref, agente, motivo },
    ),
  cofreExportarChave: (senha: string, destino?: string | null) => req<{ caminho: string }>("POST", "/cofre/chave/exportar", { senha, destino }),
  cofreImportarChave: (senha: string, origem: string) => req("POST", "/cofre/chave/importar", { senha, origem }),
  cofreResponder: (pedido: number, permitir: boolean, minutos: number) => req("POST", "/cofre/resposta", { pedido, permitir, minutos }),
  esvaziarLixeira: () => req<{ itens: number; notas: number }>("DELETE", "/lixeira"),
  apagarDeVez: (id: number) => req("DELETE", `/lixeira/itens/${id}`),
  /** com: "arquivos" (padrão), "vscode" ou "terminal" */
  consultas: () => req<{ id: number; nome: string; sql: string; atualizado_em: string }[]>("GET", "/consultas"),
  salvarConsulta: (d: { id?: number; nome: string; sql: string }) => req<{ id: number }>("POST", "/consultas", d),
  apagarConsulta: (id: number) => req("DELETE", `/consultas/${id}`),
  rodarConsulta: (sql: string) => req<{ colunas: string[]; linhas: unknown[][]; total: number; cortada: boolean }>("POST", "/consultas/rodar", { sql }),
  /** a lista ao vivo do texto: `codigo` é "este", `config` com nomes (tipos, relacao, ordenar) */
  lista: (codigo: string, config: Record<string, unknown>) => req<Item[]>("POST", "/lista", { codigo, config }),
  abrirPasta: (caminho: string, com = "arquivos") => req<{ ok: boolean; pasta?: boolean }>("POST", "/abrir-pasta", { caminho, com }),
  criarPasta: (id: number) => req<{ pasta: string }>("POST", `/itens/${id}/pasta`),
  /** Cold storage: o que a pasta do documento tem antes de aposentar (tamanho, arquivos grandes). */
  analisarAposentar: (id: number) => req<AnaliseAposentar>("GET", `/itens/${id}/aposentar`),
  /** Compacta a pasta em <workspace>/aposentados/ e tira de itens/; `remover` vai para a Lixeira. */
  aposentar: (id: number, remover: string[]) => req<ResultadoAposentar>("POST", `/itens/${id}/aposentar`, { remover }),
  /** Descompacta a pasta aposentada de volta (ao reabrir a bancada), reconhecendo 202 quando o .zip está remoto. */
  restaurarPasta: async (id: number): Promise<ResultadoRestaurarPasta> => {
    const r = await fetch(BASE + `/itens/${id}/restaurar-pasta`, { method: "POST" });
    const dados = await r.json().catch(() => ({}));
    if (r.status === 202) {
      return { local: false, hidratacao: dados as RespostaHidratacao202 };
    }
    if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
    return {
      local: true,
      restaurada: Boolean(dados.restaurada),
      arquivos: typeof dados.arquivos === "number" ? dados.arquivos : undefined,
    };
  },
  arquivos: (id: number) => req<Arquivo[]>("GET", `/itens/${id}/arquivos`),
  trazerArquivos: (id: number, caminhos: string[], destino = "insumos") =>
    req<{ copiados: string[]; pasta: string }>("POST", `/itens/${id}/arquivos`, { caminhos, destino }),
  abrirArquivo: (caminho: string) => req("POST", "/abrir-arquivo", { caminho }),
  abrirUrl: (url: string) => req("POST", "/abrir-url", { url }),
  verificarSite: (url: string, signal?: AbortSignal) =>
    req<{ bloqueado: boolean; motivo: string | null; url_final: string | null }>("GET", `/site/verificar?url=${encodeURIComponent(url)}`, undefined, signal),
  explorar: (caminho: string) =>
    req<{ caminho: string; pai: string | null; raiz_bancada?: string; entradas: Entrada[] }>(
      "GET",
      `/explorar?caminho=${encodeURIComponent(caminho)}`,
    ),
  infoArquivoStatus: async (caminho: string): Promise<ResultadoInfoArquivo> => {
    const r = await fetch(BASE + `/arquivo/info?caminho=${encodeURIComponent(caminho)}`);
    const dados = await r.json().catch(() => ({}));
    if (r.status === 202) {
      return { local: false, hidratacao: dados as RespostaHidratacao202 };
    }
    if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
    return { local: true, ...(dados as InfoArquivo) };
  },
  infoArquivo: async (caminho: string): Promise<InfoArquivo> => {
    const res = await api.infoArquivoStatus(caminho);
    if (!res.local) {
      throw new Error(
        res.hidratacao.status === "baixando"
          ? "Este arquivo ainda está sendo baixado do Warp."
          : "Este arquivo está em outro computador do seu Warp.",
      );
    }
    return res;
  },
  syncHidratar: async (
    caminho_relativo: string,
    workspace?: string,
    esperar_ms?: number,
  ): Promise<ResultadoSyncHidratar> => {
    // o campo do fio continua `bancada` (v0.7.5)
    const corpo: { caminho_relativo: string; bancada?: string; esperar_ms?: number } = { caminho_relativo };
    if (workspace) corpo.bancada = workspace;
    if (esperar_ms !== undefined) corpo.esperar_ms = esperar_ms;
    const r = await fetch(BASE + "/sync/hidratar", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(corpo),
    });
    const dados = await r.json().catch(() => ({}));
    if (r.status === 202) {
      return { local: false, hidratacao: dados as RespostaHidratacao202 };
    }
    if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
    return {
      local: true,
      caminho: String(dados.caminho ?? ""),
      caminho_relativo: String(dados.caminho_relativo ?? caminho_relativo),
    };
  },
  salvarArquivo: (caminho: string, conteudo: string, modificado: string | null) =>
    req<{ ok: boolean; modificado: string | null }>("PUT", "/arquivo", { caminho, conteudo, modificado }),
  /** Cria (ou opcionalmente sobrescreve) um arquivo de texto no workspace (ex.: novo `.map.json` ou exportação `.canvas`). */
  criarArquivo: (caminho: string, conteudo: string, sobrescrever = false) =>
    req<{ ok: boolean; modificado: string | null }>("PUT", "/arquivo", { caminho, conteudo, modificado: null, criar: true, sobrescrever }),
  colarArquivo: (id: number, nome: string, base64: string) => req<{ caminho: string }>("POST", `/itens/${id}/colar`, { nome, base64 }),
  salvarRelatorio: (nome: string, conteudo: string) => req<{ caminho: string }>("POST", "/relatorios", { nome, conteudo }),

  workspaces: () => reqComCache<Workspaces>("/v2/workspaces"),
  /** inicio: "vazia" (sem tipos) ou "trabalho" (Task, Dívida, Pendência...). Só vale para workspace novo. */
  /** Sem `caminho`, o núcleo escolhe a pasta livre em `~/atelier/workspaces/` (sem colidir com `bancadas/`). Com `ativar`, o
   *  núcleo avisa a tela (`workspace_ativo`): quem chama roda o `aposTrocarWorkspace` uma vez só, e o eco é ignorado. */
  criarWorkspace: (d: { nome: string; caminho?: string; ativar?: boolean }) => {
    if (d.ativar) marcarTrocaLocal(d.caminho ?? null);
    return req<Workspace>("POST", "/v2/workspaces", d);
  },
  /** Cadastra uma pasta que já existe. */
  abrirWorkspace: (caminho: string) => req<Workspace>("POST", "/v2/workspaces/abrir", { nome: "", caminho, ativar: false }),
  ativarWorkspace: (caminho: string) => {
    marcarTrocaLocal(caminho);
    return req<Workspace>("POST", "/v2/workspaces/ativar", { caminho });
  },
  renomearWorkspace: (caminho: string, nome: string) => req("PATCH", "/v2/workspaces/renomear", { caminho, nome }),
  removerWorkspace: (caminho: string) => req("DELETE", "/v2/workspaces/esquecer", { caminho }),

  configInfo: () => req<{ caminho: string; existe: boolean }>("GET", "/config"),
  preferencias: () => req<Preferencias>("GET", "/preferencias"),
  mudarPreferencias: (d: Partial<Preferencias>) => req<Preferencias>("PATCH", "/preferencias", d),
  /** Qualidade do orquestrador na janela de `dias` (0 = todo o histórico). */
  qualidadeOrquestrador: (dias = 30) => req<RelatorioQualidadeOrq>("GET", `/orquestrador/qualidade?dias=${dias}`),
  avaliarMedicaoOrquestrador: (id: number, dados: AvaliacaoPauloOrq) =>
    req<{ ok: boolean; registro: RegistroTarefaOrq }>("PATCH", `/orquestrador/medicoes/${id}`, dados),
  avaliarTarefaOrquestrador: (tarefaId: number, dados: AvaliacaoPauloOrq) =>
    req<{ ok: boolean; registro: RegistroTarefaOrq }>("PATCH", `/orquestrador/tarefas/${tarefaId}/avaliacao`, dados),
  dispensarSugestaoOrquestrador: (id: string, amostra: number) =>
    req<{ ok: boolean }>("POST", "/orquestrador/sugestoes/dispensar", { id, amostra }),

  /** O canal de atualização desta instalação e o catálogo de canais (só desta máquina: não sincroniza). */
  canalAtualizacao: () => req<{ canal: string; canais: CanalAtualizacao[]; padrao: string }>("GET", "/atualizacao/canal"),
  mudarCanalAtualizacao: (canal: string) => req<{ canal: string; canais: CanalAtualizacao[]; padrao: string }>("PATCH", "/atualizacao/canal", { canal }),
  recarregarPreferencias: () => req<{ preferencias: Preferencias; caminho: string }>("POST", "/preferencias/recarregar"),

  temas: () => req<{ pasta: string; temas: TemaArquivo[] }>("GET", "/temas"),
  backups: () => req<{ pasta: string; copias: { nome: string; caminho: string; criado_em: string | null; tamanho: number }[] }>("GET", "/backup"),
  backupAgora: () => req<{ caminho: string }>("POST", "/backup"),

  visoes: () => reqComCache<Visao[]>("/visoes"),
  contagensDasVisoes: () => reqComCache<Record<number, number>>("/visoes/contagens", `?hoje=${isoLocal(new Date())}`),
  criarVisao: (d: Partial<Visao>) => req<{ id: number }>("POST", "/visoes", d),
  atualizarVisao: (id: number, d: Partial<Visao>) => req("PATCH", `/visoes/${id}`, d),
  apagarVisao: (id: number) => req("DELETE", `/visoes/${id}`),

  /** itens que passam no filtro de uma visão (período já resolvido em datas) */
  /** quanto a bancada do item ocupa no disco (só ele e com os descendentes) */
  /** renomear (os itens acompanham), cor, histórico ou apagar uma opção de seleção/status */
  mudarOpcao: (prop: number, d: { tipo_id?: number | null; opcao: string; nome?: string; cor?: string; historico?: boolean; apagar?: boolean }) =>
    req("POST", `/propriedades/${prop}/opcao`, d),
  /** placas de vídeo e a memória própria de cada uma (para o ditado na VRAM) */
  placasDeVideo: () => req<{ nome: string; vram_mb: number; dedicada: boolean }[]>("GET", "/sistema/placas"),
  tamanhoDoItem: (id: number) => req<{ proprio: number; com_filhos: number; filhos: number }>("GET", `/itens/${id}/tamanho`),
  tamanhoDoWorkspace: () => req<{ bytes: number }>("GET", "/v2/workspaces/tamanho"),
  /** esquece as medidas guardadas (valem 5 minutos): a próxima é feita na hora */
  esquecerTamanhos: () => req<{ ok: boolean }>("DELETE", "/v2/workspaces/tamanho"),
  itensDaVisao: (f: FiltroVisao, periodo: { de: string; ate: string } | null, q?: string, formulas?: number[]) => {
    const query = queryFiltro(f, periodo, q, formulas);
    return reqComCache<Item[]>("/itens", query ? `?${query}` : "");
  },
  linha: (de: string, ate: string, f: FiltroVisao) => req<Evento[]>("GET", `/linha?${queryFiltro(f, { de, ate })}`),

  integracoes: () => req<Integracoes>("GET", "/integracoes"),
  agentes: () => req<{ agentes: AgenteCli[]; shells: { id: string; nome: string; caminho: string }[] }>("GET", "/agentes"),
  /** Comando do app: o agente faz o pedido pelo MCP; responde quando termina. `sinal` cancela. */
  comando: (d: { agente: string; pedido: string; contexto: string; conversa: { pedido: string; resposta: string }[] }, sinal?: AbortSignal) =>
    fetch(BASE + "/comando", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(d), signal: sinal })
      .then(async (r) => {
        const dados = await r.json().catch(() => ({}));
        if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
        return dados as { saida: string; segundos: number };
      }),
  pedidos: () => req<{ arquivo: string; existe: boolean; abertos: number; itens: string[] }>("GET", "/falta"),
  /** um pedido anotado vira issue no GitHub (o texto que o usuário conferiu na tela) */
  pedidoViraIssue: (d: { linha: string; titulo: string; corpo: string }) => req<{ ok: true; url: string; marcado: boolean }>("POST", "/falta/issue", d),
  estadoDaTela: (texto: string, foto: MesaAbertaTela[], janela?: string) =>
    req("POST", "/tela/estado", { texto, estruturado: janela ? foto : undefined, janela }),
  /** redigir com um agente (relatório): só texto entra e sai; `html` = o relatório inteiro */
  redigir: (d: { agente: string; modelo?: string; instrucao: string; texto: string; html?: boolean }, sinal?: AbortSignal) =>
    fetch(BASE + "/redigir", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(d), signal: sinal })
      .then(async (r) => {
        const dados = await r.json().catch(() => ({}));
        if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
        return dados as { saida: string; segundos: number };
      }),
  testarAgente: (id: string) => req<{ ok: boolean; versao?: string; erro?: string | null }>("POST", `/agentes/${id}/testar`),
  /** chama o agente sem terminal e espera a resposta (até 10 min); `sinal` cancela (o processo morre junto) */
  executar: (d: { agente: string; prompt: string; uso: "prompt" | "executor"; item?: number }, sinal?: AbortSignal) =>
    fetch(BASE + "/executar", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(d), signal: sinal })
      .then(async (r) => {
        const dados = await r.json().catch(() => ({}));
        if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
        return dados as { saida: string; codigo: number | null; segundos: number };
      }),
  instalarIntegracao: (id: string) => req("POST", `/integracoes/${id}`),
  removerIntegracao: (id: string) => req("DELETE", `/integracoes/${id}`),
  hooks: () => req<HookAgente[]>("GET", "/hooks"),
  instalarHook: (id: string) => req<{ arquivo: string }>("POST", `/hooks/${id}`),
  removerHook: (id: string) => req<{ arquivo: string }>("DELETE", `/hooks/${id}`),

  // Warp (feature `rede` no núcleo; 404 = núcleo sem feature `rede`; outros erros lançam exceção)
  redeEstado: async (): Promise<EstadoRedeUi | null> => {
    const r = await fetch(BASE + "/rede/estado");
    if (r.status === 404) return null;
    const dados = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
    return dados as EstadoRedeUi;
  },
  redeInterfaces: async (): Promise<InterfaceRedeUi[] | null> => {
    const r = await fetch(BASE + "/rede/interfaces");
    if (r.status === 404) return null;
    const dados = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
    return (dados.interfaces ?? []) as InterfaceRedeUi[];
  },
  redeAtualizarConfig: (d: AtualizarConfigRedeReq) => reqRedeMutante<ConfigRede>("PATCH", "/rede/config", d),
  redeCriar: (d: ReqCriarRede) => reqRedeMutante<ResultadoCriarRede>("POST", "/rede/criar", d),
  redePausar: () => reqRedeMutante<{ ok: boolean; estado: EstadoRede }>("POST", "/rede/pausar"),
  redeRetomar: () => reqRedeMutante<{ ok: boolean; estado: EstadoRede }>("POST", "/rede/retomar"),
  /** Sai do Warp neste aparelho: arquiva o catálogo e limpa só a identidade de rede (nenhum documento é tocado). */
  redeSair: () =>
    reqRedeMutante<ResultadoSairRede>("POST", "/rede/sair", { confirmar: true, arquivar_catalogo: true }),
  redePareamentoIniciar: (d?: ReqIniciarPareamento) =>
    reqRedeMutante<ResultadoIniciarPareamento>("POST", "/rede/pareamento/iniciar", d ?? {}),
  redePareamentoConfirmarSas: (sessao_id: string, aceito: boolean) =>
    reqRedeMutante<ResultadoConfirmarSas>("POST", "/rede/pareamento/confirmar-sas", { sessao_id, aceito }),
  redePareamentoCancelar: () => reqRedeMutante<{ ok: boolean }>("POST", "/rede/pareamento/cancelar"),
  redeEntrar: (d: ReqEntrarRede) => reqRedeMutante<ResultadoEntrarRede>("POST", "/rede/entrar", d),
  redeResolverConflitoWorkspace: (d: { bancada_id: string; nome_rede?: string; escolha: EscolhaConflitoWorkspace }) =>
    reqRedeMutante<ResultadoResolverConflito>("POST", "/v2/rede/workspaces/resolver-conflito", d),
  redePublicarWorkspace: (caminho: string) =>
    reqRedeMutante<WorkspaceRedeUi>("POST", "/v2/rede/workspaces/publicar", { caminho }),
  redeAlterarSincronizacaoWorkspace: (bancada_id: string, sincronizar: boolean, remover_local?: boolean) =>
    reqRedeMutante<EstadoRedeUi>(
      "POST",
      "/v2/rede/workspaces/sincronizacao",
      remover_local !== undefined ? { bancada_id, sincronizar, remover_local } : { bancada_id, sincronizar },
    ),
  redeOcultarWorkspace: (bancada_id: string, oculta: boolean) =>
    reqRedeMutante<EstadoRedeUi>("POST", "/v2/rede/workspaces/ocultar", { bancada_id, oculta }),
  redeRevogarDispositivo: (id: string, motivo?: string) =>
    reqRedeMutante<ResultadoRevogarDispositivo>("POST", `/rede/dispositivos/${encodeURIComponent(id)}/revogar`, motivo !== undefined ? { motivo } : {}),
  /** Troca os workspaces liberados a um Companion já pareado (aceita UUID, nome ou caminho; o núcleo devolve os UUIDs). */
  atualizarWorkspacesCompanion: (deviceId: string, workspacesAutorizados: string[]) =>
    reqRedeMutante<{ ok: boolean; bancadas_autorizadas: string[] }>(
      "POST",
      `/v2/rede/dispositivos/${encodeURIComponent(deviceId)}/workspaces`,
      { bancadas_autorizadas: workspacesAutorizados },
    ),
  /**
   * Restringe (ou libera) um Companion a somente leitura. Por padrão o celular de um workspace autorizado escreve e aprova
   * permissões; com `somenteLeitura` ele só lê. Local deste PC (não sincroniza); exige admin local.
   */
  definirCompanionSomenteLeitura: (deviceId: string, somenteLeitura: boolean) =>
    reqRedeMutante<{ ok: boolean; somente_leitura: boolean }>(
      "POST",
      `/rede/dispositivos/${encodeURIComponent(deviceId)}/somente-leitura`,
      { somente_leitura: somenteLeitura },
    ),
  redePreChecarAssumir: (conversaId: number) =>
    reqRedeMutante<PreChecagemAssumirUi>("POST", `/rede/conversas/${conversaId}/pre-checar-assumir`),
  redeAssumirConversa: (conversaId: number, dados?: { cwd_local?: string; forcar_parar?: boolean; forcar_offline?: boolean }) =>
    reqRedeMutante<ResultadoAssumir>("POST", `/rede/conversas/${conversaId}/assumir`, dados ?? {}),
  redeCompanionOptIn: (conversaId: number, permitido: boolean) =>
    reqRedeMutante<{ ok: boolean; conversa_uuid: string; permitido: boolean }>(
      "POST",
      `/rede/conversas/${conversaId}/companion-optin`,
      { permitido },
    ),
  redeCmdRemotoConversa: (conversaId: number, acao: AcaoConversaRemota, requestUuid?: string) =>
    reqRedeMutante<ConversaCmdResp>("POST", `/rede/conversas/${conversaId}/cmd-remoto`, {
      acao,
      ...(requestUuid ? { request_uuid: requestUuid } : {}),
    }),
  redeAssinarConversa: (conversaId: number) =>
    reqRedeMutante<{ ok: boolean }>("POST", `/rede/conversas/${conversaId}/assinar`),
  redeDesassinarConversa: (conversaId: number) =>
    reqRedeMutante<{ ok: boolean }>("POST", `/rede/conversas/${conversaId}/desassinar`),
  eventosAnterioresConversa: (id: number, antesDe: number, limite = 100) =>
    req<PaginaEventosConversa>(
      "GET",
      `/conversas/${id}/eventos?antes_de=${encodeURIComponent(String(antesDe))}&limite=${encodeURIComponent(String(limite))}`,
    ),
  conversa: async (id: number): Promise<ConversaResumo> => {
    const r = await fetch(BASE + `/conversas/${id}`);
    const dados = await r.json().catch(() => ({}));
    if (!r.ok) {
      const err = new Error(dados.erro ?? `erro ${r.status}`) as Error & { status?: number };
      err.status = r.status;
      throw err;
    }
    return dados as ConversaResumo;
  },
  analisarAposentarConversa: (id: number) =>
    req<AnaliseAposentarConversa>("GET", `/conversas/${id}/aposentar/analise`),
  aposentarConversa: (id: number, opcoes: OpcoesAposentarConversa) =>
    req<ResultadoAposentarConversa>("POST", `/conversas/${id}/aposentar`, opcoes),
  restaurarConversa: async (id: number): Promise<RespostaRestaurarConversa> => {
    const r = await fetch(BASE + `/conversas/${id}/restaurar`, { method: "POST" });
    const dados = await r.json().catch(() => ({}));
    if (r.status === 202) {
      return { local: false, hidratacao: dados as RespostaHidratacao202 };
    }
    if (!r.ok) throw new Error(dados.erro ?? `erro ${r.status}`);
    return { local: true, ...(dados as ResultadoRestaurarConversa) };
  },
  redeEnviarHandoff: (dados: { item_id?: number; conversa_id?: number }) =>
    reqRedeMutante<HandoffTelaInfo>("POST", "/rede/handoff", dados),
  redeResolverHandoff: (dados: { bancada_id: string; item_uuid?: string | null; conversa_uuid?: string | null }) =>
    reqRedeMutante<HandoffResolvidoUi>("POST", "/rede/handoff/resolver", dados),
  redeReautorizarComSemente: (codigoSemente: string) =>
    reqRedeMutante<{ ok: boolean; emitido_em: number; expira_em: number }>("POST", "/rede/reautorizar-com-semente", {
      codigo_semente: codigoSemente,
    }),
  redeArbitrarFork: (dados: { codigo_semente: string; dispositivo_revogado_pub_hex?: string | null; justificativa: string }) =>
    reqRedeMutante<{ ok: boolean }>("POST", "/rede/arbitrar-fork", dados),

  // Portal Remoto de Tela (#150) — todas as rotas exigem `x-atelier-rede-token` (inclusive GET)
  redeTelaConfig: () => reqRedeMutante<EstadoPortalTelaUi>("GET", "/rede/tela/config"),
  redeTelaSalvarConfig: (cfg: ConfigTelaRemota) => reqRedeMutante<EstadoPortalTelaUi>("POST", "/rede/tela/config", cfg),
  redeTelaSessoes: () => reqRedeMutante<RespostaSessoesTela>("GET", "/rede/tela/sessoes"),
  redeTelaDesconectar: (alvo?: string | { sessao_id?: string; ponte_id?: string }) =>
    reqRedeMutante<{ ok: boolean; derrubadas: number }>(
      "POST",
      "/rede/tela/desconectar",
      typeof alvo === "string" ? { sessao_id: alvo } : (alvo ?? {}),
    ),
  redeTelaPilulaBounds: (bounds: ReqPilulaBoundsTela) =>
    reqRedeMutante<RespostaPilulaBoundsTela>("POST", "/rede/tela/pilula_bounds", bounds),
  redeTelaAbrir: (req: ReqAbrirTela) => reqRedeMutante<RespostaAbrirTela>("POST", "/rede/tela/abrir", req),
};

export type Layout = "tabela" | "lista" | "kanban" | "linha";
export type Periodo = "hoje" | "ontem" | "semana" | "7d" | "30d" | "mes";

export interface FiltroVisao {
  tipos?: number[];
  sem_tipo?: boolean;
  /** id da propriedade → valores aceitos */
  props?: Record<string, string[]>;
  texto?: string;
  /** antigo (até a 0.1.3: "mostrar o histórico"); não é mais lido */
  historico?: boolean;
  /** esconder os itens com status de histórico (feitos, descartados…). Desligado por padrão: a visão mostra tudo. */
  esconder_historico?: boolean;
  periodo?: Periodo | null;
  /** id da propriedade de data → janela relativa a hoje */
  datas?: Record<string, FiltroData>;
  /** relações "livres": tudo o que está ligado nelas já foi concluído, ou não há nada (ex.: Bloqueado por → pode andar) */
  livres?: number[];
  /** visão feita de uma consulta: só os documentos que o SQL devolve (coluna codigo) */
  sql?: string;
  /** só os favoritos (a estrela) */
  favoritos?: boolean;
  /** só os atualizados nos últimos N dias */
  recentes_dias?: number;
  /** só os abertos: sem status de histórico (feito, descartado...) */
  abertos?: boolean;
}

/** Uma seção da visão: um bloco com o seu recorte (sobre os documentos da visão), um embaixo do outro. */
export interface SecaoVisao {
  titulo: string;
  favoritos?: boolean;
  recentes_dias?: number;
  abertos?: boolean;
  /** o filtro da seção, por cima do da visão */
  filtro?: FiltroSecao;
  /** quantos mostra antes do "ver mais" (padrão 10; 0 = todos) */
  limite?: number;
}

/** O que uma seção filtra: só o que dá para conferir no documento já carregado (o resto é do filtro da visão). */
export type FiltroSecao = Pick<FiltroVisao, "tipos" | "sem_tipo" | "props" | "datas">;

export type Sentido = "aponta" | "apontado";

export interface FiltroData {
  /** "preenchido" e "sem" valem para qualquer propriedade (relação, texto...) */
  modo: "vencidos" | "hoje" | "proximos" | "semana" | "sem" | "preenchido";
  /** para "proximos" */
  dias?: number;
  /** para "proximos": inclui os vencidos também */
  com_vencidos?: boolean;
}

export interface Visao {
  id: number;
  nome: string;
  /** grupo no menu lateral */
  grupo?: string | null;
  /** Todos os itens: não sai nem filtra */
  fixa?: boolean;
  icone: string;
  ordem: number;
  layout: Layout;
  filtro: FiltroVisao;
  config: {
    agrupar_por?: number;
    /** colunas da tabela e da lista, na ordem escolhida */
    colunas?: number[];
    /** largura de cada coluna da tabela em px ("titulo", "tipo", "atualizado" ou o id da propriedade) */
    larguras?: Record<string, number>;
    /** ordem escolhida: id da propriedade, ou "titulo" / "tipo" / "atualizado" (colunas fixas da tabela) */
    ordenar?: { prop: number | "titulo" | "tipo" | "atualizado"; asc: boolean };
    /** árvore na barra lateral: a propriedade de relação que leva ao nível de baixo */
    arvore?: { prop: number; sentido: Sentido; so_raizes?: boolean } | null;
    /** seções, uma embaixo da outra (tabela e lista); sem elas, a visão é uma lista só */
    secoes?: SecaoVisao[];
  };
}

export interface Evento {
  id: number;
  texto: string;
  autor: string;
  criado_em: string;
  item_id: number;
  codigo: string;
  titulo: string;
  tipo_id: number | null;
}

function isoLocal(d: Date) {
  const z = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${z(d.getMonth() + 1)}-${z(d.getDate())}`;
}

/** Janela relativa → "AAAA-MM-DD..AAAA-MM-DD" (pontas podem ficar vazias) ou "vazio". */
export function intervaloData(fd: FiltroData): string {
  const hoje = new Date();
  const mais = (n: number) => { const d = new Date(hoje); d.setDate(d.getDate() + n); return isoLocal(d); };
  switch (fd.modo) {
    case "sem": return "vazio";
    case "preenchido": return "..";
    case "vencidos": return `..${mais(-1)}`;
    case "hoje": return `${mais(0)}..${mais(0)}`;
    case "semana": { const seg = -((hoje.getDay() + 6) % 7); return `${mais(seg)}..${mais(seg + 6)}`; }
    case "proximos": return `${fd.com_vencidos ? "" : mais(0)}..${mais(fd.dias ?? 7)}`;
  }
}

function aplicarParamFormulas(p: URLSearchParams, formulas?: number[]) {
  if (formulas === undefined) return;
  if (formulas.length === 0) {
    p.set("formulas", "nenhuma");
  } else {
    p.set("formulas", [...new Set(formulas)].sort((a, b) => a - b).join(","));
  }
}

function queryFiltro(f: FiltroVisao, periodo: { de: string; ate: string } | null, q?: string, formulas?: number[]) {
  const p = new URLSearchParams();
  if (f.tipos?.length) p.set("tipos", f.tipos.join(","));
  if (f.sem_tipo) p.set("sem_tipo", "1");
  if (f.favoritos) p.set("favoritos", "1");
  for (const [pid, vals] of Object.entries(f.props ?? {})) for (const v of vals) p.append(`p.${pid}`, v);
  if (f.livres?.length) p.set("livre", f.livres.join(","));
  if (f.sql) p.set("sql", f.sql);
  const texto = [f.texto, q].filter(Boolean).join(" ").trim();
  if (texto) p.set("q", texto);
  if (periodo) { p.set("de", periodo.de); p.set("ate", periodo.ate); }
  for (const [pid, fd] of Object.entries(f.datas ?? {})) p.set(`d.${pid}`, intervaloData(fd));
  aplicarParamFormulas(p, formulas);
  return p.toString();
}

export interface TemaArquivo {
  id: string;
  nome: string;
  base?: "claro" | "escuro";
  cores?: Record<string, string>;
  etiquetas?: Record<string, string>;
  arquivo: string;
  erro?: string;
}

export interface Agente {
  id: string;
  nome: string;
  situacao: "instalado" | "desatualizado" | "disponivel" | "ausente" | "manual";
  detectado: boolean;
  arquivos: string[];
  trecho: string;
  nota: string;
  confirmado: boolean;
  automatico: boolean;
  via_cli: boolean;
  erro: string | null;
}

/** Agente de linha de comando (mesmo id da integração) e como ele é usado. */
export interface AgenteCli {
  id: string;
  nome: string;
  executavel: string | null;
  detectado: boolean;
  /** tem o MCP do atelier instalado */
  mcp: boolean;
  exec_padrao: string;
  exec: string;
  terminal: boolean;
  executor: boolean;
  prompt: boolean;
  /** recebe os comandos do app (botão e atalho na barra de título) */
  comando: boolean;
  /** modelos sugeridos (o primeiro é o barato e rápido) */
  modelos?: string[];
  escolhe_modelo?: boolean;
}

export interface UsoAgente {
  terminal?: boolean;
  executor?: boolean;
  prompt?: boolean;
  comando?: boolean;
  exec?: string | null;
}

export interface Integracoes {
  servidor: string;
  servidor_existe: boolean;
  agentes: Agente[];
}

export interface HookAgente {
  id: string;
  nome: string;
  instalado: boolean;
  desatualizado: boolean;
  motivo_desatualizado?: string;
  arquivo: string;
  eventos: string;
  aviso?: string;
}

export interface Workspace {
  nome: string;
  caminho: string;
}

export interface Workspaces {
  ativa: Workspace | null;
  workspaces: Workspace[];
  /** pasta padrão onde nascem workspaces novos (~/atelier/workspaces) */
  sugestao: string;
  pasta_atelier: string;
  separador: string;
}

export interface Preferencias {
  /** "claro" | "escuro" | "nord" ou o id de um tema em arquivo */
  tema: string;
  idioma: string;
  /** tamanho da letra em % */
  zoom: number;
  /** o painel com que nasce a bancada nova: o modelo em JSON (src/painelPadrao.ts); "" = sem padrão */
  painel_padrao: string;
  /** o agente com que nasce a conversa nova (o id de `AGENTES` em conversa/agentes.tsx) */
  conversa_agente: string;
  backup: { ativo: boolean; intervalo_horas: number; manter: number };
  captura: { ativo: boolean; atalho: string; bandeja: boolean };
  /** janela e sistema (Configurações → Geral); fechar para a bandeja é captura.bandeja */
  janela: { minimizar_bandeja: boolean; iniciar_com_sistema: boolean; iniciar_escondido: boolean };
  lixeira: { ativo: boolean; dias: number };
  /** editor de arquivos: auto-salvar como no VS Code */
  editor: { auto_salvar: "desligado" | "atraso" | "foco"; atraso_ms: number };
  /** atalhos mudados: id → combinação ("Ctrl+Alt+R"); vazio = padrão */
  atalhos: Record<string, string>;
  /** cores dos gráficos: para separar categorias e para a escala contínua; "" = o padrão do atelier */
  graficos: { categorias: string; escala: string };
  /** ao abrir, procura versão nova no GitHub e avisa */
  atualizacao: { avisar: boolean };
  /** a coleta de desempenho, só neste computador (Configurações → Desempenho) */
  telemetria: { ativa: boolean; dias: number; max_mb: number };
  /** de onde o modo Orquestrar escolhe os modelos; `liberados` ausente = os marcados de fábrica */
  orquestrador: { escolhe: string; ligado: boolean; liberados?: string[]; vetados: string[]; diretivas: Record<string, string>; juntas?: number; juntas_global?: number; guarda_comandos?: boolean; paralelizacao?: string };
  /** Code Mode no MCP `atelier` (`api_doc` + `executar` em vez das 41 ferramentas); ausente = ligado. Vale em sessões novas */
  mcp_code_mode?: boolean;
  /** por id da integração: Terminal, Executor e Prompt (tudo desligado até ligar) */
  agentes: Record<string, UsoAgente>;
  /** Warp (Configurações → Warp): nasce sempre desligada */
  rede?: ConfigRede;
}

// ---------- Warp (core/src/rede/api.rs e gerente.rs) ----------

export type EstadoRede = "desligada" | "ativa" | "pausada";
export type PapelDispositivo = "par" | "librarian" | "companion";
export type EstadoDispositivo = "ativo" | "revogado" | "aposentado" | "suspenso";
export type EstadoWorker = "desligado" | "disponivel" | "drenando" | "pausado";
export type EscolhaConflitoWorkspace = "pasta_separada" | "arquivar_local";

export interface ConfigRede {
  estado: EstadoRede;
  porta: number;
  interfaces: string[];
  descoberta_lan: boolean;
  controle_remoto_bloqueado: boolean;
  enderecos_pares?: Record<string, string[]>;
}

export type CodigoDiagnosticoPar =
  | "sem_resposta"
  | "porta_recusada"
  | "recusado_pelo_par"
  | "chave_rede_divergente"
  | "dispositivo_revogado"
  | "vigencia_invalida"
  | "conflito_log"
  | "versao_incompativel"
  | "erro_transporte";

/** Último erro real de conexão com um par (`ultimo_erro`): fim do "Online · 0 pares" silencioso. */
export interface DiagnosticoParUi {
  codigo: CodigoDiagnosticoPar | string;
  texto: string;
  /** Unix (segundos) da última ocorrência. */
  em: number;
  tentativas: number;
  direcao: "saida" | "entrada" | string;
  /** `"atencao"` acende o aviso; `"info"` é só o motivo (ex.: o outro PC está desligado). */
  gravidade: "info" | "atencao" | string;
}

/** Recusa de entrada de quem não se identificou: só o IP de origem (máx. 16, expira em 10 min). */
export interface DiagnosticoEntradaUi {
  origem: string;
  codigo: CodigoDiagnosticoPar | string;
  texto: string;
  em: number;
  tentativas: number;
}

/** Resposta de `POST /api/rede/sair`. */
export interface ResultadoSairRede {
  ok: boolean;
  estado: "desligada";
  /** Caminho da cópia automática do catálogo (nunca apagada na hora). */
  backup: string | null;
  avisos: string[];
}

export interface DispositivoRedeUi {
  device_id: string;
  device_pub: number[];
  x25519_pub: number[];
  nome: string;
  papel: PapelDispositivo;
  capacidades: string[];
  status: EstadoDispositivo;
  delegado_por?: string | null;
  enderecos: string[];
  visto_em?: string | null;
  os: string;
  agentes_disponiveis: string[];
  aceita_worker: boolean;
  max_slots: number;
  estado_worker: EstadoWorker;
  device_pub_hex: string;
  vigencia_emitido_em: number | null;
  vigencia_expira_em: number | null;
  vigencia_valida: boolean;
  online: boolean;
  rota: string | null;
  /** `bancada_id` (UUID) liberados a um Companion ativo; ausente/vazio nos demais. */
  bancadas_autorizadas?: string[];
  /** Só Companion ativo: restrito a somente leitura neste PC (não envia texto nem aprova permissões). */
  somente_leitura?: boolean;
  /** Último erro real ao conectar neste par (ausente quando conectado ou sem falha registrada). */
  ultimo_erro?: DiagnosticoParUi | null;
}

export interface PendenteAprovacaoUi {
  sessao_id: string;
  /** `"ingresso_direto"`: o celular bateu na porta por Nome/IP e espera o "Aceitar" deste PC. */
  metodo: "pake" | "qr" | "ingresso_direto" | string;
  sas: string | null;
  candidato_nome: string;
  candidato_os: string;
  papel: PapelDispositivo;
  /** IP de origem do pedido (só no ingresso direto). */
  origem_ip?: string | null;
}

export interface SasClientePendenteUi {
  sessao_id: string;
  sas: string;
  papel: PapelDispositivo;
}

export interface PareamentoEstadoUi {
  ativa: boolean;
  expira_em: number | null;
  tentativas_restantes: number;
  papel_autorizado: PapelDispositivo | null;
  pendente_aprovacao: PendenteAprovacaoUi | null;
  sas_cliente_pendente: SasClientePendenteUi | null;
}

export interface ConflitoWorkspaceUi {
  bancada_id: string;
  nome_rede: string;
  nome_local: string;
  caminho_local: string;
  tem_cofre: boolean;
}

export interface ConversaMetaBastao {
  uuid?: string;
  mandatario_device_id?: string;
  mandatario_geracao?: number;
  mandatario_turno_ativo?: string;
  mandatario_turno_id?: string | null;
  ultimo_os?: string;
  aposentada_em?: string | null;
  aposentada_zip?: string | null;
}

export interface ConversaResumo extends ConversaMetaBastao {
  id: number;
  item_id: number | null;
  pai_id?: number | null;
  titulo: string;
  agente: string;
  modelo?: string | null;
  cwd: string | null;
  pasta?: string | null;
  yolo: boolean;
  arquivada: boolean;
  criado_em?: string;
  atualizado_em?: string;
  atualizada_em?: string;
  estado?: Record<string, unknown> | null;
  mensagens?: number;
  trabalhando?: boolean;
  pendencias?: number;
  documento?: { id: number | null; codigo: string | null; titulo: string | null };
  aposentada_em?: string | null;
  aposentada_zip?: string | null;
}

export interface ArquivosBaixandoUi {
  qtd: number;
  bytes: number;
}

export interface PreChecagemAssumirUi {
  pronto: boolean;
  motivo_bloqueio: string | null;
  cli_ok: boolean;
  mcps_faltando: string[];
  precisa_mapear_cwd: boolean;
  cwd_origem: string | null;
  cwd_resolvido: string | null;
  avisos_cross_os: string[];
  p1_em_dia: boolean;
  mandatario_device_id: string;
  mandatario_nome: string | null;
  mandatario_online: boolean;
  mandatario_geracao: number;
  ultimo_os: string;
  os_atual: string;
  arquivos_baixando: ArquivosBaixandoUi;
}

export interface ResultadoAssumir {
  modo: "online" | "offline" | "local" | string;
  nova_geracao: number;
  avisos_cross_os: string[];
  cwd_local: string | null;
  aviso?: string | null;
}

export type AcaoConversaRemota =
  | { acao: "responder"; evento: number; valor: unknown }
  | { acao: "parar" }
  | { acao: "tirar_da_fila"; id: number }
  | { acao: "enviar"; texto: string; anexos_uuids?: string[]; referencias?: unknown[] }
  | { acao: "permissao"; evento: number; opcao: string; sha256_comando: string; expira_em: number }
  | { acao: "trocar"; agente: string };

export interface ConversaCmdResp {
  request_uuid: string;
  ok: boolean;
  erro?: string | null;
  codigo?: string | null;
  duplicata: boolean;
}

export interface HandoffTelaInfo {
  bancada_id: string;
  item_uuid?: string | null;
  conversa_uuid?: string | null;
  device_id: string;
  device_nome: string;
  atualizado_em: string;
}

export interface HandoffResolvidoUi {
  bancada_caminho: string;
  bancada_nome: string;
  item_id: number | null;
  conversa_id: number | null;
}

export interface WorkspaceRedeUi {
  bancada_id: string;
  nome: string;
  na_rede: boolean;
  presente_local: boolean;
  caminho_local: string | null;
  sincronizando: boolean;
  tem_conflito: boolean;
  oculta_local: boolean;
  outros_pares_ativos: number;
  outros_pares_com_bancada: number;
  em_dispositivos: string[];
}

export interface EstadoRedeUi {
  estado: EstadoRede;
  chaveiro_ok: boolean;
  chaveiro_erro: string | null;
  dono_id: string | null;
  nick: string | null;
  tag: string | null;
  device_id: string | null;
  device_nome: string | null;
  os: string;
  porta: number;
  interfaces: string[];
  descoberta_lan: boolean;
  controle_remoto_bloqueado: boolean;
  sinal_atencao: boolean;
  motivo_atencao: string | null;
  dispositivos: DispositivoRedeUi[];
  pareamento: PareamentoEstadoUi;
  pendencias_sync: number;
  conflitos_bancada: ConflitoWorkspaceUi[];
  p1_em_dia: boolean;
  conflitos_texto: number;
  conflitos_arquivo: number;
  p0_pendentes: number;
  p2_pendentes: number;
  bytes_pendentes_p0: number;
  bytes_pendentes_p2: number;
  taxa_down_bps: number;
  taxa_up_bps: number;
  transferencias_ativas: TransferenciaAtivaUi[];
  bancadas_rede: WorkspaceRedeUi[];
  /** `false` quando a rede está "ativa" na config mas listeners/descoberta ainda não subiram. */
  runtime_ativo?: boolean;
  erro_runtime?: string | null;
  ultimo_handoff?: HandoffTelaInfo | null;
  /** Recusas de entrada de quem não se identificou (só IP; máx. 16, TTL 10 min). */
  falhas_entrada_recentes?: DiagnosticoEntradaUi[];
}

export type RotaInterfaceRede = "lan" | "tailscale" | "cgnat";

export interface InterfaceRedeUi {
  nome: string;
  ip: string;
  rota: RotaInterfaceRede;
  padrao_selecionada: boolean;
}

export type InterfaceRede = InterfaceRedeUi;

export interface AtualizarConfigRedeReq {
  porta?: number;
  interfaces?: string[];
  descoberta_lan?: boolean;
  controle_remoto_bloqueado?: boolean;
}

export interface ReqCriarRede {
  nick: string;
  interfaces?: string[];
  porta?: number;
  bancadas_iniciais?: string[];
}

export interface ResultadoCriarRede {
  codigo_recuperacao: string;
  dono_id: string;
  nick: string;
  tag: string;
  device_id: string;
  porta: number;
  interfaces: string[];
  aviso: string | null;
}

export interface ReqIniciarPareamento {
  papel_autorizado?: PapelDispositivo;
  bancadas_autorizadas?: string[];
}

export interface ResultadoIniciarPareamento {
  codigo_curto: string;
  qr_payload: string;
  qr_svg: string;
  fingerprint_sha256: string;
  enderecos: string[];
  expira_em: number;
  tentativas_restantes: number;
  papel_autorizado: PapelDispositivo;
  bancadas_autorizadas: string[];
}

export interface ResultadoConfirmarSas {
  sessao_id: string;
  aceito: boolean;
  lado: string;
}

export interface ReqEntrarRede {
  qr_payload?: string;
  endereco?: string;
  codigo_curto?: string;
  papel?: PapelDispositivo;
  nome_dispositivo?: string;
  interfaces?: string[];
  porta?: number;
  modo_seletivo?: boolean;
}

export type ResultadoEntrarRede =
  | { status: "aguardando_sas"; sessao_id: string; sas: string; papel: PapelDispositivo }
  | { status: "concluido"; dono_id: string; nick: string; tag: string; device_id: string; conflitos_bancada: ConflitoWorkspaceUi[]; aviso?: string | null };

export interface ResultadoResolverConflito {
  bancada_id: string;
  escolha: EscolhaConflitoWorkspace | string;
  nome_bancada: string;
  caminho_rede: string;
  caminho_arquivado: string | null;
}

export interface SegredosParaTrocarUi {
  /** nome do workspace (campo do fio `bancada`, congelado da v0.7.5) */
  bancada: string;
  bancada_id: string | null;
  nomes: string[];
}

export interface ResultadoRevogarDispositivo {
  device_id: string;
  device_pub_hex: string;
  revogados_em_cascata: string[];
  novas_versoes: Record<string, number>;
  segredos_para_trocar: SegredosParaTrocarUi[];
}

export interface EventoRedeTela {
  acao: "rede";
  evento: string;
  estado?: EstadoRede;
  dono_id?: string;
  nick?: string;
  tag?: string;
  device_id?: string;
  device_pub_hex?: string;
  nome?: string;
  os?: string;
  papel?: PapelDispositivo;
  rota?: string;
  lado?: string;
  metodo?: "pake" | "qr" | "ingresso_direto" | string;
  /** IP de origem do pedido (só `pareamento_sas`/`pareamento_erro` do ingresso direto). */
  origem_ip?: string;
  sessao_id?: string;
  sas?: string | null;
  candidato_nome?: string | null;
  candidato_os?: string | null;
  expira_em?: number;
  tentativas_restantes?: number;
  erro?: string;
  motivo?: string;
  bancada_id?: string;
  escolha?: string;
  conflitos_bancada?: ConflitoWorkspaceUi[];
  revogados_em_cascata?: string[];
  controle_remoto_bloqueado?: boolean;
  p1_em_dia?: boolean;
  conflitos_salvos?: number;
  aplicadas?: number;
  item_uuid?: string | null;
  conversa_uuid?: string | null;
  device_nome?: string;
  atualizado_em?: string;
  mandatario_geracao?: number;
  dados?: Record<string, unknown>;
  emitido_em?: number;
  arquivo_uuid?: string;
  caminho_relativo?: string;
  caminho_backup?: string | null;
  bytes_baixados?: number;
  tamanho_bytes?: number;
  progresso_pct?: number;
  direcao?: "down" | "up";
  peer_nome?: string;
  peer_device_id?: string;
  modo?: ModoTela;
}

// ---------- Portal Remoto de Tela (#150) ----------

export type ModoTela = "somente_ver" | "controlar";

export interface InfoMonitorTela {
  id: string;
  nome: string;
  x: number;
  y: number;
  largura: number;
  altura: number;
  primario: boolean;
}

export interface ConfigTelaRemota {
  habilitada: boolean;
  permitir_controle: boolean;
  companions_permitidos: string[];
}

export interface CompanionTelaUi {
  device_id: string;
  nome: string;
  /** Fingerprint curto (SHA-256) da chave P-256 fixada; `null` = ainda sem chave (só `Somente ver`). */
  chave_p256_fingerprint: string | null;
  /** Arquivo de chaves fixadas ilegível/corrompido (fail-closed até resolver). */
  erro_chave: string | null;
}

export interface EstadoPortalTelaUi extends ConfigTelaRemota {
  /** `null` = arquivo íntegro (ou ausente). `"selo_invalido" | "chaveiro_indisponivel" | "arquivo_corrompido"` = caiu fechado por segurança. */
  aviso: string | null;
  controle_remoto_bloqueado: boolean;
  /** Companions ativos da rede e o fingerprint da chave P-256 fixada de cada um. */
  companions?: CompanionTelaUi[];
}

export interface InfoSessaoTela {
  sessao_id: string;
  peer_nome: string;
  peer_device_id: string;
  papel: PapelDispositivo | string;
  modo: ModoTela;
  monitor_ativo: string;
  iniciada_em: string;
  entradas_descartadas: number;
  entradas_bloqueadas_pilula: number;
}

export interface RespostaSessoesTela {
  sessoes: InfoSessaoTela[];
  clientes: string[];
}

export type ReqPilulaBoundsTela =
  | { limpar: true }
  | { limpar?: false; x0: number; y0: number; x1: number; y1: number; monitor_id?: string | null };

export interface RespostaPilulaBoundsTela {
  ok: boolean;
  area: {
    x0: number;
    y0: number;
    x1: number;
    y1: number;
    monitor_id: string | null;
  } | null;
}

export interface ReqAbrirTela {
  device_id: string;
  monitor_id?: string | null;
  largura_max?: number | null;
  fps_max?: number | null;
  endereco?: string | null;
}

export interface RespostaAbrirTela {
  /** Id local da ponte: vai na URL do WebSocket e no `desconectar`. */
  ponte_id: string;
  /** Id da sessão no hospedeiro (informativo). */
  sessao_id: string;
  ws_token: string;
  largura: number;
  altura: number;
  monitores: InfoMonitorTela[];
  monitor_ativo: string;
  modo: ModoTela;
  peer_device_id: string;
  peer_nome: string;
}

export type ComandoWsTela =
  | { tipo: "ack"; geracao: number }
  | { tipo: "elevar" }
  | { tipo: "rebaixar" }
  | { tipo: "trocar_monitor"; monitor_id: string }
  | { tipo: "mouse_move"; x: number; y: number }
  | { tipo: "mouse_botao"; botao: number; pressionado: boolean; x: number; y: number }
  | { tipo: "roda"; dx: number; dy: number }
  | { tipo: "tecla"; codigo: string; pressionado: boolean; mods?: number }
  | { tipo: "colar"; texto: string }
  | { tipo: "fechar" };

export type EventoWsTela =
  | { tipo: "estado"; modo: ModoTela; motivo: string | null; monitor_ativo: string }
  | { tipo: "erro"; codigo: string; mensagem: string }
  | { tipo: "encerrada"; motivo: string };

// ---------- ajudantes do esquema ----------

export function propsDoTipo(e: Esquema, tipo: Tipo | undefined): Propriedade[] {
  if (!tipo) return [];
  return tipo.propriedades
    .map((tp) => e.propriedades.find((p) => p.id === tp.propriedade_id))
    .filter((p): p is Propriedade => !!p);
}

/** Opções efetivas: as do tipo (status, por ex.) ou as da propriedade. */
export function opcoesDe(e: Esquema, prop: Propriedade, tipoId: number | null | undefined): Opcao[] {
  const tp = e.tipos.find((t) => t.id === tipoId)?.propriedades.find((x) => x.propriedade_id === prop.id);
  return tp?.opcoes ?? prop.opcoes ?? [];
}

/** Grava uma opção nova onde as opções daquela propriedade moram (no tipo ou na propriedade). */
export async function acrescentarOpcao(e: Esquema, prop: Propriedade, tipoId: number | null | undefined, nova: Opcao) {
  const tp = e.tipos.find((t) => t.id === tipoId)?.propriedades.find((x) => x.propriedade_id === prop.id);
  if (tp?.opcoes || (prop.especie === "status" && tipoId != null)) {
    await api.porPropNoTipo(tipoId!, prop.id, { opcoes: [...(tp?.opcoes ?? []), nova] });
  } else {
    await api.atualizarProp(prop.id, { opcoes: [...(prop.opcoes ?? []), nova] });
  }
}

export function corAleatoria(): Cor {
  return CORES[1 + Math.floor(Math.random() * (CORES.length - 1))];
}

/** Um segredo do cofre do workspace, sem o valor. */
export interface Segredo {
  id: number;
  uuid: string;
  nome: string;
  descricao: string;
  chave: string;
  /** código do documento que gerou o segredo */
  documento: string | null;
  criado_em: string;
  atualizado_em: string;
}

export interface AnaliseAposentar {
  pasta: string | null;
  existe?: boolean;
  aposentada?: boolean;
  zip?: string;
  bytes?: number;
  arquivos?: number;
  grandes?: { caminho: string; bytes: number }[];
  limite?: number;
}

export interface ResultadoAposentar {
  aposentada: boolean;
  motivo?: string;
  zip?: string;
  arquivos?: number;
  bytes?: number;
  bytes_zip?: number;
  lixeira?: number;
  bytes_lixeira?: number;
  aviso?: string | null;
}

export interface ResultadoAposentarConversa {
  aposentada: boolean;
  conversa_id: number;
  conversa_uuid: string;
  zip: string;
  aposentada_em: string;
  total_eventos: number;
  arquivos: number;
  filhas: number;
  bytes_banco: number;
  bytes_pasta: number;
  bytes_zip: number;
  lixeira: number;
  bytes_lixeira: number;
  saidas_ferramentas_incluidas: boolean;
  aviso?: string | null;
}

export interface ResultadoRestaurarConversa {
  restaurada: boolean;
  conversa_id: number;
  conversa_uuid: string;
  total_eventos: number;
  arquivos: number;
  filhas: number;
  aviso?: string | null;
}

/** Estamos rodando dentro do aplicativo desktop (Tauri) ou num navegador comum? */
export function ehApp(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Abre um endereço no navegador do sistema: pelo núcleo (no AppImage do Linux o plugin do Tauri não abria nada); o
 *  que o núcleo não abre (outro esquema) vai pelo plugin, e no navegador de teste numa aba nova. */
export function abrirNoNavegador(url: string) {
  api.abrirUrl(url)
    .catch(() => import("@tauri-apps/plugin-opener").then((o) => o.openUrl(url)))
    .catch(() => window.open(url, "_blank"));
}

/** Abre um site externo numa janela nativa isolada controlada pelo atelier (apenas no app Tauri).
 *  Devolve `true` se abriu no app, `false` quando fora do Tauri (modo navegador). */
export async function abrirSiteEmJanela(url: string, titulo?: string): Promise<boolean> {
  if (!ehApp()) return false;
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("abrir_janela_site", { url, titulo: titulo ?? null });
  return true;
}

/** Os servidores MCP de cada agente e o login neles (core/src/mcp_agentes). O atelier não vê token nenhum. */
export interface AgenteMcp {
  id: string;
  nome: string;
  /** o atelier sabe listar os MCP dele */
  lista: boolean;
}

export interface ServidorMcp {
  nome: string;
  dominio?: string | null;
  estado: "conectado" | "precisa" | "venceu" | "falhou" | "sem_login" | "desligado" | "nao_sei";
  detalhe?: string | null;
  desde?: string | null;
  entrar?: "app" | "terminal" | null;
}

export interface EntradaMcp {
  estado: "abrindo" | "esperando" | "conferindo" | "conectado" | "terminou" | "falhou" | "venceu" | "cancelado";
  url?: string | null;
  erro?: string | null;
}

export const apiMcp = {
  agentes: () => req<AgenteMcp[]>("GET", "/mcp-agentes"),
  servidores: (agente: string) => req<{ servidores: ServidorMcp[] | null }>("GET", `/mcp-agentes/${agente}`),
  entrar: (agente: string, nome: string) => req<{ id: number }>("POST", `/mcp-agentes/${agente}/entrar`, { nome }),
  entrada: (id: number) => req<EntradaMcp>("GET", `/mcp-agentes/entradas/${id}`),
  cancelar: (id: number) => req<unknown>("DELETE", `/mcp-agentes/entradas/${id}`),
};
