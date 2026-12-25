// Ditado por voz, local. O catálogo de modelos vem de `modelos-ditado.json` (na raiz do repositório): uma cópia vai
// junto com o app e, ao procurar versão nova, o app lê a do GitHub; modelo que aparecer lá vira aviso e já entra na
// lista (sem precisar de versão nova do app). O usuário escolhe, baixa e apaga em Configurações → Ditado; sem modelo
// escolhido e baixado, o microfone não grava.
import catalogoLocal from "../modelos-ditado.json";
import { api, BASE } from "./api";
import { registrarErro } from "./components/Quebrou";
import { avisar, guardar, ler } from "./ui";

export interface ModeloDitado {
  id: string;
  nome: string;
  /** parakeet e whisper transcrevem ao parar; streaming e transcribe escrevem enquanto você fala */
  motor: "parakeet" | "whisper" | "streaming" | "transcribe";
  repo: string;
  /** transcribe: o .gguf dentro do repositório */
  arquivo?: string;
  tamanho_mb: number;
  idiomas: string;
  nota: string;
  recomendado?: boolean;
}

const URL_CATALOGO = "https://raw.githubusercontent.com/dunebuddy/atelier/master/modelos-ditado.json";

/** Os modelos conhecidos: os que vieram com o app mais os que apareceram depois no GitHub. */
const MOTORES = ["parakeet", "whisper", "streaming", "transcribe"];
/** O que esta versão sabe rodar aqui: o transcribe é do núcleo, e por enquanto só no Linux (core/src/voz.rs). */
const roda = (m: ModeloDitado) => MOTORES.includes(m.motor) && (m.motor !== "transcribe" || (streamingNativo() && !!m.arquivo));

export function catalogo(): ModeloDitado[] {
  const daqui = catalogoLocal.modelos as ModeloDitado[];
  const de_la = ler<ModeloDitado[]>("ditado.catalogo", []);
  // modelo de um motor que esta versão não conhece (vindo do GitHub, para versões mais novas) não aparece
  return [...daqui, ...de_la.filter((m) => !daqui.some((x) => x.id === m.id))].filter(roda)
    // o recomendado é um só: onde o transcribe roda, é ele
    .map((m, _, l) => (m.motor !== "transcribe" && m.recomendado && l.some((x) => x.motor === "transcribe" && x.recomendado) ? { ...m, recomendado: false } : m));
}

/** Onde o modelo roda: processador (RAM) ou placa de vídeo (VRAM; pelo WebGPU na tela, por Vulkan no núcleo). */
export type Dispositivo = "cpu" | "gpu";
/** A placa de vídeo é o padrão; só não é usada se a pessoa marcar esta opção. Quem já tinha trocado de volta para o
 *  processador no seletor antigo continua nele. */
export const forcarProcessador = (): boolean => ler("ditado.forcar_processador", ler<string | null>("ditado.dispositivo", null) === "cpu");
export function mudarForcarProcessador(sim: boolean) {
  if (sim === forcarProcessador()) return;
  guardar("ditado.forcar_processador", sim);
  // o modelo carregado é do outro jeito: sai da memória; o próximo ditado carrega do jeito novo
  descarregar();
}
/** Parakeet e Whisper têm um arquivo para cada lugar (o da placa é bem maior): qual foi baixado. Sem registro, é de
 *  antes: vale o seletor antigo, para não começar um download de surpresa no meio de um ditado. */
const baixadoPara = (id: string): Dispositivo =>
  ler<Record<string, Dispositivo>>("ditado.baixado_para", {})[id] ?? ler<Dispositivo>("ditado.dispositivo", "cpu");
/** Onde este modelo vai rodar no próximo ditado (se a placa falhar, ele cai para o processador e avisa). */
export function dispositivoDe(m: ModeloDitado): Dispositivo {
  if (forcarProcessador()) return "cpu";
  if (m.motor === "transcribe") return "gpu";
  // na tela do Linux não há WebGPU
  if (streamingNativo()) return "cpu";
  return m.motor === "streaming" ? "gpu" : baixadoPara(m.id);
}
/** o que o modelo ocupa carregado, medido na última vez (MB), por modelo e dispositivo */
export const memoriaMedida = (m: ModeloDitado): number | null => ler<Record<string, number>>("ditado.memoria", {})[`${m.id}@${dispositivoDe(m)}`] ?? null;

export const modeloEscolhido = (): string => ler("ditado.modelo", "");
export const baixados = (): string[] => ler<string[]>("ditado.baixados", []);
const avisarMudanca = () => window.dispatchEvent(new Event("atelier:ditado"));

export function escolher(id: string) {
  guardar("ditado.modelo", id);
  avisarMudanca();
}

/** O modelo pronto para usar (escolhido e baixado), ou null. */
export function modeloAtual(): ModeloDitado | null {
  if (motorTeste?.modeloAtual) return motorTeste.modeloAtual();
  const id = modeloEscolhido();
  return (baixados().includes(id) && catalogo().find((m) => m.id === id)) || null;
}

