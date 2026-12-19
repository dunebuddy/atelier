// Camada de dados da tela de desempenho: tipos alinhados ao núcleo, consultas com janelas arbitrárias,
// leitura em tempo real (/api/sistema), formatação humana e análise de regressões, deriva e assinaturas.

import { BASE } from "../../api";

export interface Numeros {
  contagem: number;
  mediana: number;
  p95: number;
}

export interface Etapa extends Numeros {
  etapa: string;
  pior: number;
  antes: Numeros | null;
  mudou: number | null;
}

export interface PontoDeRecurso {
  t: number;
  memoria?: number;
  memoria_pico?: number;
  memoria_total?: number;
  memoria_total_pico?: number;
  cpu?: number;
  cpu_pico?: number;
  cpu_total?: number;
  cpu_total_pico?: number;
}

export interface Geral {
  de: number;
  ate: number;
  etapas: Etapa[];
  comparado_com: { versao?: string; de?: number; ate?: number } | null;
  versoes: string[];
  maquinas: string[];
  esta_maquina?: string;
  recursos: PontoDeRecurso[];
  ativa: boolean;
  retencao_dias: number;
  max_mb: number;
  pasta: string;
  bytes: number;
  dias_gravados: number;
  perdidos: number;
}

export interface Caso {
  quando: number;
  etapa: string;
  duracao_ms: number;
  detalhe: string | null;
  versao: string;
  maquina: string;
}

export interface PontoDeSerie extends Numeros {
  t: number;
}

export interface Serie {
  serie: PontoDeSerie[];
  piores: Caso[];
}

export interface Volta {
  junto: Caso[];
  recursos: {
    memoria?: number;
    memoria_total?: number;
    cpu?: number;
    cpu_total?: number;
  };
}

export interface MedidaSistema {
  ram_maquina: number;
  ram_livre?: number;
  ram: number;
  cpu: number;
  nucleo: number;
  interface: number;
  sessoes: Record<string, { ram: number; cpu: number }>;
  erro?: string;
}

export type PeriodoPreset = "1h" | "hoje" | "24h" | "7d" | "30d";
export type Grao = "hora" | "dia" | "semana";

export interface FiltroConsulta {
  dias?: number;
  de?: number;
  ate?: number;
  versao: string;
  maquina: string;
}

export const PRESETS_PERIODO: { id: PeriodoPreset; rotulo: string; aoVivoAuto: boolean }[] = [
  { id: "1h", rotulo: "1 hora", aoVivoAuto: true },
  { id: "hoje", rotulo: "Hoje", aoVivoAuto: true },
  { id: "24h", rotulo: "24 horas", aoVivoAuto: false },
  { id: "7d", rotulo: "7 dias", aoVivoAuto: false },
  { id: "30d", rotulo: "30 dias", aoVivoAuto: false },
];

/** Passo aproximado de baldes de recursos que o núcleo gera (`max((ate - de) / 240, 30s)`). */
export function passoRecursos(de: number, ate: number): number {
  return Math.max(30_000, Math.floor((ate - de) / 240));
}

/** Calcula `[de, ate]` ancorado num múltiplo limpo do passo para evitar a grade "dançando" entre atualizações. */
export function calcularJanela(preset: PeriodoPreset, agora = Date.now()): { de: number; ate: number } {
  const HORA = 3_600_000;
  const DIA = 86_400_000;

  if (preset === "1h") {
    const passo = 30_000;
    const ate = Math.ceil(agora / passo) * passo;
    return { de: ate - HORA, ate };
  }
  if (preset === "hoje") {
    const inicio = new Date(agora);
    inicio.setHours(0, 0, 0, 0);
    const passo = 60_000;
    const ate = Math.max(inicio.getTime() + 60_000, Math.ceil(agora / passo) * passo);
    return { de: inicio.getTime(), ate };
  }
  const duracao = preset === "24h" ? DIA : preset === "7d" ? 7 * DIA : 30 * DIA;
  const passo = Math.max(60_000, Math.floor(duracao / 240));
  const ate = Math.ceil(agora / passo) * passo;
  return { de: ate - duracao, ate };
}

