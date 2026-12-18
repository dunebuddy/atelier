import { ReactNode, RefObject, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AlignCenterHorizontal,
  AlignStartHorizontal,
  AlignStartVertical,
  ArrowDownToLine,
  ArrowLeftRight,
  ArrowUpToLine,
  ChevronDown,
  Circle,
  ClipboardPaste,
  Copy,
  Diamond,
  ExternalLink,
  Eye,
  FileText,
  FolderPlus,
  Globe,
  Group,
  Magnet,
  Maximize2,
  MoreHorizontal,
  MoveRight,
  Palette,
  Pencil,
  RectangleHorizontal,
  Shapes,
  Spline,
  Square,
  SquarePlus,
  Tag,
  Trash2,
  Type,
} from "lucide-react";
import { Esquema } from "../../api";
import {
  caixaDosNos,
  calcularEncaixeArraste,
  calcularEncaixeRedim,
  caminhoSeta,
  CORES_PALETA,
  CurvaLinha,
  ehCorHex,
  ehCorPaleta,
  EstiloLinha,
  filtrarNosVisiveis,
  FormaPreenchimento,
  FormaTipo,
  GuiaAlinhamento,
  intersectaRetangulo,
  Lado,
  ladoMaisProximoDoPonto,
  Mapa,
  NoMapa,
  nosDentroDoGrupo,
  PASSO_GRADE,
  Ponto,
  pontoDoLado,
  Retangulo,
  retanguloDoNo,
  retanguloVisivel,
  SetaMapa,
  Viewport,
} from "../../mapa";
import { zoomDoBody } from "../../menuFlutuante";
import { menuDe } from "../../menuContexto";
import { useResumos } from "../../resumos";
import { Arraste, pontoDoArraste } from "../../soltar";
import { Popover, usePopover } from "../Popover";
import { Cartao, DirecaoRedim } from "./Cartao";
import { Minimapa } from "./Minimapa";
import { PuxandoSeta, SetaCalculada, Setas } from "./Setas";

type MarkedModulo = typeof import("marked");

export type ModoAlinhamento = "esquerda" | "centro" | "topo";

interface InteracaoMover {
  tipo: "mover";
  ids: Set<string>;
  dx: number;
  dy: number;
  moveu: boolean;
}

interface InteracaoRedim {
  tipo: "redim";
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  moveu: boolean;
}

interface CaixaMarquee {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

type Interacao = InteracaoMover | InteracaoRedim | null;

const ZOOM_MIN = 0.15;
const ZOOM_MAX = 2.5;
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));

const FORMAS_OPCOES: { id: FormaTipo; rotulo: string; icone: ReactNode }[] = [
  { id: "rect", rotulo: "Retângulo", icone: <Square size={13} /> },
  { id: "rounded", rotulo: "Arredondado", icone: <RectangleHorizontal size={13} /> },
  { id: "ellipse", rotulo: "Elipse", icone: <Circle size={13} /> },
  { id: "diamond", rotulo: "Losango", icone: <Diamond size={13} /> },
  { id: "plain", rotulo: "Texto solto", icone: <Type size={13} /> },
];

/** Barra flutuante que mede sua largura/altura reais para nunca sair do painel e inverter para baixo se não couber acima. */
function BarraFlutuante({
  x,
  topo,
  fundo,
  larguraQuadro,
  alturaQuadro,
  children,
}: {
  x: number;
  topo: number;
  fundo: number;
  larguraQuadro: number;
  alturaQuadro: number;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [medida, setMedida] = useState({ w: 220, h: 36 });

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    if (w > 0 && h > 0) {
      setMedida((a) => (Math.abs(a.w - w) > 1 || Math.abs(a.h - h) > 1 ? { w, h } : a));
    }
  });

  const meiaW = medida.w / 2;
  const minLeft = Math.min(larguraQuadro / 2, 10 + meiaW);
  const maxLeft = Math.max(minLeft, larguraQuadro - 10 - meiaW);
  const left = clamp(x, minLeft, maxLeft);

  const cabeAcima = topo - medida.h >= 10;
  const abaixo = !cabeAcima;
  const top = abaixo
    ? clamp(fundo + 10, 10, Math.max(10, alturaQuadro - medida.h - 62))
    : clamp(topo, medida.h + 10, Math.max(medida.h + 10, alturaQuadro - 62));

  return (
    <div
      ref={ref}
      className={`mp-flutuante${abaixo ? " abaixo" : ""}`}
      style={{ left, top }}
      onPointerDown={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
    >
      {children}
    </div>
  );
}

/** Indicador de cor compacto para botão `[Cor ▾]` */
function IndicadorCor({ cor }: { cor?: string }) {
  if (ehCorPaleta(cor)) return <span className={`mp-cor-indicador c${cor}`} />;
  if (ehCorHex(cor)) return <span className="mp-cor-indicador" style={{ background: cor, borderColor: cor }} />;
  return <span className="mp-cor-indicador c0" />;
}

/** Conteúdo do popover de escolha de cor (sem cor + 6 cores do tema + cor custom). */
function PaletaCoresPopover({
  corAtual,
  rotuloSemCor = "Sem cor",
  aoIniciarHex,
  aoEscolher,
}: {
  corAtual?: string;
  rotuloSemCor?: string;
  aoIniciarHex: () => void;
  aoEscolher: (cor: string | undefined, imediato: boolean) => void;
}) {
  return (
    <div className="mp-pop-cores" onPointerDown={(e) => e.stopPropagation()}>
      <button
        type="button"
        className={`mp-cor-bola c0${!corAtual ? " ativa" : ""}`}
        title={rotuloSemCor}
        onClick={() => aoEscolher(undefined, true)}
      />
      {CORES_PALETA.map((c) => (
        <button
          key={c.id}
          type="button"
          className={`mp-cor-bola c${c.id}${corAtual === c.id ? " ativa" : ""}`}
          title={c.nome}
          onClick={() => aoEscolher(c.id, true)}
        />
      ))}
      <label
        className="mp-cor-hex"
        title="Cor personalizada (#RRGGBB)"
        style={ehCorHex(corAtual) ? { background: corAtual, borderStyle: "solid" } : undefined}
      >
        {!ehCorHex(corAtual) && <Palette size={10} />}
        <input
          type="color"
          value={ehCorHex(corAtual) ? corAtual : "#88c0d0"}
          onPointerDown={aoIniciarHex}
          onFocus={aoIniciarHex}
          onChange={(e) => aoEscolher(e.target.value, false)}
        />
      </label>
    </div>
  );
}