/** Gancho apenas para testes automatizados (simular microfone e transcrição sem hardware nem modelo). */
export interface MotorTesteDitado {
  modeloAtual?: () => ModeloDitado | null;
  gravar?: typeof gravar;
  ditarStreaming?: typeof ditarStreaming;
  transcrever?: (audio: Float32Array) => Promise<string>;
  preparar?: () => void;
}
let motorTeste: MotorTesteDitado | null = null;
export function definirMotorTesteDitado(m: MotorTesteDitado | null) {
  motorTeste = m;
  avisarMudanca();
}

// ---------- o Worker (um pedido de cada vez) ----------

type Resposta =
  | { t: "progresso"; arquivo: string; feito: number; total: number }
  | { t: "pronto"; id: string; dispositivo: Dispositivo }
  | { t: "texto"; texto: string; dispositivo: Dispositivo }
  | { t: "parcial"; texto: string; dispositivo: Dispositivo }
  | { t: "apagado"; id: string }
  | { t: "caiu"; erro: string }
  | { t: "erro"; erro: string };

let worker: Worker | null = null;
let fila: Promise<unknown> = Promise.resolve();
/** recusa o pedido que está com o Worker: se ele for encerrado ou cair, ninguém fica esperando para sempre */
let recusarPedido: ((e: Error) => void) | null = null;
/** o modelo que este Worker já carregou: a memória do WASM não volta ao trocar, então outro modelo pede Worker novo */
let modeloNoWorker: string | null = null;

// O modelo não fica na memória o tempo todo: depois de N minutos sem uso (Configurações → Ditado; padrão 5), o
// Worker inteiro é encerrado e a memória volta. A barra de status mostra enquanto ele está carregado.
export interface EstadoDitado {
  modelo: ModeloDitado;
  desde: number;
  ultimoUso: number;
  /** onde ficou de verdade (a placa pode ter falhado e caído para o processador) */
  dispositivo: Dispositivo;
  /** memória da interface antes de o modelo subir: a diferença para agora é o que o modelo ocupa */
  ramAntes: number | null;
  /** no núcleo: a placa em que ficou e a memória que ele mesmo mediu (MB) */
  placa?: string | null;
  memoria?: number | null;
}
// a barra de status mede a memória da interface a cada poucos segundos e conta aqui (para medir o modelo)
let ramInterface: number | null = null;
export function anotarRamInterface(n: number | null) {
  ramInterface = n;
  // guarda o maior valor medido para este modelo: é o que a lista de modelos mostra
  if (estado && n != null && estado.ramAntes != null) {
    const mb = Math.round(Math.max(0, n - estado.ramAntes) / 1048576);
    const todas = ler<Record<string, number>>("ditado.memoria", {});
    const k = `${estado.modelo.id}@${estado.dispositivo}`;
    if (mb > (todas[k] ?? 0)) guardar("ditado.memoria", { ...todas, [k]: mb });
  }
}
let estado: EstadoDitado | null = null;
let relogio: number | undefined;
// -1 = logo depois de cada ditado; 0 = nunca. O modelo ocupa de 700 MB a mais de 2 GB; o tempo só conta parado: durante
// um ditado o relógio não anda (#46)
export const minutosParaDescarregar = (): number => ler("ditado.descarregar_min", 10);
export function mudarMinutos(n: number) {
  guardar("ditado.descarregar_min", n);
  void apiNativo("POST", "/prazo", JSON.stringify({ descarregar_min: n }), 5_000).catch(() => {});
  usado();
}
export const estadoDitado = () => estado;

// Um ditado em andamento segura o modelo na memória: o relógio da descarga fica parado, e "Descarregar agora", a troca
// de dispositivo e o apagar esperam ele acabar.
let emAndamento = 0;
let descarregarNoFim = false;
export const ditandoAgora = () => emAndamento > 0;
/** Começou um ditado. Devolve quem solta o modelo no fim (chamar de novo não faz nada). */
export function segurarModelo(): () => void {
  emAndamento++;
  window.clearTimeout(relogio);
  avisarMudanca();
  let solto = false;
  return () => {
    if (solto) return;
    solto = true;
    emAndamento--;
    if (emAndamento) return;
    if (descarregarNoFim) descarregar();
    else usado();
  };
}

// ---------- no núcleo: Nemotron (onnxruntime, processador) e transcribe.cpp (placa de vídeo) ----------
// A tela do app no Linux (WebKitGTK) não tem placa de vídeo (WebGPU) nem threads: lá o Nemotron no Worker leva ~13 s
// por segundo de fala. Sem WebGPU, o streaming roda no núcleo do app (core/src/ditado.rs), com todas as threads; a
// tela só manda o áudio e recebe o texto. Os arquivos ficam no disco, baixados pelo núcleo.

