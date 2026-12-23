// O atualizador do app, sem tela: a única fonte do que se oferece instalar é o `check()` do atualizador do Tauri. A lista de
// releases do GitHub (Configurações → Atualizações) é só histórico: ela pode trazer uma versão velha (0.7.4 sobre a 0.7.5) ou
// uma release sem o instalador desta plataforma, então nunca vira oferta.
//
// Regras (issues #155):
//  - uma checagem só por vez (single-flight): o cartão do canto e a seção das Configurações dividem a mesma promessa;
//  - com uma instalação em andamento, a versão e o progresso ficam fixos até reiniciar ou falhar: uma checagem que volte
//    `null` no meio do download (a 37%) não apaga nada;
//  - download sem `contentLength`: progresso indeterminado (nunca parado em 0%); no `Finished` o texto vira «Instalando…».
// Canais (issue #152): `release` (Estável) e `rc` (Release Candidate), escolhidos por instalação. Ao trocar de canal, a oferta e
// a checagem em voo do canal anterior são descartadas (nada de «0.9.1-rc.2» sobrando no Estável) e o novo canal é checado na hora;
// com uma instalação em andamento, o canal não troca.
// Não importa React nem Tauri: quem usa injeta `checar` e `reiniciar` (e o teste injeta falsos).

export type EventoDownload =
  | { event: "Started"; data: { contentLength?: number } }
  | { event: "Progress"; data: { chunkLength: number } }
  | { event: "Finished" };

/** O canal padrão (Estável). O catálogo de verdade mora no núcleo (`core/src/atualizacao.rs`) e chega pela API. */
export const CANAL_PADRAO = "release";

/** Um canal do catálogo do núcleo (`GET /api/atualizacao/canal`). */
export interface CanalAtualizacao {
  id: string;
  nome: string;
  descricao: string;
  endpoint: string;
  prerelease: boolean;
}

/** `true` para um pré-lançamento semver (`0.9.1-rc.1`, `v0.9.1-rc.2`); o `v` e o `+build` não contam. */
export function ehPrerelease(versao: string | null | undefined): boolean {
  const v = (versao ?? "").trim().replace(/^v/i, "").split("+")[0];
  const i = v.indexOf("-");
  return i > 0 && i < v.length - 1;
}

/** Quanto tempo uma checagem sem oferta vale ao abrir as Configurações → Atualizações (1 min). */
export const TTL_VERIFICACAO_MS = 60_000;
/** De quanto em quanto tempo o app confere sozinho, com o atelier aberto (2 h). */
export const INTERVALO_REVERIFICACAO_MS = 2 * 60 * 60 * 1000;

interface SemverLido { nucleo: number[]; pre: string[] }

function lerSemver(versao: string): SemverLido | null {
  const v = versao.trim().replace(/^v/i, "").split("+")[0];
  const i = v.indexOf("-");
  const nucleo = (i >= 0 ? v.slice(0, i) : v).split(".");
  if (nucleo.length === 0 || nucleo.some((n) => !/^\d+$/.test(n))) return null;
  return { nucleo: nucleo.map(Number), pre: i >= 0 ? v.slice(i + 1).split(".") : [] };
}

/** Compara duas versões semver: <0, 0 ou >0. Uma versão final vale mais que seus `-rc.N`; ilegível vira 0. */
function compararVersoes(a: string, b: string): number {
  const x = lerSemver(a);
  const y = lerSemver(b);
  if (!x || !y) return 0;
  for (let k = 0; k < Math.max(x.nucleo.length, y.nucleo.length); k++) {
    const d = (x.nucleo[k] ?? 0) - (y.nucleo[k] ?? 0);
    if (d !== 0) return d;
  }
  if (x.pre.length === 0 || y.pre.length === 0) return y.pre.length - x.pre.length;
  for (let k = 0; k < Math.max(x.pre.length, y.pre.length); k++) {
    const p = x.pre[k];
    const q = y.pre[k];
    if (p === undefined) return -1;
    if (q === undefined) return 1;
    const pn = /^\d+$/.test(p);
    const qn = /^\d+$/.test(q);
    if (pn && qn) { if (Number(p) !== Number(q)) return Number(p) - Number(q); }
    else if (pn !== qn) return pn ? -1 : 1;
    else if (p !== q) return p < q ? -1 : 1;
  }
  return 0;
}

/** `true` se `candidata` é estritamente mais nova que `atual` (semver; `0.9.2 > 0.9.2-rc.2 > 0.9.2-rc.1 > 0.9.1`). */
export function versaoEhMaisNova(candidata: string, atual: string): boolean {
  return compararVersoes(candidata, atual) > 0;
}

