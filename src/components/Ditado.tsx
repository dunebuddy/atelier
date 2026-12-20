import { useEffect, useLayoutEffect, useRef, useState, type MutableRefObject, type RefObject } from "react";
import { createPortal } from "react-dom";
import { Check, CornerDownRight, Download, Loader2, Mic, Square, Trash2 } from "lucide-react";
import { api } from "../api";
import { bate, combinacao } from "../atalhos";
import * as D from "../ditado";
import {
  capturarAlvoAtivo, criarAlvoCampoTexto, encaixarDitado, registrarEnvioDitado,
  type AlvoCapturado, type CampoTexto, type Lugar,
} from "../ditadoAlvo";
import { notificar } from "../notificacoes";
import { avisar, falhou } from "../ui";
import "../ditado.css";
import { anotar } from "../telemetria";
import { Seletor } from "./Seletor";

export { encaixarDitado };

/** Redesenha quando o ditado muda (modelo escolhido, baixado, carregado, descarregado). */
function useDitado() {
  const [, setN] = useState(0);
  useEffect(() => {
    const f = () => setN((n) => n + 1);
    window.addEventListener("atelier:ditado", f);
    return () => window.removeEventListener("atelier:ditado", f);
  }, []);
}

const abrirConfig = () => window.dispatchEvent(new CustomEvent("atelier:config", { detail: "ditado" }));

// ---------- controlador global do ditado ----------
// Um único ditado para o app inteiro: captura onde está o cursor quando começa (qualquer input, textarea, Tiptap,
// CodeMirror ou terminal — fora de senhas/cofre) e mostra o texto na pílula enquanto se fala. Ao terminar, insere
// tudo de uma vez no alvo capturado (ou avisa com botão "Copiar" se o alvo deixou de existir).

/** abrindo: pediu o microfone e ainda não veio som; mudo: abriu, mas só vêm zeros */
export type FaseDitado = "parado" | "abrindo" | "mudo" | "gravando" | "transcrevendo";

interface Microfone {
  el: HTMLButtonElement | null;
  campo?: RefObject<CampoTexto | null>;
  iniciar: () => void;
}

interface EstadoSessao {
  fase: FaseDitado;
  parcial: string;
  recuperando: boolean;
  alvo: AlvoCapturado | null;
  dono: Microfone | null;
}

const microfones = new Set<Microfone>();
const assinantes = new Set<() => void>();

let sessao: EstadoSessao = { fase: "parado", parcial: "", recuperando: false, alvo: null, dono: null };
let gravacaoAtiva: D.Gravacao | null = null;
let streamAtivo: D.DitadoStreaming | null = null;
let soltarModeloAtivo: (() => void) | null = null;
let enviarNoFim = false;
let ouvindoAtalho = false;

function notificarSessao() {
  assinantes.forEach((f) => f());
}

function mudarSessao(parte: Partial<EstadoSessao>) {
  sessao = { ...sessao, ...parte };
  notificarSessao();
}

function useSessaoDitado(): EstadoSessao {
  const [, setN] = useState(0);
  useEffect(() => {
    const f = () => setN((n) => n + 1);
    assinantes.add(f);
    return () => { assinantes.delete(f); };
  }, []);
  return sessao;
}

function soltarModelo() {
  soltarModeloAtivo?.();
  soltarModeloAtivo = null;
}

function abandonarSessao() {
  gravacaoAtiva?.cancelar();
  gravacaoAtiva = null;
  streamAtivo?.cancelar();
  streamAtivo = null;
  enviarNoFim = false;
  soltarModelo();
}

// cada sessão tem um número: o fim atrasado de uma transcrição antiga nunca mexe numa sessão nova
let sessaoSeq = 0;
const LIMITE_TRANSCRICAO_MS = 35_000;

export function descartarDitado() {
  sessaoSeq++;
  abandonarSessao();
  mudarSessao({ fase: "parado", parcial: "", recuperando: false, alvo: null, dono: null });
}

function avisarAlvoPerdido(texto: string) {
  const previa = texto.length > 90 ? `${texto.slice(0, 89)}…` : texto;
  notificar({
    msg: `O campo onde você estava ditando foi fechado. Texto: “${previa}”`,
    nivel: "aviso",
    assunto: "app",
    acao: {
      rotulo: "Copiar",
      fazer: () => {
        navigator.clipboard?.writeText(texto).then(() => avisar("Texto copiado.")).catch(falhou);
      },
    },
  });
}

