import { lazy, memo, Suspense, useEffect, useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Braces, MessageSquareDot, Pencil, ExternalLink, Globe, MessageSquare, MessagesSquare, Monitor, Undo2,
} from "lucide-react";
import { destacarEmJanela, devolverAba, ROTA_SOLTA } from "./JanelaSolta";
import { PortalTela } from "./PortalTela";
import { Site } from "./Site";
import { TelaCofre } from "./Cofre";
import { createPortal } from "react-dom";
import { combinacao, dispararAtalho } from "../atalhos";
import { PaginaConsulta } from "./Consultas";
import { Quebrou } from "./Quebrou";
import {
  ArrowLeftToLine, Bot, ChevronDown, ChevronLeft, ChevronRight, Columns2, FolderOpen, FolderTree, GalleryHorizontalEnd, LayoutPanelLeft, List,
  Maximize2, Minimize2, PanelRightClose, PanelRightOpen, PanelTop, Pin, PinOff, Rows2, SquareTerminal, X,
} from "lucide-react";
import { Esquema, Visao } from "../api";
import * as P from "../painel";
import { EstadoPainel, Janela, Lugar, Modo, rotaDe } from "../painel";
import { Rota } from "../ui";
import { ConfigTipo } from "./ConfigTipo";
import { ArvoreArquivos, Explorador } from "./Explorador";
import { Lixeira } from "./Lixeira";
import { PaginaItem } from "./PaginaItem";
import { BotaoTerminal, TerminalJanela } from "./Terminal";
import { Chat } from "./chat/Chat";
import { AbaConversa } from "./conversa/AbaConversa";
import { abaConversaProtegida, assinarAtividadeConversas, DORMIR_CONVERSA_MS } from "./conversa/cacheConversa";
import { BotaoConversa } from "./conversa/Botao";
import { notificarAbaConversaFechada } from "./conversa/daConversa";
import { assinarBandeja, estaNaBandeja } from "../bandeja";
import { itemDa } from "../bancadas";
import { desmarcarNaoLida, ehNaoLida, estadoDaSessao, marcarNaoLida, pendenciasDe } from "../agentes";
import { VisaoTela } from "./Visao";
import { VisivelContext } from "../visivel";
import { useTrocaDeAba } from "../trocaDeAba";
import { Popover, usePopover } from "./Popover";
import "../painelArrastar.css";

const JanelaDados = lazy(() => import("./dados/JanelaDados"));
// só carrega quando abre
const Desempenho = lazy(() => import("./desempenho/Desempenho").then((m) => ({ default: m.Desempenho })));

export interface Contexto {
  esquema: Esquema;
  visoes: Visao[];
  salvarVisao: (id: number, d: Partial<Visao>) => void;
  /** cria uma visão no menu e devolve o id */
  criarVisao: (d: Partial<Visao>) => Promise<number>;
  apagarVisao: (id: number) => Promise<void>;
  aoMudarEsquema: () => Promise<void>;
}

type Mudar = (f: (e: EstadoPainel) => EstadoPainel) => void;

// faixa de abas colada, da altura de uma linha (como a do VS Code)
const CABECA = 35;
/** Largura da faixa na borda do painel que, arrastando uma aba, cria coluna (esquerda, direita) ou linha inteira
 *  (embaixo; em cima é mais fina, para não brigar com as abas do topo). */
const FAIXA = 14;
const FAIXA_CIMA = 10;
// entre as metades, só uma linha fina
const VAO = 1;

export const MODOS: { id: Modo; nome: string; icone: React.ReactNode; atalho: string }[] = [
  { id: "abas", nome: "Abas", icone: <PanelTop size={15} />, atalho: "Ctrl+Alt+1" },
  { id: "tile", nome: "Tile: um principal e os outros empilhados", icone: <LayoutPanelLeft size={15} />, atalho: "Ctrl+Alt+2" },
  { id: "fita", nome: "Fita: colunas lado a lado que rolam", icone: <GalleryHorizontalEnd size={15} />, atalho: "Ctrl+Alt+3" },
];

const FRACOES: Record<number, string> = { 1: "1/1", 2: "1/2", 3: "1/3", 4: "1/4" };

/** Como arrumar as janelas da metade: um botão com o modo atual e a setinha (se ajusta uma vez e pronto). */
function SeletorModo({ modo, aoEscolher }: { modo: Modo; aoEscolher: (m: Modo) => void }) {
  const pop = usePopover();
  const atual = MODOS.find((x) => x.id === modo) ?? MODOS[0];
  return (
    <span className="seletor-modo">
      <button className="btn-icone" title={`Arrumação deste painel: ${atual.nome}`} onClick={pop.abrir}>
        {atual.icone}<ChevronDown size={12} />
      </button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={290}>
          <div className="menu-rotulo">Arrumar as janelas deste painel</div>
          {MODOS.map((x) => (
            <button key={x.id} className="menu-item" onClick={() => { aoEscolher(x.id); pop.fechar(); }} style={x.id === modo ? { fontWeight: 600 } : undefined}>
              {x.icone} <span style={{ flex: 1 }}>{x.nome}</span> <kbd>{x.atalho}</kbd>
            </button>
          ))}
        </Popover>
      )}
    </span>
  );
}

/** O ícone da aba da conversa, na cor do agente: trabalhando, esperando você, terminou (sem ter visto). */
function IconeConversa({ id }: { id: number }) {
  const [, setN] = useState(0);
  useEffect(() => {
    const f = () => setN((n) => n + 1);
    window.addEventListener("atelier:agentes", f);
    return () => window.removeEventListener("atelier:agentes", f);
  }, []);
  const n = pendenciasDe(-id);
  const e = n ? "esperando" : estadoDaSessao(-id);
  const dica = n ? `Aguardando você: ${n} ${n === 1 ? "pendência" : "pendências"}` : e === "trabalhando" ? "O agente está trabalhando" : e === "esperando" ? "O agente está esperando você" : e === "terminou" ? "O agente terminou" : undefined;
  return <span className={`j-conversa ${e ?? ""}`} title={dica}><MessageSquare size={13} />{e && e !== "parado" && <i />}</span>;
}

function IconeJanela({ j }: { j: Janela }) {
  const r = rotaDe(j);
  if (r.v === "terminal") return r.programa ? <Bot size={13} /> : <SquareTerminal size={13} />;
  if (r.v === "arquivos") return <FolderOpen size={13} />;
  if (r.v === "pastas") return <FolderTree size={13} />;
  if (r.v === "site") return <Globe size={13} />;
  if (r.v === "conversa") return <IconeConversa id={r.id} />;
  if (r.v === "chat") return <MessagesSquare size={13} />;
  if (r.v === "dados") return <Braces size={13} />;
  if (r.v === "tela") return <Monitor size={13} />;
  return <span className="j-emoji">{j.icone ?? "·"}</span>;
}

/** Quanto tempo uma bancada fica escondida antes de as janelas dela dormirem (trocar e voltar logo não recarrega). */
const DORMIR_MS = 5 * 60_000;

function conversaJanelaProtegida(abaId: string, conversaId: number): boolean {
  if (abaConversaProtegida(abaId)) return true;
  const sessao = -conversaId;
  const estado = estadoDaSessao(sessao);
  return estado === "trabalhando" || estado === "esperando" || pendenciasDe(sessao) > 0;
}