/** O histórico do GitHub já mostra uma release mais nova que a instalada e elegível para o canal? (`release` ignora pré-lançamentos;
 *  `rc` aceita finais e `-rc.N`.) Serve SÓ de gatilho para procurar de verdade no `check()`: nunca vira oferta. */
export function releaseElegivelMaisNova(release: { tag_name: string; prerelease?: boolean }, atual: string, canal: string): boolean {
  const pre = !!release.prerelease || ehPrerelease(release.tag_name);
  if (pre && canal !== "rc") return false;
  return versaoEhMaisNova(release.tag_name, atual);
}

/** O que o app usa de uma atualização achada (o comando `verificar_atualizacao` do Tauri, com o canal já embutido). */
export interface AtualizacaoTauri {
  version: string;
  /** a versão ofertada é um pré-lançamento (`-rc.N`); sem isso, deduz-se da própria versão */
  prerelease?: boolean;
  downloadAndInstall(aoEvento: (ev: EventoDownload) => void): Promise<void>;
}

export interface EstadoAtualizacao {
  /** o canal de atualização ativo desta instalação (`release`, `rc`...) */
  canal: string;
  /** a versão que o atualizador achou (sem o "v"), ou null */
  versao: string | null;
  /** a versão achada é um pré-lançamento (RC) */
  prerelease: boolean;
  /** 0–100 enquanto baixa/instala; null quando não há instalação em curso */
  progresso: number | null;
  /** baixando sem saber o tamanho total: barra sem porcentagem */
  indeterminado: boolean;
  /** procurando agora */
  verificando: boolean;
  /** quando a última procura terminou (ms), ou null */
  verificadoEm: number | null;
  /** o que deu errado na última procura, ou null */
  erro: string | null;
}

export interface DepsAtualizador {
  /** a atualização disponível para ESTA plataforma no canal, ou null (o `verificar_atualizacao` do Tauri) */
  checar(canal: string): Promise<AtualizacaoTauri | null>;
  /** o canal gravado nesta instalação; lido uma vez, antes da primeira checagem (sem isto vale `canalInicial`) */
  lerCanal?(): Promise<string>;
  /** grava o canal escolhido (`PATCH /api/atualizacao/canal`); se falhar, nada muda */
  gravarCanal?(canal: string): Promise<void>;
  canalInicial?: string;
  /** reinicia o app depois de instalar */
  reiniciar(): Promise<void>;
  aoIniciarInstalacao?(versao: string): void;
  aoFalharInstalacao?(erro: unknown): void;
  agora?(): number;
}

export type ResultadoAtualizarAgora = "instalando" | "em-dia";
export type ResultadoTrocaCanal = "trocado" | "igual" | "ocupado";

/** O texto do progresso: «Baixando… 37%», «Baixando…» (tamanho desconhecido) ou «Instalando…». */
export function rotuloProgresso(progresso: number, indeterminado: boolean): string {
  if (progresso >= 100) return "Instalando…";
  return indeterminado ? "Baixando…" : `Baixando… ${progresso}%`;
}