async function ler<T>(caminho: string, q: Record<string, string>): Promise<T> {
  const r = await fetch(`${BASE}/telemetria${caminho}?${new URLSearchParams(q)}`);
  const d = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(d.erro ?? `erro ${r.status}`);
  return d as T;
}

function doFiltro(f: FiltroConsulta): Record<string, string> {
  const q: Record<string, string> = {};
  if (f.de != null && f.ate != null) {
    q.de = String(Math.round(f.de));
    q.ate = String(Math.round(f.ate));
  } else if (f.dias != null) {
    q.dias = String(f.dias);
  }
  if (f.versao) q.versao = f.versao;
  if (f.maquina) q.maquina = f.maquina;
  return q;
}

export const lerGeral = (f: FiltroConsulta) => ler<Geral>("", doFiltro(f));
export const lerEtapa = (f: FiltroConsulta, etapa: string, grao: Grao) =>
  ler<Serie>("/etapa", { ...doFiltro(f), etapa, grao });
export const lerVolta = (c: Caso) =>
  ler<Volta>("/caso", { quando: String(c.quando), duracao: String(c.duracao_ms) });

export async function lerSistema(): Promise<MedidaSistema | null> {
  const r = await fetch(`${BASE}/sistema`);
  const d = (await r.json().catch(() => null)) as MedidaSistema | null;
  if (!r.ok || !d || d.erro) return null;
  return d;
}

export type Grupo = "app" | "agente" | "nucleo";

export const NOMES: Record<string, string> = {
  "abrir.app": "Abrir o app até ficar pronto",
  "abrir.tela": "Carregar a tela",
  "abrir.documento": "Abrir um documento",
  "abrir.visao": "Abrir uma visão",
  "abrir.conversa": "Abrir uma conversa",
  "ditado.transcrever": "Ditado: transcrever ao terminar",
  "agente.abrir": "Ligar o agente",
  "agente.primeira_resposta": "Primeiro sinal do agente",
  "agente.turno": "Resposta inteira do agente",
  "sqlite.lenta": "Consulta lenta no banco",
};

export const DESCRICOES_AGENTE: Record<string, string> = {
  "agente.abrir": "Tempo para iniciar o processo do agente e preparar a sessão.",
  "agente.primeira_resposta": "Do envio até o primeiro sinal do agente (pensamento, ferramenta ou texto).",
  "agente.turno": "Duração do turno completo — depende do modelo, ferramentas e tamanho da tarefa, não da versão do atelier.",
};

export const nomeDaEtapa = (e: string) =>
  NOMES[e] ?? (e.startsWith("api ") ? e.slice(4).replace("/api", "") : e);

export const grupoDaEtapa = (e: string): Grupo =>
  e.startsWith("api ") || e.startsWith("sqlite.") ? "nucleo" : e.startsWith("agente.") ? "agente" : "app";

/** Separa método HTTP e caminho de uma etapa `api GET /api/itens/{id}`. */
export function partesRota(e: string): { metodo: string; caminho: string } | null {
  if (!e.startsWith("api ")) return null;
  const resto = e.slice(4);
  const esp = resto.indexOf(" ");
  if (esp < 0) return { metodo: "", caminho: resto };
  return { metodo: resto.slice(0, esp), caminho: resto.slice(esp + 1).replace(/^\/api/, "") || "/" };
}

/** Chave estável de caso sem índice de array. */
export function chaveCaso(c: Caso): string {
  return `${c.quando}-${c.duracao_ms}-${c.etapa}-${c.detalhe ?? ""}`;
}

/** Mínimo de amostras de cada lado para sinalizar regressão/melhora real na interface. */
export const MIN_AMOSTRAS_REGRESSAO = 20;
/** Variação relativa mínima (20%) e absoluta mínima (5 ms) para evitar falsos alarmes. */
export const LIMIAR_VARIACAO = 0.2;
export const RUIDO_MS = 5;