export function Quadro({
  mapa,
  pasta,
  esquema,
  md,
  viewport,
  modoPan,
  minimapaAberto,
  revalidarTick,
  selecaoNos,
  selecaoSetas,
  editandoNoId,
  editandoSetaId,
  focoAberto,
  destaqueIds,
  buscaFocoId,
  temCopia,
  btnFormaRef,
  btnDocRef,
  aoMudarViewport,
  aoAlternarMinimapa,
  aoMudarSelecao,
  aoIniciarEdicaoNo,
  aoSairEdicaoNo,
  aoAbrirFoco,
  aoIniciarEdicaoSeta,
  aoSairEdicaoSeta,
  aoAtivosMudarem,
  aoMoverNos,
  aoRedimensionarNo,
  aoCriarSeta,
  aoCriarNoConectado,
  aoMudarNo,
  aoMudarCorNos,
  aoIniciarEdicaoContinua,
  aoMudarSeta,
  aoInverterSeta,
  aoCriarNoNoPonto,
  aoAbrirMenuForma,
  aoAbrirMenuDoc,
  aoAgruparSelecao,
  aoAlinharSelecao,
  aoSoltarArquivosNoPonto,
  aoAbrirNo,
  aoAbrirExterno,
  aoDuplicarNo,
  aoOrdenarNo,
  aoExcluirNo,
  aoExcluirSelecao,
  aoExcluirSeta,
  aoColar,
  aoEnquadrar,
  aoTamanhoMudar,
  aoMoverMouseMundo,
}: {
  mapa: Mapa;
  pasta: string;
  esquema: Esquema | null;
  md: MarkedModulo | null;
  viewport: Viewport;
  modoPan: boolean;
  minimapaAberto: boolean;
  revalidarTick: number;
  selecaoNos: Set<string>;
  selecaoSetas: Set<string>;
  editandoNoId: string | null;
  editandoSetaId: string | null;
  focoAberto: boolean;
  destaqueIds: Set<string>;
  buscaFocoId: string | null;
  temCopia: boolean;
  btnFormaRef?: RefObject<HTMLButtonElement | null>;
  btnDocRef?: RefObject<HTMLButtonElement | null>;
  aoMudarViewport: (vp: Viewport) => void;
  aoAlternarMinimapa: () => void;
  aoMudarSelecao: (nos: Set<string>, setas: Set<string>) => void;
  aoIniciarEdicaoNo: (id: string) => void;
  aoSairEdicaoNo: () => void;
  aoAbrirFoco: (id: string, iniciarEditando?: boolean) => void;
  aoIniciarEdicaoSeta: (id: string) => void;
  aoSairEdicaoSeta: () => void;
  aoAtivosMudarem: (ids: Set<string>) => void;
  aoMoverNos: (ids: Set<string>, dx: number, dy: number) => void;
  aoRedimensionarNo: (id: string, rect: { x: number; y: number; width: number; height: number }) => void;
  aoCriarSeta: (deId: string, deLado: Lado, paraId: string, paraLado: Lado) => void;
  aoCriarNoConectado: (deId: string, deLado: Lado, cursor: Ponto) => void;
  aoMudarNo: (id: string, patch: Record<string, unknown>, imediato?: boolean) => void;
  aoMudarCorNos: (ids: Set<string>, cor: string | undefined, imediato?: boolean) => void;
  aoIniciarEdicaoContinua: () => void;
  aoMudarSeta: (id: string, patch: Partial<SetaMapa>, imediato?: boolean) => void;
  aoInverterSeta: (id: string) => void;
  aoCriarNoNoPonto: (tipo: "text" | "group" | "link" | "shape", ponto?: Ponto) => void;
  aoAbrirMenuForma: (e: { currentTarget: HTMLElement }) => void;
  aoAbrirMenuDoc: (e: { currentTarget: HTMLElement }) => void;
  aoAgruparSelecao: () => void;
  aoAlinharSelecao: (modo: ModoAlinhamento) => void;
  aoSoltarArquivosNoPonto: (caminhos: string[], ponto: Ponto) => void;
  aoAbrirNo: (no: NoMapa) => void;
  aoAbrirExterno: (url: string) => void;
  aoDuplicarNo: (id: string) => void;
  aoOrdenarNo: (id: string, posicao: "frente" | "tras") => void;
  aoExcluirNo: (id: string) => void;
  aoExcluirSelecao: () => void;
  aoExcluirSeta: (id: string) => void;
  aoColar: () => void;
  aoEnquadrar: () => void;
  aoTamanhoMudar: (tam: { w: number; h: number }) => void;
  aoMoverMouseMundo?: (p: Ponto | null) => void;
}) {
  const quadroRef = useRef<HTMLDivElement>(null);
  const [tam, setTam] = useState({ w: 900, h: 600 });
  const [alinharAtivo, setAlinharAtivo] = useState(true);
  const [espacoSegurado, setEspacoSegurado] = useState(false);
  const [panning, setPanning] = useState(false);
  const [interacao, setInteracao] = useState<Interacao>(null);
  const [guias, setGuias] = useState<GuiaAlinhamento[]>([]);
  const [marquee, setMarquee] = useState<CaixaMarquee | null>(null);
  const [puxando, setPuxando] = useState<PuxandoSeta | null>(null);
  const [soltando, setSoltando] = useState(false);

  // Popovers das barras flutuantes
  const popCorNo = usePopover();
  const popFormaNo = usePopover();
  const popFundoNo = usePopover();
  const popMaisNo = usePopover();
  const popDirSeta = usePopover();
  const popTracoSeta = usePopover();
  const popCorSeta = usePopover();
  const popCorMulti = usePopover();
  const popAlinharMulti = usePopover();

  const fecharPopoversFlutuantes = useCallback(() => {
    popCorNo.fechar();
    popFormaNo.fechar();
    popFundoNo.fechar();
    popMaisNo.fechar();
    popDirSeta.fechar();
    popTracoSeta.fechar();
    popCorSeta.fechar();
    popCorMulti.fechar();
    popAlinharMulti.fechar();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    fecharPopoversFlutuantes();
  }, [selecaoNos, selecaoSetas, focoAberto, editandoNoId, editandoSetaId, fecharPopoversFlutuantes]);

  const vpRef = useRef(viewport);
  vpRef.current = viewport;
  const tamRef = useRef(tam);
  tamRef.current = tam;
  const alinharAtivoRef = useRef(alinharAtivo);
  alinharAtivoRef.current = alinharAtivo;
  const mapaRef = useRef(mapa);
  mapaRef.current = mapa;
  const selNosRef = useRef(selecaoNos);
  selNosRef.current = selecaoNos;
  const suprimirMenuRef = useRef(false);
  const ultimoPontoMenuRef = useRef<Ponto>({ x: 160, y: 120 });

  // Mede o container do quadro
  useEffect(() => {
    const el = quadroRef.current;
    if (!el) return;
    const medir = () => {
      const w = el.clientWidth;
      const h = el.clientHeight;
      if (w > 0 && h > 0) {
        setTam((a) => (Math.abs(a.w - w) > 1 || Math.abs(a.h - h) > 1 ? { w, h } : a));
        aoTamanhoMudar({ w, h });
      }
    };
    medir();
    const obs = new ResizeObserver(medir);
    obs.observe(el);
    return () => obs.disconnect();
  }, [aoTamanhoMudar]);

  const escalaBody = useCallback(() => {
    const el = quadroRef.current;
    if (!el) return zoomDoBody();
    const r = el.getBoundingClientRect();
    return (el.offsetWidth > 0 ? r.width / el.offsetWidth : zoomDoBody()) || 1;
  }, []);

  const telaParaLocal = useCallback(
    (clientX: number, clientY: number): Ponto => {
      const el = quadroRef.current;
      if (!el) return { x: clientX, y: clientY };
      const r = el.getBoundingClientRect();
      const zb = (el.offsetWidth > 0 ? r.width / el.offsetWidth : zoomDoBody()) || 1;
      return {
        x: (clientX - r.left) / zb,
        y: (clientY - r.top) / zb,
      };
    },
    [],
  );

  const telaParaMundo = useCallback(
    (clientX: number, clientY: number): Ponto => {
      const loc = telaParaLocal(clientX, clientY);
      const vp = vpRef.current;
      return {
        x: (loc.x - vp.tx) / vp.z,
        y: (loc.y - vp.ty) / vp.z,
      };
    },
    [telaParaLocal],
  );

  // Tecla Espaço para pan temporário (fora de campos de texto)
  useEffect(() => {
    const down = (e: KeyboardEvent) => {
      if (e.code !== "Space" || e.repeat) return;
      const t = e.target as HTMLElement | null;
      if (t?.closest("input, textarea, [contenteditable='true'], .cm-editor")) return;
      setEspacoSegurado(true);
    };
    const up = (e: KeyboardEvent) => {
      if (e.code === "Space") setEspacoSegurado(false);
    };
    const blur = () => setEspacoSegurado(false);
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", blur);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", blur);
    };
  }, []);

  // Roda do mouse / trackpad:
  // - Sobre cartão rolável (sem Ctrl): rola o cartão e NUNCA move/dá zoom no quadro.
  // - Ctrl+roda / pinça no trackpad: zoom suave ancorado no cursor.
  // - Roda normal / dois dedos no trackpad: pan 2D no quadro.
  useEffect(() => {
    const el = quadroRef.current;
    if (!el) return;
    const aoRoda = (e: WheelEvent) => {
      if (!e.ctrlKey && !e.metaKey) {
        const rolavel = (e.target as HTMLElement | null)?.closest<HTMLElement>(
          ".mp-corpo-rolavel, .cm-scroller",
        );
        if (rolavel && rolavel.scrollHeight > rolavel.clientHeight + 1) {
          return;
        }
      }
      e.preventDefault();
      const vp = vpRef.current;
      if (e.ctrlKey || e.metaKey) {
        const loc = telaParaLocal(e.clientX, e.clientY);
        const fator = Math.exp(-e.deltaY * 0.0065);
        const novoZ = clamp(vp.z * fator, ZOOM_MIN, ZOOM_MAX);
        const novoTx = loc.x - ((loc.x - vp.tx) / vp.z) * novoZ;
        const novoTy = loc.y - ((loc.y - vp.ty) / vp.z) * novoZ;
        aoMudarViewport({ tx: novoTx, ty: novoTy, z: novoZ });
        return;
      }
      const dx = e.shiftKey && Math.abs(e.deltaX) < 1 ? e.deltaY : e.deltaX;
      const dy = e.shiftKey && Math.abs(e.deltaX) < 1 ? 0 : e.deltaY;
      aoMudarViewport({ ...vp, tx: vp.tx - dx, ty: vp.ty - dy });
    };
    el.addEventListener("wheel", aoRoda, { passive: false });
    return () => el.removeEventListener("wheel", aoRoda);
  }, [aoMudarViewport, telaParaLocal]);

  // Receber arquivos arrastados do Explorador do atelier (.mapa-tela) e do SO (Tauri)
  useEffect(() => {
    const raizTela = quadroRef.current?.closest<HTMLElement>(".mapa-tela");
    if (!raizTela) return;

    const destacar = (sim: boolean) => {
      raizTela.toggleAttribute("data-soltando", sim);
      setSoltando(sim);
    };

    const doExplorador = (e: Event) => {
      const d = (e as CustomEvent<Arraste>).detail;
      destacar(d.fase === "sobre");
      if (d.fase === "solta") {
        const pt = d.clientX != null && d.clientY != null
          ? telaParaMundo(d.clientX, d.clientY)
          : { x: (tam.w / 2 - vpRef.current.tx) / vpRef.current.z, y: (tam.h / 2 - vpRef.current.ty) / vpRef.current.z };
        aoSoltarArquivosNoPonto([d.caminho], pt);
      }
    };
    raizTela.addEventListener("atelier-arraste", doExplorador);

    let desligarTauri: (() => void) | undefined;
    let vivo = true;
    let comLocal = false;
    const ehLocal = (c: string) => /^(\/|\\\\|[a-z]:[\\/])/i.test(c);

    import("@tauri-apps/api/webview")
      .then(async ({ getCurrentWebview }) => {
        const f = await getCurrentWebview().onDragDropEvent(({ payload: p }) => {
          if (p.type === "leave") { destacar(false); return; }
          if (p.type === "enter") comLocal = p.paths.some(ehLocal);
          const { x, y } = pontoDoArraste(p.position);
          const aqui = raizTela.contains(document.elementFromPoint(x, y));
          if (p.type !== "drop") { destacar(aqui && comLocal); return; }
          destacar(false);
          if (!aqui) return;
          const caminhos = p.paths.filter(ehLocal);
          if (caminhos.length) {
            aoSoltarArquivosNoPonto(caminhos, telaParaMundo(x, y));
          }
        });
        if (vivo) desligarTauri = f;
        else f();
      })
      .catch(() => {});

    return () => {
      vivo = false;
      desligarTauri?.();
      raizTela.removeEventListener("atelier-arraste", doExplorador);
      destacar(false);
    };
  }, [aoSoltarArquivosNoPonto, telaParaMundo, tam.w, tam.h]);

  // Inicia Pan do quadro
  const iniciarPan = useCallback(
    (e: React.PointerEvent, suprimirContextoSeMover = false) => {
      const x0 = e.clientX;
      const y0 = e.clientY;
      const vp0 = vpRef.current;
      const zb = escalaBody();
      let moveu = false;
      setPanning(true);

      const mover = (ev: PointerEvent) => {
        const dx = (ev.clientX - x0) / zb;
        const dy = (ev.clientY - y0) / zb;
        if (!moveu && Math.hypot(dx, dy) > 4) moveu = true;
        aoMudarViewport({ tx: vp0.tx + dx, ty: vp0.ty + dy, z: vp0.z });
      };
      const soltar = () => {
        window.removeEventListener("pointermove", mover);
        window.removeEventListener("pointerup", soltar);
        window.removeEventListener("pointercancel", soltar);
        setPanning(false);
        if (suprimirContextoSeMover && moveu) {
          suprimirMenuRef.current = true;
          window.setTimeout(() => { suprimirMenuRef.current = false; }, 120);
        }
      };
      window.addEventListener("pointermove", mover);
      window.addEventListener("pointerup", soltar);
      window.addEventListener("pointercancel", soltar);
    },
    [aoMudarViewport, escalaBody],
  );

  // PointerDown no fundo do quadro
  const aoPressionarFundo = (e: React.PointerEvent<HTMLDivElement>) => {
    (e.currentTarget.closest(".mapa-tela") as HTMLElement | null)?.focus({ preventScroll: true });

    if (e.button === 1) {
      e.preventDefault();
      iniciarPan(e);
      return;
    }
    if (e.button === 2) {
      ultimoPontoMenuRef.current = telaParaMundo(e.clientX, e.clientY);
      iniciarPan(e, true);
      return;
    }
    if (e.button !== 0) return;

    if (editandoNoId) aoSairEdicaoNo();
    if (editandoSetaId) aoSairEdicaoSeta();

    if (modoPan || espacoSegurado) {
      iniciarPan(e);
      return;
    }

    // Caixa de seleção (marquee)
    const somar = e.shiftKey;
    const selAnterior = new Set(selNosRef.current);
    const iniLocal = telaParaLocal(e.clientX, e.clientY);
    const iniMundo = telaParaMundo(e.clientX, e.clientY);
    let arrastou = false;

    const mover = (ev: PointerEvent) => {
      const curLocal = telaParaLocal(ev.clientX, ev.clientY);
      if (!arrastou && Math.hypot(curLocal.x - iniLocal.x, curLocal.y - iniLocal.y) < 5) return;
      arrastou = true;
      setMarquee({ x0: iniLocal.x, y0: iniLocal.y, x1: curLocal.x, y1: curLocal.y });
      const curMundo = telaParaMundo(ev.clientX, ev.clientY);
      const caixa: Retangulo = {
        minX: Math.min(iniMundo.x, curMundo.x),
        minY: Math.min(iniMundo.y, curMundo.y),
        maxX: Math.max(iniMundo.x, curMundo.x),
        maxY: Math.max(iniMundo.y, curMundo.y),
      };
      const proximos = somar ? new Set(selAnterior) : new Set<string>();
      for (const no of mapaRef.current.nodes) {
        if (intersectaRetangulo(retanguloDoNo(no), caixa)) proximos.add(no.id);
      }
      aoMudarSelecao(proximos, new Set());
    };

    const soltar = () => {
      window.removeEventListener("pointermove", mover);
      window.removeEventListener("pointerup", soltar);
      window.removeEventListener("pointercancel", soltar);
      setMarquee(null);
      if (!arrastou && !somar) {
        aoMudarSelecao(new Set(), new Set());
      }
    };
    window.addEventListener("pointermove", mover);
    window.addEventListener("pointerup", soltar);
    window.addEventListener("pointercancel", soltar);
  };

  // Arrastar um cartão (ou seleção múltipla / grupo + filhos)
  const aoIniciarArrasteNo = useCallback(
    (e: React.PointerEvent, id: string) => {
      if (e.button === 1 || espacoSegurado || modoPan) {
        iniciarPan(e);
        return;
      }
      e.stopPropagation();
      (quadroRef.current?.closest(".mapa-tela") as HTMLElement | null)?.focus({ preventScroll: true });

      if (editandoNoId && editandoNoId !== id) aoSairEdicaoNo();
      if (editandoSetaId) aoSairEdicaoSeta();

      const somar = e.shiftKey;
      const atualSel = selNosRef.current;
      let proxSel: Set<string>;
      if (somar) {
        proxSel = new Set(atualSel);
        if (proxSel.has(id)) proxSel.delete(id);
        else proxSel.add(id);
      } else if (atualSel.has(id)) {
        proxSel = new Set(atualSel);
      } else {
        proxSel = new Set([id]);
      }
      aoMudarSelecao(proxSel, new Set());

      if (!proxSel.has(id)) return;

      const idsMover = new Set<string>(proxSel);
      if (!e.altKey) {
        for (const noId of proxSel) {
          const no = mapaRef.current.nodes.find((n) => n.id === noId);
          if (no?.type === "group") {
            for (const filho of nosDentroDoGrupo(no, mapaRef.current.nodes)) {
              idsMover.add(filho.id);
            }
          }
        }
      }

      const x0 = e.clientX;
      const y0 = e.clientY;
      const zb = escalaBody();
      const z = vpRef.current.z;
      const limiar = 7 / Math.max(0.25, z);
      const nosMovidos = mapaRef.current.nodes.filter((n) => idsMover.has(n.id));
      const caixaOriginal = caixaDosNos(nosMovidos);
      const visivelAgora = retanguloVisivel(vpRef.current, tamRef.current.w, tamRef.current.h, 300);
      const vizinhos = mapaRef.current.nodes.filter(
        (n) => !idsMover.has(n.id) && intersectaRetangulo(retanguloDoNo(n), visivelAgora),
      );
      let dx = 0;
      let dy = 0;
      let guiasAtuais: GuiaAlinhamento[] = [];
      let moveu = false;
      let raf = 0;

      aoAtivosMudarem(idsMover);

      const agendar = () => {
        if (raf) return;
        raf = requestAnimationFrame(() => {
          raf = 0;
          setInteracao({ tipo: "mover", ids: idsMover, dx, dy, moveu });
          setGuias(guiasAtuais);
        });
      };

      const mover = (ev: PointerEvent) => {
        const ndx = (ev.clientX - x0) / zb / z;
        const ndy = (ev.clientY - y0) / zb / z;
        if (!moveu && Math.hypot(ev.clientX - x0, ev.clientY - y0) < 4) return;
        moveu = true;
        if (alinharAtivoRef.current && !ev.shiftKey && caixaOriginal) {
          const caixaLivre: Retangulo = {
            minX: caixaOriginal.minX + ndx,
            minY: caixaOriginal.minY + ndy,
            maxX: caixaOriginal.maxX + ndx,
            maxY: caixaOriginal.maxY + ndy,
          };
          const encaixe = calcularEncaixeArraste(caixaLivre, vizinhos, PASSO_GRADE, limiar);
          dx = Math.round(ndx + encaixe.dx);
          dy = Math.round(ndy + encaixe.dy);
          guiasAtuais = encaixe.guias;
        } else {
          dx = Math.round(ndx);
          dy = Math.round(ndy);
          guiasAtuais = [];
        }
        agendar();
      };

      const soltar = () => {
        window.removeEventListener("pointermove", mover);
        window.removeEventListener("pointerup", soltar);
        window.removeEventListener("pointercancel", soltar);
        if (raf) cancelAnimationFrame(raf);
        setInteracao(null);
        setGuias([]);
        aoAtivosMudarem(new Set());
        if (moveu && (dx !== 0 || dy !== 0)) {
          aoMoverNos(idsMover, dx, dy);
        }
      };

      window.addEventListener("pointermove", mover);
      window.addEventListener("pointerup", soltar);
      window.addEventListener("pointercancel", soltar);
    },
    [espacoSegurado, modoPan, iniciarPan, editandoNoId, editandoSetaId, aoSairEdicaoNo, aoSairEdicaoSeta, aoMudarSelecao, escalaBody, aoAtivosMudarem, aoMoverNos],
  );

  // Redimensionar cartão
  const aoIniciarRedim = useCallback(
    (e: React.PointerEvent, id: string, dir: DirecaoRedim) => {
      const no = mapaRef.current.nodes.find((n) => n.id === id);
      if (!no) return;
      const minW = no.type === "group" ? 200 : no.type === "shape" ? 80 : 140;
      const minH = no.type === "group" ? 120 : no.type === "shape" ? 40 : 70;
      const x0 = e.clientX;
      const y0 = e.clientY;
      const zb = escalaBody();
      const z = vpRef.current.z;
      const limiar = 7 / Math.max(0.25, z);
      const rect0 = { x: no.x, y: no.y, width: no.width, height: no.height };
      const visivelAgora = retanguloVisivel(vpRef.current, tamRef.current.w, tamRef.current.h, 300);
      const vizinhos = mapaRef.current.nodes.filter(
        (n) => n.id !== id && intersectaRetangulo(retanguloDoNo(n), visivelAgora),
      );
      let atual = { ...rect0 };
      let guiasAtuais: GuiaAlinhamento[] = [];
      let moveu = false;
      let raf = 0;

      aoAtivosMudarem(new Set([id]));

      const agendar = () => {
        if (raf) return;
        raf = requestAnimationFrame(() => {
          raf = 0;
          setInteracao({ tipo: "redim", id, ...atual, moveu });
          setGuias(guiasAtuais);
        });
      };

      const mover = (ev: PointerEvent) => {
        const dx = (ev.clientX - x0) / zb / z;
        const dy = (ev.clientY - y0) / zb / z;
        if (!moveu && Math.hypot(ev.clientX - x0, ev.clientY - y0) < 3) return;
        moveu = true;
        let { x, y, width, height } = rect0;
        if (dir.includes("e")) width = Math.max(minW, Math.round(rect0.width + dx));
        if (dir.includes("s")) height = Math.max(minH, Math.round(rect0.height + dy));
        if (dir.includes("w")) {
          const nw = Math.max(minW, Math.round(rect0.width - dx));
          x = rect0.x + (rect0.width - nw);
          width = nw;
        }
        if (dir.includes("n")) {
          const nh = Math.max(minH, Math.round(rect0.height - dy));
          y = rect0.y + (rect0.height - nh);
          height = nh;
        }
        if (alinharAtivoRef.current && !ev.shiftKey) {
          const encaixe = calcularEncaixeRedim({ x, y, width, height }, dir, vizinhos, minW, minH, PASSO_GRADE, limiar);
          atual = { x: encaixe.x, y: encaixe.y, width: encaixe.width, height: encaixe.height };
          guiasAtuais = encaixe.guias;
        } else {
          atual = { x, y, width, height };
          guiasAtuais = [];
        }
        agendar();
      };

      const soltar = () => {
        window.removeEventListener("pointermove", mover);
        window.removeEventListener("pointerup", soltar);
        window.removeEventListener("pointercancel", soltar);
        if (raf) cancelAnimationFrame(raf);
        setInteracao(null);
        setGuias([]);
        aoAtivosMudarem(new Set());
        if (moveu) aoRedimensionarNo(id, atual);
      };

      window.addEventListener("pointermove", mover);
      window.addEventListener("pointerup", soltar);
      window.addEventListener("pointercancel", soltar);
    },
    [escalaBody, aoAtivosMudarem, aoRedimensionarNo],
  );

  // Puxar seta a partir de uma alça (soltar no vazio cria cartão conectado!)
  const aoIniciarSeta = useCallback(
    (e: React.PointerEvent, deId: string, deLado: Lado) => {
      const noOrigem = mapaRef.current.nodes.find((n) => n.id === deId);
      if (!noOrigem) return;
      const origem = pontoDoLado(noOrigem, deLado);
      let estadoAtual: PuxandoSeta = { deId, deLado, origem, cursor: telaParaMundo(e.clientX, e.clientY) };
      setPuxando(estadoAtual);

      const acharAlvo = (pt: Ponto): { id: string; lado: Lado; ponto: Ponto } | null => {
        const margem = 14;
        const candidatos = [...mapaRef.current.nodes]
          .filter((n) => n.id !== deId)
          .sort((a, b) => (a.type === "group" ? 1 : 0) - (b.type === "group" ? 1 : 0));
        for (const n of candidatos) {
          if (pt.x >= n.x - margem && pt.x <= n.x + n.width + margem && pt.y >= n.y - margem && pt.y <= n.y + n.height + margem) {
            const lado = ladoMaisProximoDoPonto(n, pt);
            return { id: n.id, lado, ponto: pontoDoLado(n, lado) };
          }
        }
        return null;
      };

      const mover = (ev: PointerEvent) => {
        const pt = telaParaMundo(ev.clientX, ev.clientY);
        const alvo = acharAlvo(pt);
        estadoAtual = {
          deId,
          deLado,
          origem,
          cursor: alvo ? alvo.ponto : pt,
          alvoId: alvo?.id,
          alvoLado: alvo?.lado,
        };
        setPuxando(estadoAtual);
      };

      const soltar = () => {
        window.removeEventListener("pointermove", mover);
        window.removeEventListener("pointerup", soltar);
        window.removeEventListener("pointercancel", soltar);
        setPuxando(null);
        if (estadoAtual.alvoId && estadoAtual.alvoLado) {
          aoCriarSeta(deId, deLado, estadoAtual.alvoId, estadoAtual.alvoLado);
        } else if (Math.hypot(estadoAtual.cursor.x - origem.x, estadoAtual.cursor.y - origem.y) > 28) {
          aoCriarNoConectado(deId, deLado, estadoAtual.cursor);
        }
      };

      window.addEventListener("pointermove", mover);
      window.addEventListener("pointerup", soltar);
      window.addEventListener("pointercancel", soltar);
    },
    [telaParaMundo, aoCriarSeta, aoCriarNoConectado],
  );

  // Aplica o delta de arraste/redim em memória sem mutar `mapa` durante o movimento
  const nosEfetivos = useMemo(() => {
    if (!interacao) return mapa.nodes;
    if (interacao.tipo === "mover") {
      return mapa.nodes.map((n) =>
        interacao.ids.has(n.id) ? { ...n, x: n.x + interacao.dx, y: n.y + interacao.dy } : n,
      );
    }
    return mapa.nodes.map((n) =>
      n.id === interacao.id
        ? { ...n, x: interacao.x, y: interacao.y, width: interacao.width, height: interacao.height }
        : n,
    );
  }, [mapa.nodes, interacao]);

  const nosPorId = useMemo(() => new Map(nosEfetivos.map((n) => [n.id, n])), [nosEfetivos]);
  const visivel = useMemo(() => retanguloVisivel(viewport, tam.w, tam.h, 300), [viewport, tam.w, tam.h]);

  const idsSempreVisiveis = useMemo(() => {
    const s = new Set<string>();
    if (editandoNoId) s.add(editandoNoId);
    if (buscaFocoId) s.add(buscaFocoId);
    if (interacao?.tipo === "mover") interacao.ids.forEach((id) => s.add(id));
    if (interacao?.tipo === "redim") s.add(interacao.id);
    if (puxando) {
      s.add(puxando.deId);
      if (puxando.alvoId) s.add(puxando.alvoId);
    }
    return s;
  }, [editandoNoId, buscaFocoId, interacao, puxando]);

  const nosVisiveis = useMemo(() => {
    const filtrados = filtrarNosVisiveis(nosEfetivos, visivel, idsSempreVisiveis);
    return [...filtrados].sort((a, b) => (a.type === "group" ? 0 : 1) - (b.type === "group" ? 0 : 1));
  }, [nosEfetivos, visivel, idsSempreVisiveis]);

  const setasVisiveis = useMemo((): SetaCalculada[] => {
    const lista: SetaCalculada[] = [];
    for (const seta of mapa.edges) {
      const de = nosPorId.get(seta.fromNode);
      const para = nosPorId.get(seta.toNode);
      if (!de || !para) continue;
      const sempre = selecaoSetas.has(seta.id) || editandoSetaId === seta.id || destaqueIds.has(seta.id);
      if (!sempre) {
        const folga = 260;
        const minX = Math.min(de.x, para.x) - folga;
        const minY = Math.min(de.y, para.y) - folga;
        const maxX = Math.max(de.x + de.width, para.x + para.width) + folga;
        const maxY = Math.max(de.y + de.height, para.y + para.height) + folga;
        if (maxX < visivel.minX || minX > visivel.maxX || maxY < visivel.minY || minY > visivel.maxY) continue;
      }
      const geo = caminhoSeta(de, para, seta);
      if (sempre || intersectaRetangulo(geo.caixa, visivel)) {
        lista.push({ seta, geo });
      }
    }
    return lista;
  }, [mapa.edges, nosPorId, visivel, selecaoSetas, editandoSetaId, destaqueIds]);

  const codigosDocVisiveis = useMemo(() => {
    const cods: string[] = [];
    for (const n of nosVisiveis) {
      if (n.type === "doc" && n.doc) cods.push(n.doc.toLowerCase());
    }
    return [...new Set(cods)];
  }, [nosVisiveis]);
  const resumos = useResumos(codigosDocVisiveis);

  // Callbacks estáveis para React.memo do Cartao e Setas
  const aoTrazerFrente = useCallback((id: string) => aoOrdenarNo(id, "frente"), [aoOrdenarNo]);
  const aoEnviarTras = useCallback((id: string) => aoOrdenarNo(id, "tras"), [aoOrdenarNo]);

  const aoSelecionarSeta = useCallback(
    (id: string, somar: boolean) => {
      if (editandoNoId) aoSairEdicaoNo();
      const prox = somar ? new Set(selecaoSetas) : new Set<string>();
      if (somar && prox.has(id)) prox.delete(id);
      else prox.add(id);
      aoMudarSelecao(new Set(), prox);
    },
    [editandoNoId, aoSairEdicaoNo, selecaoSetas, aoMudarSelecao],
  );

  const aoSalvarRotuloSeta = useCallback(
    (id: string, rotulo: string) => {
      aoMudarSeta(id, { label: rotulo || undefined }, true);
      aoSairEdicaoSeta();
    },
    [aoMudarSeta, aoSairEdicaoSeta],
  );

  // Zoom por botão (ancorado no centro do quadro)
  const aoZoomCentro = useCallback(
    (fator: number) => {
      const vp = vpRef.current;
      const cx = tam.w / 2;
      const cy = tam.h / 2;
      const novoZ = clamp(vp.z * fator, ZOOM_MIN, ZOOM_MAX);
      aoMudarViewport({
        z: novoZ,
        tx: cx - ((cx - vp.tx) / vp.z) * novoZ,
        ty: cy - ((cy - vp.ty) / vp.z) * novoZ,
      });
    },
    [tam.w, tam.h, aoMudarViewport],
  );

  const aoResetarZoom = useCallback(() => {
    const vp = vpRef.current;
    const cx = tam.w / 2;
    const cy = tam.h / 2;
    aoMudarViewport({
      z: 1,
      tx: cx - (cx - vp.tx) / vp.z,
      ty: cy - (cy - vp.ty) / vp.z,
    });
  }, [tam.w, tam.h, aoMudarViewport]);

  // Duplo clique no cartão: text → Foco já editando; file/doc/link → Foco em leitura; group/shape → edição inline
  const aoDuploCliqueCartao = useCallback(
    (id: string) => {
      const alvo = mapaRef.current.nodes.find((n) => n.id === id);
      if (!alvo) return;
      if (alvo.type === "group" || alvo.type === "shape") {
        aoIniciarEdicaoNo(id);
      } else if (alvo.type === "text") {
        aoAbrirFoco(id, true);
      } else {
        aoAbrirFoco(id, false);
      }
    },
    [aoIniciarEdicaoNo, aoAbrirFoco],
  );

  // Barras flutuantes (ocultas quando o Pop-up Foco está aberto ou durante interação/edição)
  const barraBloqueada = focoAberto || !!interacao || !!editandoNoId || !!editandoSetaId || !!puxando;

  const noSelecionadoUnico = useMemo(() => {
    if (barraBloqueada || selecaoNos.size !== 1 || selecaoSetas.size > 0) return null;
    const [id] = selecaoNos;
    return nosPorId.get(id) ?? null;
  }, [barraBloqueada, selecaoNos, selecaoSetas.size, nosPorId]);

  const caixaMultiSelecao = useMemo(() => {
    if (barraBloqueada || selecaoNos.size < 2 || selecaoSetas.size > 0) return null;
    const lista = nosEfetivos.filter((n) => selecaoNos.has(n.id));
    if (lista.length < 2) return null;
    const caixa = caixaDosNos(lista);
    if (!caixa) return null;
    const corComum = lista.every((n) => n.color === lista[0].color) ? lista[0].color : undefined;
    return { caixa, corComum, total: lista.length };
  }, [barraBloqueada, selecaoNos, selecaoSetas.size, nosEfetivos]);

  const setaSelecionadaUnica = useMemo(() => {
    if (barraBloqueada || selecaoSetas.size !== 1 || selecaoNos.size > 0) return null;
    const [id] = selecaoSetas;
    return setasVisiveis.find((c) => c.seta.id === id) ?? null;
  }, [barraBloqueada, selecaoSetas, selecaoNos.size, setasVisiveis]);

  const simplificado = viewport.z < 0.35;
  const passoGrid = (viewport.z < 0.45 ? PASSO_GRADE * 2 : PASSO_GRADE) * viewport.z;
  const dockEstreito = tam.w < 820;
  const dockAlinharEsq = tam.w < 540;

  return (
    <div
      ref={quadroRef}
      className={`mp-quadro${modoPan || espacoSegurado ? " modo-pan" : ""}${panning ? " panning" : ""}`}
      style={{
        backgroundSize: `${passoGrid}px ${passoGrid}px`,
        backgroundPosition: `${viewport.tx - 1}px ${viewport.ty - 1}px`,
      }}
      onPointerDown={aoPressionarFundo}
      onPointerMove={(e) => {
        if (aoMoverMouseMundo) aoMoverMouseMundo(telaParaMundo(e.clientX, e.clientY));
      }}
      onPointerLeave={() => {
        if (aoMoverMouseMundo) aoMoverMouseMundo(null);
      }}
      onDoubleClick={(e) => {
        if ((e.target as HTMLElement).closest(".mp-cartao, .mp-seta-rotulo, .mp-flutuante, .mp-canto-dir, .mp-dock")) return;
        aoCriarNoNoPonto("text", telaParaMundo(e.clientX, e.clientY));
      }}
      onContextMenu={(e) => {
        if (suprimirMenuRef.current) {
          e.preventDefault();
          return;
        }
        if ((e.target as HTMLElement).closest(".mp-cartao, .mp-seta-hitbox, .mp-seta-rotulo, .mp-flutuante, .mp-canto-dir, .mp-dock")) return;
        const pt = telaParaMundo(e.clientX, e.clientY);
        ultimoPontoMenuRef.current = pt;
        menuDe(() => [
          { rotulo: "Novo cartão de texto aqui", icone: <SquarePlus size={14} />, ao: () => aoCriarNoNoPonto("text", pt) },
          { rotulo: "Nova forma aqui", icone: <Shapes size={14} />, ao: () => aoCriarNoNoPonto("shape", pt) },
          { rotulo: "Novo grupo aqui", icone: <FolderPlus size={14} />, ao: () => aoCriarNoNoPonto("group", pt) },
          { rotulo: "Novo link aqui", icone: <Globe size={14} />, ao: () => aoCriarNoNoPonto("link", pt) },
          temCopia && "sep",
          temCopia && { rotulo: "Colar seleção", icone: <ClipboardPaste size={14} />, ao: aoColar },
          "sep",
          { rotulo: "Ajustar todos os cartões à tela", icone: <Maximize2 size={14} />, ao: aoEnquadrar },
        ], { sozinho: true })(e);
      }}
    >
      {/* Mundo infinito transformado */}
      <div
        className="mp-mundo"
        style={{ transform: `translate3d(${viewport.tx}px, ${viewport.ty}px, 0) scale(${viewport.z})` }}
      >
        <Setas
          setas={setasVisiveis}
          selecaoSetas={selecaoSetas}
          destaqueIds={destaqueIds}
          editandoRotuloId={editandoSetaId}
          puxando={puxando}
          aoSelecionar={aoSelecionarSeta}
          aoEditarRotulo={aoIniciarEdicaoSeta}
          aoSalvarRotulo={aoSalvarRotuloSeta}
          aoCancelarRotulo={aoSairEdicaoSeta}
          aoInverter={aoInverterSeta}
          aoApagar={aoExcluirSeta}
        />

        {nosVisiveis.map((no) => (
          <Cartao
            key={no.id}
            no={no}
            pasta={pasta}
            esquema={esquema}
            md={md}
            resumo={no.type === "doc" ? resumos.get(no.doc.toLowerCase()) ?? null : null}
            revalidarTick={revalidarTick}
            selecionado={selecaoNos.has(no.id)}
            editando={editandoNoId === no.id}
            manipulando={interacao?.tipo === "mover" ? interacao.ids.has(no.id) : interacao?.tipo === "redim" ? interacao.id === no.id : false}
            simplificado={simplificado}
            destaque={destaqueIds.has(no.id)}
            buscaFoco={buscaFocoId === no.id}
            alvoSeta={puxando?.alvoId === no.id}
            aoIniciarArraste={aoIniciarArrasteNo}
            aoIniciarRedim={aoIniciarRedim}
            aoIniciarSeta={aoIniciarSeta}
            aoDuploClique={aoDuploCliqueCartao}
            aoEditar={aoIniciarEdicaoNo}
            aoAbrir={aoAbrirNo}
            aoAbrirExterno={aoAbrirExterno}
            aoMudarNo={aoMudarNo}
            aoSairEdicao={aoSairEdicaoNo}
            aoDuplicar={aoDuplicarNo}
            aoTrazerFrente={aoTrazerFrente}
            aoEnviarTras={aoEnviarTras}
            aoExcluir={aoExcluirNo}
          />
        ))}

        {/* Guias magnéticas de alinhamento com vizinhos */}
        {guias.length > 0 && (
          <svg className="mp-guias-svg" aria-hidden>
            {guias.map((g, idx) => (
              <line
                key={`${g.eixo}-${g.pos}-${idx}`}
                className="mp-guia-linha"
                x1={g.eixo === "x" ? g.pos : g.de}
                y1={g.eixo === "x" ? g.de : g.pos}
                x2={g.eixo === "x" ? g.pos : g.ate}
                y2={g.eixo === "x" ? g.ate : g.pos}
                strokeWidth={1.25 / viewport.z}
                strokeDasharray={`${5 / viewport.z} ${4 / viewport.z}`}
              />
            ))}
          </svg>
        )}
      </div>

      {/* Caixa de seleção (marquee) */}
      {marquee && (
        <div
          className="mp-marquee"
          style={{
            left: Math.min(marquee.x0, marquee.x1),
            top: Math.min(marquee.y0, marquee.y1),
            width: Math.abs(marquee.x1 - marquee.x0),
            height: Math.abs(marquee.y1 - marquee.y0),
          }}
        />
      )}

      {/* Dica quando o mapa está vazio */}
      {mapa.nodes.length === 0 && (
        <div className="mp-dica-vazio">
          <strong>Mapa vazio</strong>
          Duplo clique em qualquer ponto para criar um cartão, use a barra abaixo ou arraste arquivos para cá.
        </div>
      )}

      {/* Barra flutuante compacta — cartão único selecionado */}
      {noSelecionadoUnico && (
        <BarraFlutuante
          x={(noSelecionadoUnico.x + noSelecionadoUnico.width / 2) * viewport.z + viewport.tx}
          topo={noSelecionadoUnico.y * viewport.z + viewport.ty - (noSelecionadoUnico.type === "group" ? 26 : 10)}
          fundo={(noSelecionadoUnico.y + noSelecionadoUnico.height) * viewport.z + viewport.ty}
          larguraQuadro={tam.w}
          alturaQuadro={tam.h}
        >
          <button
            type="button"
            className="mp-flut-btn"
            title="Cor do cartão"
            onClick={popCorNo.abrir}
          >
            <IndicadorCor cor={noSelecionadoUnico.color} />
            <ChevronDown size={11} />
          </button>

          {noSelecionadoUnico.type === "shape" && (
            <>
              <button
                type="button"
                className="mp-flut-btn"
                title="Tipo de forma"
                onClick={popFormaNo.abrir}
              >
                <Shapes size={13} />
                <ChevronDown size={11} />
              </button>
              {(noSelecionadoUnico.shape ?? "rounded") !== "plain" && (
                <button
                  type="button"
                  className="mp-flut-btn"
                  title="Preenchimento da forma"
                  onClick={popFundoNo.abrir}
                >
                  <span>{(noSelecionadoUnico.fill ?? "soft") === "solid" ? "Sólido" : (noSelecionadoUnico.fill ?? "soft") === "none" ? "Contorno" : "Suave"}</span>
                  <ChevronDown size={11} />
                </button>
              )}
            </>
          )}

          <span className="mp-sep" />

          <button
            type="button"
            className="mp-flut-btn"
            title="Editar (F2)"
            onClick={() => aoIniciarEdicaoNo(noSelecionadoUnico.id)}
          >
            <Pencil size={13} />
            <span>Editar</span>
          </button>

          {(noSelecionadoUnico.type === "text" || noSelecionadoUnico.type === "file" || noSelecionadoUnico.type === "doc" || noSelecionadoUnico.type === "link") && (
            <button
              type="button"
              className="mp-flut-btn"
              title="Abrir em modo foco"
              onClick={() => aoAbrirFoco(noSelecionadoUnico.id, false)}
            >
              <Eye size={13} />
              <span>Foco</span>
            </button>
          )}

          {(noSelecionadoUnico.type === "file" || noSelecionadoUnico.type === "doc" || noSelecionadoUnico.type === "link") && (
            <button
              type="button"
              className="mp-flut-btn"
              title="Abrir ao lado (Ctrl+clique)"
              onClick={() => aoAbrirNo(noSelecionadoUnico)}
            >
              <ExternalLink size={13} />
              <span>Abrir</span>
            </button>
          )}

          <button
            type="button"
            className="mp-flut-btn"
            title="Mais ações"
            onClick={popMaisNo.abrir}
          >
            <MoreHorizontal size={14} />
          </button>
        </BarraFlutuante>
      )}

      {/* Popovers da barra do cartão único */}
      {noSelecionadoUnico && popCorNo.ancora && (
        <Popover ancora={popCorNo.ancora} aoFechar={popCorNo.fechar}>
          <PaletaCoresPopover
            corAtual={noSelecionadoUnico.color}
            aoIniciarHex={aoIniciarEdicaoContinua}
            aoEscolher={(cor, imediato) => {
              aoMudarNo(noSelecionadoUnico.id, { color: cor }, imediato);
              if (imediato) popCorNo.fechar();
            }}
          />
        </Popover>
      )}

      {noSelecionadoUnico?.type === "shape" && popFormaNo.ancora && (
        <Popover ancora={popFormaNo.ancora} aoFechar={popFormaNo.fechar} largura={160} classe="mp-menu-lista">
          {FORMAS_OPCOES.map((f) => (
            <button
              key={f.id}
              type="button"
              className={`mp-menu-item${(noSelecionadoUnico.shape ?? "rounded") === f.id ? " ativo" : ""}`}
              onClick={() => {
                aoMudarNo(noSelecionadoUnico.id, { shape: f.id }, true);
                popFormaNo.fechar();
              }}
            >
              {f.icone}
              <span>{f.rotulo}</span>
            </button>
          ))}
        </Popover>
      )}

      {noSelecionadoUnico?.type === "shape" && popFundoNo.ancora && (
        <Popover ancora={popFundoNo.ancora} aoFechar={popFundoNo.fechar} largura={140} classe="mp-menu-lista">
          {(
            [
              { id: "soft" as FormaPreenchimento, rotulo: "Suave" },
              { id: "solid" as FormaPreenchimento, rotulo: "Sólido" },
              { id: "none" as FormaPreenchimento, rotulo: "Contorno" },
            ]
          ).map((op) => (
            <button
              key={op.id}
              type="button"
              className={`mp-menu-item${(noSelecionadoUnico.fill ?? "soft") === op.id ? " ativo" : ""}`}
              onClick={() => {
                aoMudarNo(noSelecionadoUnico.id, { fill: op.id }, true);
                popFundoNo.fechar();
              }}
            >
              <span>{op.rotulo}</span>
            </button>
          ))}
        </Popover>
      )}

      {noSelecionadoUnico && popMaisNo.ancora && (
        <Popover ancora={popMaisNo.ancora} aoFechar={popMaisNo.fechar} largura={180} classe="mp-menu-lista">
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMaisNo.fechar(); aoDuplicarNo(noSelecionadoUnico.id); }}
          >
            <Copy size={13} /> Duplicar
          </button>
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMaisNo.fechar(); aoTrazerFrente(noSelecionadoUnico.id); }}
          >
            <ArrowUpToLine size={13} /> Trazer para frente
          </button>
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMaisNo.fechar(); aoEnviarTras(noSelecionadoUnico.id); }}
          >
            <ArrowDownToLine size={13} /> Enviar para trás
          </button>
          <div className="mp-menu-sep" />
          <button
            type="button"
            className="mp-menu-item perigo"
            onClick={() => { popMaisNo.fechar(); aoExcluirNo(noSelecionadoUnico.id); }}
          >
            <Trash2 size={13} /> Excluir
          </button>
        </Popover>
      )}

      {/* Barra flutuante compacta — multisseleção (2+ cartões) */}
      {caixaMultiSelecao && (
        <BarraFlutuante
          x={((caixaMultiSelecao.caixa.minX + caixaMultiSelecao.caixa.maxX) / 2) * viewport.z + viewport.tx}
          topo={caixaMultiSelecao.caixa.minY * viewport.z + viewport.ty - 12}
          fundo={caixaMultiSelecao.caixa.maxY * viewport.z + viewport.ty}
          larguraQuadro={tam.w}
          alturaQuadro={tam.h}
        >
          <button
            type="button"
            className="mp-flut-btn"
            title={`Cor dos ${caixaMultiSelecao.total} itens`}
            onClick={popCorMulti.abrir}
          >
            <IndicadorCor cor={caixaMultiSelecao.corComum} />
            <ChevronDown size={11} />
          </button>
          <span className="mp-sep" />
          <button
            type="button"
            className="mp-flut-btn"
            title="Agrupar seleção (Ctrl+G)"
            onClick={aoAgruparSelecao}
          >
            <Group size={13} />
            <span>Agrupar</span>
          </button>
          <button
            type="button"
            className="mp-flut-btn"
            title="Alinhar cartões selecionados"
            onClick={popAlinharMulti.abrir}
          >
            <AlignStartVertical size={13} />
            <span>Alinhar</span>
            <ChevronDown size={11} />
          </button>
          <span className="mp-sep" />
          <button
            type="button"
            className="mp-flut-btn perigo"
            title="Excluir selecionados (Delete)"
            onClick={aoExcluirSelecao}
          >
            <Trash2 size={13} />
          </button>
        </BarraFlutuante>
      )}

      {caixaMultiSelecao && popCorMulti.ancora && (
        <Popover ancora={popCorMulti.ancora} aoFechar={popCorMulti.fechar}>
          <PaletaCoresPopover
            corAtual={caixaMultiSelecao.corComum}
            aoIniciarHex={aoIniciarEdicaoContinua}
            aoEscolher={(cor, imediato) => {
              aoMudarCorNos(selecaoNos, cor, imediato);
              if (imediato) popCorMulti.fechar();
            }}
          />
        </Popover>
      )}

      {caixaMultiSelecao && popAlinharMulti.ancora && (
        <Popover ancora={popAlinharMulti.ancora} aoFechar={popAlinharMulti.fechar} largura={176} classe="mp-menu-lista">
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popAlinharMulti.fechar(); aoAlinharSelecao("esquerda"); }}
          >
            <AlignStartVertical size={13} /> Alinhar à esquerda
          </button>
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popAlinharMulti.fechar(); aoAlinharSelecao("centro"); }}
          >
            <AlignCenterHorizontal size={13} /> Alinhar ao centro
          </button>
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popAlinharMulti.fechar(); aoAlinharSelecao("topo"); }}
          >
            <AlignStartHorizontal size={13} /> Alinhar ao topo
          </button>
        </Popover>
      )}

      {/* Barra flutuante compacta — seta selecionada */}
      {setaSelecionadaUnica && (
        <BarraFlutuante
          x={setaSelecionadaUnica.geo.mx * viewport.z + viewport.tx}
          topo={setaSelecionadaUnica.geo.my * viewport.z + viewport.ty - 14}
          fundo={setaSelecionadaUnica.geo.my * viewport.z + viewport.ty + 14}
          larguraQuadro={tam.w}
          alturaQuadro={tam.h}
        >
          <button
            type="button"
            className="mp-flut-btn"
            title="Editar rótulo da seta (duplo clique)"
            onClick={() => aoIniciarEdicaoSeta(setaSelecionadaUnica.seta.id)}
          >
            <Tag size={13} />
            <span>Rótulo</span>
          </button>

          <button
            type="button"
            className="mp-flut-btn"
            title="Pontas e direção da seta"
            onClick={popDirSeta.abrir}
          >
            <ArrowLeftRight size={13} />
            <span>Direção</span>
            <ChevronDown size={11} />
          </button>

          <button
            type="button"
            className="mp-flut-btn"
            title="Estilo, espessura e curva"
            onClick={popTracoSeta.abrir}
          >
            <Spline size={13} />
            <span>Traço</span>
            <ChevronDown size={11} />
          </button>

          <button
            type="button"
            className="mp-flut-btn"
            title="Cor da seta"
            onClick={popCorSeta.abrir}
          >
            <IndicadorCor cor={setaSelecionadaUnica.seta.color} />
            <ChevronDown size={11} />
          </button>

          <span className="mp-sep" />

          <button
            type="button"
            className="mp-flut-btn perigo"
            title="Excluir seta (Delete)"
            onClick={() => aoExcluirSeta(setaSelecionadaUnica.seta.id)}
          >
            <Trash2 size={13} />
          </button>
        </BarraFlutuante>
      )}

      {/* Popovers da barra da seta */}
      {setaSelecionadaUnica && popDirSeta.ancora && (
        <Popover ancora={popDirSeta.ancora} aoFechar={popDirSeta.fechar} largura={176} classe="mp-menu-lista">
          <button
            type="button"
            className={`mp-menu-item${setaSelecionadaUnica.seta.fromEnd === "arrow" ? " ativo" : ""}`}
            onClick={() =>
              aoMudarSeta(
                setaSelecionadaUnica.seta.id,
                { fromEnd: setaSelecionadaUnica.seta.fromEnd === "arrow" ? "none" : "arrow" },
                true,
              )
            }
          >
            <MoveRight size={13} style={{ transform: "rotate(180deg)" }} /> Ponta no início
          </button>
          <button
            type="button"
            className={`mp-menu-item${(setaSelecionadaUnica.seta.toEnd ?? "arrow") === "arrow" ? " ativo" : ""}`}
            onClick={() =>
              aoMudarSeta(
                setaSelecionadaUnica.seta.id,
                { toEnd: (setaSelecionadaUnica.seta.toEnd ?? "arrow") === "arrow" ? "none" : "arrow" },
                true,
              )
            }
          >
            <MoveRight size={13} /> Ponta no fim
          </button>
          <div className="mp-menu-sep" />
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => {
              aoInverterSeta(setaSelecionadaUnica.seta.id);
              popDirSeta.fechar();
            }}
          >
            <ArrowLeftRight size={13} /> Inverter direção
          </button>
        </Popover>
      )}

      {setaSelecionadaUnica && popTracoSeta.ancora && (
        <Popover ancora={popTracoSeta.ancora} aoFechar={popTracoSeta.fechar} largura={214} classe="mp-menu-lista">
          <div className="mp-menu-rotulo">Linha</div>
          <div className="mp-menu-linha">
            {(
              [
                { id: "solid" as EstiloLinha, rotulo: "Contínua" },
                { id: "dashed" as EstiloLinha, rotulo: "Tracejada" },
                { id: "dotted" as EstiloLinha, rotulo: "Pontilhada" },
              ]
            ).map((op) => (
              <button
                key={op.id}
                type="button"
                className={`mp-menu-chip${(setaSelecionadaUnica.seta.style ?? "solid") === op.id ? " ativo" : ""}`}
                onClick={() => aoMudarSeta(setaSelecionadaUnica.seta.id, { style: op.id }, true)}
              >
                {op.rotulo}
              </button>
            ))}
          </div>
          <div className="mp-menu-rotulo">Espessura</div>
          <div className="mp-menu-linha">
            {[1, 2, 3, 4].map((w) => (
              <button
                key={w}
                type="button"
                className={`mp-menu-chip${(setaSelecionadaUnica.seta.width ?? 2) === w ? " ativo" : ""}`}
                onClick={() => aoMudarSeta(setaSelecionadaUnica.seta.id, { width: w }, true)}
              >
                {w}px
              </button>
            ))}
          </div>
          <div className="mp-menu-rotulo">Formato</div>
          <div className="mp-menu-linha">
            {(
              [
                { id: "curved" as CurvaLinha, rotulo: "Curva" },
                { id: "straight" as CurvaLinha, rotulo: "Reta" },
              ]
            ).map((op) => (
              <button
                key={op.id}
                type="button"
                className={`mp-menu-chip${(setaSelecionadaUnica.seta.curve ?? "curved") === op.id ? " ativo" : ""}`}
                onClick={() => aoMudarSeta(setaSelecionadaUnica.seta.id, { curve: op.id }, true)}
              >
                {op.rotulo}
              </button>
            ))}
          </div>
        </Popover>
      )}

      {setaSelecionadaUnica && popCorSeta.ancora && (
        <Popover ancora={popCorSeta.ancora} aoFechar={popCorSeta.fechar}>
          <PaletaCoresPopover
            corAtual={setaSelecionadaUnica.seta.color}
            rotuloSemCor="Cor padrão"
            aoIniciarHex={aoIniciarEdicaoContinua}
            aoEscolher={(cor, imediato) => {
              aoMudarSeta(setaSelecionadaUnica.seta.id, { color: cor }, imediato);
              if (imediato) popCorSeta.fechar();
            }}
          />
        </Popover>
      )}

      {soltando && <div className="mp-aviso-soltar">Solte o arquivo para criar um cartão no mapa</div>}

      {/* Dock flutuante inferior de criação */}
      <div
        className={`mp-dock${dockEstreito ? " estreito" : ""}${dockAlinharEsq ? " alinhar-esq" : ""}`}
        onPointerDown={(e) => e.stopPropagation()}
        onWheel={(e) => e.stopPropagation()}
      >
        <button
          type="button"
          className="mp-dock-btn"
          title="Novo cartão de texto (T)"
          onClick={() => aoCriarNoNoPonto("text")}
        >
          <SquarePlus size={14} />
          <span className="mp-dock-rotulo">Texto</span>
        </button>

        <button
          ref={btnFormaRef}
          type="button"
          className="mp-dock-btn"
          title="Nova forma (S)"
          onClick={aoAbrirMenuForma}
        >
          <Shapes size={14} />
          <span className="mp-dock-rotulo">Forma</span>
          <ChevronDown size={11} className="mp-dock-chevron" />
        </button>

        <button
          type="button"
          className="mp-dock-btn"
          title={selecaoNos.size >= 2 ? "Agrupar seleção (G / Ctrl+G)" : "Novo grupo (G)"}
          onClick={() => (selecaoNos.size >= 2 ? aoAgruparSelecao() : aoCriarNoNoPonto("group"))}
        >
          <FolderPlus size={14} />
          <span className="mp-dock-rotulo">Grupo</span>
        </button>

        <button
          ref={btnDocRef}
          type="button"
          className="mp-dock-btn"
          title="Adicionar documento (#)"
          onClick={aoAbrirMenuDoc}
        >
          <FileText size={14} />
          <span className="mp-dock-rotulo">Documento</span>
        </button>

        <button
          type="button"
          className="mp-dock-btn"
          title="Novo cartão de link (L)"
          onClick={() => aoCriarNoNoPonto("link")}
        >
          <Globe size={14} />
          <span className="mp-dock-rotulo">Link</span>
        </button>

        <span className="mp-sep" />

        <button
          type="button"
          className={`mp-dock-btn${alinharAtivo ? " ativo" : ""}`}
          title="Alinhar à grade e vizinhos (segure Shift ao arrastar para soltar livre)"
          aria-pressed={alinharAtivo}
          onClick={() => setAlinharAtivo((v) => !v)}
        >
          <Magnet size={14} />
        </button>
      </div>

      {/* Minimapa recolhido por padrão + pílula minimalista de zoom */}
      <Minimapa
        nos={nosEfetivos}
        viewport={viewport}
        larguraTela={tam.w}
        alturaTela={tam.h}
        aberto={minimapaAberto}
        aoAlternarAberto={aoAlternarMinimapa}
        aoMudarViewport={aoMudarViewport}
        aoZoom={aoZoomCentro}
        aoResetarZoom={aoResetarZoom}
        aoEnquadrar={aoEnquadrar}
      />
    </div>
  );
}