/** O modelo de streaming roda no núcleo do app (sem placa de vídeo na tela). */
export function streamingNativo() { return !("gpu" in navigator); }
/** Escreve enquanto você fala (os outros só transcrevem ao parar). */
export const aoVivo = (m?: ModeloDitado | null) => m?.motor === "streaming" || m?.motor === "transcribe";
const nativo = (m?: ModeloDitado | null) => !!m && aoVivo(m) && streamingNativo();

/** onde o núcleo pôs o modelo; `aviso` é por que ele saiu da placa */
interface MotorNativo { onde: Dispositivo; placa?: string | null; memoria_mb?: number | null; aviso?: string }
export interface Placa { nome: string; vram_mb: number; dedicada: boolean }
/** as placas que o motor do núcleo enxerga (vazio antes de baixar um modelo dele) */
export const placasNativas = () => apiNativo<Placa[]>("GET", "/placas");

/** `ms` = 0 desliga o limite (o download do modelo é longo; ele acompanha por progresso, não por esta chamada). */
async function apiNativo<T>(metodo: string, caminho: string, corpo?: BodyInit, ms = 30_000): Promise<T> {
  const ctl = new AbortController();
  const timer = ms > 0 ? window.setTimeout(() => ctl.abort(), ms) : 0;
  let r: Response;
  try {
    const headers = typeof corpo === "string" ? { "Content-Type": "application/json" } : undefined;
    r = await fetch(`${BASE}/ditado/nativo${caminho}`, { method: metodo, headers, body: corpo, signal: ctl.signal });
  } catch (e) {
    if (ctl.signal.aborted) throw new Error(`o motor de voz não respondeu em ${Math.round(ms / 1000)} s`);
    throw e;
  } finally {
    window.clearTimeout(timer);
  }
  if (!r.ok) {
    const t = await r.text();
    let msg = t;
    try { msg = JSON.parse(t).erro ?? t; } catch { /* texto puro */ }
    throw new Error(msg || `HTTP ${r.status}`);
  }
  return r.json() as Promise<T>;
}
const repoQ = (m: ModeloDitado) => `repo=${encodeURIComponent(m.repo)}${m.arquivo ? `&arquivo=${encodeURIComponent(m.arquivo)}` : ""}`;

async function baixarNativo(m: ModeloDitado, progresso?: (fracao: number) => void) {
  await apiNativo("POST", `/baixar?${repoQ(m)}`, undefined, 0);
  for (;;) {
    await new Promise((r) => setTimeout(r, 500));
    const s = await apiNativo<{ baixado: boolean; progresso: { baixando: boolean; feito: number; total: number; erro: string | null } }>("GET", `?${repoQ(m)}`);
    if (s.progresso.total) progresso?.(Math.min(1, s.progresso.feito / s.progresso.total));
    if (s.progresso.baixando) continue;
    if (s.progresso.erro) throw new Error(s.progresso.erro);
    if (!s.baixado) throw new Error("o download parou no meio");
    return;
  }
}

/** Marca uso agora e reprograma a descarga (que só conta fora de um ditado). */
function usado(m?: ModeloDitado, onde: Dispositivo = "cpu", motor?: MotorNativo) {
  if (m) {
    const mesmo = estado?.modelo.id === m.id;
    estado = { modelo: m, desde: mesmo ? estado!.desde : Date.now(), ultimoUso: Date.now(), dispositivo: onde, ramAntes: nativo(m) ? null : mesmo ? estado!.ramAntes : ramAntesDoWorker, placa: motor?.placa, memoria: motor?.memoria_mb };
  }
  else if (estado) estado = { ...estado, ultimoUso: Date.now() };
  window.clearTimeout(relogio);
  const min = minutosParaDescarregar();
  // min < 0 é "logo depois do ditado": uns segundos depois do texto pronto
  if (estado && !emAndamento && min !== 0) relogio = window.setTimeout(descarregar, min > 0 ? min * 60_000 : 3_000);
  avisarMudanca();
}

/** Tira o modelo da memória (encerra o Worker); no meio de um ditado, só quando ele acabar. O próximo ditado carrega
 * de novo, do disco. */
export function descarregar() {
  window.clearTimeout(relogio);
  if (emAndamento) { descarregarNoFim = true; return; }
  descarregarNoFim = false;
  if (nativo(estado?.modelo)) descarregarNativo();
  encerrarWorker("o modelo saiu da memória");
  estado = null;
  avisarMudanca();
}

/** O núcleo recusa enquanto está recebendo áudio (outra janela pode estar ditando): tenta de novo depois. */
function descarregarNativo() {
  apiNativo<{ ocupado?: boolean }>("POST", "/descarregar").then((r) => {
    if (r.ocupado) window.setTimeout(() => { if (!estado) descarregarNativo(); }, 15_000);
  }).catch(() => {});
}