export interface AnaliseRegressao {
  comparavel: boolean;
  amostraPequena: boolean;
  deltaMedianaMs: number | null;
  pctMediana: number | null;
  deltaP95Ms: number | null;
  pctP95: number | null;
  /** Regressão real: n >= 20 dos dois lados e aumento >= 20% (e >= 5 ms) na mediana OU no p95. */
  regressao: boolean;
  /** Melhora real: n >= 20 dos dois lados e queda >= 20% (e >= 5 ms) na mediana (sem piorar p95). */
  melhora: boolean;
  /** Impacto absoluto usado para ordenar alertas (prioriza impacto real em ms). */
  impactoMs: number;
  /** Metrica dominante que disparou a regressão. */
  motivo: "mediana" | "p95" | "ambos" | null;
}

export function analisarRegressao(e: Etapa): AnaliseRegressao {
  const a = e.antes;
  if (!a) {
    return {
      comparavel: false,
      amostraPequena: false,
      deltaMedianaMs: null,
      pctMediana: null,
      deltaP95Ms: null,
      pctP95: null,
      regressao: false,
      melhora: false,
      impactoMs: 0,
      motivo: null,
    };
  }

  const deltaMedianaMs = e.mediana - a.mediana;
  const pctMediana = a.mediana > 0 ? (Math.abs(deltaMedianaMs) < RUIDO_MS ? 0 : deltaMedianaMs / a.mediana) : null;
  const deltaP95Ms = e.p95 - a.p95;
  const pctP95 = a.p95 > 0 ? (Math.abs(deltaP95Ms) < RUIDO_MS ? 0 : deltaP95Ms / a.p95) : null;

  const temAmostras = e.contagem >= MIN_AMOSTRAS_REGRESSAO && a.contagem >= MIN_AMOSTRAS_REGRESSAO;
  const amostraPequena = !temAmostras && e.contagem > 0 && a.contagem > 0;

  if (!temAmostras) {
    return {
      comparavel: false,
      amostraPequena,
      deltaMedianaMs,
      pctMediana,
      deltaP95Ms,
      pctP95,
      regressao: false,
      melhora: false,
      impactoMs: 0,
      motivo: null,
    };
  }

  // `agente.turno` depende do modelo e da tarefa — nunca classificar como regressão do atelier
  if (e.etapa === "agente.turno") {
    return {
      comparavel: true,
      amostraPequena: false,
      deltaMedianaMs,
      pctMediana,
      deltaP95Ms,
      pctP95,
      regressao: false,
      melhora: false,
      impactoMs: 0,
      motivo: null,
    };
  }

  const piorMed = pctMediana != null && pctMediana >= LIMIAR_VARIACAO && deltaMedianaMs >= RUIDO_MS;
  const piorP95 = pctP95 != null && pctP95 >= LIMIAR_VARIACAO && deltaP95Ms >= RUIDO_MS;
  const regressao = piorMed || piorP95;

  const melhorMed = pctMediana != null && pctMediana <= -LIMIAR_VARIACAO && deltaMedianaMs <= -RUIDO_MS;
  const melhorP95 = pctP95 != null && pctP95 <= -LIMIAR_VARIACAO && deltaP95Ms <= -RUIDO_MS;
  const melhora = !regressao && (melhorMed || melhorP95);

  const motivo = piorMed && piorP95 ? "ambos" : piorMed ? "mediana" : piorP95 ? "p95" : null;
  const impactoMs = regressao
    ? Math.max(piorMed ? deltaMedianaMs : 0, piorP95 ? deltaP95Ms * 0.5 : 0)
    : 0;

  return {
    comparavel: true,
    amostraPequena: false,
    deltaMedianaMs,
    pctMediana,
    deltaP95Ms,
    pctP95,
    regressao,
    melhora,
    impactoMs,
    motivo,
  };
}

/** Pressão acumulada estimada em ms (`vezes × mediana`). */
export function pressaoAcumuladaMs(e: Etapa): number {
  return e.contagem * e.mediana;
}

/** Limiares perceptuais para ações de Interface (nunca usar em Agentes!). */
export interface ReguaPercepcao {
  instantaneo: number;
  fluido: number;
  perceptivel: number;
  tetoEscala: number;
}