/** `ativo`: é a bancada que está na tela (as outras ficam montadas por trás). */
export function PainelTrabalho({ estado, mudar, ctx, ativo, bancada }: { estado: EstadoPainel; mudar: Mudar; ctx: Contexto; ativo: boolean; bancada?: string }) {
  const caixa = useRef<HTMLDivElement>(null);
  const [emBandeja, setEmBandeja] = useState(estaNaBandeja);
  useEffect(() => assinarBandeja(setEmBandeja), []);
  // bancada escondida há um tempo: as janelas dormem (saem da memória) e acordam quando você volta. O terminal
  // nunca dorme (o agente continua lá), nem janela com mudança não salva (`data-pendente`). Dormindo = o conjunto das
  // que ficam acordadas; null = acordado.
  const [acordadas, setAcordadas] = useState<Set<string> | null>(null);
  useEffect(() => {
    if (ativo) { setAcordadas(null); return; }
    const t = window.setTimeout(() => {
      const pendentes = [...(caixa.current?.querySelectorAll<HTMLElement>("section[data-janela]") ?? [])]
        .filter((el) => el.querySelector("[data-pendente]"))
        .map((el) => el.dataset.janela!);
      setAcordadas(new Set(pendentes));
    }, DORMIR_MS);
    return () => window.clearTimeout(t);
  }, [ativo]);
  // conversas paradas dormem após 2 min com a bancada inativa ou imediatamente quando o app vai para a bandeja
  const [conversasDormindo, setConversasDormindo] = useState(false);
  useEffect(() => {
    if (emBandeja) {
      setConversasDormindo(true);
      return;
    }
    if (ativo) {
      setConversasDormindo(false);
      return;
    }
    const t = window.setTimeout(() => setConversasDormindo(true), DORMIR_CONVERSA_MS);
    return () => window.clearTimeout(t);
  }, [ativo, emBandeja]);
  // o campo em que você estava (terminal, caixa da conversa, editor): ao voltar à bancada, o foco volta para ele,
  // e o painel dele volta a ser o painel com foco
  const ultimoFoco = useRef<HTMLElement | null>(null);
  useEffect(() => {
    const el = caixa.current;
    if (!el) return;
    const f = (e: FocusEvent) => { if (e.target instanceof HTMLElement && e.target !== el) ultimoFoco.current = e.target; };
    el.addEventListener("focusin", f);
    return () => el.removeEventListener("focusin", f);
  }, []);
  const estadoRef = useRef(estado);
  estadoRef.current = estado;
  // detecta fechamento explícito de abas de conversa (saíram do estado do painel); quedas de ErrorBoundary ou troca de bancada não removem a janela
  const abasConversaRef = useRef<Map<string, number>>(new Map());
  useEffect(() => {
    const atual = new Map<string, number>();
    for (const m of estado.metades) {
      for (const j of m.janelas) {
        const r = P.rotaDe(j);
        if (r.v === "conversa") atual.set(j.id, r.id);
      }
    }
    for (const [abaId, cid] of abasConversaRef.current) {
      if (!atual.has(abaId)) notificarAbaConversaFechada(abaId, cid);
    }
    abasConversaRef.current = atual;
  }, [estado]);
  useEffect(() => {
    if (!ativo) return;
    // depois de o terminal e a conversa se ajeitarem ao aparecer (eles pegam o foco num microtask ou em 50 ms)
    const t = window.setTimeout(() => {
      const alvo = ultimoFoco.current;
      if (!alvo?.isConnected || !alvo.getClientRects().length) return;
      const id = alvo.closest<HTMLElement>("section[data-janela]")?.dataset.janela;
      const onde = id ? P.acharJanela(estadoRef.current, id) : null;
      if (onde && (onde.mi !== estadoRef.current.foco || estadoRef.current.metades[onde.mi]?.ativa !== id)) {
        mudar((s) => P.ativar(s, onde.mi, id!));
      }
      alvo.focus({ preventScroll: true });
    }, 90);
    return () => window.clearTimeout(t);
  }, [ativo]); // eslint-disable-line react-hooks/exhaustive-deps

  const [tam, setTam] = useState({ w: 0, h: 0 });
  const [rolagem, setRolagem] = useState<number[]>([0, 0]);
  const [arrastando, setArrastando] = useState<string | null>(null);
  const [sobre, setSobre] = useState<string | null>(null);
  // só anima depois de medir: na abertura as janelas não "crescem" do canto
  const [animar, setAnimar] = useState(false);
  useEffect(() => {
    if (tam.w && !animar) requestAnimationFrame(() => requestAnimationFrame(() => setAnimar(true)));
  }, [tam.w, animar]);

  useLayoutEffect(() => {
    const el = caixa.current;
    if (!el) return;
    // escondida (outra bancada à vista) mede zero: fica com o último tamanho, senão as janelas "cresceriam" ao voltar
    const medir = () => {
      const w = el.clientWidth, h = el.clientHeight;
      if (w && h) setTam((t) => (t.w === w && t.h === h ? t : { w, h }));
    };
    // o painel mudou de tamanho (barra lateral, janela do app): as janelas acompanham no mesmo quadro, sem deslizar.
    // Deslizar é só para quando o arranjo muda
    const assentar = () => {
      if (!el.clientWidth) return;
      el.dataset.medindo = "";
      flushSync(medir);
      void el.offsetWidth; // aplica os tamanhos novos ainda sem a transição
      delete el.dataset.medindo;
    };
    const obs = new ResizeObserver(assentar);
    obs.observe(el);
    // a barra lateral pede a conta na hora, para saber onde cada parte vai ficar
    window.addEventListener("atelier:medir", assentar);
    medir();
    return () => { obs.disconnect(); window.removeEventListener("atelier:medir", assentar); };
  }, []);

  // os grupos escondidos (Ctrl+\) ficam montados, só sem lugar na tela
  const duas = P.duasVisiveis(estado);
  // expandida: o grupo dela fica com 85% em cada divisão do caminho e os outros continuam à vista, espremidos
  const miExpandida = estado.expandida ? P.acharJanela(estado, estado.expandida)?.mi ?? null : null;
  const arranjo = estado.arranjo ?? { g: estado.metades[0]?.id ?? "" };
  const geo = P.geometria(arranjo, { x: 0, y: 0, w: tam.w, h: tam.h }, (g) => !estado.metades.find((m) => m.id === g)?.escondida, VAO,
    duas && miExpandida != null ? estado.metades[miExpandida]?.id : null);
  const escondida = (mi: number) => !geo.grupos.has(estado.metades[mi]?.id ?? "");
  const retMetade = (mi: number): P.Retangulo => geo.grupos.get(estado.metades[mi]?.id ?? "") ?? { x: tam.w, y: 0, w: 0, h: tam.h };
  const corpoDe = (mi: number): P.Retangulo => {
    const m = retMetade(mi);
    return { x: m.x, y: m.y + CABECA, w: m.w, h: m.h - CABECA };
  };

  // fita: a janela ativa sempre inteira à vista; a de antes fica junto quando cabe (como no Niri)
  const ativasAntes = useRef<(string | null)[]>([]);
  useLayoutEffect(() => {
    setRolagem((rs) => estado.metades.map((m, mi) => (m.modo === "fita" ? P.rolagemPara(m, corpoDe(mi).w, m.ativa, rs[mi] ?? 0, ativasAntes.current[mi]) : 0)));
    ativasAntes.current = estado.metades.map((m) => m.ativa);
  }, [estado, tam.w]); // eslint-disable-line react-hooks/exhaustive-deps

  // o teclado vai junto com o foco (Ctrl+Alt+setas): se ele ficou numa janela que deixou de ser a ativa (ou em lugar
  // nenhum), passa para o terminal da nova ou sai da velha (senão o que se digita cai na janela de antes)
  useEffect(() => {
    const foco = document.activeElement as HTMLElement | null;
    const velha = foco?.closest?.(".janela");
    if (velha?.classList.contains("ativa") || (!velha && foco && foco !== document.body)) return;
    const term = caixa.current?.querySelector<HTMLElement>(".janela.ativa .xterm-helper-textarea");
    if (term) term.focus();
    else if (velha) foco?.blur();
  }, [estado]);

  // maximizada: a janela ativa do painel com foco ocupa tudo; as outras ficam montadas, só escondidas (terminal vivo)
  const maxi = estado.maximizada ? P.janelaAtiva(estado) : null;
  const lugares: Lugar[] = estado.metades
    .flatMap((m, mi) => P.arrumar(m, mi, corpoDe(mi), rolagem[mi] ?? 0, VAO, estado.expandida).map((l) => (escondida(mi) ? { ...l, visivel: false } : l)))
    .map((l) => (!maxi ? l : l.id === maxi.id ? { ...l, r: { x: 0, y: CABECA, w: tam.w, h: tam.h - CABECA }, visivel: true } : { ...l, visivel: false }));
  /** o último lugar à vista de cada janela */
  const tamanhos = useRef(new Map<string, P.Retangulo>());
  // as guardadas não recebem o teclado: `inert` só entra quando alguém usa o Tab (pôr e tirar em toda troca custa caro
  // numa conversa comprida) e sai quando a janela volta à vista
  useEffect(() => {
    const f = (e: KeyboardEvent) => { if (e.key === "Tab") caixa.current?.querySelectorAll(":scope > .guardada").forEach((x) => x.setAttribute("inert", "")); };
    window.addEventListener("keydown", f, true);
    return () => window.removeEventListener("keydown", f, true);
  }, []);
  const estavamGuardadas = useRef(new Set<HTMLElement>());
  useLayoutEffect(() => {
    const voltaram = [...estavamGuardadas.current].filter((x) => x.isConnected && !x.classList.contains("guardada"));
    estavamGuardadas.current = new Set(caixa.current?.querySelectorAll<HTMLElement>(":scope > .guardada"));
    for (const x of voltaram) {
      x.removeAttribute("inert");
      // o painel pode ter mudado de tamanho enquanto ela estava atrás: volta já no tamanho certo, sem crescer à vista
      x.style.transition = "none";
      window.setTimeout(() => { x.style.transition = ""; }, 300);
    }
  }, [estado]);
  useTrocaDeAba(caixa, estado.metades, !ativo || !!maxi);
  // todas as janelas num lugar só do DOM: mudar de modo ou de metade não desmonta nada (o terminal continua vivo)
  const todas = estado.metades.flatMap((m, mi) => m.janelas.map((j) => ({ j, mi })));
  todas.sort((a, b) => (a.j.id < b.j.id ? -1 : 1));

  // alça entre dois grupos (coluna com coluna, linha com linha): arrastar muda o tamanho dos dois
  const arrastarAlca = (a: P.Alca) => (e: React.MouseEvent) => {
    e.preventDefault();
    const cr = caixa.current!.getBoundingClientRect();
    const mover = (ev: MouseEvent) => {
      const pos = a.d === "h" ? ev.clientX - cr.left : ev.clientY - cr.top;
      mudar((s) => P.moverAlca(s, a.caminho, a.i, (pos - a.inicio) / a.total));
    };
    const soltar = () => { window.removeEventListener("mousemove", mover); window.removeEventListener("mouseup", soltar); document.body.classList.remove("redimensionando", "redimensionando-v"); };
    document.body.classList.add(a.d === "h" ? "redimensionando" : "redimensionando-v");
    window.addEventListener("mousemove", mover);
    window.addEventListener("mouseup", soltar);
  };
  const arrastarProporcao = (mi: number) => (e: React.MouseEvent) => {
    e.preventDefault();
    const c = corpoDe(mi);
    const x0 = caixa.current!.getBoundingClientRect().left + c.x;
    const mover = (ev: MouseEvent) => mudar((s) => P.mudarProporcao(s, mi, (ev.clientX - x0) / c.w));
    const soltar = () => { window.removeEventListener("mousemove", mover); window.removeEventListener("mouseup", soltar); };
    window.addEventListener("mousemove", mover);
    window.addEventListener("mouseup", soltar);
  };

  // Arrastar janela por eventos de ponteiro, não pelo arrastar HTML5: no app instalado (WebView2) o soltar de
  // arquivos do sistema que o Tauri liga bloqueia o arrastar HTML5 dentro da página ("não pode soltar").
  // Na faixa de abas (data-soltar-metade, + data-soltar-antes numa aba; data-soltar-chave é o realce) a janela vira
  // aba ali; nas faixinhas da borda do painel (data-soltar-borda) vira coluna ou linha inteira; no corpo de um grupo,
  // pelo lugar: perto de uma borda divide o grupo para aquele lado, no meio vira aba dele. A prévia mostra onde cai.
  const [previa, setPrevia] = useState<P.Retangulo | null>(null);
  const destinoEm = (cx: number, cy: number, origem: string): { d: P.Destino; previa: P.Retangulo | null } | null => {
    const cr = caixa.current!.getBoundingClientRect();
    const x = cx - cr.left, y = cy - cr.top;
    if (x < 0 || y < 0 || x > cr.width || y > cr.height) return null;
    const el = document.elementFromPoint(cx, cy);
    // a borda pela posição (as faixinhas só aparecem depois que o arrasto começa; um arrasto rápido chega antes)
    const borda: P.Lado | undefined = x < FAIXA ? "esq" : x > cr.width - FAIXA ? "dir" : y < FAIXA_CIMA ? "cima" : y > cr.height - FAIXA ? "baixo" : undefined;
    if (borda) {
      const f = 0.3;
      const pr = borda === "esq" ? { x: 0, y: 0, w: tam.w * f, h: tam.h } : borda === "dir" ? { x: tam.w * (1 - f), y: 0, w: tam.w * f, h: tam.h }
        : borda === "cima" ? { x: 0, y: 0, w: tam.w, h: tam.h * f } : { x: 0, y: tam.h * (1 - f), w: tam.w, h: tam.h * f };
      return { d: { t: "borda", lado: borda }, previa: pr };
    }
    const t = el?.closest<HTMLElement>("[data-soltar-metade]");
    if (t && caixa.current!.contains(t)) return { d: { t: "aba", mi: Number(t.dataset.soltarMetade), antes: t.dataset.soltarAntes }, previa: null };
    const mi = estado.metades.findIndex((_, i) => {
      const r = retMetade(i);
      return !escondida(i) && x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h;
    });
    if (mi < 0) return null;
    const r = retMetade(mi);
    const corpo = { x: r.x, y: r.y + CABECA, w: r.w, h: r.h - CABECA };
    const fx = (x - corpo.x) / corpo.w, fy = (y - corpo.y) / corpo.h;
    const dist: [P.Lado, number][] = [["esq", fx], ["dir", 1 - fx], ["cima", fy], ["baixo", 1 - fy]];
    const [lado, perto] = dist.reduce((a, b) => (b[1] < a[1] ? b : a));
    const sozinha = estado.metades[mi].janelas.length === 1 && estado.metades[mi].janelas[0].id === origem;
    if (perto < 0.28) {
      if (sozinha) return null; // a única janela do grupo, na borda dele mesmo: não muda nada
      const pr = lado === "esq" ? { ...r, w: r.w / 2 } : lado === "dir" ? { ...r, x: r.x + r.w / 2, w: r.w / 2 }
        : lado === "cima" ? { ...r, h: r.h / 2 } : { ...r, y: r.y + r.h / 2, h: r.h / 2 };
      return { d: { t: "lado", mi, lado }, previa: pr };
    }
    if (sozinha) return null;
    return { d: { t: "aba", mi }, previa: r };
  };
  const fantasma = useRef<HTMLDivElement>(null);
  const posFantasma = useRef({ x: 0, y: 0 });
  const pegar = (j: Janela) => (e: React.PointerEvent<HTMLElement>) => {
    // só o botão esquerdo, e não nos botões de dentro (fechar, larguras...)
    if (e.button !== 0 || (e.target as Element).closest("button")) return;
    const el = e.currentTarget;
    const { pointerId: pid, clientX: x0, clientY: y0 } = e;
    let ativo = false;
    let alvo: P.Destino | null = null;
    // fora da janela do atelier: soltar ali destaca a aba numa janelinha (terminal não destaca)
    let fora = false;
    let ultimoPonto: { x: number; y: number } | null = null;
    // (de dentro de uma janela destacada, não: ela já é a janela separada)
    const podeSair = P.rotaDe(j).v !== "terminal" && !ROTA_SOLTA;
    const mover = (ev: PointerEvent) => {
      if (ev.pointerId !== pid) return;
      // só vira arrasto depois de andar uns pixels: clique normal continua ativando a aba
      if (!ativo) {
        if (Math.hypot(ev.clientX - x0, ev.clientY - y0) < 5) return;
        ativo = true;
        // com a captura, passar por cima do terminal ou de um iframe não rouba os eventos
        try { el.setPointerCapture(pid); } catch { /* ponteiro já solto */ }
        setArrastando(j.id);
      }
      posFantasma.current = { x: ev.clientX, y: ev.clientY };
      if (fantasma.current) fantasma.current.style.transform = `translate(${ev.clientX + 12}px, ${ev.clientY + 10}px)`;
      fora = podeSair && (ev.clientX < 0 || ev.clientY < 0 || ev.clientX >= window.innerWidth || ev.clientY >= window.innerHeight);
      fantasma.current?.classList.toggle("fora", fora);
      const achado = fora ? null : destinoEm(ev.clientX, ev.clientY, j.id);
      ultimoPonto = { x: ev.clientX, y: ev.clientY };
      alvo = achado?.d ?? null;
      setPrevia(achado?.previa ?? null);
      const t = achado && !achado.previa ? document.elementFromPoint(ev.clientX, ev.clientY)?.closest<HTMLElement>("[data-soltar-chave]") : null;
      setSobre(t?.dataset.soltarChave ?? (achado?.d.t === "borda" ? `b-${achado.d.lado}` : null));
    };
    const fim = (soltar: boolean) => {
      window.removeEventListener("pointermove", mover);
      window.removeEventListener("pointerup", aoSoltar);
      window.removeEventListener("pointercancel", aoCancelar);
      window.removeEventListener("keydown", aoTecla, true);
      if (!ativo) return;
      try { el.releasePointerCapture(pid); } catch { /* já solto */ }
      // o clique que vem logo depois do soltar não ativa a aba de origem
      const engolir = (ev: MouseEvent) => { ev.stopPropagation(); ev.preventDefault(); };
      window.addEventListener("click", engolir, true);
      setTimeout(() => window.removeEventListener("click", engolir, true), 0);
      setArrastando(null);
      setSobre(null);
      setPrevia(null);
      const a = alvo;
      if (soltar && fora) destacar(j, { x: ultimo.x, y: ultimo.y });
      else if (soltar && a) mudar((s) => P.soltar(s, j.id, a));
    };
    const ultimo = { x: 0, y: 0 };
    const aoSoltar = (ev: PointerEvent) => {
      if (ev.pointerId !== pid) return;
      ultimo.x = ev.screenX; ultimo.y = ev.screenY;
      // soltou num ponto que o último movimento não viu: o destino é o de onde soltou
      if (ativo && !fora && (ultimoPonto?.x !== ev.clientX || ultimoPonto?.y !== ev.clientY)) alvo = destinoEm(ev.clientX, ev.clientY, j.id)?.d ?? alvo;
      fim(true);
    };
    const aoCancelar = (ev: PointerEvent) => { if (ev.pointerId === pid) fim(false); };
    const aoTecla = (ev: KeyboardEvent) => { if (ev.key === "Escape" && ativo) { ev.stopPropagation(); fim(false); } };
    window.addEventListener("pointermove", mover);
    window.addEventListener("pointerup", aoSoltar);
    window.addEventListener("pointercancel", aoCancelar);
    window.addEventListener("keydown", aoTecla, true);
  };
  // destacar tira a aba daqui: ela passa para a janelinha (não fica duas)
  // e lembra de onde saiu (bancada, painel e a aba seguinte), para o "devolver" pôr de volta no mesmo lugar
  const destacar = (j: Janela, onde?: { x: number; y: number }) => {
    const a = P.acharJanela(estado, j.id);
    const lista = a ? estado.metades[a.mi].janelas : [];
    const antes = lista[lista.findIndex((x) => x.id === j.id) + 1]?.id;
    destacarEmJanela(P.rotaDe(j), j.titulo ?? "atelier", onde, { ws: bancada, mi: a?.mi ?? 0, antes })
      .then((ok) => { if (ok) mudar((s) => P.fechar(s, j.id)); });
  };
  // na janela destacada: a aba volta para a janela de onde saiu
  const devolver = (j: Janela) => {
    devolverAba(P.rotaDe(j)).then((ok) => { if (ok) mudar((s) => P.fechar(s, j.id)); });
  };
  const alvo = (chave: string, mi: number, antesDe?: string) => ({
    "data-soltar-chave": chave, "data-soltar-metade": mi, ...(antesDe ? { "data-soltar-antes": antesDe } : {}),
  });
  const janelaArrastada = arrastando ? P.acharJanela(estado, arrastando)?.j : undefined;

  // lista de todas as abas de uma metade (as que não cabem ficam escondidas à direita)
  const [listaAbas, setListaAbas] = useState<{ ancora: HTMLElement; mi: number } | null>(null);
  // a aba ativa sempre à vista na faixa de abas
  useEffect(() => {
    for (const m of estado.metades) {
      if (!m.ativa) continue;
      caixa.current?.querySelector<HTMLElement>(`[data-aba="${CSS.escape(m.ativa)}"]`)?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  }, [estado]);

  // menu do botão direito na aba
  const [menu, setMenu] = useState<{ ancora: HTMLElement; id: string; mi: number } | null>(null);
  // renomear terminal direto no rótulo da aba
  const [renomeando, setRenomeando] = useState<string | null>(null);
  const [, setAgentesTick] = useState(0);
  useEffect(() => {
    const f = () => setAgentesTick((n) => n + 1);
    window.addEventListener("atelier:agentes", f);
    const desassinar = assinarAtividadeConversas(f);
    return () => {
      window.removeEventListener("atelier:agentes", f);
      desassinar();
    };
  }, []);
  // o rótulo da janela (aba ou cabeçalho do tile/fita): vira um campo quando se renomeia um terminal
  const rotuloDaJanela = (j: Janela) => renomeando === j.id && rotaDe(j).v === "terminal" ? (
    <input
      className="aba-rotulo aba-renomear"
      autoFocus
      defaultValue={(rotaDe(j) as { apelido?: string }).apelido ?? ""}
      placeholder={(rotaDe(j) as { titulo?: string }).titulo ?? "terminal"}
      style={{ width: 120, font: "inherit", background: "var(--fundo, transparent)", color: "inherit", border: "1px solid var(--borda, currentColor)", borderRadius: 4, padding: "0 4px" }}
      onFocus={(e) => e.currentTarget.select()}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") { e.preventDefault(); e.currentTarget.blur(); }
        else if (e.key === "Escape") { e.preventDefault(); e.currentTarget.dataset.cancelar = "1"; e.currentTarget.blur(); }
      }}
      onBlur={(e) => {
        const cancelou = e.currentTarget.dataset.cancelar === "1";
        const v = e.currentTarget.value;
        setRenomeando(null);
        if (!cancelou) mudar((s) => P.renomearTerminal(s, j.id, v));
      }}
    />
  ) : (
    <span className="aba-rotulo">{j.titulo ?? "…"}</span>
  );
  const doMenu = (f: (s: EstadoPainel, id: string, mi: number) => EstadoPainel) => () => {
    if (!menu) return;
    const { id, mi } = menu;
    setMenu(null);
    mudar((s) => f(s, id, mi));
  };

  return (
    <div className={`painel${arrastando ? " arrastando" : ""}${animar ? " animar" : ""}`} ref={caixa}>
      {estado.metades.map((m, mi) => {
        const focada = estado.foco === mi;
        // maximizada: só a cabeça do painel com foco, na largura toda
        const r = maxi ? (focada ? { x: 0, y: 0, w: tam.w, h: tam.h } : { x: 0, y: 0, w: 0, h: 0 }) : retMetade(mi);
        return (
          <div
            key={`cab${mi}`}
            className={`metade-cabeca${focada ? " focada" : ""}${duas ? " dividido" : ""}${sobre === `m${mi}` ? " soltar" : ""}${maxi ? " maximizada" : ""}`}
            style={{ left: r.x, top: r.y, width: r.w, height: CABECA, display: (maxi && !focada) || escondida(mi) ? "none" : undefined }}
            {...alvo(`m${mi}`, mi)}
            onMouseDown={() => !focada && mudar((s) => P.focar(s, mi))}
          >
            {m.janelas.length > 1 && (
              <button className="btn-icone botao-abas" title="Todas as abas deste painel" onClick={(e) => setListaAbas({ ancora: e.currentTarget, mi })}>
                <List size={15} />
              </button>
            )}
            <div className="abas" onWheel={(e) => { (e.currentTarget as HTMLDivElement).scrollLeft += e.deltaY + e.deltaX; }}>
              {m.janelas.map((j) => (
                <div
                  key={j.id}
                  data-aba={j.id}
                  className={`aba${j.id === m.ativa ? " ativa" : ""}${j.fixada ? " fixada" : ""}${j.id === estado.expandida ? " expandida" : ""}${sobre === j.id ? " soltar-antes" : ""}${j.empilhada && m.modo === "fita" ? " empilhada" : ""}${arrastando === j.id ? " arrastada" : ""}`}
                  {...alvo(j.id, mi, j.id)}
                  onPointerDown={pegar(j)}
                  onClick={() => mudar((s) => P.ativar(s, mi, j.id))}
                  onDoubleClick={() => mudar((s) => P.alternarExpandida(P.ativar(s, mi, j.id), j.id))}
                  onContextMenu={(e) => { e.preventDefault(); setMenu({ ancora: e.currentTarget, id: j.id, mi }); }}
                  // sem isso o botão do meio liga o autoscroll do WebView2 (a faixa de abas rola) e o auxclick nem chega
                  onMouseDown={(e) => { if (e.button === 1) e.preventDefault(); }}
                  onAuxClick={(e) => { if (e.button === 1) { e.preventDefault(); mudar((s) => P.fechar(s, j.id)); } }}
                  title={`${j.titulo ?? ""}${(() => { const r = rotaDe(j); return r.v === "terminal" && r.cwd ? `\n${r.cwd}` : ""; })()}${j.fixada ? " (fixada: o que se abre nela vai para outra janela)" : ""}`}
                >
                  <IconeJanela j={j} />
                  {rotuloDaJanela(j)}
                  {ROTA_SOLTA && (
                    <button className="aba-fechar aba-devolver" title="Devolver: volta para a janela do atelier de onde saiu" onClick={(e) => { e.stopPropagation(); devolver(j); }}><Undo2 size={12} /></button>
                  )}
                  {j.fixada ? (
                    <button className="aba-pino" title="Fixada. Clique para tirar o alfinete" onClick={(e) => { e.stopPropagation(); mudar((s) => P.alternarFixada(s, j.id)); }}><Pin size={12} /></button>
                  ) : (
                    <button className="aba-fechar" title="Fechar (Ctrl+W)" onClick={(e) => { e.stopPropagation(); mudar((s) => P.fechar(s, j.id)); }}><X size={12} /></button>
                  )}
                </div>
              ))}
            </div>
            {m.modo === "fita" && (
              <div className="fita-nav">
                <button className="btn-icone" title="Janela anterior (Ctrl+Alt+←)" onClick={() => mudar((s) => P.focarVizinha({ ...s, foco: mi }, -1))}><ChevronLeft size={15} /></button>
                <button className="btn-icone" title="Próxima janela (Ctrl+Alt+→)" onClick={() => mudar((s) => P.focarVizinha({ ...s, foco: mi }, 1))}><ChevronRight size={15} /></button>
              </div>
            )}
            {miExpandida === mi && (
              <button className="btn-icone expandida-voltar" title={`Expandida. Voltar ao tamanho de antes (${combinacao("maximizar")} ou duplo clique na aba)`} onClick={() => mudar((s) => ({ ...s, expandida: null }))}>
                <Minimize2 size={14} />
              </button>
            )}
            <SeletorModo modo={m.modo} aoEscolher={(x) => mudar((s) => P.mudarModo(s, mi, x))} />
            <BotaoConversa item={bancada ? itemDa(bancada) : null} />
            <BotaoTerminal />
            <button className="btn-icone" title="Dividir: abre um painel vazio à direita deste (ou arraste uma aba para a borda de um painel)"
              onClick={() => mudar((s) => P.dividirAqui(s, mi, "dir"))}>
              <Columns2 size={15} />
            </button>
            {mi === 0 && estado.metades.length > 1 && (
              <button className="btn-icone"
                title={`${P.haEscondidos(estado) ? "Mostrar os outros painéis" : "Esconder os outros painéis (as janelas ficam lá)"} (${combinacao("dividir")})`}
                onClick={() => mudar(P.dividir)}>
                {P.haEscondidos(estado) ? <PanelRightOpen size={15} /> : <PanelRightClose size={15} />}
              </button>
            )}
          </div>
        );
      })}

      {maxi && (
        <button className="btn maximizada-sair" title={`Sair do Modo Zen (${combinacao("zen")}, ou Esc duas vezes)`} onClick={() => dispararAtalho("zen")}>
          <Minimize2 size={13} /> Sair do Zen
        </button>
      )}

      {!maxi && geo.alcas.map((a) => (
        <div key={`alca-${a.caminho.join(".")}-${a.i}`} className={`alca-painel${a.d === "v" ? " horizontal" : ""}`}
          title="Arraste para mudar o tamanho"
          style={a.d === "h" ? { left: a.r.x - 3, top: a.r.y, width: 7, height: a.r.h, bottom: "auto" } : { left: a.r.x, top: a.r.y - 3, width: a.r.w, height: 7, bottom: "auto" }}
          onMouseDown={arrastarAlca(a)} />
      ))}

      {estado.metades.map((m, mi) =>
        m.modo === "tile" && m.janelas.length > 1 && !maxi && miExpandida !== mi && !escondida(mi) ? (
          <div key={`prop${mi}`} className="alca-painel" style={{ left: corpoDe(mi).x + corpoDe(mi).w * m.proporcao - 3, top: corpoDe(mi).y, width: 6, height: corpoDe(mi).h, bottom: "auto" }} onMouseDown={arrastarProporcao(mi)} />
        ) : null,
      )}

      {estado.metades.map((m, mi) =>
        !m.janelas.length && !maxi && !escondida(mi) ? (
          <div key={`vazia${mi}`} className="metade-vazia" style={{ left: corpoDe(mi).x, top: corpoDe(mi).y, width: corpoDe(mi).w, height: corpoDe(mi).h, bottom: "auto" }}
            onMouseDown={() => mudar((s) => P.focar(s, mi))}>
            <div>Painel vazio. Clique aqui e escolha uma visão na barra ao lado, use {combinacao("busca")}, abra um terminal ou arraste uma aba para cá.</div>
            {estado.metades.length > 1 && (
              <button className="btn" onMouseDown={(e) => e.stopPropagation()} onClick={() => mudar((s) => P.fecharGrupo(s, mi))}><X size={13} /> Fechar este painel</button>
            )}
          </div>
        ) : null,
      )}

      {todas.map(({ j, mi }) => {
        const l = lugares.find((x) => x.id === j.id);
        if (!l) return null;
        const m = estado.metades[mi];
        const corpo = maxi ? l.r : corpoDe(mi);
        // fita: a parte que sai da metade fica cortada
        const corte = {
          top: Math.max(0, corpo.y - l.r.y),
          right: Math.max(0, l.r.x + l.r.w - (corpo.x + corpo.w)),
          bottom: Math.max(0, l.r.y + l.r.h - (corpo.y + corpo.h)),
          left: Math.max(0, corpo.x - l.r.x),
        };
        const ativa = m.ativa === j.id && estado.foco === mi;
        const rotaJ = P.rotaDe(j);
        // terminal nunca dorme; conversas paradas dormem após 2 min inativas ou na bandeja (preservando rolagem e rascunho)
        const dormeConversa = conversasDormindo && rotaJ.v === "conversa" && !conversaJanelaProtegida(j.id, rotaJ.id);
        const dorme = dormeConversa || (acordadas != null && rotaJ.v !== "terminal" && rotaJ.v !== "conversa" && !acordadas.has(j.id));
        const aVista = l.visivel || (m.modo === "fita" && !maxi);
        // a conversa escondida na mesma bancada sai da árvore de renderização (`display: none` via `.guardada`),
        // mantendo o último tamanho para voltar sem piscar e restaurando scrollTop ao reaparecer
        const guardada = !aVista && rotaJ.v === "conversa" && tamanhos.current.has(j.id);
        const r = guardada ? tamanhos.current.get(j.id)! : l.r;
        if (aVista) tamanhos.current.set(j.id, l.r);
        return (
          <section
            key={j.id}
            data-janela={j.id}
            aria-hidden={guardada || undefined}
            className={`janela${guardada ? " guardada" : ""}${ativa ? " ativa" : ""}${m.modo !== "abas" && m.janelas.length > 1 ? " moldura" : ""}${m.modo === "fita" ? " na-fita" : ""}`}
            style={{
              left: r.x, top: r.y, width: r.w, height: r.h,
              // na fita, as janelas de fora seguem no lugar (cortadas): assim deslizam para dentro em vez de surgir
              display: aVista || guardada ? undefined : "none",
              // na fita o corte vale sempre (mesmo zerado), para animar junto com a posição
              clipPath: m.modo === "fita" || corte.top || corte.right || corte.bottom || corte.left ? `inset(${corte.top}px ${corte.right}px ${corte.bottom}px ${corte.left}px)` : undefined,
            }}
            onMouseDownCapture={() => { if (m.ativa !== j.id || estado.foco !== mi) mudar((s) => P.ativar(s, mi, j.id)); }}
            // o foco do painel segue também o teclado (Tab, o cursor que entra num campo), não só o clique
            onFocusCapture={() => { if (m.ativa !== j.id || estado.foco !== mi) mudar((s) => P.ativar(s, mi, j.id)); }}
          >
            {l.cabeca && m.janelas.length > 1 && (
              <div className="janela-cabeca" onPointerDown={pegar(j)} onContextMenu={(e) => { e.preventDefault(); setMenu({ ancora: e.currentTarget, id: j.id, mi }); }} onDoubleClick={() => mudar((s) => P.alternarExpandida(P.ativar(s, mi, j.id), j.id))}>
                <IconeJanela j={j} />
                {rotuloDaJanela(j)}
                {j.fixada && <button className="btn-icone mini" title="Fixada. Clique para tirar o alfinete" onClick={() => mudar((s) => P.alternarFixada(s, j.id))}><Pin size={12} /></button>}
                {m.modo === "fita" && (
                  <>
                    <div className="larguras" title="Largura da coluna (Ctrl+Alt+R)">
                      {P.LARGURAS.map((n) => (
                        <button key={n} className={j.largura === n ? "ativo" : ""} onClick={() => mudar((s) => P.mudarLargura(s, j.id, n))}>{FRACOES[n]}</button>
                      ))}
                    </div>
                    {m.janelas[0].id !== j.id && (
                      <button className="btn-icone mini" title={j.empilhada ? "Tirar da coluna (Ctrl+Alt+↑)" : "Empilhar embaixo da anterior (Ctrl+Alt+↓)"} onClick={() => mudar((s) => P.empilhar(s, j.id, !j.empilhada))}>
                        <Rows2 size={13} />
                      </button>
                    )}
                  </>
                )}
                {m.modo === "tile" && m.janelas[0].id !== j.id && (
                  <button className="btn-icone mini" title="Virar a principal (Ctrl+Alt+Enter)" onClick={() => mudar((s) => P.promover(s, j.id))}><LayoutPanelLeft size={13} /></button>
                )}
                {ROTA_SOLTA && <button className="btn-icone mini" title="Devolver: volta para a janela do atelier de onde saiu" onClick={() => devolver(j)}><Undo2 size={13} /></button>}
                {!j.fixada && <button className="btn-icone mini" title="Fechar (Ctrl+W)" onClick={() => mudar((s) => P.fechar(s, j.id))}><X size={13} /></button>}
              </div>
            )}
            <div className="janela-corpo">
              {/* o terminal segue o lugar da janela; o resto também para quando a bancada está escondida */}
              <VisivelContext.Provider value={ativo && l.visivel}>
                <Quebrou onde={`janela: ${j.titulo ?? JSON.stringify(P.rotaDe(j))}`} aoFechar={() => mudar((s) => P.fechar(s, j.id))}>
                  {dorme ? <div className="janela-dormindo" /> : <Conteudo j={j} ctx={ctx} visivel={l.visivel} mudar={mudar} mesa={bancada} />}
                </Quebrou>
              </VisivelContext.Provider>
            </div>
          </section>
        );
      })}

      {/* arrastando uma aba: as faixinhas da borda do painel (coluna ou linha inteira) e a prévia de onde ela cai */}
      {arrastando && !maxi && (["esq", "dir", "cima", "baixo"] as P.Lado[]).map((l) => (
        <div key={`borda-${l}`} data-soltar-borda={l} className={`soltar-borda ${l}${sobre === `b-${l}` ? " sobre" : ""}`}
          title={l === "esq" ? "Coluna nova à esquerda" : l === "dir" ? "Coluna nova à direita" : l === "cima" ? "Linha inteira em cima" : "Linha inteira embaixo"} />
      ))}
      {arrastando && previa && <div className="soltar-previa" style={{ left: previa.x, top: previa.y, width: previa.w, height: previa.h }} />}

      {janelaArrastada && createPortal(
        <div className="aba-fantasma" ref={fantasma} style={{ transform: `translate(${posFantasma.current.x + 12}px, ${posFantasma.current.y + 10}px)` }}>
          <IconeJanela j={janelaArrastada} />
          <span className="aba-rotulo">{janelaArrastada.titulo ?? "…"}</span>
        </div>,
        document.body,
      )}

      {listaAbas && estado.metades[listaAbas.mi] && (
        <Popover ancora={listaAbas.ancora} aoFechar={() => setListaAbas(null)} largura={300}>
          <div className="menu-rotulo">Abas deste painel</div>
          {estado.metades[listaAbas.mi].janelas.map((j) => {
            const ativa = j.id === estado.metades[listaAbas.mi].ativa;
            return (
              <button key={j.id} className="menu-item" style={ativa ? { fontWeight: 600 } : undefined}
                onClick={() => { const mi = listaAbas.mi; setListaAbas(null); mudar((s) => P.ativar(s, mi, j.id)); }}>
                <IconeJanela j={j} />
                <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{j.titulo ?? "…"}</span>
                {ativa && <span className="dir">aberta</span>}
              </button>
            );
          })}
        </Popover>
      )}

      {menu && (
        <Popover ancora={menu.ancora} aoFechar={() => setMenu(null)} largura={290}>
          {(() => {
            const j = P.acharJanela(estado, menu.id)?.j;
            return (
              <>
                <button className="menu-item" onClick={doMenu((s, id) => P.alternarFixada(s, id))}>
                  {j?.fixada ? <><PinOff size={14} /> Tirar o alfinete</> : <><Pin size={14} /> Fixar (nada troca o que ela mostra)</>}
                </button>
                {j && P.rotaDe(j).v === "terminal" && (
                  <button className="menu-item" onClick={() => { const id = menu.id; setMenu(null); setRenomeando(id); }}>
                    <Pencil size={14} /> Renomear terminal
                  </button>
                )}
                {j && (() => {
                  const r = P.rotaDe(j);
                  if (r.v !== "conversa") return null;
                  const sessao = -r.id;
                  if (estadoDaSessao(sessao) === "esperando") return null; // `marcarNaoLida` não rebaixa quem espera
                  const nao = ehNaoLida(sessao);
                  return (
                    <button className="menu-item" onClick={() => { setMenu(null); nao ? desmarcarNaoLida(sessao) : marcarNaoLida(sessao); }}>
                      {nao ? <MessageSquare size={14} /> : <MessageSquareDot size={14} />} {nao ? "Marcar como lida" : "Marcar como não lida"}
                    </button>
                  );
                })()}
                <button className="menu-item" onClick={doMenu((s, id, mi) => P.alternarExpandida(P.ativar(s, mi, id), id))}>
                  {estado.expandida === menu.id ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
                  <span style={{ flex: 1 }}>{estado.expandida === menu.id ? "Voltar ao tamanho de antes" : "Expandir"}</span> <kbd>{combinacao("maximizar")}</kbd>
                </button>
                {j && P.rotaDe(j).v !== "terminal" && !ROTA_SOLTA && (
                  <button className="menu-item" onClick={() => { setMenu(null); destacar(j); }}
                    title="Abre esta aba numa janela separada, com “sempre por cima” (também dá para arrastar a aba para fora)">
                    <ExternalLink size={14} /> Destacar
                  </button>
                )}
                <button className="menu-item" onClick={doMenu((s, id, mi) => P.soltar(s, id, { t: "lado", mi, lado: "dir" }))}>
                  <Columns2 size={14} /> Abrir num painel à direita
                </button>
                <button className="menu-item" onClick={doMenu((s, id, mi) => P.soltar(s, id, { t: "lado", mi, lado: "baixo" }))}>
                  <Rows2 size={14} /> Abrir num painel embaixo
                </button>
                {estado.metades.length > 1 && (
                  <button className="menu-item" onClick={doMenu(P.moverParaOutraMetade)}>
                    <ChevronRight size={14} /> Mover para o próximo painel
                  </button>
                )}
                {estado.metades.length > 1 && (
                  <button className="menu-item" onClick={doMenu((s, _id, mi) => P.juntar(s, mi))}>
                    <ArrowLeftToLine size={14} /> Juntar todos os painéis neste
                  </button>
                )}
                {!j?.fixada && (
                  <button className="menu-item" onClick={doMenu((s, id) => P.fechar(s, id))}>
                    <X size={14} /> Fechar
                  </button>
                )}
                <button className="menu-item" onClick={doMenu(P.fecharOutras)}>
                  <X size={14} /> Fechar as outras deste painel (menos as fixadas)
                </button>
                {estado.metades.length > 1 && (
                  <button className="menu-item" onClick={doMenu((s, _id, mi) => P.fecharGrupo(s, mi))}>
                    <X size={14} /> Fechar este painel (as janelas vão para o vizinho)
                  </button>
                )}
              </>
            );
          })()}
        </Popover>
      )}
    </div>
  );
}