function encerrarWorker(motivo: string) {
  worker?.terminate();
  worker = null;
  modeloNoWorker = null;
  fila = Promise.resolve();
  recusarPedido?.(new Error(motivo));
  recusarPedido = null;
}
let ouvinteProgresso: ((p: { arquivo: string; feito: number; total: number }) => void) | null = null;
/** memória da interface quando o Worker deste modelo nasceu */
let ramAntesDoWorker: number | null = null;

function pedir<T>(msg: { t: string; modelo: ModeloDitado; [k: string]: unknown }, transferir: Transferable[] = []): Promise<T> {
  const vez = fila.then(() => new Promise<T>((ok, erro) => {
    recusarPedido = erro;
    // trocar de modelo: encerra o Worker do anterior (na vez dele na fila, sem cortar um pedido no meio)
    if (msg.t !== "apagar") {
      if (worker && modeloNoWorker && modeloNoWorker !== msg.modelo.id) {
        worker.terminate();
        worker = null;
        if (estado?.modelo.id === modeloNoWorker) { estado = null; avisarMudanca(); }
      }
      modeloNoWorker = msg.modelo.id;
    }
    if (!worker) {
      ramAntesDoWorker = ramInterface;
      worker = new Worker(new URL("./ditado.worker.ts", import.meta.url), { type: "module" });
      worker.onerror = (e) => encerrarWorker(`o ditado caiu: ${e.message || "sem motivo"}`);
    }
    worker.onmessage = (e: MessageEvent<Resposta>) => {
      const d = e.data;
      if (d.t === "progresso") { ouvinteProgresso?.(d); return; }
      if (d.t === "caiu") { avisar(`A placa de vídeo não carregou o ditado (${d.erro}); ficou no processador.`, undefined, true); return; }
      if (d.t === "erro") erro(new Error(d.erro));
      else ok(d as T);
    };
    worker.postMessage({ dispositivo: dispositivoDe(msg.modelo), ...msg }, transferir);
  }));
  fila = vez.catch(() => {});
  return vez;
}

/** Só baixa (se ainda não tem): o modelo não fica na memória; o primeiro ditado carrega. `progresso` recebe 0–1. */
export async function baixar(m: ModeloDitado, progresso?: (fracao: number) => void) {
  if (nativo(m)) {
    await baixarNativo(m, progresso);
    guardar("ditado.baixados", [...new Set([...baixados(), m.id])]);
    avisarMudanca();
    return;
  }
  const arquivos = new Map<string, { feito: number; total: number }>();
  ouvinteProgresso = (p) => {
    arquivos.set(p.arquivo, p);
    let feito = 0, total = 0;
    arquivos.forEach((a) => { feito += a.feito; total += a.total; });
    if (total) progresso?.(feito / total);
  };
  const jaCarregado = estado != null;
  // o arquivo da placa só interessa com placa dedicada (a integrada usa a própria RAM) e se a pessoa não a recusou
  const deLote = !aoVivo(m);
  const para: Dispositivo = deLote && !forcarProcessador() && !streamingNativo() && (await api.placasDeVideo().catch(() => [])).some((p) => p.dedicada) ? "gpu" : "cpu";
  try {
    await pedir({ t: "baixar", modelo: m, dispositivo: para });
    if (deLote) guardar("ditado.baixado_para", { ...ler<Record<string, Dispositivo>>("ditado.baixado_para", {}), [m.id]: para });
  } finally {
    ouvinteProgresso = null;
  }
  // o Worker que só baixou não guarda nada que preste: encerra (a memória volta), a não ser que outro modelo estivesse
  // carregado nele para ditar
  if (!jaCarregado) { worker?.terminate(); worker = null; modeloNoWorker = null; fila = Promise.resolve(); }
  guardar("ditado.baixados", [...new Set([...baixados(), m.id])]);
  avisarMudanca();
}

export async function apagar(m: ModeloDitado) {
  if (emAndamento) throw new Error("Espere o ditado terminar para apagar o modelo.");
  if (estado?.modelo.id === m.id) descarregar();
  if (nativo(m)) {
    await apiNativo("DELETE", `?${repoQ(m)}`);
    guardar("ditado.baixados", baixados().filter((x) => x !== m.id));
    if (modeloEscolhido() === m.id) guardar("ditado.modelo", "");
    avisarMudanca();
    return;
  }
  await pedir({ t: "apagar", modelo: m });
  if (!estado) { worker?.terminate(); worker = null; modeloNoWorker = null; }
  guardar("ditado.baixados", baixados().filter((x) => x !== m.id));
  if (modeloEscolhido() === m.id) guardar("ditado.modelo", "");
  avisarMudanca();
}

/** Deixa o modelo escolhido na memória (o primeiro ditado fica rápido). */
export function preparar() {
  if (motorTeste?.preparar) { motorTeste.preparar(); return; }
  const m = modeloAtual();
  if (m) pedir<{ dispositivo: Dispositivo }>({ t: "carregar", modelo: m }).then((r) => usado(m, r.dispositivo)).catch(() => {});
}

