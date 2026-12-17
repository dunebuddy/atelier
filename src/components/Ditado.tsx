import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { Check, Download, Loader2, Mic, Square, Trash2 } from "lucide-react";
import { api } from "../api";
import { bate, combinacao } from "../atalhos";
import * as D from "../ditado";
import { avisar, falhou } from "../ui";
import "../ditado.css";
import { anotar } from "../telemetria";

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

type Campo = HTMLTextAreaElement | HTMLInputElement;
interface Lugar { ini: number; fim: number }

/** Põe o ditado `t` em `texto` no lugar do trecho `ini`–`fim` (igual: só insere), acertando os espaços em volta: nem
 *  palavra grudada, nem espaço dobrado. `cursor` fica logo depois do que entrou. */
export function encaixarDitado(texto: string, { ini, fim }: Lugar, t: string): { texto: string; cursor: number } {
  const dito = t.trim();
  if (!dito) return { texto, cursor: fim };
  const antes = texto.slice(0, ini), depois = texto.slice(fim);
  const e = antes && !/[\s([{“‘]$/.test(antes) ? " " : "";
  const d = depois && !/^[\s.,;:!?…)\]}”’]/.test(depois) ? " " : "";
  return { texto: antes + e + dito + d + depois, cursor: (antes + e + dito).length };
}

/** Rola o campo até o ponto `pos` do texto ficar à vista (mede numa cópia escondida, com a mesma letra e largura). */
function mostrarPonto(el: Campo, pos: number) {
  if (pos >= el.value.length) { el.scrollTop = el.scrollHeight; el.scrollLeft = el.scrollWidth; return; }
  const st = getComputedStyle(el);
  const c = document.createElement("div");
  for (const k of ["fontFamily", "fontSize", "fontWeight", "fontFeatureSettings", "letterSpacing", "lineHeight", "padding", "tabSize"] as const) c.style[k] = st[k];
  const linha = el instanceof HTMLInputElement;
  Object.assign(c.style, { position: "fixed", left: "-9999px", top: "0", visibility: "hidden", boxSizing: "border-box", whiteSpace: linha ? "pre" : "pre-wrap", overflowWrap: "break-word", width: linha ? "max-content" : `${el.clientWidth}px` });
  c.textContent = el.value.slice(0, pos) + "\u200b";
  document.body.append(c);
  const { offsetHeight: h, offsetWidth: w } = c;
  c.remove();
  if (linha) { if (w > el.scrollLeft + el.clientWidth || w < el.scrollLeft) el.scrollLeft = w - el.clientWidth * 0.7; }
  else if (h > el.scrollTop + el.clientHeight || h < el.scrollTop + 24) el.scrollTop = h - el.clientHeight;
}

/** O trecho que ainda está vindo do modelo aparece mais apagado. A caixa de escrever não aceita duas cores: o texto dela
 *  fica transparente e uma cópia, com a mesma letra e no mesmo lugar, é desenhada por cima. Devolve como desfazer. */
function apagarTrecho(el: Campo, { ini, fim }: Lugar): () => void {
  const st = getComputedStyle(el), linha = el instanceof HTMLInputElement;
  const capa = document.createElement("div"), texto = document.createElement("div"), dito = document.createElement("span");
  capa.className = "ditado-capa";
  capa.ariaHidden = "true";
  dito.className = "ditado-vindo";
  dito.textContent = el.value.slice(ini, fim);
  texto.append(el.value.slice(0, ini), dito, el.value.slice(fim) + "\u200b");
  for (const k of ["fontFamily", "fontSize", "fontWeight", "fontStyle", "fontFeatureSettings", "fontVariationSettings", "letterSpacing", "lineHeight", "textAlign", "padding", "tabSize", "color"] as const) texto.style[k] = st[k];
  texto.style.whiteSpace = linha ? "pre" : "pre-wrap";
  capa.append(texto);
  const ajeitar = () => {
    Object.assign(capa.style, { left: `${el.offsetLeft + el.clientLeft}px`, top: `${el.offsetTop + el.clientTop}px`, width: `${el.clientWidth}px`, height: `${el.clientHeight}px` });
    // o campo de uma linha centraliza o texto na altura dele
    if (linha) texto.style.lineHeight = `${el.clientHeight - parseFloat(st.paddingTop) - parseFloat(st.paddingBottom)}px`;
    texto.style.transform = `translate(${-el.scrollLeft}px, ${-el.scrollTop}px)`;
  };
  el.after(capa);
  ajeitar();
  el.dataset.ditadoVindo = "";
  el.addEventListener("scroll", ajeitar);
  const obs = new ResizeObserver(ajeitar);
  obs.observe(el);
  return () => { obs.disconnect(); el.removeEventListener("scroll", ajeitar); capa.remove(); delete el.dataset.ditadoVindo; };
}

