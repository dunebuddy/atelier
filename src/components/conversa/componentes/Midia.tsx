// Tocadores de áudio e de vídeo para arquivos do computador, com os controles no visual do app.
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode, type RefObject } from "react";
import { AudioLines, Clapperboard, Maximize, Minimize, Pause, Play, Volume2, VolumeX } from "lucide-react";
import { caminhoLocal, urlDaImagem, urlDaMidia } from "../../../api";
import { ComCopiar } from "./Copiar";

export interface Marca { inicio: number; fim?: number; legenda: string }

const relogio = (s: number) => {
  const t = Math.max(0, Math.floor(s)), h = Math.floor(t / 3600), m = Math.floor(t / 60) % 60;
  return `${h ? `${h}:${String(m).padStart(2, "0")}` : m}:${String(t % 60).padStart(2, "0")}`;
};
const local = (c: string) => (/^file:/i.test(c) ? caminhoLocal(c) ?? c : c);

/** O estado do `<audio>`/`<video>`, preso ao trecho de `inicio` a `fim` (sem eles, o arquivo inteiro). */
function useMidia(ref: RefObject<HTMLMediaElement | null>, inicio = 0, fim?: number) {
  const [tocando, setTocando] = useState(false);
  const [t, setT] = useState(inicio);
  const [total, setTotal] = useState(0);
  const [taxa, setTaxa] = useState(1);
  const [volume, setVolume] = useState(1);
  const [mudo, setMudo] = useState(false);
  const [falhou, setFalhou] = useState(false);
  const ate = Math.min(fim ?? Infinity, total || Infinity);

  useEffect(() => {
    const m = ref.current;
    if (!m) return;
    let quadro = 0;
    const agora = () => {
      if (fim !== undefined && m.currentTime >= fim) { m.pause(); if (m.currentTime > fim) m.currentTime = fim; }
      setT(Math.max(m.currentTime, inicio));
    };
    const seguir = () => { agora(); if (!m.paused) quadro = requestAnimationFrame(seguir); };
    const ouvir: Record<string, () => void> = {
      play: () => { if (m.currentTime < inicio || (fim !== undefined && m.currentTime >= fim - 0.05)) m.currentTime = inicio; setTocando(true); quadro = requestAnimationFrame(seguir); },
      pause: () => setTocando(false),
      timeupdate: agora,
      durationchange: () => setTotal(Number.isFinite(m.duration) ? m.duration : 0),
      ratechange: () => setTaxa(m.playbackRate),
      volumechange: () => { setVolume(m.volume); setMudo(m.muted); },
      error: () => setFalhou(true),
    };
    for (const [e, f] of Object.entries(ouvir)) m.addEventListener(e, f);
    ouvir.durationchange();
    if (m.error) setFalhou(true);
    return () => { cancelAnimationFrame(quadro); for (const [e, f] of Object.entries(ouvir)) m.removeEventListener(e, f); };
  }, [ref, inicio, fim]);

  const ir = useCallback((para: number) => {
    const m = ref.current;
    if (!m) return;
    m.currentTime = Math.min(Math.max(para, inicio), Math.min(fim ?? Infinity, m.duration || para));
    setT(m.currentTime);
  }, [ref, inicio, fim]);
  const soltar = () => void ref.current?.play().catch(() => {});
  const tocar = () => { const m = ref.current; if (!m) return; if (m.paused) soltar(); else m.pause(); };

  return {
    tocando, t, taxa, volume, mudo, falhou, ir, tocar,
    inicio, fim: Number.isFinite(ate) ? ate : inicio,
    saltar: (para: number) => { ir(para); soltar(); },
    mudarTaxa: (x: number) => { if (ref.current) ref.current.playbackRate = x; },
    mudarVolume: (x: number) => { if (ref.current) { ref.current.volume = x; ref.current.muted = x === 0; } },
    calar: () => { if (ref.current) ref.current.muted = !ref.current.muted; },
  };
}
type Midia = ReturnType<typeof useMidia>;

/** Arrastar, clicar e teclado numa barra de tempo. */
function barraDeTempo(m: Midia) {
  const passo = Math.max(0, m.fim - m.inicio);
  const no = (e: PointerEvent<HTMLElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    m.ir(m.inicio + passo * Math.min(Math.max((e.clientX - r.left) / r.width, 0), 1));
  };
  return {
    role: "slider", tabIndex: 0, "aria-label": "Tempo",
    "aria-valuemin": 0, "aria-valuemax": Math.round(passo), "aria-valuenow": Math.round(m.t - m.inicio), "aria-valuetext": `${relogio(m.t - m.inicio)} de ${relogio(passo)}`,
    onPointerDown: (e: PointerEvent<HTMLElement>) => { e.currentTarget.setPointerCapture(e.pointerId); no(e); },
    onPointerMove: (e: PointerEvent<HTMLElement>) => { if (e.currentTarget.hasPointerCapture(e.pointerId)) no(e); },
    onKeyDown: (e: KeyboardEvent) => {
      const para = { ArrowLeft: m.t - 5, ArrowRight: m.t + 5, Home: m.inicio, End: m.fim }[e.key];
      if (para !== undefined) { e.preventDefault(); e.stopPropagation(); m.ir(para); }
      else if (e.key === " ") { e.preventDefault(); m.tocar(); }
    },
  };
}