export async function transcrever(audio: Float32Array): Promise<string> {
  if (motorTeste?.transcrever) return motorTeste.transcrever(audio);
  const m = modeloAtual();
  if (!m) throw new Error("Nenhum modelo de ditado escolhido (Configurações → Ditado).");
  const r = await pedir<{ texto: string; dispositivo: Dispositivo }>({ t: "transcrever", modelo: m, audio }, [audio.buffer]);
  usado(m, r.dispositivo);
  return r.texto;
}

// ---------- streaming: o texto sai enquanto você fala ----------

/** quantas amostras o modelo consome por vez (`chunk_samples`): o resto espera o próximo pedaço */
const BLOCO = 8960;
/** no máximo tanto áudio por pedido (4 s), para alcançar a fala depois de uma recuperação */
const MAX_PEDIDO = 64_000;
const TENTATIVAS = 2;

export interface DitadoStreaming {
  /** mais áudio do microfone (16 kHz, mono) */
  mandar: (audio: Float32Array) => void;
  /** Fim: espera o que falta e devolve o texto inteiro. Nunca falha: se o modelo não voltar, vem o que já saiu. */
  terminar: () => Promise<string>;
  cancelar: () => void;
}

/**
 * Um ditado de streaming. O áudio só sai da fila quando o texto dele volta; se o modelo cair no meio, o texto que já
 * saiu fica guardado, o modelo é recarregado e só o que faltou é reenviado. Sem conseguir, `aoDesistir` recebe o
 * motivo (uma vez), e `terminar` ainda devolve o que saiu.
 */
export function ditarStreaming({ aoTexto, aoRecuperar, aoDesistir }: {
  aoTexto: (texto: string) => void;
  aoRecuperar: (sim: boolean) => void;
  aoDesistir: (e: Error) => void;
}): DitadoStreaming {
  if (motorTeste?.ditarStreaming) return motorTeste.ditarStreaming({ aoTexto, aoRecuperar, aoDesistir });
  const m = modeloAtual();
  if (!m) throw new Error("Nenhum modelo de ditado escolhido (Configurações → Ditado).");
  // trocar de modelo ou de dispositivo nas Configurações só vale no próximo ditado
  const onde = dispositivoDe(m);
  /** o texto das vezes anteriores que o modelo subiu, e o desta */
  let firme = "", vivo = "";
  const espera: Float32Array[] = [];
  /** o áudio que o modelo recebeu mas ainda não ouviu (menos de um bloco): se ele cair, vai de novo */
  let sobra = new Float32Array(0);
  let pronto = false, falhas = 0, parado = false, desistiu = false;
  let rodando: Promise<void> | null = null;
  const texto = () => [firme, vivo.trim()].filter(Boolean).join(" ");

  // o núcleo diz onde o modelo está; se ele saiu da placa, avisa (uma vez)
  let motorAntes = "";
  const anotarMotor = (r: MotorNativo) => {
    const agora = JSON.stringify(r);
    if (agora === motorAntes) return;
    motorAntes = agora;
    usado(m, r.onde, r);
    if (r.aviso) avisar(`A placa de vídeo não rodou o ditado (${r.aviso}); ficou no processador.`, undefined, true);
  };
  const comecar = async (recarregar: boolean) => {
    if (nativo(m)) {
      const min = minutosParaDescarregar();
      anotarMotor(await apiNativo<MotorNativo>(
        "POST",
        `/inicio?${repoQ(m)}&idioma=auto&onde=${onde}${recarregar ? "&recarregar=1" : ""}&descarregar_min=${encodeURIComponent(String(min))}`,
        undefined,
        45_000,
      ));
    } else {
      if (recarregar) encerrarWorker("recarregando o ditado");
      const r = await pedir<{ dispositivo: Dispositivo }>({ t: "stream_inicio", modelo: m, dispositivo: onde });
      usado(m, r.dispositivo);
    }
  };
  /** devolve o texto inteiro desta vez (no núcleo, o fim dele pode mudar: o modelo se corrige com o que vem depois) */
  const ouvir = async (audio: Float32Array): Promise<string> => {
    if (nativo(m)) {
      const r = await apiNativo<{ texto: string; motor: MotorNativo }>("POST", "/audio", audio.slice().buffer as ArrayBuffer);
      anotarMotor(r.motor);
      return r.texto;
    }
    const copia = audio.slice();
    return vivo + (await pedir<{ texto: string }>({ t: "stream_audio", modelo: m, audio: copia, dispositivo: onde }, [copia.buffer])).texto;
  };
  const fechar = async (): Promise<string> =>
    nativo(m) ? (await apiNativo<{ texto: string }>("POST", "/fim")).texto
      : (await pedir<{ texto: string }>({ t: "stream_fim", modelo: m, dispositivo: onde })).texto;

  /** Tenta um passo; se falhar, recomeça o modelo e tenta outra vez. Devolve null se desistiu ou foi cancelado. */
  const comRecuperacao = async <T,>(passo: () => Promise<T>): Promise<T | null> => {
    while (!parado && !desistiu) {
      try {
        if (!pronto) {
          if (falhas) await new Promise((r) => setTimeout(r, 400 * falhas));
          await comecar(falhas > 0);
          pronto = true;
        }
        const r = await passo();
        if (falhas) { falhas = 0; aoRecuperar(false); }
        return r;
      } catch (e) {
        if (parado) return null;
        const erro = e instanceof Error ? e : new Error(String(e));
        falhas++;
        registrarErro(erro, `ditado (${m.nome}), falha ${falhas}`);
        pronto = false;
        firme = texto();
        vivo = "";
        if (sobra.length) { espera.unshift(sobra); sobra = new Float32Array(0); }
        if (falhas > TENTATIVAS) { desistiu = true; aoRecuperar(false); aoDesistir(erro); }
        else aoRecuperar(true);
      }
    }
    return null;
  };

  const esvaziar = async () => {
    while (espera.length && !parado && !desistiu) {
      const novo = await comRecuperacao(async () => {
        // junta o que couber num pedido; só sai da fila depois que o texto volta
        let n = 1, tam = espera[0].length;
        while (n < espera.length && tam + espera[n].length <= MAX_PEDIDO) tam += espera[n++].length;
        const audio = juntarAudio(espera.slice(0, n));
        const t = await ouvir(audio);
        espera.splice(0, n);
        const tudo = juntarAudio([sobra, audio]);
        sobra = tudo.slice(tudo.length - (tudo.length % BLOCO));
        return t;
      });
      if (novo !== null && novo !== vivo && !parado) { vivo = novo; aoTexto(texto()); }
    }
  };
  const rodar = () => { rodando ??= esvaziar().finally(() => { rodando = null; }); return rodando; };

  // carrega o modelo já, enquanto a pessoa começa a falar
  rodando = comRecuperacao(async () => {}).then(esvaziar).finally(() => { rodando = null; });

  return {
    mandar: (audio) => { if (!parado && !desistiu) { espera.push(audio); void rodar(); } },
    terminar: async () => {
      // a queda pode vir no próprio fechamento: o que faltava volta para a fila, e aí esvazia e fecha de novo
      for (let vez = 0; vez <= TENTATIVAS && !parado && !desistiu; vez++) {
        do await rodar(); while (espera.length && !parado && !desistiu);
        const ultimo = await comRecuperacao(async () => (espera.length ? null : fechar()));
        if (ultimo !== null) { vivo = ultimo; break; }
      }
      parado = true;
      return texto();
    },
    cancelar: () => { parado = true; },
  };
}