function entregarTexto(alvo: AlvoCapturado, texto: string, mandar: boolean) {
  const limpo = texto.trim();
  if (!alvo.vivo()) {
    if (limpo) avisarAlvoPerdido(limpo);
    return;
  }
  if (mandar && alvo.enviar) {
    if (!alvo.enviar(limpo) && limpo) avisarAlvoPerdido(limpo);
    return;
  }
  if (!limpo) return;
  if (alvo.antesDeInserir?.(limpo)) return;
  if (!alvo.inserir(limpo)) avisarAlvoPerdido(limpo);
}

export async function terminarDitado(mandar = false) {
  const fase = sessao.fase;
  if (fase === "transcrevendo" || fase === "abrindo") {
    if (fase === "transcrevendo" && mandar && sessao.alvo?.envia) enviarNoFim = true;
    return;
  }
  if (fase === "mudo") { descartarDitado(); return; }
  if (fase !== "gravando") return;

  const g = gravacaoAtiva;
  gravacaoAtiva = null;
  if (!g) return;

  const alvo = sessao.alvo;
  if (mandar && alvo?.envia) enviarNoFim = true;
  mudarSessao({ fase: "transcrevendo" });

  const s = streamAtivo;
  const minha = ++sessaoSeq;
  const parou = performance.now();
  const parcial = sessao.parcial;
  try {
    const audio = g.parar();
    let t: string;
    let timer = 0;
    const limite = new Promise<never>((_, nao) => {
      timer = window.setTimeout(() => nao(new Error("TEMPO")), LIMITE_TRANSCRICAO_MS);
    });
    try {
      t = await Promise.race([
        s ? s.terminar() : audio.length < 16000 * 0.3 ? Promise.resolve("") : D.transcrever(audio),
        limite,
      ]);
    } catch (e) {
      if (!(e instanceof Error) || e.message !== "TEMPO") throw e;
      if (minha !== sessaoSeq) return; // cancelada (Esc): sem toast nem texto
      // travou: solta o que já saiu (parcial) e destrava a tela
      s?.cancelar();
      if (minha === sessaoSeq && alvo && (sessao.parcial || parcial).trim()) entregarTexto(alvo, sessao.parcial || parcial, false);
      avisar("A transcrição demorou demais e foi interrompida. O que já tinha saído foi para o campo.");
      return;
    } finally {
      window.clearTimeout(timer);
    }
    if (minha !== sessaoSeq) return; // cancelada (Esc) enquanto transcrevia
    anotar("ditado.transcrever", performance.now() - parou, `motor=${s ? "ao_vivo" : "no_fim"} audio_s=${Math.round(audio.length / 16000)}`);
    const deveMandar = enviarNoFim && !!alvo?.envia;
    enviarNoFim = false;
    if (alvo) {
      if (deveMandar || t.trim()) entregarTexto(alvo, t, deveMandar);
      else if (audio.length >= 16000 * 0.3) avisar("Não entendi nada. Tente falar mais perto do microfone.");
    }
  } catch (e) {
    if (minha === sessaoSeq) { enviarNoFim = false; falhou(e); }
  } finally {
    if (minha === sessaoSeq) {
      streamAtivo = null;
      soltarModelo();
      mudarSessao({ fase: "parado", parcial: "", recuperando: false, alvo: null, dono: null });
    }
  }
}

export function iniciarDitadoParaAlvo(alvo: AlvoCapturado, dono: Microfone | null = null) {
  if (sessao.fase !== "parado") {
    if (sessao.fase === "gravando" || sessao.fase === "mudo") void terminarDitado(false);
    else if (sessao.fase === "transcrevendo") descartarDitado(); // clicar no ícone girando destrava
    return;
  }
  if (!D.modeloAtual()) {
    avisar("Para ditar, escolha e baixe um modelo em Configurações → Ditado.");
    abrirConfig();
    return;
  }
  if (D.ditandoAgora()) {
    avisar("Já tem um ditado em andamento: termine ele antes de começar outro.");
    return;
  }
  soltarModeloAtivo = D.segurarModelo();
  enviarNoFim = false;
  mudarSessao({ fase: "abrindo", parcial: "", recuperando: false, alvo, dono });

  try {
    const vivo = D.aoVivo(D.modeloAtual());
    const s = !vivo ? null : D.ditarStreaming({
      aoTexto: (t) => { if (streamAtivo === s) mudarSessao({ parcial: t }); },
      aoRecuperar: (sim) => { if (streamAtivo === s) mudarSessao({ recuperando: sim }); },
      aoDesistir: (e) => {
        if (streamAtivo !== s) return;
        enviarNoFim = false;
        falhou(`O ditado parou e não consegui recuperar (${e.message}). O que já tinha saído vai para o campo.`);
        if (sessao.fase === "gravando") void terminarDitado(false);
        else if (sessao.fase !== "transcrevendo") descartarDitado();
      },
    });
    streamAtivo = s;
    gravacaoAtiva = D.gravar({
      aoPedaco: s?.mandar,
      aoSom: () => {
        if (sessao.fase !== "abrindo" && sessao.fase !== "mudo") return;
        mudarSessao({ fase: "gravando", parcial: sessao.parcial });
        if (!vivo) D.preparar();
      },
      aoMudo: () => {
        if (sessao.fase !== "abrindo") return;
        mudarSessao({ fase: "mudo" });
        falhou("O microfone abriu, mas não vem som nenhum dele. Veja se está mudo ou se o sistema está usando outro microfone. Se o som voltar, o ditado começa sozinho.");
      },
      aoFalhar: (e) => {
        if (sessao.fase === "gravando") {
          falhou(`O microfone parou no meio do ditado: ${e.message} O que você já disse vai para o campo.`);
          void terminarDitado(false);
          return;
        }
        descartarDitado();
        falhou(`Não consegui usar o microfone: ${e.message}`);
      },
    });
  } catch (e) {
    descartarDitado();
    falhou(e);
  }
}