export function criarAtualizador(deps: DepsAtualizador) {
  const agora = deps.agora ?? Date.now;
  let estado: EstadoAtualizacao = {
    canal: deps.canalInicial ?? CANAL_PADRAO,
    versao: null,
    prerelease: false,
    progresso: null,
    indeterminado: false,
    verificando: false,
    verificadoEm: null,
    erro: null,
  };
  let achada: AtualizacaoTauri | null = null;
  let instalandoAgora = false;
  let emVoo: Promise<string | null> | null = null;
  // sobe a cada troca de canal: uma checagem de antes da troca vê que ficou velha e não escreve nada
  let geracao = 0;
  let canalCarregado = !deps.lerCanal;
  const ouvintes = new Set<() => void>();

  const mudar = (parcial: Partial<EstadoAtualizacao>) => {
    estado = { ...estado, ...parcial };
    ouvintes.forEach((f) => f());
  };

  /** Lê o canal gravado, uma vez, antes da primeira checagem. Se falhar, vale o padrão e tenta de novo na próxima. */
  async function carregarCanal(): Promise<void> {
    if (canalCarregado || !deps.lerCanal) return;
    try {
      const c = await deps.lerCanal();
      if (!canalCarregado) {
        canalCarregado = true;
        mudar({ canal: c });
      }
    } catch { /* fica no canal atual; a próxima checagem tenta de novo */ }
  }

  /** Procura (uma por vez; quem chega no meio recebe a mesma promessa). Devolve a versão achada ou null. */
  function verificar(): Promise<string | null> {
    // instalando: a versão e o progresso ficam como estão
    if (instalandoAgora) return Promise.resolve(achada?.version ?? null);
    if (emVoo) return emVoo;
    const minha = geracao;
    mudar({ verificando: true, erro: null });
    const p = (async () => {
      await null; // `emVoo` já está posto quando o resto roda, mesmo se `checar` falhar de imediato
      try {
        await carregarCanal();
        const u = await deps.checar(estado.canal);
        // trocou de canal no meio: o que veio é do canal antigo
        if (geracao !== minha) return achada?.version ?? null;
        // a instalação começou enquanto procurava: o que a procura trouxe não mexe nela
        if (!instalandoAgora) {
          achada = u;
          mudar({ versao: u?.version ?? null, prerelease: u ? (u.prerelease ?? ehPrerelease(u.version)) : false });
        }
        return achada?.version ?? null;
      } catch (e) {
        if (geracao !== minha) return achada?.version ?? null;
        if (!instalandoAgora) mudar({ erro: e instanceof Error ? e.message : String(e) });
        throw e;
      } finally {
        if (geracao === minha) {
          emVoo = null;
          mudar({ verificando: false, verificadoEm: agora() });
        }
      }
    })();
    emVoo = p;
    return p;
  }

  /** Troca o canal desta instalação: grava, descarta a oferta e a checagem do canal anterior e procura no novo na hora.
   *  Com uma instalação em andamento não troca (a versão e o progresso ficam fixos). Se a gravação falhar, rejeita e nada muda. */
  async function trocarCanal(canal: string): Promise<ResultadoTrocaCanal> {
    await carregarCanal();
    if (instalandoAgora) return "ocupado";
    if (canal === estado.canal) return "igual";
    await deps.gravarCanal?.(canal);
    canalCarregado = true;
    if (instalandoAgora) {
      // a instalação começou durante a gravação: ela segue com a oferta do canal de antes
      mudar({ canal });
      return "trocado";
    }
    geracao++;
    emVoo = null;
    achada = null;
    mudar({ canal, versao: null, prerelease: false, verificando: false, verificadoEm: null, erro: null });
    verificar().catch(() => { /* o erro fica em `estado.erro` */ });
    return "trocado";
  }

  /** Baixa e instala o que foi achado; reinicia no fim. Nunca rejeita: a falha vai para `aoFalharInstalacao`. */
  async function instalar(): Promise<void> {
    const a = achada;
    if (instalandoAgora || !a) return;
    instalandoAgora = true;
    deps.aoIniciarInstalacao?.(a.version);
    mudar({ versao: a.version, prerelease: a.prerelease ?? ehPrerelease(a.version), progresso: 0, indeterminado: false });
    let total = 0;
    let baixado = 0;
    try {
      await a.downloadAndInstall((ev) => {
        if (ev.event === "Started") {
          total = ev.data.contentLength ?? 0;
          mudar({ progresso: 0, indeterminado: total <= 0 });
        } else if (ev.event === "Progress") {
          baixado += ev.data.chunkLength;
          if (total > 0) mudar({ progresso: Math.min(99, Math.round((baixado / total) * 100)), indeterminado: false });
        } else if (ev.event === "Finished") {
          mudar({ progresso: 100, indeterminado: false });
        }
      });
      mudar({ progresso: 100, indeterminado: false });
      await deps.reiniciar();
    } catch (e) {
      instalandoAgora = false;
      mudar({ progresso: null, indeterminado: false });
      deps.aoFalharInstalacao?.(e);
    }
  }

  /** «Atualizar para vX.Y.Z»: instala o que o `check()` achou; se ainda não procurou, procura primeiro. */
  async function atualizarAgora(): Promise<ResultadoAtualizarAgora> {
    if (instalandoAgora) return "instalando";
    if (!achada) await verificar();
    if (!achada) return "em-dia";
    void instalar();
    return "instalando";
  }

  return {
    estado: () => estado,
    assinar(f: () => void) {
      ouvintes.add(f);
      return () => { ouvintes.delete(f); };
    },
    verificar,
    trocarCanal,
    /** Procura se nunca procurou, se a última procura passou de `ttlMs` (60 s) ou se `forcar`; com oferta já achada (e sem `forcar`)
     *  ou instalando, devolve o que há. */
    verificarSeNecessario(opcoes?: { ttlMs?: number; forcar?: boolean }): Promise<string | null> {
      if (instalandoAgora) return Promise.resolve(estado.versao);
      if (estado.versao !== null && !opcoes?.forcar) return Promise.resolve(estado.versao);
      if (estado.verificadoEm === null || opcoes?.forcar || agora() - estado.verificadoEm >= (opcoes?.ttlMs ?? TTL_VERIFICACAO_MS)) return verificar();
      return Promise.resolve(estado.versao);
    },
    instalar,
    atualizarAgora,
    instalando: () => instalandoAgora,
  };
}