export function juntarAudio(partes: Float32Array[]): Float32Array {
  const a = new Float32Array(partes.reduce((n, p) => n + p.length, 0));
  let i = 0;
  for (const p of partes) { a.set(p, i); i += p.length; }
  return a;
}

// ---------- microfone ----------

/** O microfone, pedindo do mais ajustado ao mais simples: o WebKitGTK (Linux) recusa alguns ajustes com
 * "Invalid constraint" (OverconstrainedError); o microfone puro ele dá. Permissão negada não adianta repetir. */
async function abrirMicrofone(): Promise<MediaStream> {
  const pedidos: MediaStreamConstraints[] = [
    { audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true } },
    { audio: { echoCancellation: true, noiseSuppression: true } },
    { audio: true },
  ];
  let erro: unknown;
  for (const p of pedidos) {
    try { return await navigator.mediaDevices.getUserMedia(p); } catch (e) {
      erro = e;
      if (e instanceof DOMException && (e.name === "NotAllowedError" || e.name === "SecurityError")) break;
    }
  }
  throw erro;
}

/** Leva o áudio de `taxa` para 16 kHz (média do trecho de cada amostra nova: serve para voz). */
function reamostrar(x: Float32Array, taxa: number): Float32Array {
  const passo = taxa / 16000;
  const n = Math.floor(x.length / passo);
  const y = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const a = Math.floor(i * passo), b = Math.min(x.length, Math.max(a + 1, Math.floor((i + 1) * passo)));
    let soma = 0;
    for (let j = a; j < b; j++) soma += x[j];
    y[i] = soma / (b - a);
  }
  return y;
}

/** Um microfone aberto: o fluxo ligado ao contexto de áudio, entregando os pedaços em 16 kHz. */
interface Captura {
  fechar: () => void;
  niveis: (n: number) => number[];
  trilha: MediaStreamTrack | undefined;
  /** contexto e trilha, para o log (sem o nome do aparelho) */
  situacao: () => string;
}