function Controles({ m, children }: { m: Midia; children?: ReactNode }) {
  return (
    <div className="nc-controles">
      <button type="button" className="nc-tocar" aria-label={m.tocando ? "Pausar" : "Tocar"} onClick={m.tocar}>{m.tocando ? <Pause size={15} /> : <Play size={15} />}</button>
      <span className="nc-relogio">{relogio(m.t - m.inicio)} / {relogio(m.fim - m.inicio)}</span>
      <span className="nc-vao" />
      <div className="nc-taxas" role="group" aria-label="Velocidade">
        {[1, 1.5, 2].map((x) => <button key={x} type="button" className={m.taxa === x ? "atual" : ""} aria-pressed={m.taxa === x} onClick={() => m.mudarTaxa(x)}>{String(x).replace(".", ",")}x</button>)}
      </div>
      <span className="nc-som">
        <button type="button" className="btn-icone mini" aria-label={m.mudo ? "Ligar o som" : "Calar"} onClick={m.calar}>{m.mudo || m.volume === 0 ? <VolumeX size={15} /> : <Volume2 size={15} />}</button>
        <input type="range" className="nc-volume" aria-label="Volume" min={0} max={1} step={0.05} value={m.mudo ? 0 : m.volume} onChange={(e) => m.mudarVolume(+e.target.value)} />
      </span>
      {children}
    </div>
  );
}

/** O nome do arquivo (ou o título); o botão de copiar o caminho só aparece com o mouse em cima. */
const Arquivo = ({ caminho, titulo, icone }: { caminho: string; titulo?: string; icone: ReactNode }) => (
  <ComCopiar texto={() => caminho} titulo="Copiar o caminho">
    <div className="nc-arquivo" title={caminho}>{icone}<b>{titulo ?? caminho.split(/[\\/]/).pop()}</b></div>
  </ComCopiar>
);

const Falha = ({ caminho }: { caminho: string }) => <p className="nc-fraco">Não consegui abrir este arquivo: <code>{caminho}</code></p>;

function Marcas({ marcas, m, rotulo }: { marcas: Marca[]; m: Midia; rotulo: string }) {
  if (!marcas.length) return null;
  return (
    <ol className="nc-marcas" aria-label={rotulo}>
      {marcas.map((x, i) => {
        const fim = x.fim ?? marcas[i + 1]?.inicio ?? Infinity;
        return (
          <li key={i}>
            <button type="button" className={m.t >= x.inicio && m.t < fim ? "atual" : ""} onClick={() => m.saltar(x.inicio)}>
              <span>{relogio(x.inicio - m.inicio)}</span>{x.legenda}
            </button>
          </li>
        );
      })}
    </ol>
  );
}

// ---------- áudio ----------

const BARRAS = 120;
/** acima disso a forma de onda não é calculada (o arquivo inteiro teria de entrar na memória) */
const ONDA_MAX = 20 * 1024 * 1024;

/** A forma de onda de verdade: o maior pico de cada fatia do arquivo. */
function useOnda(src: string) {
  const [picos, setPicos] = useState<number[]>([]);
  useEffect(() => {
    const desistir = new AbortController();
    void (async () => {
      const r = await fetch(src, { signal: desistir.signal });
      if (!r.ok || Number(r.headers.get("content-length")) > ONDA_MAX) { desistir.abort(); return; }
      const som = await new OfflineAudioContext(1, 1, 22050).decodeAudioData(await r.arrayBuffer());
      const c = som.getChannelData(0), n = Math.floor(c.length / BARRAS);
      const p = Array.from({ length: BARRAS }, (_, i) => { let max = 0; for (let j = i * n; j < (i + 1) * n; j++) max = Math.max(max, Math.abs(c[j])); return max; });
      const teto = Math.max(...p) || 1;
      if (!desistir.signal.aborted) setPicos(p.map((x) => x / teto));
    })().catch(() => {}); // sem a onda, a barra continua servindo
    return () => desistir.abort();
  }, [src]);
  return picos;
}