/**
 * O campo de um microfone: o ditado entra onde o cursor estava quando começou (e no lugar do que estava selecionado).
 * Enquanto ele roda, o campo fica só de leitura e mostra o texto que já saiu nesse ponto, mais apagado; no fim, `aoTexto` põe o
 * texto e deixa o cursor depois dele. Esc deixa tudo como estava. Campo em que o cursor nunca esteve: entra no fim.
 * Com `guardarRascunho`, o texto parcial é guardado a cada pedaço.
 * Uso: `value={c.mostrado}`, `readOnly={c.ditando}` no campo e `aoParcial`, `controle` e `aoTexto` no `BotaoDitado`;
 * no `aoEnviar`, `c.juntar(t)` dá o texto inteiro para mandar.
 */
export function useCampoDitado(campo: RefObject<Campo | null>, texto: string, setTexto: (t: string) => void, guardarRascunho?: (t: string) => void) {
  const [parcial, setParcial] = useState<string | null>(null);
  const ditandoRef = useRef(false);
  const lugar = useRef<Lugar>({ ini: 0, fim: 0 });
  // o ditado termina numa volta antiga do React: o texto de agora vem daqui
  const atual = useRef(texto);
  atual.current = texto;
  // o campo em que o cursor já esteve (clicar no microfone tira o foco, mas o campo lembra a seleção)
  const visitado = useRef<EventTarget | null>(null);
  useEffect(() => {
    const f = (e: FocusEvent) => { if (e.target === campo.current) visitado.current = e.target; };
    document.addEventListener("focusin", f);
    if (campo.current && document.activeElement === campo.current) visitado.current = campo.current;
    return () => document.removeEventListener("focusin", f);
  }, [campo]);
  const por = (cursor: Lugar) => requestAnimationFrame(() => { const el = campo.current; if (!el) return; el.setSelectionRange(cursor.ini, cursor.fim); mostrarPonto(el, cursor.fim); });

  const aoParcial = (t: string | null) => {
    if (t !== null && !ditandoRef.current) {
      const el = campo.current, fim = atual.current.length;
      lugar.current = el && visitado.current === el ? { ini: el.selectionStart ?? fim, fim: el.selectionEnd ?? fim } : { ini: fim, fim };
    }
    // acabou: com texto, o `aoTexto` vem logo depois e põe o cursor no lugar dele
    if (t === null && ditandoRef.current) por(lugar.current);
    ditandoRef.current = t !== null;
    setParcial(t);
  };
  const juntar = (t: string) => encaixarDitado(atual.current, lugar.current, t).texto;
  const mostrado = parcial === null ? texto : juntar(parcial);
  useLayoutEffect(() => {
    const el = campo.current;
    if (!parcial || !el) return;
    const { cursor } = encaixarDitado(texto, lugar.current, parcial);
    mostrarPonto(el, cursor);
    return apagarTrecho(el, { ini: lugar.current.ini, fim: cursor });
  }, [parcial, texto, campo]);

  // o que já saiu vai para o rascunho enquanto você fala: se o app fechar no meio, está lá ao reabrir
  const salvar = useRef(guardarRascunho);
  salvar.current = guardarRascunho;
  const ditou = useRef(false);
  useEffect(() => {
    if (parcial) { ditou.current = true; salvar.current?.(mostrado); }
    else if (parcial === null && ditou.current) { ditou.current = false; salvar.current?.(texto); }
  }, [parcial, texto, mostrado]);
  const controle = useRef<ControleDitado | null>(null);
  return {
    ditando: parcial !== null,
    mostrado,
    aoParcial,
    controle,
    /** o texto do campo com o ditado no lugar dele */
    juntar,
    aoTexto: (t: string) => {
      const r = encaixarDitado(atual.current, lugar.current, t);
      setTexto(r.texto);
      campo.current?.focus();
      por({ ini: r.cursor, fim: r.cursor });
    },
    /** enviar no meio do ditado: para, transcreve e manda pelo `aoEnviar` do botão. false = não estava ditando */
    enviarDitando: () => controle.current?.enviar() ?? false,
  };
}