export function limiaresPercepcao(etapa: string): ReguaPercepcao {
  if (etapa === "abrir.app") {
    return { instantaneo: 500, fluido: 1200, perceptivel: 2000, tetoEscala: 4000 };
  }
  if (etapa === "ditado.transcrever") {
    return { instantaneo: 150, fluido: 350, perceptivel: 500, tetoEscala: 1500 };
  }
  return { instantaneo: 100, fluido: 300, perceptivel: 1000, tetoEscala: 2500 };
}

export type FaixaPercepcao = "instantaneo" | "fluido" | "perceptivel" | "lento";

export function classificarPercepcao(etapa: string, ms: number): FaixaPercepcao {
  const r = limiaresPercepcao(etapa);
  if (ms < r.instantaneo) return "instantaneo";
  if (ms < r.fluido) return "fluido";
  if (ms < r.perceptivel) return "perceptivel";
  return "lento";
}

export const ROTULO_FAIXA: Record<FaixaPercepcao, string> = {
  instantaneo: "Instantâneo",
  fluido: "Fluido",
  perceptivel: "Perceptível",
  lento: "Lento",
};

/** Posição [0..100] numa escala logarítmica suave para exibir a cápsula `mediana ●── p95 ┄ pior`. */
export function posNaRegua(ms: number, tetoEscala: number): number {
  const v = Math.max(0, ms);
  // log1p com compressão suave em 25 ms para equilibrar 5 ms, 100 ms, 300 ms e >1 s
  const num = Math.log1p(v / 25);
  const den = Math.log1p(tetoEscala / 25);
  return Math.max(0, Math.min(100, (num / den) * 100));
}

export interface ResultadoDeriva {
  status: "estavel" | "subindo" | "caindo" | "insuficiente";
  mbPorHora: number;
  deltaMb: number;
  horas: number;
}

/**
 * Calcula tendência (deriva / drift) da memória própria do atelier no segmento contínuo mais recente
 * sem buracos de reinício. Usa regressão linear simples (OLS) para não ser engolido por ruído de 1 amostra.
 */
export function calcularDeriva(recursos: PontoDeRecurso[], passo: number): ResultadoDeriva {
  const pts = recursos
    .filter((p): p is PontoDeRecurso & { memoria: number } => typeof p.memoria === "number" && Number.isFinite(p.memoria))
    .map((p) => ({ t: p.t, v: p.memoria }));

  if (pts.length < 4) {
    return { status: "insuficiente", mbPorHora: 0, deltaMb: 0, horas: 0 };
  }

  // separa em segmentos contínuos (quebra em lacunas > max(passo * 2.5, 10 min))
  const limiarBuraco = Math.max(passo * 2.5, 10 * 60_000);
  const segmentos: { t: number; v: number }[][] = [];
  let atual: { t: number; v: number }[] = [pts[0]];
  for (let i = 1; i < pts.length; i++) {
    if (pts[i].t - pts[i - 1].t > limiarBuraco) {
      segmentos.push(atual);
      atual = [pts[i]];
    } else {
      atual.push(pts[i]);
    }
  }
  segmentos.push(atual);

  // pega o segmento contínuo mais recente que tenha >= 4 pontos e >= 20 min
  const alvo = [...segmentos].reverse().find((s) => s.length >= 4 && s[s.length - 1].t - s[0].t >= 20 * 60_000);
  if (!alvo) {
    return { status: "insuficiente", mbPorHora: 0, deltaMb: 0, horas: 0 };
  }

  const t0 = alvo[0].t;
  const xs = alvo.map((p) => (p.t - t0) / 3_600_000); // horas
  const ys = alvo.map((p) => p.v);
  const k = xs.length;
  const mx = xs.reduce((a, b) => a + b, 0) / k;
  const my = ys.reduce((a, b) => a + b, 0) / k;
  let num = 0;
  let den = 0;
  for (let i = 0; i < k; i++) {
    const dx = xs[i] - mx;
    num += dx * (ys[i] - my);
    den += dx * dx;
  }
  if (den <= 0) {
    return { status: "insuficiente", mbPorHora: 0, deltaMb: 0, horas: 0 };
  }

  const mbPorHora = num / den;
  const horas = xs[k - 1] - xs[0];
  const deltaMb = mbPorHora * horas;

  // Só alerta subida real se crescer >= 8 MB/h E acumular >= 15 MB no segmento
  const status =
    mbPorHora >= 8 && deltaMb >= 15
      ? "subindo"
      : mbPorHora <= -8 && deltaMb <= -15
        ? "caindo"
        : "estavel";

  return { status, mbPorHora, deltaMb, horas };
}