function soltarTeclaSegurada() {
  if (sessao.fase === "gravando") { void terminarDitado(false); return; }
  if (sessao.fase === "abrindo") avisar("O microfone ainda estava abrindo e não pegou o que você disse. Segure até aparecer “Ouvindo” e fale.");
  if (sessao.fase === "abrindo" || sessao.fase === "mudo") descartarDitado();
}

function visivel(el: HTMLElement) {
  return el.isConnected && el.getClientRects().length > 0 && !el.closest("[hidden], .guardada, .dormindo");
}

function microfoneDoElemento(el: HTMLElement | null): Microfone | null {
  if (!el) return null;
  for (const m of microfones) {
    if (m.campo?.current === el) return m;
  }
  return null;
}

function escolherMicrofoneVisivel(): Microfone | undefined {
  const lista = [...microfones].filter((m) => m.el && visivel(m.el));
  return lista[0];
}

/** Ativa os atalhos globais do ditado (F9, Esc e Enter durante a gravação). Idempotente. */
export function ouvirAtalhoDoDitado() {
  if (ouvindoAtalho) return;
  ouvindoAtalho = true;
  let segurando: { desde: number; code: string } | null = null;

  window.addEventListener("keydown", (e) => {
    // 1. Durante um ditado ativo: Esc descarta e Enter termina (envia onde há ação de enviar, só escreve nos demais)
    if (sessao.fase !== "parado") {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        descartarDitado();
        return;
      }
      if (
        e.key === "Enter"
        && !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey
        && !e.isComposing
        && sessao.fase === "gravando"
      ) {
        e.preventDefault();
        e.stopPropagation();
        void terminarDitado(!!sessao.alvo?.envia);
        return;
      }
    }

    // 2. Atalho do ditado (F9 por padrão)
    if (e.repeat && segurando?.code === e.code) { e.preventDefault(); return; }
    if (!bate("ditar", e)) return;
    // no terminal, combinação com Ctrl (se o Paulo mudar para uma) é do shell: fica com ele
    if (/^Ctrl\+/.test(combinacao("ditar")) && document.activeElement?.closest(".xterm")) return;
    // a repetição da tecla que terminou um ditado não começa outro
    if (e.repeat) { e.preventDefault(); e.stopPropagation(); return; }

    if (sessao.fase !== "parado") {
      e.preventDefault();
      e.stopPropagation();
      const comecou = e.isTrusted && sessao.fase === "abrindo";
      if (sessao.fase === "gravando" || sessao.fase === "mudo") void terminarDitado(false);
      segurando = comecou ? { desde: e.timeStamp, code: e.code } : null;
      return;
    }

    const res = capturarAlvoAtivo();
    if (res.tipo === "bloqueado") {
      e.preventDefault();
      e.stopPropagation();
      avisar("Não dá para ditar em campo de senha ou segredo.");
      return;
    }
    if (res.tipo === "alvo") {
      e.preventDefault();
      e.stopPropagation();
      iniciarDitadoParaAlvo(res.alvo, microfoneDoElemento(res.alvo.elemento));
      segurando = e.isTrusted ? { desde: e.timeStamp, code: e.code } : null;
      return;
    }

    // Sem cursor em nenhum campo: mantém o comportamento anterior (usa o primeiro microfone visível)
    const m = escolherMicrofoneVisivel();
    if (!m) return;
    e.preventDefault();
    e.stopPropagation();
    m.iniciar();
    segurando = e.isTrusted ? { desde: e.timeStamp, code: e.code } : null;
  }, true);

  const soltou = (e: Event) => {
    const s = segurando;
    segurando = null;
    if (s && e.timeStamp - s.desde > 500) soltarTeclaSegurada();
  };
  window.addEventListener("keyup", (e) => { if (e.code === segurando?.code) soltou(e); }, true);
  window.addEventListener("blur", (e) => { if (e.target === window) soltou(e); });
}