function capturar(fluxo: MediaStream, aoAudio: (p: Float32Array) => void): Captura {
  // o modelo quer 16 kHz; o WebKitGTK pode não aceitar escolher a taxa: aí grava na do sistema e converte
  let ctx: AudioContext;
  try { ctx = new AudioContext({ sampleRate: 16000 }); } catch { ctx = new AudioContext(); }
  const taxa = ctx.sampleRate;
  const fonte = ctx.createMediaStreamSource(fluxo);
  const proc = ctx.createScriptProcessor(4096, 1, 1);
  proc.onaudioprocess = (e) => {
    const bruto = e.inputBuffer.getChannelData(0);
    aoAudio(taxa === 16000 ? new Float32Array(bruto) : reamostrar(bruto, taxa));
  };
  fonte.connect(proc);
  proc.connect(ctx.destination);
  const analisador = ctx.createAnalyser();
  analisador.fftSize = 512;
  analisador.smoothingTimeConstant = 0.55;
  analisador.minDecibels = -85;
  analisador.maxDecibels = -20;
  fonte.connect(analisador);
  // o contexto pode nascer suspenso, ou ser suspenso pelo sistema no meio: parado, ele não entrega nada
  const acordar = () => { if (ctx.state !== "running" && ctx.state !== "closed") ctx.resume().catch(() => {}); };
  ctx.onstatechange = acordar;
  acordar();
  const freq = new Uint8Array(analisador.frequencyBinCount);
  // a voz mora até uns 4 kHz; o que passa disso quase não mexe
  const ultimo = Math.max(8, Math.min(freq.length, Math.round(4000 / (taxa / analisador.fftSize))));
  const niveis = (n: number) => {
    analisador.getByteFrequencyData(freq);
    const r: number[] = [];
    for (let i = 0; i < n; i++) {
      // faixas mais estreitas no grave (onde a voz tem mais energia), mais largas no agudo
      const de = Math.floor(1 + (ultimo - 1) * (i / n) ** 1.6), ate = Math.max(de + 1, Math.floor(1 + (ultimo - 1) * ((i + 1) / n) ** 1.6));
      let m = 0;
      for (let k = de; k < ate; k++) m = Math.max(m, freq[k]);
      r.push(m / 255);
    }
    return r;
  };
  const trilha = fluxo.getAudioTracks()[0];
  return {
    fechar: () => {
      ctx.onstatechange = null;
      proc.onaudioprocess = null;
      analisador.disconnect();
      proc.disconnect();
      fonte.disconnect();
      fluxo.getTracks().forEach((t) => t.stop());
      ctx.close().catch(() => {});
    },
    niveis,
    trilha,
    situacao: () => `contexto ${ctx.state}, ${taxa} Hz; trilha ${trilha ? `${trilha.readyState}${trilha.muted ? ", muda" : ""}` : "nenhuma"}`,
  };
}

/** Espera a tela mostrar o que mudou (com a janela escondida não há quadro: segue assim mesmo). */
const telaPintada = () => new Promise<void>((r) => {
  requestAnimationFrame(() => requestAnimationFrame(() => r()));
  window.setTimeout(r, 100);
});

/** Microfone aberto que em tanto tempo não deu som nenhum (ms): reabre uma vez; na segunda, avisa. */
const ESPERA_SOM = 1500;
/** O sistema nem respondeu ao pedido do microfone (ms). */
const ESPERA_ABRIR = 10_000;

export interface Gravacao {
  /** fecha o microfone e devolve o áudio inteiro */
  parar: () => Float32Array;
  cancelar: () => void;
  /** a voz agora, em `n` faixas de 0 a 1 (do grave ao agudo, até 4 kHz): é o espectro que aparece enquanto grava */
  niveis: (n: number) => number[];
}

/**
 * Grava do microfone (mono, 16 kHz, que é o que os modelos esperam). Volta na hora, com o microfone ainda abrindo:
 * só está gravando de verdade quando `aoSom` chega, no primeiro som. Microfone morto manda zeros exatos, ou nada;
 * ambiente quieto sempre tem algum ruído, então não se confunde com ele. Depois de `parar` ou `cancelar`, nenhum
 * aviso chega mais.
 */