// Ctrl+clique (ou clique do meio) em qualquer coisa que navega dentro de uma janela abre ao lado, em vez de trocar;
// Ctrl+Alt+clique abre no outro painel
let aoLadoAte = 0;
let outroAte = 0;
const marcar = (e: MouseEvent) => {
  if ((e.ctrlKey || e.metaKey) && e.altKey) outroAte = Date.now() + 400;
  else if (e.ctrlKey || e.metaKey || e.button === 1) aoLadoAte = Date.now() + 400;
};
/** O clique que acabou de acontecer foi Ctrl+Alt (abrir no outro painel)? Responde uma vez só. */
export function cliqueNoOutro(): boolean {
  const sim = Date.now() < outroAte;
  outroAte = 0;
  if (sim) aoLadoAte = 0;
  return sim;
}
window.addEventListener("click", marcar, true);
window.addEventListener("auxclick", marcar, true);

/** O que a janela mostra, conforme a rota dela. `memo`: mudar o tamanho do painel não refaz o conteúdo das janelas. */
const Conteudo = memo(function Conteudo({ j, ctx, visivel, mudar, mesa }: { j: Janela; ctx: Contexto; visivel: boolean; mudar: Mudar; mesa?: string }) {
  const r = rotaDe(j);
  const ir = (nova: Rota) => {
    const outro = cliqueNoOutro();
    const aoLado = Date.now() < aoLadoAte;
    aoLadoAte = 0;
    mudar((s) => {
      const mi = P.acharJanela(s, j.id)?.mi ?? s.foco;
      if (outro) return P.abrirNoOutro(s, nova, mi);
      return aoLado ? P.abrirNova(s, nova, mi) : P.irOuNova(s, j.id, nova);
    });
  };
  const rotular = (d: Pick<Janela, "titulo" | "icone" | "tipo_id">) => mudar((s) => P.rotular(s, j.id, d));
  const { esquema, visoes } = ctx;

  // "início" ou visão que não existe mais: vira a primeira visão
  const visao = r.v === "visao" ? visoes.find((v) => v.id === r.id) : undefined;
  const cair = (r.v === "inicio" || (r.v === "lista" && r.tipo === null) || (r.v === "visao" && !visao)) && visoes.length > 0;
  useEffect(() => {
    if (cair) mudar((s) => P.substituir(s, j.id, { v: "visao", id: visoes[0].id }));
  }, [cair]); // eslint-disable-line react-hooks/exhaustive-deps

  const tipoDaLista = r.v === "lista" ? esquema.tipos.find((t) => t.id === r.tipo) : undefined;
  const tipoConfig = r.v === "tipo" ? esquema.tipos.find((t) => t.id === r.id) : undefined;
  // título e ícone da aba
  useEffect(() => {
    if (visao) rotular({ titulo: visao.nome, icone: visao.icone, tipo_id: null });
    else if (tipoDaLista) rotular({ titulo: tipoDaLista.nome, icone: tipoDaLista.icone, tipo_id: tipoDaLista.id });
    else if (r.v === "consulta") rotular({ titulo: r.titulo, icone: r.icone ?? "🔗", tipo_id: null });
    else if (r.v === "lixeira") rotular({ titulo: "Lixeira", icone: "🗑️", tipo_id: null });
    else if (r.v === "desempenho") rotular({ titulo: "Desempenho", icone: "📈", tipo_id: null });
    else if (r.v === "cofre") rotular({ titulo: "Cofre", icone: "🔒", tipo_id: null });
    else if (r.v === "chat") rotular({ titulo: "Swarm", tipo_id: null });
    else if (r.v === "sql") rotular({ titulo: "Consulta", icone: "🔎", tipo_id: null });
    else if (tipoConfig) rotular({ titulo: `Tipo: ${tipoConfig.nome}`, icone: tipoConfig.icone, tipo_id: null });
    else if (r.v === "terminal") rotular({ titulo: P.tituloDoTerminal(r.titulo ?? "terminal", r.apelido), tipo_id: null });
    else if (r.v === "pastas") rotular({ titulo: r.titulo ?? r.raiz.split(/[\\/]/).filter(Boolean).pop() ?? "pastas", tipo_id: null });
    else if (r.v === "site") rotular({ titulo: r.titulo ?? hostDe(r.url), tipo_id: null });
    else if (r.v === "dados") rotular({ titulo: r.titulo, tipo_id: null });
    else if (r.v === "tela") rotular({ titulo: `Tela · ${r.nome}`, tipo_id: null });
    else if (r.v === "arquivos") rotular({ titulo: r.titulo ?? r.raiz.split(/[\\/]/).filter(Boolean).pop() ?? "arquivos", tipo_id: null });
  }, [JSON.stringify(r), visao?.nome, visao?.icone, tipoDaLista?.nome, tipoConfig?.nome]); // eslint-disable-line react-hooks/exhaustive-deps

  switch (r.v) {
    case "visao":
      return visao ? (
        <VisaoTela
          key={visao.id}
          esquema={esquema}
          visao={visao}
          salvar={(d) => ctx.salvarVisao(visao.id, d)}
          aoApagar={visao.fixa ? undefined : async () => { await ctx.apagarVisao(visao.id); ir({ v: "inicio" }); }}
          ir={ir}
          aoMudarEsquema={ctx.aoMudarEsquema}
        />
      ) : null;
    case "lista":
      return tipoDaLista ? (
        <VisaoTela
          key={-tipoDaLista.id}
          esquema={esquema}
          visao={{ id: -tipoDaLista.id, nome: tipoDaLista.nome, icone: tipoDaLista.icone, ordem: 0, layout: "tabela", filtro: { tipos: [tipoDaLista.id] }, config: {} }}
          salvar={null}
          ir={ir}
          aoMudarEsquema={ctx.aoMudarEsquema}
        />
      ) : null;
    case "consulta":
      return (
        <VisaoTela
          key={JSON.stringify([r.filtro, r.config])}
          esquema={esquema}
          visao={{ id: 0, nome: r.titulo, icone: r.icone ?? "🔗", ordem: 0, layout: r.layout ?? "tabela", filtro: r.filtro, config: r.config ?? {} }}
          salvar={null}
          aoSalvarComo={async (v) => {
            const id = await ctx.criarVisao({ nome: v.nome, icone: v.icone, layout: v.layout, filtro: v.filtro, config: v.config });
            mudar((s) => P.substituir(s, j.id, { v: "visao", id }));
          }}
          ir={ir}
          aoMudarEsquema={ctx.aoMudarEsquema}
        />
      );
    case "item":
      return (
        <PaginaItem
          key={r.id}
          esquema={esquema}
          id={r.id}
          ir={ir}
          aoMudarEsquema={ctx.aoMudarEsquema}
          aoCarregar={(it) => {
            if (!it) return;
            const icone = esquema.tipos.find((t) => t.id === it.tipo_id)?.icone ?? "📄";
            rotular({ titulo: it.titulo || "Sem título", icone, tipo_id: it.tipo_id });
            // a bancada do documento acompanha o título dele
            window.dispatchEvent(new CustomEvent("atelier:documento-lido", { detail: { id: it.id, titulo: it.titulo || "Sem título", icone, codigo: it.codigo } }));
          }}
        />
      );
    case "lixeira":
      return <Lixeira esquema={esquema} ir={ir} />;
    case "desempenho":
      return <Suspense fallback={null}><Desempenho /></Suspense>;
    case "cofre":
      return <TelaCofre foco={r.segredo} />;
    case "sql":
      return (
        <PaginaConsulta
          key={r.id ?? "nova"}
          id={r.id}
          esquema={esquema}
          aoMudarConsultas={() => window.dispatchEvent(new Event("atelier:consultas"))}
          criarVisao={async (nome, sql) => {
            const id = await ctx.criarVisao({ nome, icone: "🔎", layout: "tabela", filtro: { sql }, config: {} });
            mudar((s) => P.substituir(s, j.id, { v: "visao", id }));
          }}
        />
      );
    case "tipo":
      return <ConfigTipo key={r.id} esquema={esquema} id={r.id} ir={ir} aoMudarEsquema={ctx.aoMudarEsquema} />;
    case "terminal":
      return <TerminalJanela mesa={mesa} sessao={r.sessao} cwd={r.cwd} programa={r.programa} shell={r.shell} mcp={r.mcp} login={r.login} visivel={visivel} />;
    case "pastas":
      return <ArvoreArquivos key={r.raiz} raiz={r.raiz} titulo={r.titulo} />;
    case "site":
      return <Site url={r.url} />;
    case "conversa":
      return (
        <AbaConversa
          abaId={j.id}
          id={r.id}
          visivel={visivel}
          irPara={(id) => mudar((s) => {
            const outra = P.janelaCom(s, { v: "conversa", id });
            if (outra && outra.j.id !== j.id) return P.ativar(s, outra.mi, outra.j.id);
            return P.substituir(s, j.id, { v: "conversa", id });
          })}
          abrirEmNovaAba={(id) => mudar((s) => {
            const outra = P.janelaCom(s, { v: "conversa", id });
            if (outra) return P.ativar(s, outra.mi, outra.j.id);
            const mi = P.acharJanela(s, j.id)?.mi ?? s.foco;
            return P.abrirNova(s, { v: "conversa", id }, mi);
          })}
          abrirAoLado={(id) => mudar((s) => {
            const outra = P.janelaCom(s, { v: "conversa", id });
            if (outra && outra.j.id !== j.id) return P.ativar(s, outra.mi, outra.j.id);
            const mi = P.acharJanela(s, j.id)?.mi ?? s.foco;
            return P.abrirNoOutro(s, { v: "conversa", id }, mi);
          })}
          rotular={(titulo) => rotular({ titulo, tipo_id: null })}
          fechar={() => mudar((s) => P.fechar(s, j.id))}
        />
      );
    case "chat":
      return <Chat visivel={visivel} />;
    case "dados":
      return (
        <Suspense fallback={<div className="vazio-grande">Abrindo…</div>}>
          <JanelaDados key={P.chaveRota(r)} conversa={r.conversa} evento={r.evento} ferramenta={r.ferramenta} campo={r.campo} titulo={r.titulo} />
        </Suspense>
      );
    case "arquivos":
      return (
        <Explorador
          key={r.raiz}
          raiz={r.raiz}
          arquivo={r.arquivo}
          titulo={r.titulo}
          aoMudarArquivo={(arquivo) =>
            mudar((s) =>
              P.substituir(s, j.id, { v: "arquivos", raiz: r.raiz, arquivo: arquivo ?? undefined, titulo: r.titulo }),
            )
          }
        />
      );
    case "tela":
      return (
        <PortalTela
          key={r.peer}
          peerDeviceId={r.peer}
          peerNome={r.nome}
          visivel={visivel}
          onFechar={() => mudar((s) => P.fechar(s, j.id))}
        />
      );
    default:
      return null;
  }
});

function hostDe(url: string) {
  try { return new URL(url).host || url; } catch { return url; }
}