/**
 * Montado uma vez na raiz do app (e nas janelas destacadas): liga o atalho global do ditado e renderiza a pílula
 * enquanto grava/transcreve.
 */
export function DitadoGlobal() {
  const s = useSessaoDitado();
  useEffect(() => {
    ouvirAtalhoDoDitado();
    return () => {
      if (sessao.fase !== "parado") abandonarSessao();
    };
  }, []);
  if (s.fase === "parado") return null;
  return createPortal(
    <AvisoGravando
      fase={s.fase}
      parcial={s.parcial}
      recuperando={s.recuperando}
      alvo={s.alvo}
    />,
    document.body,
  );
}

// ---------- gancho de campo e botão de microfone ----------

/** O que o campo pede ao microfone: `enviar` para a gravação e manda o texto (false se não estava ditando aqui). */
export interface ControleDitado { enviar: () => boolean }

/**
 * Liga um `<input>` ou `<textarea>` (Conversa, Comando, Captura) ao ditado global.
 * O texto aparece na pílula enquanto se fala e entra no campo de uma vez ao terminar (preservando Ctrl+Z).
 */
export function useCampoDitado(
  campo: RefObject<CampoTexto | null>,
  texto: string,
  _setTexto: (t: string) => void,
  _guardarRascunho?: (t: string) => void,
) {
  const s = useSessaoDitado();
  // o campo em que o cursor já esteve (clicar no microfone tira o foco, mas o campo lembra a seleção)
  const visitado = useRef<EventTarget | null>(null);
  useEffect(() => {
    const f = (e: FocusEvent) => { if (e.target === campo.current) visitado.current = e.target; };
    document.addEventListener("focusin", f);
    if (campo.current && document.activeElement === campo.current) visitado.current = campo.current;
    return () => document.removeEventListener("focusin", f);
  }, [campo]);

  const ditandoAqui = s.fase !== "parado" && !!campo.current && s.alvo?.elemento === campo.current;
  const controle = useRef<ControleDitado | null>(null);
  controle.current = {
    enviar: () => {
      if (!ditandoAqui || (sessao.fase !== "gravando" && sessao.fase !== "transcrevendo")) return false;
      void terminarDitado(true);
      return true;
    },
  };

  return {
    ditando: ditandoAqui,
    mostrado: texto,
    campo,
    visitado,
    controle,
    /** enviar no meio do ditado: para, transcreve e manda pelo `aoEnviar`. false = não estava ditando aqui */
    enviarDitando: () => controle.current?.enviar() ?? false,
  };
}

/**
 * Microfone: clique para falar, clique de novo para parar. Usa o mesmo ditado global do app:
 * - com `campo`, aponta para esse `<input>`/`<textarea>` (e registra `aoEnviar` para o Enter enviar);
 * - sem `campo` (ex.: o teste nas Configurações), entrega o texto diretamente para `aoTexto`.
 */