export function Audio({ caminho: escrito, titulo, marcas }: { caminho: string; titulo?: string; marcas: Marca[] }) {
  const caminho = local(escrito), src = urlDaMidia(caminho);
  const ref = useRef<HTMLAudioElement>(null);
  const m = useMidia(ref);
  const picos = useOnda(src);
  const passou = m.fim ? m.t / m.fim : 0;
  const x = (s: number) => (Math.min(s, m.fim) / m.fim) * BARRAS * 5;
  return (
    <div className="nc-cartao nc-pilha">
      <Arquivo caminho={caminho} titulo={titulo} icone={<AudioLines size={15} />} />
      <audio ref={ref} src={src} preload="metadata" />
      {m.falhou ? <Falha caminho={caminho} /> : <>
        <div className="nc-onda" {...barraDeTempo(m)}>
          <svg viewBox={`0 0 ${BARRAS * 5} 100`} preserveAspectRatio="none" aria-hidden="true">
            {m.fim > 0 && marcas.map((t, i) => t.fim !== undefined && <rect key={i} className="trecho" x={x(t.inicio)} width={Math.max(0, x(t.fim) - x(t.inicio))} y={0} height={100} />)}
            {Array.from({ length: BARRAS }, (_, i) => { const a = Math.max((picos[i] ?? 0) * 88, 3); return <rect key={i} className={i / BARRAS < passou ? "passou" : "falta"} x={i * 5 + 1} width={3} y={50 - a / 2} height={a} />; })}
          </svg>
          <i style={{ left: `${passou * 100}%` }} />
        </div>
        <Controles m={m} />
        <Marcas marcas={marcas} m={m} rotulo="Trechos marcados" />
      </>}
    </div>
  );
}

// ---------- vídeo ----------

export function Video({ caminho: escrito, titulo, marcas, inicio, fim, capa }: {
  caminho: string; titulo?: string; marcas: Marca[]; inicio?: number; fim?: number; capa?: string;
}) {
  const caminho = local(escrito);
  const ref = useRef<HTMLVideoElement>(null);
  const caixa = useRef<HTMLDivElement>(null);
  const m = useMidia(ref, inicio, fim);
  const [cheia, setCheia] = useState(false);
  useEffect(() => {
    const ver = () => setCheia(document.fullscreenElement === caixa.current);
    document.addEventListener("fullscreenchange", ver);
    return () => document.removeEventListener("fullscreenchange", ver);
  }, []);
  // no trecho, só os capítulos que caem dentro dele (o que já estava correndo começa junto com o trecho)
  const dentro = inicio === undefined && fim === undefined ? marcas : marcas
    .filter((c, i) => c.inicio < (fim ?? Infinity) && (c.fim ?? marcas[i + 1]?.inicio ?? Infinity) > (inicio ?? 0))
    .map((c) => ({ ...c, inicio: Math.max(c.inicio, inicio ?? 0) }));
  const passo = m.fim - m.inicio;
  const em = (s: number) => `${passo > 0 ? Math.min(100, Math.max(0, ((s - m.inicio) / passo) * 100)) : 0}%`;
  return (
    <div className="nc-cartao nc-pilha">
      <Arquivo caminho={caminho} titulo={titulo} icone={<Clapperboard size={15} />} />
      {(inicio !== undefined || fim !== undefined) && <p className="nc-fraco">Mostrando só o trecho de {relogio(inicio ?? 0)} a {relogio(fim ?? m.fim)}.</p>}
      <div className={`nc-video${cheia ? " cheia" : ""}`} ref={caixa} hidden={m.falhou}>
        <div className="quadro">
          <video ref={ref} src={urlDaMidia(caminho)} poster={capa ? urlDaImagem(local(capa)) : undefined} preload="metadata" playsInline onClick={m.tocar} />
          {!m.tocando && <button type="button" className="grande" aria-label="Tocar o vídeo" onClick={m.tocar}><Play size={26} /></button>}
        </div>
        <div className="nc-barra-tempo" {...barraDeTempo(m)}>
          <span><b style={{ width: em(m.t) }} /></span>
          {dentro.slice(1).map((c, i) => <u key={i} style={{ left: em(c.inicio) }} title={c.legenda} />)}
          <i style={{ left: em(m.t) }} />
        </div>
        <Controles m={m}>
          <button type="button" className="btn-icone mini" aria-label={cheia ? "Sair da tela cheia" : "Tela cheia"} onClick={() => void (cheia ? document.exitFullscreen() : caixa.current?.requestFullscreen())}>{cheia ? <Minimize size={15} /> : <Maximize size={15} />}</button>
        </Controles>
      </div>
      {m.falhou ? <Falha caminho={caminho} /> : <Marcas marcas={dentro} m={m} rotulo="Capítulos" />}
    </div>
  );
}