export interface AssinaturaResumo {
  chave: string;
  rotulo: string;
  contagem: number;
  piorMs: number;
  medianaMs: number;
}

/** Formata `chave=valor` de detalhes conhecidos para leitura humana. */
export function formatarDetalhe(etapa: string, detalhe: string | null): string {
  if (!detalhe) return "";
  if (etapa === "sqlite.lenta") return detalhe;
  if (!detalhe.includes("=")) return detalhe;

  const mapa: Record<string, string> = {
    layout: "layout",
    itens: "itens",
    eventos: "eventos",
    motor: "motor",
    audio_s: "áudio",
    status: "HTTP",
    agente: "agente",
    partida: "partida",
  };
  return detalhe
    .split(" ")
    .filter(Boolean)
    .map((par) => {
      const idx = par.indexOf("=");
      if (idx < 0) return par;
      const k = par.slice(0, idx);
      const v = par.slice(idx + 1);
      if (k === "audio_s") return `áudio ${v} s`;
      if (k === "partida") return v === "fria" ? "partida fria" : v === "quente" ? "partida quente" : `partida ${v}`;
      if (k === "status") return `HTTP ${v}`;
      return `${mapa[k] ?? k}: ${v}`;
    })
    .join(" · ");
}

/** Agrupa os `piores[].detalhe` no cliente para expor padrões (SQL, agente/partida, layout, status). */
export function agruparAssinaturas(etapa: string, piores: Caso[]): AssinaturaResumo[] {
  const grupos = new Map<string, { rotulo: string; durs: number[] }>();
  for (const c of piores) {
    const raw = (c.detalhe ?? "").trim();
    if (!raw) continue;
    const chave = raw;
    const rotulo = etapa === "sqlite.lenta" ? raw : formatarDetalhe(etapa, raw);
    const g = grupos.get(chave);
    if (g) g.durs.push(c.duracao_ms);
    else grupos.set(chave, { rotulo, durs: [c.duracao_ms] });
  }

  const out: AssinaturaResumo[] = [];
  for (const [chave, g] of grupos) {
    g.durs.sort((a, b) => a - b);
    const mid = Math.floor(g.durs.length / 2);
    const medianaMs = g.durs.length % 2 === 1 ? g.durs[mid] : (g.durs[mid - 1] + g.durs[mid]) / 2;
    out.push({
      chave,
      rotulo: g.rotulo,
      contagem: g.durs.length,
      piorMs: g.durs[g.durs.length - 1],
      medianaMs,
    });
  }
  out.sort((a, b) => b.contagem - a.contagem || b.piorMs - a.piorMs);
  return out;
}

/** Núcleos lógicos disponíveis neste computador (para converter % de CPU em núcleos ocupados). */
export function nucleosMaquina(): number {
  return typeof navigator !== "undefined" && navigator.hardwareConcurrency > 0 ? navigator.hardwareConcurrency : 1;
}

/** Ordenação segura de números que podem ser `null` (nunca devolve `NaN`). */
export function compararOpcionalDesc(a: number | null | undefined, b: number | null | undefined): number {
  const va = a != null && Number.isFinite(a) ? a : null;
  const vb = b != null && Number.isFinite(b) ? b : null;
  if (va === null && vb === null) return 0;
  if (va === null) return 1;
  if (vb === null) return -1;
  return vb - va;
}