export function BotaoDitado({
  campo, visitado, aoTexto, aoEnviar, controle, destino, titulo = "Ditar por voz",
}: {
  campo?: RefObject<CampoTexto | null>;
  visitado?: RefObject<EventTarget | null>;
  /** sem `campo`: recebe o texto final. Com `campo`: gancho opcional antes da inserção padrão (retorne true se já tratou) */
  aoTexto?: (t: string, lugar?: Lugar) => boolean | void;
  /** ação de enviar ao apertar Enter durante o ditado (recebe o texto completo do campo já com o ditado) */
  aoEnviar?: (textoFinal: string) => void;
  controle?: MutableRefObject<ControleDitado | null>;
  destino?: string;
  titulo?: string;
}) {
  useDitado();
  const s = useSessaoDitado();
  const botao = useRef<HTMLButtonElement>(null);
  const refs = useRef({ aoTexto, aoEnviar, destino });
  refs.current = { aoTexto, aoEnviar, destino };

  // registra a ação de enviar no próprio elemento do campo (assim F9 com cursor no campo também sabe que Enter envia!)
  useEffect(() => {
    const el = campo?.current;
    if (!el || !aoEnviar) return;
    return registrarEnvioDitado(el, {
      enviar: (t) => refs.current.aoEnviar?.(t),
      destino: refs.current.destino ? () => refs.current.destino! : undefined,
      antesDeInserir: refs.current.aoTexto
        ? (t, lugar) => refs.current.aoTexto!(t, lugar) === true
        : undefined,
    });
  }, [campo, !!aoEnviar]); // eslint-disable-line react-hooks/exhaustive-deps

  const eu = useRef<Microfone>({ el: null, campo, iniciar: () => {} });
  eu.current.el = botao.current;
  eu.current.campo = campo;

  const iniciar = () => {
    const el = campo?.current;
    if (el) {
      const usarCursor = visitado ? visitado.current === el : document.activeElement === el;
      const alvo = criarAlvoCampoTexto(el, usarCursor);
      iniciarDitadoParaAlvo(alvo, eu.current);
      return;
    }
    // sem campo DOM (ex.: TesteDitado nas Configurações)
    const b = botao.current;
    const alvo: AlvoCapturado = {
      elemento: b,
      destino: refs.current.destino ?? "Teste do ditado",
      envia: !!refs.current.aoEnviar,
      vivo: () => !b || b.isConnected,
      aVista: () => !b || visivel(b),
      inserir: (t) => {
        if (b && !b.isConnected) return false;
        refs.current.aoTexto?.(t);
        return true;
      },
      enviar: refs.current.aoEnviar
        ? (t) => {
            if (b && !b.isConnected) return false;
            refs.current.aoEnviar!(t);
            return true;
          }
        : undefined,
    };
    iniciarDitadoParaAlvo(alvo, eu.current);
  };
  eu.current.iniciar = iniciar;

  const ativoAqui = s.fase !== "parado" && (s.dono === eu.current || (!!campo?.current && s.alvo?.elemento === campo.current));
  const fase: FaseDitado = ativoAqui ? s.fase : "parado";

  if (controle) {
    controle.current = {
      enviar: () => {
        if (!ativoAqui || (sessao.fase !== "gravando" && sessao.fase !== "transcrevendo")) return false;
        void terminarDitado(true);
        return true;
      },
    };
  }

  useEffect(() => {
    const m = eu.current;
    m.el = botao.current;
    microfones.add(m);
    ouvirAtalhoDoDitado();
    return () => { microfones.delete(m); };
  }, []);

  const clicar = () => {
    if (ativoAqui) {
      if (sessao.fase === "gravando" || sessao.fase === "mudo") void terminarDitado(false);
      else if (sessao.fase === "transcrevendo") descartarDitado();
      return;
    }
    iniciar();
  };

  return (
    <button
      type="button"
      ref={botao}
      className={`btn-icone ditado-botao ${fase}`}
      title={
        fase === "gravando" ? `Gravando: clique ou ${combinacao("ditar")} para terminar (Esc descarta o que foi dito)`
          : fase === "transcrevendo" ? "Transcrevendo… (clique ou Esc para cancelar)"
          : fase === "abrindo" ? "Abrindo o microfone… (Esc cancela)"
          : fase === "mudo" ? "Sem som do microfone: clique para fechar"
          : titulo
      }
      onClick={clicar}
    >
      {fase === "transcrevendo" || fase === "abrindo" ? <Loader2 size={15} className="girando" /> : fase === "gravando" || fase === "mudo" ? <Square size={13} /> : <Mic size={15} />}
    </button>
  );
}

// ---------- a pílula flutuante ----------

const FAIXAS = 28;

/**
 * A pílula no meio da parte de baixo da tela, do F9 ao texto:
 * - mostra o destino quando o campo não está à vista (ou avisa se foi fechado);
 * - mostra o texto que está sendo dito, crescendo até um limite e rolando sempre para o fim;
 * - mostra o espectro da voz, o estado e as teclas (só mostra "Enter envia" onde o campo tem ação de enviar).
 */
