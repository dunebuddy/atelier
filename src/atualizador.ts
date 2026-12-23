// O atualizador do app, sem tela: a única fonte do que se oferece instalar é o `check()` do atualizador do Tauri. A lista de
// releases do GitHub (Configurações → Atualizações) é só histórico: ela pode trazer uma versão velha (0.7.4 sobre a 0.7.5) ou
// uma release sem o instalador desta plataforma, então nunca vira oferta.
//
// Regras (issues #155):
//  - uma checagem só por vez (single-flight): o cartão do canto e a seção das Configurações dividem a mesma promessa;
//  - com uma instalação em andamento, a versão e o progresso ficam fixos até reiniciar ou falhar: uma checagem que volte
//    `null` no meio do download (a 37%) não apaga nada;
//  - download sem `contentLength`: progresso indeterminado (nunca parado em 0%); no `Finished` o texto vira «Instalando…».
// Não importa React nem Tauri: quem usa injeta `checar` e `reiniciar` (e o teste injeta falsos).

export type EventoDownload =
  | { event: "Started"; data: { contentLength?: number } }
  | { event: "Progress"; data: { chunkLength: number } }
  | { event: "Finished" };

/** O que o app usa do `Update` do `@tauri-apps/plugin-updater`. */
export interface AtualizacaoTauri {
  version: string;
  downloadAndInstall(aoEvento: (ev: EventoDownload) => void): Promise<void>;
}

export interface EstadoAtualizacao {
  /** a versão que o atualizador achou (sem o "v"), ou null */
  versao: string | null;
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
  /** `check()` do atualizador do Tauri: a atualização disponível para ESTA plataforma, ou null */
  checar(): Promise<AtualizacaoTauri | null>;
  /** reinicia o app depois de instalar */
  reiniciar(): Promise<void>;
  aoIniciarInstalacao?(versao: string): void;
  aoFalharInstalacao?(erro: unknown): void;
  agora?(): number;
}

export type ResultadoAtualizarAgora = "instalando" | "em-dia";

/** O texto do progresso: «Baixando… 37%», «Baixando…» (tamanho desconhecido) ou «Instalando…». */
export function rotuloProgresso(progresso: number, indeterminado: boolean): string {
  if (progresso >= 100) return "Instalando…";
  return indeterminado ? "Baixando…" : `Baixando… ${progresso}%`;
}

export function criarAtualizador(deps: DepsAtualizador) {
  const agora = deps.agora ?? Date.now;
  let estado: EstadoAtualizacao = { versao: null, progresso: null, indeterminado: false, verificando: false, verificadoEm: null, erro: null };
  let achada: AtualizacaoTauri | null = null;
  let instalandoAgora = false;
  let emVoo: Promise<string | null> | null = null;
  const ouvintes = new Set<() => void>();

  const mudar = (parcial: Partial<EstadoAtualizacao>) => {
    estado = { ...estado, ...parcial };
    ouvintes.forEach((f) => f());
  };

  /** Procura (uma por vez; quem chega no meio recebe a mesma promessa). Devolve a versão achada ou null. */
  function verificar(): Promise<string | null> {
    // instalando: a versão e o progresso ficam como estão
    if (instalandoAgora) return Promise.resolve(achada?.version ?? null);
    if (emVoo) return emVoo;
    mudar({ verificando: true, erro: null });
    const p = (async () => {
      await null; // `emVoo` já está posto quando o resto roda, mesmo se `checar` falhar de imediato
      try {
        const u = await deps.checar();
        // a instalação começou enquanto procurava: o que a procura trouxe não mexe nela
        if (!instalandoAgora) {
          achada = u;
          mudar({ versao: u?.version ?? null });
        }
        return achada?.version ?? null;
      } catch (e) {
        if (!instalandoAgora) mudar({ erro: e instanceof Error ? e.message : String(e) });
        throw e;
      } finally {
        emVoo = null;
        mudar({ verificando: false, verificadoEm: agora() });
      }
    })();
    emVoo = p;
    return p;
  }

  /** Baixa e instala o que foi achado; reinicia no fim. Nunca rejeita: a falha vai para `aoFalharInstalacao`. */
  async function instalar(): Promise<void> {
    const a = achada;
    if (instalandoAgora || !a) return;
    instalandoAgora = true;
    deps.aoIniciarInstalacao?.(a.version);
    mudar({ versao: a.version, progresso: 0, indeterminado: false });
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
    /** Procura só se ninguém procurou ainda (ao abrir as Configurações → Atualizações). */
    verificarSeNecessario(): Promise<string | null> {
      if (estado.verificadoEm !== null || instalandoAgora) return Promise.resolve(estado.versao);
      return verificar();
    },
    instalar,
    atualizarAgora,
    instalando: () => instalandoAgora,
  };
}