/** O que o campo pede ao microfone: `enviar` para a gravação e manda o texto pelo `aoEnviar` (false se parado). */
export interface ControleDitado { enviar: () => boolean }

/**
 * Microfone: clique para falar, clique de novo para parar; o texto vai para `aoTexto`. Sem modelo baixado e escolhido,
 * avisa e leva às Configurações. Esc descarta o ditado. Com `aoParcial`, o campo acompanha o ditado (ver
 * `useCampoDitado`): "" quando começa, o texto que já saiu (streaming), e null quando acaba. Um aviso na parte de
 * baixo da tela diz que o microfone está abrindo e, do primeiro som em diante, mostra o espectro da voz.
 */
export function BotaoDitado({ aoTexto, aoParcial, aoEnviar, controle, titulo = "Ditar por voz" }: {
  aoTexto: (t: string) => void;
  aoParcial?: (t: string | null) => void;
  /** enviar apertado no meio do ditado: o texto transcrito ("" se não saiu nada), para juntar ao campo e mandar */
  aoEnviar?: (t: string) => void;
  controle?: React.MutableRefObject<ControleDitado | null>;
  titulo?: string;
}) {
  useDitado();
  const [fase, setFaseEstado] = useState<Fase>("parado");
  // o atalho (F9) chega aqui pelo registro de microfones abaixo
  const eu = useRef<Microfone>({ el: null, fase: "parado", alternar: () => {}, soltar: () => {} });
  // o registro muda na hora: a próxima tecla pode vir antes de o React redesenhar
  const setFase = (f: Fase) => { eu.current.fase = f; setFaseEstado(f); };
  const botao = useRef<HTMLButtonElement>(null);
  const gravacao = useRef<D.Gravacao | null>(null);
  // streaming: o texto que já saiu enquanto você fala (vai para o campo, ou aparece ao lado do microfone)
  const [parcial, setParcialEstado] = useState("");
  const parcialRef = useRef("");
  const avisarCampo = useRef(aoParcial);
  avisarCampo.current = aoParcial;
  const setParcial = (t: string) => { parcialRef.current = t; setParcialEstado(t); avisarCampo.current?.(t); };
  const acabou = () => { parcialRef.current = ""; setParcialEstado(""); avisarCampo.current?.(null); };
  const stream = useRef<D.DitadoStreaming | null>(null);
  const [recuperando, setRecuperando] = useState(false);
  // enquanto o ditado dura, o modelo não sai da memória
  const soltarModelo = useRef<(() => void) | null>(null);
  const soltar = () => { soltarModelo.current?.(); soltarModelo.current = null; };
  /** larga tudo sem transcrever: Esc, saiu da tela, ou o microfone não abriu */
  const abandonar = () => {
    gravacao.current?.cancelar();
    gravacao.current = null;
    stream.current?.cancelar();
    stream.current = null;
    enviarNoFim.current = false;
    soltar();
  };
  // enviar apertado enquanto grava: ao terminar a transcrição, manda em vez de só pôr no campo
  const enviarNoFim = useRef(false);

  const descartar = () => {
    abandonar();
    setRecuperando(false);
    acabou();
    setFase("parado");
  };

  useEffect(() => {
    if (fase === "parado" || fase === "transcrevendo") return;
    const f = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      descartar();
    };
    window.addEventListener("keydown", f, true);
    return () => window.removeEventListener("keydown", f, true);
  }, [fase]);

  // saiu da tela no meio do ditado: solta o microfone
  useEffect(() => () => abandonar(), []); // eslint-disable-line react-hooks/exhaustive-deps

  const clicar = async () => {
    const fase = eu.current.fase;
    // abrindo: apertar de novo, achando que não pegou, não cancela nem começa outro (Esc cancela)
    if (fase === "transcrevendo" || fase === "abrindo") return;
    if (fase === "mudo") { descartar(); return; }
    if (fase === "gravando") {
      const g = gravacao.current;
      gravacao.current = null;
      if (!g) return;
      setFase("transcrevendo");
      const s = stream.current;
      // telemetria: de parar de falar até o texto pronto (só tempos, nada do que foi dito)
      const parou = performance.now();
      try {
        const audio = g.parar();
        let t: string;
        if (s) {
          t = await s.terminar();
        } else {
          t = audio.length < 16000 * 0.3 ? "" : await D.transcrever(audio);
        }
        anotar("ditado.transcrever", performance.now() - parou, `motor=${s ? "ao_vivo" : "no_fim"} audio_s=${Math.round(audio.length / 16000)}`);
        // o parcial sai e o texto final entra no lugar (o campo junta com o que já tinha)
        acabou();
        const mandar = enviarNoFim.current && aoEnviar;
        enviarNoFim.current = false;
        if (mandar) aoEnviar(t);
        else if (t) aoTexto(t);
        else if (audio.length >= 16000 * 0.3) avisar("Não entendi nada. Tente falar mais perto do microfone.");
      } catch (e) {
        enviarNoFim.current = false;
        falhou(e);
      } finally {
        stream.current = null;
        soltar();
        setRecuperando(false);
        acabou();
        setFase("parado");
      }
      return;
    }
    if (!D.modeloAtual()) {
      avisar("Para ditar, escolha e baixe um modelo em Configurações → Ditado.");
      abrirConfig();
      return;
    }
    if (D.ditandoAgora()) { avisar("Já tem um ditado em andamento: termine ele antes de começar outro."); return; }
    soltarModelo.current = D.segurarModelo();
    setFase("abrindo");
    try {
      const vivo = D.aoVivo(D.modeloAtual());
      // o texto que volta aparece na hora; a fila e a recuperação são do ditarStreaming
      const s = !vivo ? null : D.ditarStreaming({
        aoTexto: (t) => { if (stream.current === s) setParcial(t); },
        aoRecuperar: (sim) => { if (stream.current === s) setRecuperando(sim); },
        aoDesistir: (e) => {
          if (stream.current !== s) return;
          enviarNoFim.current = false; // incompleto: fica no campo para você conferir, não vai sozinho
          falhou(`O ditado parou e não consegui recuperar (${e.message}). O que já tinha saído ficou no campo.`);
          if (eu.current.fase === "gravando") eu.current.alternar();
          // o modelo nem subiu: não adianta gravar
          else if (eu.current.fase !== "transcrevendo") descartar();
        },
      });
      stream.current = s;
      gravacao.current = D.gravar({
        aoPedaco: s?.mandar,
        aoSom: () => {
          setParcial("");
          setFase("gravando");
          if (!vivo) D.preparar(); // carrega o modelo enquanto você fala
        },
        aoMudo: () => {
          setFase("mudo");
          falhou("O microfone abriu, mas não vem som nenhum dele. Veja se está mudo ou se o sistema está usando outro microfone. Se o som voltar, o ditado começa sozinho.");
        },
        aoFalhar: (e) => {
          if (eu.current.fase === "gravando") {
            falhou(`O microfone parou no meio do ditado: ${e.message} O que você já disse vai para o campo.`);
            eu.current.alternar();
            return;
          }
          descartar();
          falhou(`Não consegui usar o microfone: ${e.message}`);
        },
      });
    } catch (e) {
      descartar();
      falhou(e);
    }
  };

  eu.current.el = botao.current;
  eu.current.fase = fase;
  eu.current.alternar = clicar;
  eu.current.soltar = () => {
    if (eu.current.fase === "gravando") { void clicar(); return; }
    if (eu.current.fase === "abrindo") avisar("O microfone ainda estava abrindo e não pegou o que você disse. Segure até aparecer “Ouvindo” e fale.");
    if (eu.current.fase === "abrindo" || eu.current.fase === "mudo") descartar();
  };
  if (controle) controle.current = {
    enviar: () => {
      // microfone ainda abrindo: não há nada ditado, o campo é enviado como está
      if (eu.current.fase !== "gravando" && eu.current.fase !== "transcrevendo") return false;
      enviarNoFim.current = true;
      if (eu.current.fase === "gravando") eu.current.alternar();
      return true;
    },
  };
  useEffect(() => {
    const m = eu.current;
    m.el = botao.current;
    microfones.add(m);
    ouvirAtalhoDoDitado();
    return () => { microfones.delete(m); };
  }, []);

  return (
    <>
    {parcial && !aoParcial && <span className="ditado-parcial" title={parcial}>{parcial.length > 60 ? `…${parcial.slice(-60)}` : parcial}</span>}
    <button
      type="button"
      ref={botao}
      className={`btn-icone ditado-botao ${fase}`}
      title={fase === "gravando" ? `Gravando: clique ou ${combinacao("ditar")} para terminar (Esc descarta o que foi dito)` : fase === "transcrevendo" ? "Transcrevendo…" : fase === "abrindo" ? "Abrindo o microfone… (Esc cancela)" : fase === "mudo" ? "Sem som do microfone: clique para fechar" : titulo}
      onClick={clicar}
    >
      {fase === "transcrevendo" || fase === "abrindo" ? <Loader2 size={15} className="girando" /> : fase === "gravando" || fase === "mudo" ? <Square size={13} /> : <Mic size={15} />}
    </button>
    {fase !== "parado" && createPortal(<AvisoGravando fase={fase} gravacao={gravacao} recuperando={recuperando} envia={!!aoEnviar} />, botao.current?.ownerDocument.body ?? document.body)}
    </>
  );
}