export function AvisoGravando({ fase, parcial, recuperando, alvo }: {
  fase: FaseDitado;
  parcial: string;
  recuperando: boolean;
  alvo: AlvoCapturado | null;
}) {
  const tela = useRef<HTMLCanvasElement>(null);
  const caixaTexto = useRef<HTMLDivElement>(null);
  const [situacaoAlvo, setSituacaoAlvo] = useState<"visivel" | "oculto" | "fechado">(() => {
    if (!alvo) return "visivel";
    if (!alvo.vivo()) return "fechado";
    return alvo.aVista() ? "visivel" : "oculto";
  });

  // acompanha se o campo saiu da vista (trocou de aba, rolou para fora) ou foi fechado
  useEffect(() => {
    if (!alvo) return;
    const checar = () => {
      if (!alvo.vivo()) setSituacaoAlvo("fechado");
      else setSituacaoAlvo(alvo.aVista() ? "visivel" : "oculto");
    };
    checar();
    const id = window.setInterval(checar, 300);
    window.addEventListener("scroll", checar, true);
    window.addEventListener("resize", checar);
    return () => {
      window.clearInterval(id);
      window.removeEventListener("scroll", checar, true);
      window.removeEventListener("resize", checar);
    };
  }, [alvo]);

  // rola o texto parcial sempre para o final conforme vai crescendo
  useLayoutEffect(() => {
    const el = caixaTexto.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [parcial]);

  useEffect(() => {
    const c = tela.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const w = c.clientWidth || 168, h = c.clientHeight || 28;
    c.width = Math.round(w * dpr);
    c.height = Math.round(h * dpr);
    const g = c.getContext("2d");
    if (!g) return;
    g.scale(dpr, dpr);
    const cor = getComputedStyle(c).color || "#f2f2f4";
    const passo = w / FAIXAS, larg = Math.max(2, passo * 0.55);
    let quadro = 0;
    const desenhar = () => {
      const n = fase === "gravando" ? gravacaoAtiva?.niveis(FAIXAS) : null;
      g.clearRect(0, 0, w, h);
      g.fillStyle = cor;
      for (let i = 0; i < FAIXAS; i++) {
        const v = n ? n[i] : 0;
        const alt = Math.max(3, v * h);
        const x = i * passo + (passo - larg) / 2;
        g.globalAlpha = 0.45 + 0.55 * v;
        g.beginPath();
        g.roundRect(x, (h - alt) / 2, larg, alt, larg / 2);
        g.fill();
      }
      quadro = requestAnimationFrame(desenhar);
    };
    desenhar();
    return () => cancelAnimationFrame(quadro);
  }, [fase]);

  const texto = fase === "abrindo" ? "Abrindo o microfone…"
    : fase === "mudo" ? "Sem som do microfone"
    : recuperando ? (fase === "gravando" ? "Recuperando… pode continuar falando" : "Recuperando…")
    : fase === "gravando" ? "Ouvindo"
    : "Transcrevendo…";
  const envia = !!alvo?.envia;
  const teclas: [string, string][] = fase === "abrindo" ? [["Esc", "cancela"]]
    : fase === "mudo" ? [["Esc", "fecha"]]
    : fase === "gravando" ? [[combinacao("ditar"), "termina"], ["Esc", "descarta"], ...(envia ? [["Enter", "envia"] as [string, string]] : [])]
    : [];

  return (
    <div className={`ditado-aviso ${fase}${parcial ? " com-texto" : ""}`} role="status">
      {alvo && situacaoAlvo !== "visivel" && (
        <div className={`ditado-aviso-destino${situacaoAlvo === "fechado" ? " fechado" : ""}`}>
          <CornerDownRight size={12} />
          <span>
            {situacaoAlvo === "fechado"
              ? `Campo fechado (${alvo.destino}) · ao terminar você poderá copiar`
              : `Vai para: ${alvo.destino}`}
          </span>
        </div>
      )}
      {parcial && (
        <div ref={caixaTexto} className="ditado-aviso-parcial">{parcial}</div>
      )}
      <div className="ditado-aviso-linha">
        <span className="ditado-aviso-ponto" />
        <canvas ref={tela} className="ditado-espectro" />
        <span className="ditado-aviso-texto">{texto}</span>
      </div>
      {teclas.length > 0 && (
        <div className="ditado-aviso-teclas">
          {teclas.map(([tecla, faz]) => <span key={faz}><kbd>{tecla}</kbd> {faz}</span>)}
        </div>
      )}
    </div>
  );
}

const TEMPOS: [number, string][] = [[-1, "Logo depois do ditado"], [1, "depois de 1 minuto"], [5, "depois de 5 minutos"], [10, "depois de 10 minutos"], [15, "depois de 15 minutos"], [30, "depois de 30 minutos"], [0, "Nunca (fica carregado)"]];

/** Configurações → Ditado: a lista de modelos; baixar, escolher, apagar; quanto tempo o modelo fica na memória. */
export function SecaoDitado() {
  useDitado();
  const [baixando, setBaixando] = useState<{ id: string; fracao: number } | null>(null);
  const [apagando, setApagando] = useState<string | null>(null);
  const escolhido = D.modeloEscolhido();
  const baixados = D.baixados();
  const carregado = D.estadoDitado();
  const [placas, setPlacas] = useState<{ nome: string; vram_mb: number; dedicada: boolean }[] | null>(null);
  const [webgpu, setWebgpu] = useState<string | null>(null);
  useEffect(() => {
    api.placasDeVideo().then(setPlacas).catch(() => setPlacas([]));
    const gpu = (navigator as Navigator & { gpu?: { requestAdapter: () => Promise<{ info?: { description?: string; vendor?: string } } | null> } }).gpu;
    if (!gpu) { setWebgpu(""); return; }
    gpu.requestAdapter().then((a) => setWebgpu(a ? a.info?.description || a.info?.vendor || "placa" : "")).catch(() => setWebgpu(""));
  }, []);
  const dedicada = placas?.find((p) => p.dedicada) ?? null;
  const podeGpu = !!dedicada && webgpu !== "" && webgpu !== null;
  const motivo = placas === null || webgpu === null ? "procurando a placa de vídeo…"
    : !dedicada ? `sem placa de vídeo dedicada (${placas.map((p) => p.nome).join(", ") || "nenhuma achada"}: usa a própria RAM, não economiza nada)`
    : webgpu === "" ? "o WebView desta máquina não tem WebGPU" : "";
  const forcar = D.forcarProcessador();
  const noNucleo = D.streamingNativo();
  const temNativo = D.catalogo().some((m) => m.motor === "transcribe" && baixados.includes(m.id));
  const [nativas, setNativas] = useState<D.Placa[] | null>(null);
  useEffect(() => {
    if (noNucleo && temNativo) D.placasNativas().then(setNativas).catch(() => setNativas([]));
    else setNativas(null);
  }, [noNucleo, temNativo]);
  const placa = noNucleo ? nativas?.[0]?.nome : podeGpu ? dedicada?.nome : undefined;
  const semPlaca = noNucleo ? (nativas?.length === 0 ? "Não achei placa de vídeo com Vulkan." : "") : podeGpu ? "" : `Placa de vídeo indisponível: ${motivo}.`;

  const baixar = async (m: D.ModeloDitado) => {
    setBaixando({ id: m.id, fracao: 0 });
    try {
      await D.baixar(m, (fracao) => setBaixando({ id: m.id, fracao }));
      if (!D.modeloEscolhido()) D.escolher(m.id);
      avisar(`${m.nome} baixado.`);
    } catch (e) {
      falhou(`Não consegui baixar ${m.nome}: ${e instanceof Error ? e.message : e}`);
    } finally {
      setBaixando(null);
    }
  };

  const apagar = async (m: D.ModeloDitado) => {
    setApagando(m.id);
    try {
      await D.apagar(m);
      avisar(`${m.nome} apagado do disco.`);
    } catch (e) {
      falhou(e);
    } finally {
      setApagando(null);
    }
  };

  return (
    <>
      <h3>Ditado</h3>
      <p className="dica">
        Fale em vez de escrever em qualquer campo do app: aperte {combinacao("ditar")} onde estiver o cursor para começar
        e de novo para terminar (segurado, grava enquanto segura; Esc descarta). O texto aparece na pílula enquanto você
        fala e entra no campo de uma vez ao terminar. Tudo roda nesta máquina: o áudio não sai daqui.
      </p>
      <div className="ditado-modelos">
        <label className={`ditado-modelo${!escolhido ? " escolhido" : ""}`}>
          <input type="radio" checked={!escolhido} onChange={() => D.escolher("")} />
          <div className="ditado-info"><strong>Nenhum</strong><small>Sem ditado.</small></div>
        </label>
        {D.catalogo().map((m) => {
          const tem = baixados.includes(m.id);
          const b = baixando?.id === m.id ? baixando : null;
          return (
            <label key={m.id} className={`ditado-modelo${escolhido === m.id ? " escolhido" : ""}${tem ? "" : " sem"}`}>
              <input type="radio" checked={escolhido === m.id} disabled={!tem} onChange={() => D.escolher(m.id)} />
              <div className="ditado-info">
                <strong>{m.nome}{m.recomendado && <span className="tag cor-green">recomendado</span>}{carregado?.modelo.id === m.id && <span className="tag cor-blue">na memória</span>}</strong>
                <small>
                  {m.nota} · {m.idiomas} · download ~{m.tamanho_mb >= 1000 ? `${(m.tamanho_mb / 1000).toFixed(1)} GB` : `${m.tamanho_mb} MB`}
                  {D.memoriaMedida(m) != null && ` · carregado ocupa ~${D.memoriaMedida(m)} MB`}
                </small>
                {b && <span className="ditado-barra"><span style={{ width: `${Math.round(b.fracao * 100)}%` }} /></span>}
              </div>
              {tem ? (
                <span className="ditado-acoes">
                  <span className="ditado-ok"><Check size={13} /> baixado</span>
                  <button className="btn-icone" title="Apagar do disco" disabled={apagando === m.id} onClick={(e) => { e.preventDefault(); apagar(m); }}><Trash2 size={14} /></button>
                </span>
              ) : (
                <button className="btn" disabled={!!baixando} onClick={(e) => { e.preventDefault(); baixar(m); }}>
                  {b ? <><Loader2 size={13} className="girando" /> {Math.round(b.fracao * 100)}%</> : <><Download size={13} /> Baixar</>}
                </button>
              )}
            </label>
          );
        })}
      </div>

      <h4>Onde o modelo roda</h4>
      <label className="ditado-tempo">
        <input type="checkbox" checked={forcar} style={{ accentColor: "var(--acento)" }} onChange={(e) => D.mudarForcarProcessador(e.target.checked)} />
        Forçar no processador (não usar a placa de vídeo)
      </label>
      <p className="dica">
        {forcar ? "O ditado fica no processador, mesmo com placa de vídeo."
          : semPlaca ? `${semPlaca} O ditado fica no processador.`
          : <>Com placa de vídeo, o ditado usa ela{placa ? ` (aqui, ${placa})` : ""}. Se ela falhar, passa sozinho para o processador e avisa.</>}
        {!forcar && !semPlaca && (noNucleo
          ? " No Linux, só o Cohere Transcribe usa a placa; os outros modelos rodam no processador."
          : " O Parakeet e o Whisper usam na placa um arquivo maior (o Parakeet, ~2,4 GB): baixados antes para o processador, continuam nele até você baixar de novo.")}
      </p>

      <h4>Memória</h4>
      <p className="dica">
        Baixar só guarda no disco; o modelo carrega quando você dita e sai da memória depois de um tempo sem uso, que só
        começa a contar quando o ditado termina (a barra de status mostra enquanto ele está carregado, com a memória medida de verdade).
      </p>
      <label className="ditado-tempo">
        Descarregar
        <Seletor className="campo" value={D.minutosParaDescarregar()} aoMudar={(v) => D.mudarMinutos(Number(v))}>
          {TEMPOS.map(([n, nome]) => <option key={n} value={n}>{nome}</option>)}
        </Seletor>
        {D.minutosParaDescarregar() >= 0 && "sem uso"}
      </label>
      {carregado && <button className="btn" style={{ marginTop: 10 }} disabled={D.ditandoAgora()} title={D.ditandoAgora() ? "Espere o ditado terminar" : undefined} onClick={D.descarregar}>Descarregar agora</button>}

      <h4>Testar</h4>
      <TesteDitado />
    </>
  );
}

function TesteDitado() {
  const [texto, setTexto] = useState("");
  return (
    <div className="ditado-teste">
      <BotaoDitado aoTexto={(t) => setTexto((x) => (x ? `${x} ${t}` : t))} destino="Teste do ditado" titulo="Clique e fale; clique de novo para parar" />
      <span className={texto ? "" : "vazio"}>{texto || "Clique no microfone, fale e clique de novo."}</span>
    </div>
  );
}

/** Na barra de status, enquanto o modelo está na memória: nome, quanto a interface cresceu e o tempo até descarregar. */
export function IndicadorDitado({ interfaceRam }: { interfaceRam: number | null }) {
  useDitado();
  const [, setTique] = useState(0);
  const e = D.estadoDitado();
  useEffect(() => D.anotarRamInterface(interfaceRam), [interfaceRam]);
  useEffect(() => {
    if (!e) return;
    const t = window.setInterval(() => setTique((n) => n + 1), 15_000);
    return () => window.clearInterval(t);
  }, [e]);
  if (!e) return null;
  const ram = interfaceRam != null && e.ramAntes != null ? Math.max(0, interfaceRam - e.ramAntes) : null;
  const mb = e.memoria != null ? `~${e.memoria} MB` : ram != null ? `~${Math.round(ram / 1048576)} MB` : "";
  const onde = e.dispositivo === "gpu" ? `na placa de vídeo${e.placa ? ` (${e.placa})` : ""}` : "no processador";
  const ocupa = !mb ? "" : e.memoria != null ? `, ocupa ${mb}` : ` (a interface cresceu ${mb} desde que ele subiu)`;
  const min = D.minutosParaDescarregar();
  const ditando = D.ditandoAgora();
  const resta = min > 0 && !ditando ? Math.max(0, Math.ceil((e.ultimoUso + min * 60_000 - Date.now()) / 60_000)) : null;
  return (
    <button
      className="bs-medida ditado-indicador"
      disabled={ditando}
      onClick={D.descarregar}
      title={`Ditado: ${e.modelo.nome} carregado ${onde}${ocupa}${resta != null ? ` · descarrega em ${resta} min sem uso` : ""}. ${ditando ? "Fica na memória até o ditado terminar." : "Clique para descarregar agora."}`}
    >
      <Mic size={12} /> {e.modelo.nome}{mb && ` · ${mb}`}{e.dispositivo === "gpu" ? " · placa" : ""}{resta != null ? ` · ${resta} min` : ""}
    </button>
  );
}