export function gravar({ aoPedaco, aoSom, aoMudo, aoFalhar }: {
  /** cada pedaço também sai na hora (o ditado de streaming) */
  aoPedaco?: (p: Float32Array) => void;
  aoSom: () => void;
  /** reabriu e continuam vindo só zeros: segue aberto, e `aoSom` ainda pode chegar */
  aoMudo: () => void;
  /** o microfone não abriu, não entregou nada ou caiu no meio e não voltou (o que já gravou continua em `parar`) */
  aoFalhar: (e: Error) => void;
}): Gravacao {
  if (motorTeste?.gravar) return motorTeste.gravar({ aoPedaco, aoSom, aoMudo, aoFalhar });
  const inicio = performance.now();
  const pedacos: Float32Array[] = [];
  let captura: Captura | null = null;
  let fim = false, reabriu = false, ouviu = false;
  let vigia: number | undefined;

  const registrar = (oque: string, detalhe: string) => {
    const e = new Error(`${oque} (${detalhe}; ${Math.round(performance.now() - inicio)} ms desde o pedido; ${captura?.situacao() ?? "sem captura"})`);
    e.stack = "";
    registrarErro(e, "microfone do ditado");
  };
  const encerrar = () => {
    fim = true;
    window.clearTimeout(vigia);
    captura?.fechar();
  };
  const desistir = (e: Error, detalhe: string) => {
    if (fim) return;
    registrar("desisti do microfone", detalhe);
    encerrar();
    aoFalhar(e);
  };

  const abrir = async () => {
    const pedido = performance.now();
    const desde = () => `${Math.round(performance.now() - pedido)} ms`;
    vigia = window.setTimeout(() => desistir(new Error("o sistema não respondeu ao pedido do microfone."), `sem resposta em ${desde()}`), ESPERA_ABRIR);
    try {
      const fluxo = await abrirMicrofone();
      // desistiu ou cancelou enquanto abria: não deixa o microfone ligado
      if (fim) { fluxo.getTracks().forEach((t) => t.stop()); return; }
      window.clearTimeout(vigia);
      const abriu = desde();
      let primeiro = "", som = false;
      try {
        captura = capturar(fluxo, (p) => {
          if (fim) return;
          primeiro ||= desde();
          if (!som && p.some((x) => x !== 0)) {
            som = true;
            window.clearTimeout(vigia);
            if (reabriu) registrar("o microfone voltou depois de reabrir", `primeiro som em ${desde()}`);
            reabriu = false;
            if (!ouviu) { ouviu = true; aoSom(); }
          }
          // zeros antes do primeiro som não são fala: nem guarda
          if (!ouviu) return;
          pedacos.push(p);
          aoPedaco?.(p.slice());
        });
      } catch (e) {
        fluxo.getTracks().forEach((t) => t.stop());
        throw e;
      }
      const tentarDeNovo = (motivo: string): boolean => {
        if (reabriu) return false;
        registrar("reabri o microfone", motivo);
        reabriu = true;
        window.clearTimeout(vigia);
        captura?.fechar();
        captura = null;
        void abrir();
        return true;
      };
      captura.trilha?.addEventListener("ended", () => {
        if (fim || captura?.trilha !== fluxo.getAudioTracks()[0]) return;
        const motivo = `a trilha acabou; aberto em ${abriu}`;
        if (!tentarDeNovo(motivo)) desistir(new Error("ele foi desligado."), motivo);
      });
      vigia = window.setTimeout(() => {
        if (fim || som) return;
        const motivo = `aberto em ${abriu}; ${primeiro ? `primeiro áudio em ${primeiro}, só zeros` : "nenhum áudio"}`;
        if (tentarDeNovo(motivo)) return;
        if (primeiro && !ouviu) { registrar("microfone mudo", motivo); aoMudo(); }
        else desistir(new Error("ele abriu, mas não mandou nenhum som. Confira o microfone nas configurações de som do sistema e tente de novo."), motivo);
      }, ESPERA_SOM);
    } catch (e) {
      // só o nome do erro vai para o log: a mensagem pode citar o aparelho
      desistir(e instanceof Error ? e : new Error(String(e)), `erro ${e instanceof Error ? e.name : "desconhecido"} em ${desde()}`);
    }
  };
  // no WebKitGTK o primeiro pedido trava a tela enquanto o GStreamer sobe (de décimos a segundos): o "abrindo" tem de
  // estar na tela antes
  void telaPintada().then(() => { if (!fim) return abrir(); });

  return {
    parar: () => { encerrar(); return juntarAudio(pedacos); },
    cancelar: encerrar,
    niveis: (n) => captura?.niveis(n) ?? new Array(n).fill(0),
  };
}

// ---------- modelos novos ----------

/** Lê o catálogo do GitHub; modelo que o usuário ainda não viu vira aviso. Chamado junto com a procura de versão. */
export async function procurarModelosNovos() {
  try {
    const r = await fetch(URL_CATALOGO, { cache: "no-store" });
    if (!r.ok) return;
    const remoto = ((await r.json()) as { modelos?: ModeloDitado[] }).modelos ?? [];
    guardar("ditado.catalogo", remoto);
    const vistos = ler<string[] | null>("ditado.vistos", null) ?? catalogo().map((m) => m.id);
    const novos = remoto.filter((m) => !vistos.includes(m.id) && roda(m));
    guardar("ditado.vistos", [...new Set([...vistos, ...remoto.map((m) => m.id)])]);
    if (novos.length) {
      avisar(`Tem modelo de ditado novo: ${novos.map((m) => m.nome).join(", ")}. Veja em Configurações → Ditado.`);
      avisarMudanca();
    }
  } catch {
    // sem rede: fica para a próxima
  }
}