const FAIXAS = 28;

/** O aviso no meio da parte de baixo da tela, do F9 ao texto: em cima, o espectro da voz (mexe quando o microfone
 *  pega) e o que está acontecendo; embaixo, as teclas. `envia`: neste campo o Enter termina e manda. */
function AvisoGravando({ fase, gravacao, recuperando, envia }: { fase: Fase; gravacao: React.RefObject<D.Gravacao | null>; recuperando: boolean; envia: boolean }) {
  const tela = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const c = tela.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const w = c.clientWidth, h = c.clientHeight;
    c.width = Math.round(w * dpr);
    c.height = Math.round(h * dpr);
    const g = c.getContext("2d")!;
    g.scale(dpr, dpr);
    const cor = getComputedStyle(c).color;
    const passo = w / FAIXAS, larg = Math.max(2, passo * 0.55);
    let quadro = 0;
    const desenhar = () => {
      const n = fase === "gravando" ? gravacao.current?.niveis(FAIXAS) : null;
      g.clearRect(0, 0, w, h);
      g.fillStyle = cor;
      for (let i = 0; i < FAIXAS; i++) {
        // parado (transcrevendo) ou silêncio: um tracinho; falando: a barra sobe a partir do meio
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
  }, [fase, gravacao]);
  const texto = fase === "abrindo" ? "Abrindo o microfone…"
    : fase === "mudo" ? "Sem som do microfone"
    : recuperando ? (fase === "gravando" ? "Recuperando… pode continuar falando" : "Recuperando…")
    : fase === "gravando" ? "Ouvindo"
    : "Transcrevendo…";
  const teclas: [string, string][] = fase === "abrindo" ? [["Esc", "cancela"]]
    : fase === "mudo" ? [["Esc", "fecha"]]
    : fase === "gravando" ? [[combinacao("ditar"), "termina"], ["Esc", "descarta"], ...(envia ? [["Enter", "envia"] as [string, string]] : [])]
    : [];
  return (
    <div className={`ditado-aviso ${fase}`} role="status">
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

// ---------- o atalho do ditado ----------
// Um atalho só para todos os microfones: vale o que está gravando; senão o da caixa em que está o cursor (a área
// marcada com data-ditado, ou o bloco em volta do botão); senão o primeiro microfone visível. Toque liga e desliga;
// segurado por mais de meio segundo, grava enquanto a tecla está apertada (solta, transcreve).

/** abrindo: pediu o microfone e ainda não veio som; mudo: abriu, mas só vêm zeros */
type Fase = "parado" | "abrindo" | "mudo" | "gravando" | "transcrevendo";
interface Microfone { el: HTMLButtonElement | null; fase: Fase; alternar: () => void; /** soltou a tecla que estava segurando */ soltar: () => void }
const microfones = new Set<Microfone>();
let ouvindoAtalho = false;

function visivel(el: HTMLElement) {
  return el.isConnected && el.getClientRects().length > 0 && !el.closest("[hidden], .guardada, .dormindo");
}

function escolherMicrofone(): Microfone | undefined {
  const lista = [...microfones].filter((m) => m.el && visivel(m.el));
  const gravando = lista.find((m) => m.fase !== "parado");
  if (gravando) return gravando;
  const foco = document.activeElement;
  if (foco && foco !== document.body) {
    const perto = lista.find((m) => {
      const area = m.el!.closest("[data-ditado]") ?? m.el!.parentElement?.parentElement;
      return area?.contains(foco);
    });
    if (perto) return perto;
  }
  return lista[0];
}

function ouvirAtalhoDoDitado() {
  if (ouvindoAtalho) return;
  ouvindoAtalho = true;
  let segurando: { m: Microfone; desde: number; code: string } | null = null;
  window.addEventListener("keydown", (e) => {
    if (e.repeat && segurando?.code === e.code) { e.preventDefault(); return; }
    if (!bate("ditar", e)) return;
    // no terminal, combinação com Ctrl (se o Paulo mudar para uma) é do shell: fica com ele
    if (/^Ctrl\+/.test(combinacao("ditar")) && document.activeElement?.closest(".xterm")) return;
    // a repetição da tecla que terminou um ditado não começa outro
    if (e.repeat) { e.preventDefault(); e.stopPropagation(); return; }
    const m = escolherMicrofone();
    if (!m) return;
    e.preventDefault();
    e.stopPropagation();
    // apertado de novo enquanto o microfone abre também vale como segurar; a tecla de mentira da lista de ações não
    const comecou = e.isTrusted && (m.fase === "parado" || m.fase === "abrindo");
    m.alternar();
    segurando = comecou ? { m, desde: e.timeStamp, code: e.code } : null;
  }, true);
  // a hora da tecla, não a de agora: com a tela ocupada o keyup chega atrasado, e um toque pareceria segurado
  const soltou = (e: Event) => {
    const s = segurando;
    segurando = null;
    // segurou: soltar para de gravar e transcreve
    if (s && e.timeStamp - s.desde > 500) s.m.soltar();
  };
  window.addEventListener("keyup", (e) => { if (e.code === segurando?.code) soltou(e); }, true);
  // a janela perdeu o foco com a tecla apertada: o keyup não vem mais
  window.addEventListener("blur", (e) => { if (e.target === window) soltou(e); });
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
  // placa de vídeo com memória própria? sem ela, "Placa de vídeo" fica desabilitada (a integrada usa a RAM)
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
  // no Linux, o motor do núcleo acha as placas por Vulkan (depois de baixado)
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
        Fale em vez de escrever (o microfone aparece na conversa com os agentes, no Comando e na captura; o atalho F9 liga e desliga o da caixa em que você está, e segurado grava enquanto segura). Tudo roda nesta máquina: o áudio não
        sai daqui. Baixe um modelo e escolha qual usar; sem modelo, o microfone não grava. A lista de modelos vem do
        repositório do atelier e o app avisa quando aparece um novo.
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
        <select className="campo" value={D.minutosParaDescarregar()} onChange={(e) => D.mudarMinutos(Number(e.target.value))}>
          {TEMPOS.map(([n, nome]) => <option key={n} value={n}>{nome}</option>)}
        </select>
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
      <BotaoDitado aoTexto={(t) => setTexto((x) => (x ? `${x} ${t}` : t))} titulo="Clique e fale; clique de novo para parar" />
      <span className={texto ? "" : "vazio"}>{texto || "Clique no microfone, fale e clique de novo."}</span>
    </div>
  );
}

/** Na barra de status, enquanto o modelo está na memória: nome, quanto a interface cresceu e o tempo até descarregar. */
export function IndicadorDitado({ interfaceRam }: { interfaceRam: number | null }) {
  useDitado();
  const [, setTique] = useState(0);
  const e = D.estadoDitado();
  // a medida da interface vai para o ditado: a diferença desde antes de o modelo subir é o que ele ocupa
  useEffect(() => D.anotarRamInterface(interfaceRam), [interfaceRam]);
  useEffect(() => {
    if (!e) return;
    const t = window.setInterval(() => setTique((n) => n + 1), 15_000);
    return () => window.clearInterval(t);
  }, [e]);
  if (!e) return null;
  // medida de verdade: a interface agora menos a interface antes de o modelo subir (sem a medida de antes, "…")
  const ram = interfaceRam != null && e.ramAntes != null ? Math.max(0, interfaceRam - e.ramAntes) : null;
  const mb = e.memoria != null ? `~${e.memoria} MB` : ram != null ? `~${Math.round(ram / 1048576)} MB` : "";
  const onde = e.dispositivo === "gpu" ? `na placa de vídeo${e.placa ? ` (${e.placa})` : ""}` : "no processador";
  const ocupa = !mb ? "" : e.memoria != null ? `, ocupa ${mb}` : ` (a interface cresceu ${mb} desde que ele subiu)`;
  const min = D.minutosParaDescarregar();
  const ditando = D.ditandoAgora();
  const resta = min > 0 && !ditando ? Math.max(0, Math.ceil((e.ultimoUso + min * 60_000 - Date.now()) / 60_000)) : null;
  // "logo depois do ditado": aparece só enquanto você dita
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