/** Descrição textual honesta de com o que o período atual está sendo comparado. */
export function textoComparacao(d: Geral, versaoFiltro: string): string {
  const c = d.comparado_com;
  if (!c) {
    return versaoFiltro ? "Sem versão anterior gravada para comparar" : "Sem período anterior gravado para comparar";
  }
  if (c.versao) {
    return `Comparando com todo o histórico guardado da versão ${c.versao}`;
  }
  if (c.de != null && c.ate != null) {
    const curto = c.ate - c.de <= 36 * 3_600_000;
    const fmt = curto ? "diaHora" : "dia";
    return `Comparado com período anterior (${quandoFoi(c.de, fmt)} a ${quandoFoi(c.ate, fmt)})`;
  }
  return "Comparado com período anterior";
}

// ---------- formatação ----------

const n = (v: number, casas: number) => v.toLocaleString("pt-BR", { maximumFractionDigits: casas });

export function tempo(ms: number): string {
  if (!Number.isFinite(ms)) return "—";
  const abs = Math.abs(ms);
  const sinal = ms < 0 ? "−" : "";
  if (abs < 10) return `${sinal}${n(abs, 1)} ms`;
  if (abs < 1000) return `${sinal}${n(abs, 0)} ms`;
  if (abs < 60_000) return `${sinal}${n(abs / 1000, abs < 10_000 ? 2 : 1)} s`;
  if (abs < 3_600_000) {
    const min = Math.floor(abs / 60_000);
    const seg = Math.round((abs % 60_000) / 1000);
    return seg === 60 ? `${sinal}${min + 1} min` : `${sinal}${min} min ${seg} s`;
  }
  const h = Math.floor(abs / 3_600_000);
  const min = Math.round((abs % 3_600_000) / 60_000);
  return `${sinal}${h} h ${min} min`;
}

export function deltaTempo(ms: number): string {
  if (!Number.isFinite(ms)) return "—";
  const sinal = ms > 0 ? "+" : ms < 0 ? "−" : "";
  return `${sinal}${tempo(Math.abs(ms))}`;
}

export function megas(v: number): string {
  if (!Number.isFinite(v)) return "—";
  return v >= 1024 ? `${n(v / 1024, 2)} GB` : `${n(v, 0)} MB`;
}

export function bytesParaMegas(b: number): string {
  return megas(b / 1_048_576);
}

export function porcento(v: number): string {
  if (!Number.isFinite(v)) return "—";
  return `${n(v, v < 10 ? 1 : 0)}%`;
}

export function cpuComNucleos(cpuPct: number, mostrarNucleos: boolean): string {
  if (!Number.isFinite(cpuPct)) return "—";
  if (!mostrarNucleos) return porcento(cpuPct);
  const nuc = (cpuPct * nucleosMaquina()) / 100;
  const nucStr = n(nuc, nuc < 2 ? 1 : 0);
  return `${nucStr} ${nuc >= 1.5 ? "núcleos" : "núcleo"} (${porcento(cpuPct)})`;
}

export const vezes = (v: number) => v.toLocaleString("pt-BR");

export function taxaPorHora(contagem: number, de: number, ate: number): string {
  const horas = Math.max(1 / 60, (ate - de) / 3_600_000);
  const taxa = contagem / horas;
  if (taxa >= 100) return `${n(taxa, 0)}/h`;
  if (taxa >= 10) return `${n(taxa, 1)}/h`;
  return `${n(taxa, 2)}/h`;
}

export function tamanhoBaldeTexto(passoMs: number): string {
  const s = Math.round(passoMs / 1000);
  if (s < 60) return `${s} s`;
  const min = Math.round(s / 60);
  if (min < 60) return `${min} min`;
  const h = min / 60;
  return `${n(h, h < 10 && min % 60 !== 0 ? 1 : 0)} h`;
}

/** Data curta e hora, para eixos, dicas e listas. */
export function quandoFoi(t: number, jeito: "hora" | "dia" | "diaHora" | "completo" = "completo"): string {
  const d = new Date(t);
  const dia = d.toLocaleDateString("pt-BR", { day: "2-digit", month: "2-digit" });
  const hora = d.toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
  if (jeito === "dia") return dia;
  if (jeito === "hora") return hora;
  if (jeito === "diaHora") return `${dia} ${hora}`;
  return `${dia} ${hora}:${String(d.getSeconds()).padStart(2, "0")}`;
}
