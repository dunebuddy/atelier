import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  Braces,
  Circle,
  Copy,
  Diamond,
  Download,
  FolderOpen,
  Link2,
  MoreHorizontal,
  RectangleHorizontal,
  Redo2,
  RefreshCw,
  Search,
  Sparkles,
  Square,
  Type,
  Undo2,
  X,
} from "lucide-react";
import { abrirNoNavegador, api, Esquema, urlDoArquivo } from "../../api";
import { confirmar, pedirTexto } from "../../dialogo";
import { copiarCaminho, copiarLink, linkDoArquivo } from "../../links";
import {
  caixaDosNos,
  caminhoRelativo,
  caminhoSeta,
  centroDoNo,
  escreverMapa,
  exportarParaCanvas,
  FormaTipo,
  gerarId,
  interpretarTextoColado,
  intersectaRetangulo,
  juntarCaminho,
  juntarMapas,
  Lado,
  ladoOposto,
  lerMapa,
  Mapa,
  NoArquivo,
  NoDoc,
  NoForma,
  NoGrupo,
  NoLink,
  NoMapa,
  nomeDoArquivo,
  NoTexto,
  pastaDoArquivo,
  Ponto,
  retanguloDoNo,
  retanguloVisivel,
  SetaMapa,
  textoPesquisavelDoNo,
  Viewport,
  viewportParaEnquadrar,
} from "../../mapa";
import { lembrarResumo, useResumos } from "../../resumos";
import { abrir, avisar, falhou } from "../../ui";
import { useAoReaparecer, useVisivel } from "../../visivel";
import { abrirCodigo } from "../Mencoes";
import { Popover, usePopover } from "../Popover";
import { EscolherItem } from "../Valor";
import { ModalFoco } from "./ModalFoco";
import { ModoAlinhamento, Quadro } from "./Quadro";
import "./mapa.css";

type MarkedModulo = typeof import("marked");

interface CopiaInterna {
  nos: NoMapa[];
  setas: SetaMapa[];
  vezes: number;
  textoJson: string;
}

interface EntradaHistorico {
  antes: Mapa;
  depois: Mapa;
}

interface ResultadoBusca {
  tipo: "no" | "seta";
  id: string;
  rotulo: string;
  subtipo: string;
}

interface AvisoAgente {
  ids: string[];
  total: number;
}

interface EstadoCameraSalva {
  tx: number;
  ty: number;
  z: number;
  minimapaAberto?: boolean;
}

const clonar = <T,>(x: T): T => JSON.parse(JSON.stringify(x));

function chaveCameraStorage(caminho: string): string {
  return `atelier:mapa:cam:${caminho.replace(/\\/g, "/")}`;
}

function lerCameraSalva(caminho: string): EstadoCameraSalva | null {
  try {
    const bruto = localStorage.getItem(chaveCameraStorage(caminho));
    if (!bruto) return null;
    const obj = JSON.parse(bruto) as Partial<EstadoCameraSalva> | null;
    if (!obj || typeof obj !== "object") return null;
    const tx = Number(obj.tx);
    const ty = Number(obj.ty);
    const z = Number(obj.z);
    if (!Number.isFinite(tx) || !Number.isFinite(ty) || !Number.isFinite(z) || z < 0.15 || z > 2.5) {
      return null;
    }
    return {
      tx,
      ty,
      z,
      minimapaAberto: typeof obj.minimapaAberto === "boolean" ? obj.minimapaAberto : false,
    };
  } catch {
    return null;
  }
}

export function MapaTela({
  caminho,
  raiz,
  aoVoltar,
  aoVerTexto,
}: {
  caminho: string;
  raiz: string;
  aoVoltar: () => void;
  aoVerTexto: () => void;
}) {
  const cameraInicial = useMemo(() => lerCameraSalva(caminho), [caminho]);

  const [mapa, setMapa] = useState<Mapa | null>(null);
  const [avisos, setAvisos] = useState<string[]>([]);
  const [erro, setErro] = useState<string | null>(null);
  const [erroGravacao, setErroGravacao] = useState(false);
  const [salvoEm, setSalvoEm] = useState<string | null>(null);
  const [salvando, setSalvando] = useState(false);
  const [esquema, setEsquema] = useState<Esquema | null>(null);
  const [md, setMd] = useState<MarkedModulo | null>(null);

  const [viewport, setViewport] = useState<Viewport>(() =>
    cameraInicial ? { tx: cameraInicial.tx, ty: cameraInicial.ty, z: cameraInicial.z } : { tx: 40, ty: 40, z: 1 },
  );
  const [minimapaAberto, setMinimapaAberto] = useState<boolean>(() => cameraInicial?.minimapaAberto ?? false);
  const [modoPan, setModoPan] = useState(false);
  const [tamQuadro, setTamQuadro] = useState<{ w: number; h: number } | null>(null);
  const [revalidarTick, setRevalidarTick] = useState(0);

  const [selecaoNos, setSelecaoNos] = useState<Set<string>>(() => new Set());
  const [selecaoSetas, setSelecaoSetas] = useState<Set<string>>(() => new Set());
  const [editandoNoId, setEditandoNoId] = useState<string | null>(null);
  const [editandoSetaId, setEditandoSetaId] = useState<string | null>(null);
  const [focoEstado, setFocoEstado] = useState<{ id: string; editar: boolean } | null>(null);
  const [destaqueIds, setDestaqueIds] = useState<Set<string>>(() => new Set());
  const [avisoAgente, setAvisoAgente] = useState<AvisoAgente | null>(null);

  const [buscaAberta, setBuscaAberta] = useState(false);
  const [buscaTexto, setBuscaTexto] = useState("");
  const [buscaIndice, setBuscaIndice] = useState(0);
  const buscaJaNavegouRef = useRef(false);
  const buscaInputRef = useRef<HTMLInputElement>(null);
  const mapaTelaRef = useRef<HTMLDivElement>(null);
  const btnFormaRef = useRef<HTMLButtonElement>(null);
  const btnDocRef = useRef<HTMLButtonElement>(null);
  const ultimoPontoMouseRef = useRef<Ponto | null>(null);

  const popDoc = usePopover();
  const popForma = usePopover();
  const popMais = usePopover();
  const visivel = useVisivel();
  const pasta = pastaDoArquivo(caminho);

  const mapaRef = useRef<Mapa | null>(null);
  const baseRef = useRef<Mapa | null>(null);
  const modRef = useRef<string | null>(null);
  const vpRef = useRef(viewport);
  vpRef.current = viewport;
  const ativosPosRef = useRef<Set<string>>(new Set());
  const editandoNoIdRef = useRef<string | null>(null);
  editandoNoIdRef.current = editandoNoId;
  const editandoSetaIdRef = useRef<string | null>(null);
  editandoSetaIdRef.current = editandoSetaId;
  const focoNoIdRef = useRef<string | null>(null);
  focoNoIdRef.current = focoEstado?.id ?? null;
  const revLocalRef = useRef(0);
  const montadoRef = useRef(true);
  const tamQuadroRef = useRef<{ w: number; h: number } | null>(null);
  const enquadrouInicialRef = useRef(!!cameraInicial);

  const obterOpcoesMerge = useCallback(() => {
    const ativosTextoIds = new Set<string>();
    if (editandoNoIdRef.current) ativosTextoIds.add(editandoNoIdRef.current);
    if (editandoSetaIdRef.current) ativosTextoIds.add(editandoSetaIdRef.current);
    return {
      ativosPosIds: new Set(ativosPosRef.current),
      ativosTextoIds,
    };
  }, []);

  const filaRef = useRef<Promise<void>>(Promise.resolve());
  const pendentesRef = useRef(0);
  const debounceRef = useRef<number | undefined>(undefined);
  const sujoRef = useRef(false);

  const pilhaDesfazer = useRef<EntradaHistorico[]>([]);
  const pilhaRefazer = useRef<EntradaHistorico[]>([]);
  const [, setHistTick] = useState(0);
  const fotoEdicaoFeitaRef = useRef(false);

  const copiaRef = useRef<CopiaInterna | null>(null);
  const [temCopia, setTemCopia] = useState(false);

  const timerDestaqueRef = useRef<number | undefined>(undefined);
  const timerAvisoAgenteRef = useRef<number | undefined>(undefined);
  const timerCameraRef = useRef<number | undefined>(undefined);

  useEffect(() => { import("marked").then(setMd).catch(falhou); }, []);
  useEffect(() => { api.esquema().then(setEsquema).catch(() => {}); }, []);

  // Revalida arquivos/imagens quando a janela do app recupera foco
  useEffect(() => {
    const aoFoco = () => setRevalidarTick((n) => n + 1);
    window.addEventListener("focus", aoFoco);
    return () => window.removeEventListener("focus", aoFoco);
  }, []);

  // Memoriza câmera (zoom/pan) e estado do minimapa por mapa (debounce 400ms)
  useEffect(() => {
    if (!mapa) return;
    window.clearTimeout(timerCameraRef.current);
    timerCameraRef.current = window.setTimeout(() => {
      try {
        const dados: EstadoCameraSalva = {
          tx: Math.round(viewport.tx * 100) / 100,
          ty: Math.round(viewport.ty * 100) / 100,
          z: Math.round(viewport.z * 1000) / 1000,
          minimapaAberto,
        };
        localStorage.setItem(chaveCameraStorage(caminho), JSON.stringify(dados));
      } catch {
        /* localStorage indisponível */
      }
    }, 400);
    return () => window.clearTimeout(timerCameraRef.current);
  }, [caminho, mapa, viewport, minimapaAberto]);

  // Resumos de todos os nós doc (para busca e exportação .canvas)
  const todosCodigosDoc = useMemo(() => {
    if (!mapa) return [];
    const cods: string[] = [];
    for (const n of mapa.nodes) if (n.type === "doc" && n.doc) cods.push(n.doc.toLowerCase());
    return [...new Set(cods)];
  }, [mapa]);
  const resumosTodos = useResumos(todosCodigosDoc);
  const titulosDoc = useMemo(() => {
    const out: Record<string, string> = {};
    for (const [cod, r] of resumosTodos) if (r?.titulo) out[cod] = r.titulo;
    return out;
  }, [resumosTodos]);

  const destacarTemporariamente = useCallback((ids: string[]) => {
    if (!ids.length) return;
    setDestaqueIds(new Set(ids));
    window.clearTimeout(timerDestaqueRef.current);
    timerDestaqueRef.current = window.setTimeout(() => setDestaqueIds(new Set()), 2200);
  }, []);

  // Verifica se algum item alterado pelo agente está fora da câmera atual
  const notificarAlteracaoExterna = useCallback((novosIds: string[], mapaAtualizado: Mapa) => {
    if (!novosIds.length) return;
    destacarTemporariamente(novosIds);

    const tam = tamQuadroRef.current;
    if (!tam || tam.w <= 0 || tam.h <= 0) return;

    const idsNos = new Set<string>();
    const mapNos = new Map(mapaAtualizado.nodes.map((n) => [n.id, n]));
    const mapSetas = new Map(mapaAtualizado.edges.map((e) => [e.id, e]));

    for (const id of novosIds) {
      if (mapNos.has(id)) idsNos.add(id);
      else {
        const s = mapSetas.get(id);
        if (s) {
          if (mapNos.has(s.fromNode)) idsNos.add(s.fromNode);
          if (mapNos.has(s.toNode)) idsNos.add(s.toNode);
        }
      }
    }

    if (idsNos.size === 0) return;
    const vis = retanguloVisivel(vpRef.current, tam.w, tam.h, -24);
    let temFora = false;
    for (const id of idsNos) {
      const no = mapNos.get(id);
      if (no && !intersectaRetangulo(retanguloDoNo(no), vis)) {
        temFora = true;
        break;
      }
    }

    if (temFora && montadoRef.current) {
      setAvisoAgente({ ids: [...idsNos], total: novosIds.length });
      window.clearTimeout(timerAvisoAgenteRef.current);
      timerAvisoAgenteRef.current = window.setTimeout(() => setAvisoAgente(null), 8000);
    }
  }, [destacarTemporariamente]);

  useEffect(() => () => {
    window.clearTimeout(timerDestaqueRef.current);
    window.clearTimeout(timerAvisoAgenteRef.current);
    window.clearTimeout(timerCameraRef.current);
  }, []);

  const lerDoDisco = useCallback(async () => {
    const info = await api.infoArquivo(caminho);
    const texto = await fetch(urlDoArquivo(caminho), { cache: "no-store" }).then((r) => {
      if (!r.ok) throw new Error(`Não consegui ler ${nomeDoArquivo(caminho)}.`);
      return r.text();
    });
    return { ...lerMapa(texto), modificado: info.modificado };
  }, [caminho]);

  const carregar = useCallback(async () => {
    try {
      const lido = await lerDoDisco();
      if (pendentesRef.current > 0 || sujoRef.current) return;
      modRef.current = lido.modificado;
      baseRef.current = clonar(lido.mapa);
      mapaRef.current = lido.mapa;
      setMapa(lido.mapa);
      setAvisos(lido.avisos);
      setErro(null);
      setErroGravacao(false);
      setRevalidarTick((n) => n + 1);
    } catch (e) {
      setErro(e instanceof Error ? e.message : String(e));
    }
  }, [lerDoDisco]);

  useEffect(() => {
    enquadrouInicialRef.current = !!cameraInicial;
    carregar();
  }, [carregar, cameraInicial]);

  // Aguarda a primeira medição real do ResizeObserver antes de executar o enquadramento inicial
  useEffect(() => {
    if (!mapa || !tamQuadro || tamQuadro.w <= 0 || tamQuadro.h <= 0 || enquadrouInicialRef.current) return;
    enquadrouInicialRef.current = true;
    if (mapa.nodes.length > 0) {
      setViewport(viewportParaEnquadrar(mapa.nodes, tamQuadro.w, tamQuadro.h));
    }
  }, [mapa, tamQuadro]);

  // Gravação em fila sequencial com 3-way merge automático se o agente gravou no meio
  const gravarAgora = useCallback(() => {
    if (!mapaRef.current) return;
    pendentesRef.current++;
    if (montadoRef.current) {
      setSalvando(true);
      setErroGravacao(false);
    }
    filaRef.current = filaRef.current
      .then(async () => {
        const atual = mapaRef.current;
        if (!atual) return;
        const revAntes = revLocalRef.current;
        const snapshot = clonar(atual);
        try {
          try {
            const r = await api.salvarArquivo(caminho, escreverMapa(snapshot), modRef.current);
            modRef.current = r.modificado;
            baseRef.current = clonar(snapshot);
          } catch (e) {
            if (!String(e).includes("mudou")) throw e;
            const fresco = await lerDoDisco();
            const base = baseRef.current ?? fresco.mapa;
            const localMaisRecente = mapaRef.current ?? snapshot;
            const revAntesSalvar = revLocalRef.current;
            const { mapa: mesclado, destaqueIds: novos } = juntarMapas(
              base,
              localMaisRecente,
              fresco.mapa,
              obterOpcoesMerge(),
            );
            const r = await api.salvarArquivo(caminho, escreverMapa(mesclado), fresco.modificado);
            modRef.current = r.modificado;
            baseRef.current = clonar(mesclado);
            if (revLocalRef.current !== revAntesSalvar && mapaRef.current) {
              const re = juntarMapas(base, mapaRef.current, mesclado, obterOpcoesMerge());
              mapaRef.current = re.mapa;
              if (montadoRef.current) {
                setMapa(re.mapa);
                notificarAlteracaoExterna([...new Set([...novos, ...re.destaqueIds])], re.mapa);
              }
              sujoRef.current = true;
            } else {
              mapaRef.current = mesclado;
              if (montadoRef.current) {
                setMapa(mesclado);
                notificarAlteracaoExterna(novos, mesclado);
              }
            }
          }
          if (montadoRef.current) {
            setErroGravacao(false);
            setSalvoEm(new Date().toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit", second: "2-digit" }));
          }
          if (revLocalRef.current !== revAntes && pendentesRef.current <= 1 && !sujoRef.current) {
            sujoRef.current = true;
          }
        } catch (e) {
          if (montadoRef.current) {
            setErroGravacao(true);
            falhou(e);
          }
        }
      })
      .finally(() => {
        pendentesRef.current--;
        if (pendentesRef.current === 0) {
          if (montadoRef.current) setSalvando(false);
          if (sujoRef.current && debounceRef.current === undefined) {
            sujoRef.current = false;
            gravarAgora();
          }
        }
      });
  }, [caminho, lerDoDisco, notificarAlteracaoExterna, obterOpcoesMerge]);

  const agendarGravacao = useCallback(
    (imediato = false) => {
      sujoRef.current = true;
      if (debounceRef.current !== undefined) {
        window.clearTimeout(debounceRef.current);
        debounceRef.current = undefined;
      }
      if (imediato) {
        sujoRef.current = false;
        gravarAgora();
      } else {
        debounceRef.current = window.setTimeout(() => {
          debounceRef.current = undefined;
          sujoRef.current = false;
          gravarAgora();
        }, 250);
      }
    },
    [gravarAgora],
  );

  // Flush ao desmontar pela própria fila
  useEffect(() => {
    montadoRef.current = true;
    return () => {
      montadoRef.current = false;
      if (debounceRef.current !== undefined) {
        window.clearTimeout(debounceRef.current);
        debounceRef.current = undefined;
      }
      if (sujoRef.current && mapaRef.current) {
        sujoRef.current = false;
        gravarAgora();
      }
    };
  }, [gravarAgora]);

  // Atualização ao vivo (colaboração com o agente via MCP): polling a cada 1.5s enquanto visível
  const verificarExterno = useCallback(async () => {
    if (pendentesRef.current > 0 || sujoRef.current || !mapaRef.current) return;
    try {
      const modAntes = modRef.current;
      const revAntes = revLocalRef.current;
      const info = await api.infoArquivo(caminho);
      if (pendentesRef.current > 0 || modRef.current !== modAntes) return;
      if (info.modificado === modRef.current) return;
      const texto = await fetch(urlDoArquivo(caminho), { cache: "no-store" }).then((r) => (r.ok ? r.text() : null));
      if (texto == null || !mapaRef.current || pendentesRef.current > 0 || modRef.current !== modAntes) return;
      const { mapa: externo, avisos: av } = lerMapa(texto);
      const base = baseRef.current ?? mapaRef.current;
      const { mapa: mesclado, destaqueIds: novos, mudou } = juntarMapas(base, mapaRef.current, externo, obterOpcoesMerge());
      modRef.current = info.modificado;
      baseRef.current = clonar(externo);
      if (mudou) {
        mapaRef.current = mesclado;
        if (montadoRef.current) {
          setMapa(mesclado);
          setAvisos(av);
          setRevalidarTick((n) => n + 1);
          notificarAlteracaoExterna(novos, mesclado);
        }
      }
      if (revLocalRef.current !== revAntes && !sujoRef.current && pendentesRef.current === 0) {
        agendarGravacao(false);
      }
    } catch {
      /* arquivo temporariamente indisponível */
    }
  }, [caminho, notificarAlteracaoExterna, obterOpcoesMerge, agendarGravacao]);

  useEffect(() => {
    if (!visivel) return;
    const t = window.setInterval(verificarExterno, 1500);
    return () => window.clearInterval(t);
  }, [visivel, verificarExterno]);

  useAoReaparecer(visivel, () => {
    setRevalidarTick((n) => n + 1);
    void verificarExterno();
  });

  // Histórico Undo/Redo com 3-way merge para preservar trabalho do agente via MCP
  const aplicarMudanca = useCallback(
    (mutar: (m: Mapa) => void, opcoes: { registrar?: boolean; imediato?: boolean } = {}) => {
      const atual = mapaRef.current;
      if (!atual) return;
      const antes = clonar(atual);
      const novo = clonar(atual);
      mutar(novo);

      if (opcoes.registrar !== false) {
        pilhaDesfazer.current.push({ antes, depois: clonar(novo) });
        if (pilhaDesfazer.current.length > 100) pilhaDesfazer.current.shift();
        pilhaRefazer.current = [];
        setHistTick((n) => n + 1);
      } else if (pilhaDesfazer.current.length > 0) {
        // Atualiza o estado final da última entrada para edições contínuas (digitação / cor)
        pilhaDesfazer.current[pilhaDesfazer.current.length - 1].depois = clonar(novo);
      }

      revLocalRef.current++;
      mapaRef.current = novo;
      setMapa(novo);
      agendarGravacao(opcoes.imediato);
    },
    [agendarGravacao],
  );

  const desfazer = useCallback(() => {
    const entrada = pilhaDesfazer.current.pop();
    if (!entrada || !mapaRef.current) {
      avisar("Nada para desfazer");
      return;
    }
    // Mescla o delta (depois -> antes) sobre o estado atual, preservando nós/setas criados pelo agente via MCP!
    const { mapa: restaurado } = juntarMapas(entrada.depois, entrada.antes, mapaRef.current);
    pilhaRefazer.current.push(entrada);
    if (pilhaRefazer.current.length > 100) pilhaRefazer.current.shift();
    setHistTick((n) => n + 1);
    revLocalRef.current++;
    mapaRef.current = restaurado;
    setMapa(restaurado);
    agendarGravacao(false);
  }, [agendarGravacao]);

  const refazer = useCallback(() => {
    const entrada = pilhaRefazer.current.pop();
    if (!entrada || !mapaRef.current) {
      avisar("Nada para refazer");
      return;
    }
    const { mapa: reaplicado } = juntarMapas(entrada.antes, entrada.depois, mapaRef.current);
    pilhaDesfazer.current.push(entrada);
    if (pilhaDesfazer.current.length > 100) pilhaDesfazer.current.shift();
    setHistTick((n) => n + 1);
    revLocalRef.current++;
    mapaRef.current = reaplicado;
    setMapa(reaplicado);
    agendarGravacao(false);
  }, [agendarGravacao]);

  const centroVisivel = useCallback((): Ponto => {
    const tam = tamQuadroRef.current ?? { w: 960, h: 640 };
    const vp = vpRef.current;
    return {
      x: Math.round((tam.w / 2 - vp.tx) / vp.z),
      y: Math.round((tam.h / 2 - vp.ty) / vp.z),
    };
  }, []);

  const centralizarEm = useCallback((p: Ponto) => {
    const tam = tamQuadroRef.current ?? { w: 960, h: 640 };
    setViewport((vp) => ({
      ...vp,
      tx: tam.w / 2 - p.x * vp.z,
      ty: tam.h / 2 - p.y * vp.z,
    }));
  }, []);

  const enquadrar = useCallback(() => {
    if (!mapaRef.current) return;
    const tam = tamQuadroRef.current ?? { w: 960, h: 640 };
    setViewport(viewportParaEnquadrar(mapaRef.current.nodes, tam.w, tam.h));
  }, []);

  const verAtualizacoesAgente = useCallback(() => {
    if (!avisoAgente || !mapaRef.current) return;
    const tam = tamQuadroRef.current ?? { w: 960, h: 640 };
    const ids = new Set(avisoAgente.ids);
    const alvos = mapaRef.current.nodes.filter((n) => ids.has(n.id));
    if (alvos.length > 0) {
      setViewport(viewportParaEnquadrar(alvos, tam.w, tam.h));
      destacarTemporariamente(avisoAgente.ids);
    }
    setAvisoAgente(null);
    window.clearTimeout(timerAvisoAgenteRef.current);
  }, [avisoAgente, destacarTemporariamente]);

  // Criação de nós
  const criarNoForma = useCallback(
    (forma: FormaTipo = "rounded", centro?: Ponto) => {
      const pt = centro ?? centroVisivel();
      const largura = forma === "plain" ? 200 : forma === "diamond" ? 160 : 180;
      const altura = forma === "plain" ? 56 : forma === "diamond" ? 120 : forma === "ellipse" ? 110 : 100;
      const id = gerarId("n");
      const novo: NoForma = {
        id,
        type: "shape",
        shape: forma,
        fill: forma === "plain" ? "none" : "soft",
        text: "",
        x: Math.round(pt.x - largura / 2),
        y: Math.round(pt.y - altura / 2),
        width: largura,
        height: altura,
      };
      aplicarMudanca((m) => { m.nodes.push(novo); });
      setSelecaoNos(new Set([id]));
      setSelecaoSetas(new Set());
      setEditandoNoId(id);
      fotoEdicaoFeitaRef.current = true;
    },
    [centroVisivel, aplicarMudanca],
  );

  const criarNo = useCallback(
    async (tipo: "text" | "group" | "link" | "shape", centro?: Ponto) => {
      if (tipo === "shape") {
        criarNoForma("rounded", centro);
        return;
      }
      const pt = centro ?? centroVisivel();
      if (tipo === "link") {
        const url = await pedirTexto("Endereço do site ou link (URL):", "https://", {
          titulo: "Novo cartão de link",
          confirmar: "Adicionar",
        });
        if (!url?.trim()) return;
        const limpa = /^https?:\/\/|^ftp:\/\/|^mailto:/i.test(url.trim()) ? url.trim() : `https://${url.trim()}`;
        const id = gerarId("n");
        const novo: NoLink = {
          id,
          type: "link",
          x: Math.round(pt.x - 150),
          y: Math.round(pt.y - 65),
          width: 300,
          height: 130,
          url: limpa,
        };
        aplicarMudanca((m) => { m.nodes.push(novo); });
        setSelecaoNos(new Set([id]));
        setSelecaoSetas(new Set());
        return;
      }

      if (tipo === "group") {
        const id = gerarId("n");
        const novo: NoGrupo = {
          id,
          type: "group",
          x: Math.round(pt.x - 240),
          y: Math.round(pt.y - 160),
          width: 480,
          height: 320,
          label: "Grupo",
        };
        aplicarMudanca((m) => { m.nodes.unshift(novo); });
        setSelecaoNos(new Set([id]));
        setSelecaoSetas(new Set());
        setEditandoNoId(id);
        fotoEdicaoFeitaRef.current = true;
        return;
      }

      const id = gerarId("n");
      const novo: NoTexto = {
        id,
        type: "text",
        x: Math.round(pt.x - 150),
        y: Math.round(pt.y - 90),
        width: 300,
        height: 180,
        text: "",
      };
      aplicarMudanca((m) => { m.nodes.push(novo); });
      setSelecaoNos(new Set([id]));
      setSelecaoSetas(new Set());
      setEditandoNoId(id);
      fotoEdicaoFeitaRef.current = true;
    },
    [centroVisivel, aplicarMudanca, criarNoForma],
  );

  const criarNoDoc = useCallback(
    (codigo: string, titulo?: string) => {
      const pt = centroVisivel();
      const id = gerarId("n");
      const novo: NoDoc = {
        id,
        type: "doc",
        x: Math.round(pt.x - 150),
        y: Math.round(pt.y - 80),
        width: 300,
        height: 160,
        doc: codigo.toLowerCase(),
        ...(titulo ? { label: titulo } : {}),
      };
      aplicarMudanca((m) => { m.nodes.push(novo); });
      setSelecaoNos(new Set([id]));
      setSelecaoSetas(new Set());
    },
    [centroVisivel, aplicarMudanca],
  );

  // Extra 1: puxar seta para o vazio cria cartão conectado e entra em edição pronto para digitar
  const aoCriarNoConectado = useCallback(
    (deId: string, deLado: Lado, cursor: Ponto) => {
      const w = 260;
      const h = 140;
      const paraLado = ladoOposto(deLado);
      let x = cursor.x - w / 2;
      let y = cursor.y - h / 2;
      if (paraLado === "left") x = cursor.x;
      else if (paraLado === "right") x = cursor.x - w;
      else if (paraLado === "top") y = cursor.y;
      else if (paraLado === "bottom") y = cursor.y - h;

      const noId = gerarId("n");
      const setaId = gerarId("e");
      const novoNo: NoTexto = {
        id: noId,
        type: "text",
        x: Math.round(x),
        y: Math.round(y),
        width: w,
        height: h,
        text: "",
      };
      const novaSeta: SetaMapa = {
        id: setaId,
        fromNode: deId,
        fromSide: deLado,
        fromEnd: "none",
        toNode: noId,
        toSide: paraLado,
        toEnd: "arrow",
        style: "solid",
        width: 2,
        curve: "curved",
      };
      aplicarMudanca((m) => {
        m.nodes.push(novoNo);
        m.edges.push(novaSeta);
      });
      setSelecaoNos(new Set([noId]));
      setSelecaoSetas(new Set());
      setEditandoNoId(noId);
      fotoEdicaoFeitaRef.current = true;
    },
    [aplicarMudanca],
  );

  // Extra 2: agrupar seleção (Ctrl+G ou botão Grupo com 2+ nós selecionados)
  const agruparSelecao = useCallback(() => {
    const atual = mapaRef.current;
    if (!atual || selecaoNos.size < 2) return;
    const selecionados = atual.nodes.filter((n) => selecaoNos.has(n.id));
    const caixa = caixaDosNos(selecionados);
    if (!caixa) return;
    const folga = 28;
    const folgaTopo = 40;
    const id = gerarId("n");
    const novoGrupo: NoGrupo = {
      id,
      type: "group",
      x: Math.round(caixa.minX - folga),
      y: Math.round(caixa.minY - folgaTopo),
      width: Math.round(caixa.maxX - caixa.minX + folga * 2),
      height: Math.round(caixa.maxY - caixa.minY + folgaTopo + folga),
      label: "Grupo",
    };
    aplicarMudanca((m) => {
      m.nodes.unshift(novoGrupo);
    });
    setSelecaoNos(new Set([id]));
    setSelecaoSetas(new Set());
    setEditandoNoId(id);
    fotoEdicaoFeitaRef.current = true;
  }, [selecaoNos, aplicarMudanca]);

  const alinharSelecao = useCallback(
    (modo: ModoAlinhamento) => {
      const atual = mapaRef.current;
      if (!atual || selecaoNos.size < 2) return;
      const selecionados = atual.nodes.filter((n) => selecaoNos.has(n.id));
      const caixa = caixaDosNos(selecionados);
      if (!caixa) return;
      const centroX = (caixa.minX + caixa.maxX) / 2;
      aplicarMudanca((m) => {
        for (const n of m.nodes) {
          if (!selecaoNos.has(n.id)) continue;
          if (modo === "esquerda") n.x = Math.round(caixa.minX);
          else if (modo === "centro") n.x = Math.round(centroX - n.width / 2);
          else if (modo === "topo") n.y = Math.round(caixa.minY);
        }
      });
    },
    [selecaoNos, aplicarMudanca],
  );

  const aoSoltarArquivosNoPonto = useCallback(
    (caminhos: string[], pt: Ponto) => {
      if (!caminhos.length) return;
      const novosIds: string[] = [];
      aplicarMudanca((m) => {
        caminhos.forEach((c, idx) => {
          const rel = caminhoRelativo(pasta, c);
          const id = gerarId("n");
          novosIds.push(id);
          const no: NoArquivo = {
            id,
            type: "file",
            x: Math.round(pt.x - 150 + idx * 28),
            y: Math.round(pt.y - 110 + idx * 28),
            width: 300,
            height: 220,
            file: rel,
          };
          m.nodes.push(no);
        });
      });
      setSelecaoNos(new Set(novosIds));
      setSelecaoSetas(new Set());
    },
    [pasta, aplicarMudanca],
  );

  const aoAbrirNo = useCallback(
    (no: NoMapa) => {
      if (no.type === "doc") {
        abrirCodigo(no.doc, (r) => abrir(r, true, true));
      } else if (no.type === "file") {
        const abs = juntarCaminho(pasta, no.file);
        const caminhoNorm = raiz.includes("\\") ? abs.replace(/\//g, "\\") : abs;
        const raizDestino = caminhoNorm.toLowerCase().startsWith(raiz.toLowerCase()) ? raiz : pastaDoArquivo(caminhoNorm);
        abrir({ v: "arquivos", raiz: raizDestino, arquivo: caminhoNorm }, true, true);
      } else if (no.type === "link") {
        if (/^https?:\/\//i.test(no.url)) abrir({ v: "site", url: no.url }, true, true);
        else abrirNoNavegador(no.url);
      }
    },
    [pasta, raiz],
  );

  const aoMoverNos = useCallback(
    (ids: Set<string>, dx: number, dy: number) => {
      aplicarMudanca((m) => {
        for (const n of m.nodes) {
          if (ids.has(n.id)) {
            n.x = Math.round(n.x + dx);
            n.y = Math.round(n.y + dy);
          }
        }
      });
    },
    [aplicarMudanca],
  );

  const aoRedimensionarNo = useCallback(
    (id: string, rect: { x: number; y: number; width: number; height: number }) => {
      aplicarMudanca((m) => {
        const no = m.nodes.find((n) => n.id === id);
        if (no) {
          no.x = Math.round(rect.x);
          no.y = Math.round(rect.y);
          no.width = Math.round(rect.width);
          no.height = Math.round(rect.height);
        }
      });
    },
    [aplicarMudanca],
  );

  const aoCriarSeta = useCallback(
    (deId: string, deLado: Lado, paraId: string, paraLado: Lado) => {
      if (deId === paraId) return;
      const id = gerarId("e");
      const nova: SetaMapa = {
        id,
        fromNode: deId,
        fromSide: deLado,
        fromEnd: "none",
        toNode: paraId,
        toSide: paraLado,
        toEnd: "arrow",
        style: "solid",
        width: 2,
        curve: "curved",
      };
      aplicarMudanca((m) => { m.edges.push(nova); });
      setSelecaoNos(new Set());
      setSelecaoSetas(new Set([id]));
    },
    [aplicarMudanca],
  );

  const aoIniciarEdicaoContinua = useCallback(() => {
    fotoEdicaoFeitaRef.current = false;
  }, []);

  const aoMudarNo = useCallback(
    (id: string, patch: Record<string, unknown>, imediato = false) => {
      const deveRegistrar = imediato || !fotoEdicaoFeitaRef.current;
      if (!imediato) fotoEdicaoFeitaRef.current = true;
      aplicarMudanca(
        (m) => {
          const no = m.nodes.find((n) => n.id === id);
          if (!no) return;
          for (const [k, v] of Object.entries(patch)) {
            if (v === undefined) delete (no as Record<string, unknown>)[k];
            else (no as Record<string, unknown>)[k] = v;
          }
        },
        { registrar: deveRegistrar, imediato: false },
      );
    },
    [aplicarMudanca],
  );

  const aoMudarCorNos = useCallback(
    (ids: Set<string>, cor: string | undefined, imediato = true) => {
      const deveRegistrar = imediato || !fotoEdicaoFeitaRef.current;
      if (!imediato) fotoEdicaoFeitaRef.current = true;
      aplicarMudanca(
        (m) => {
          for (const n of m.nodes) {
            if (!ids.has(n.id)) continue;
            if (cor === undefined) delete n.color;
            else n.color = cor;
          }
        },
        { registrar: deveRegistrar, imediato: false },
      );
    },
    [aplicarMudanca],
  );

  const aoMudarSeta = useCallback(
    (id: string, patch: Partial<SetaMapa>, imediato = true) => {
      const deveRegistrar = imediato || !fotoEdicaoFeitaRef.current;
      if (!imediato) fotoEdicaoFeitaRef.current = true;
      aplicarMudanca(
        (m) => {
          const s = m.edges.find((e) => e.id === id);
          if (!s) return;
          for (const [k, v] of Object.entries(patch)) {
            if (v === undefined) delete (s as Record<string, unknown>)[k];
            else (s as Record<string, unknown>)[k] = v;
          }
        },
        { registrar: deveRegistrar, imediato: false },
      );
    },
    [aplicarMudanca],
  );

  // Corrigido: troca fromNode ↔ toNode e fromSide ↔ toSide MANTENDO fromEnd e toEnd!
  const aoInverterSeta = useCallback(
    (id: string) => {
      aplicarMudanca((m) => {
        const s = m.edges.find((e) => e.id === id);
        if (!s) return;
        const [fNode, tNode] = [s.fromNode, s.toNode];
        const [fSide, tSide] = [s.fromSide, s.toSide];
        s.fromNode = tNode;
        s.toNode = fNode;
        if (tSide) s.fromSide = tSide; else delete s.fromSide;
        if (fSide) s.toSide = fSide; else delete s.toSide;
      });
    },
    [aplicarMudanca],
  );

  const excluirItens = useCallback(
    (nosIds: Set<string>, setasIds: Set<string>) => {
      if (nosIds.size === 0 && setasIds.size === 0) return;
      aplicarMudanca((m) => {
        m.nodes = m.nodes.filter((n) => !nosIds.has(n.id));
        m.edges = m.edges.filter((e) => !setasIds.has(e.id) && !nosIds.has(e.fromNode) && !nosIds.has(e.toNode));
      });
      setSelecaoNos((s) => new Set([...s].filter((id) => !nosIds.has(id))));
      setSelecaoSetas((s) => new Set([...s].filter((id) => !setasIds.has(id))));
      if (editandoNoId && nosIds.has(editandoNoId)) setEditandoNoId(null);
      if (editandoSetaId && setasIds.has(editandoSetaId)) setEditandoSetaId(null);
    },
    [aplicarMudanca, editandoNoId, editandoSetaId],
  );

  // Ctrl+C grava JSON Canvas limpo { nodes, edges } no clipboard
  const copiarSelecao = useCallback(() => {
    const atual = mapaRef.current;
    if (!atual || selecaoNos.size === 0) return;
    const nos = atual.nodes.filter((n) => selecaoNos.has(n.id)).map(clonar);
    const setas = atual.edges.filter((e) => selecaoNos.has(e.fromNode) && selecaoNos.has(e.toNode)).map(clonar);
    const textoJson = JSON.stringify({ nodes: nos, edges: setas }, null, 2);
    copiaRef.current = { nos, setas, vezes: 0, textoJson };
    setTemCopia(true);
    navigator.clipboard?.writeText(textoJson).catch(() => {});
    avisar(nos.length === 1 ? "Cartão copiado" : `${nos.length} cartões copiados`);
  }, [selecaoNos]);

  const colarComDeslocamento = useCallback(
    (origem: { nos: NoMapa[]; setas: SetaMapa[] }, dx: number, dy: number) => {
      if (!origem.nos.length) return;
      const mapaId = new Map<string, string>();
      const novosNos = origem.nos.map((n) => {
        const novoId = gerarId("n");
        mapaId.set(n.id, novoId);
        return { ...clonar(n), id: novoId, x: Math.round(n.x + dx), y: Math.round(n.y + dy) };
      });
      const novasSetas = origem.setas
        .filter((e) => mapaId.has(e.fromNode) && mapaId.has(e.toNode))
        .map((e) => ({
          ...clonar(e),
          id: gerarId("e"),
          fromNode: mapaId.get(e.fromNode)!,
          toNode: mapaId.get(e.toNode)!,
        }));
      aplicarMudanca((m) => {
        m.nodes.push(...novosNos);
        m.edges.push(...novasSetas);
      });
      setSelecaoNos(new Set(novosNos.map((n) => n.id)));
      setSelecaoSetas(new Set());
    },
    [aplicarMudanca],
  );

  const colarSelecao = useCallback(() => {
    const c = copiaRef.current;
    if (!c) return;
    c.vezes += 1;
    colarComDeslocamento(c, 32 * c.vezes, 32 * c.vezes);
  }, [colarComDeslocamento]);

  // Ctrl+V limpo e seguro (suporta JSON Canvas entre mapas/Obsidian, protege tela dividida e ignora imagens/arquivos)
  useEffect(() => {
    if (!visivel) return;
    const aoPaste = (e: ClipboardEvent) => {
      if (!mapaRef.current || focoNoIdRef.current) return;
      const alvo = e.target as HTMLElement | null;
      const ativo = document.activeElement as HTMLElement | null;
      const selEditavel = "input, textarea, [contenteditable='true'], .cm-editor";
      if (alvo?.closest(selEditavel) || ativo?.closest(selEditavel)) return;

      // Em tela dividida, só captura se esta janela do mapa for a ativa (ou contiver o elemento focado)
      const telaEl = mapaTelaRef.current;
      if (telaEl) {
        const minhaJanela = telaEl.closest(".janela");
        if (minhaJanela && !minhaJanela.classList.contains("ativa") && !(ativo && telaEl.contains(ativo))) {
          return;
        }
        if (ativo && ativo !== document.body && !telaEl.contains(ativo)) {
          const janelaAtiva = ativo.closest(".janela");
          if (janelaAtiva && minhaJanela && janelaAtiva !== minhaJanela) return;
        }
      }

      const textoBruto = e.clipboardData?.getData("text/plain") ?? "";
      const temArquivos = (e.clipboardData?.files?.length ?? 0) > 0;
      const temImagemSemTexto = !textoBruto.trim() && Array.from(e.clipboardData?.items ?? []).some((it) => it.type.startsWith("image/"));
      if (temArquivos || temImagemSemTexto) {
        // Não cola cartões antigos por engano quando o clipboard tem arquivo ou imagem
        return;
      }

      // 1. JSON Canvas válido `{ nodes: [...], edges?: [...] }`
      const limpo = textoBruto.trim();
      if (limpo.startsWith("{")) {
        try {
          const parsed = JSON.parse(limpo) as Record<string, unknown> | null;
          if (parsed && typeof parsed === "object" && Array.isArray(parsed.nodes) && parsed.nodes.length > 0) {
            const { mapa: colado } = lerMapa(limpo);
            if (colado.nodes.length > 0) {
              e.preventDefault();
              const copia = copiaRef.current;
              if (copia && textoBruto === copia.textoJson) {
                copia.vezes += 1;
                colarComDeslocamento({ nos: colado.nodes, setas: colado.edges }, 32 * copia.vezes, 32 * copia.vezes);
              } else {
                const caixa = caixaDosNos(colado.nodes);
                const pt = ultimoPontoMouseRef.current ?? centroVisivel();
                const cx = caixa ? (caixa.minX + caixa.maxX) / 2 : 0;
                const cy = caixa ? (caixa.minY + caixa.maxY) / 2 : 0;
                colarComDeslocamento({ nos: colado.nodes, setas: colado.edges }, pt.x - cx, pt.y - cy);
              }
              return;
            }
          }
        } catch {
          /* não é JSON Canvas, segue como texto normal */
        }
      }

      // 2. Fallback para cópia interna só quando o clipboard de texto está vazio (e sem arquivos/imagens)
      if (!limpo) {
        if (copiaRef.current) {
          e.preventDefault();
          colarSelecao();
        }
        return;
      }

      // 3. Texto / URL / #doc / caminho colado do SO
      const interpretado = interpretarTextoColado(textoBruto, pasta);
      if (!interpretado) return;

      e.preventDefault();
      const pt = ultimoPontoMouseRef.current ?? centroVisivel();
      const id = gerarId("n");
      let novo: NoMapa;

      if (interpretado.tipo === "link") {
        novo = {
          id,
          type: "link",
          x: Math.round(pt.x - 150),
          y: Math.round(pt.y - 65),
          width: 300,
          height: 130,
          url: interpretado.url,
        };
      } else if (interpretado.tipo === "doc") {
        novo = {
          id,
          type: "doc",
          x: Math.round(pt.x - 150),
          y: Math.round(pt.y - 80),
          width: 300,
          height: 160,
          doc: interpretado.codigo,
        };
      } else if (interpretado.tipo === "file") {
        novo = {
          id,
          type: "file",
          x: Math.round(pt.x - 150),
          y: Math.round(pt.y - 110),
          width: 300,
          height: 220,
          file: interpretado.caminho,
        };
      } else {
        const linhas = interpretado.texto.split("\n").length;
        const altura = Math.min(340, Math.max(160, 100 + linhas * 22));
        novo = {
          id,
          type: "text",
          x: Math.round(pt.x - 160),
          y: Math.round(pt.y - altura / 2),
          width: 320,
          height: altura,
          text: interpretado.texto,
        };
      }

      aplicarMudanca((m) => { m.nodes.push(novo); });
      setSelecaoNos(new Set([id]));
      setSelecaoSetas(new Set());
    };

    window.addEventListener("paste", aoPaste);
    return () => window.removeEventListener("paste", aoPaste);
  }, [visivel, pasta, centroVisivel, aplicarMudanca, colarSelecao, colarComDeslocamento]);

  const duplicarIds = useCallback(
    (ids: Set<string>) => {
      const atual = mapaRef.current;
      if (!atual || ids.size === 0) return;
      const nos = atual.nodes.filter((n) => ids.has(n.id));
      const setas = atual.edges.filter((e) => ids.has(e.fromNode) && ids.has(e.toNode));
      colarComDeslocamento({ nos, setas }, 32, 32);
    },
    [colarComDeslocamento],
  );

  const aoOrdenarNo = useCallback(
    (id: string, posicao: "frente" | "tras") => {
      aplicarMudanca((m) => {
        const idx = m.nodes.findIndex((n) => n.id === id);
        if (idx < 0) return;
        const [no] = m.nodes.splice(idx, 1);
        if (posicao === "frente") m.nodes.push(no);
        else m.nodes.unshift(no);
      });
    },
    [aplicarMudanca],
  );

  // Exportar .canvas seguro: confirma antes de sobrescrever se o arquivo já existir
  const exportarCanvas = useCallback(async () => {
    const atual = mapaRef.current;
    if (!atual) return;
    const destino = caminho.replace(/\.map\.json$/i, ".canvas");
    const conteudo = exportarParaCanvas(atual, titulosDoc);
    try {
      await api.criarArquivo(destino, conteudo, false);
      avisar(`Exportado para ${nomeDoArquivo(destino)}`);
    } catch (e) {
      if (String(e).toLowerCase().includes("já existe")) {
        const ok = await confirmar(
          `O arquivo "${nomeDoArquivo(destino)}" já existe nesta pasta. Deseja substituí-lo com a exportação atual?`,
          {
            titulo: "Arquivo já existe",
            confirmar: "Substituir",
            cancelar: "Cancelar",
            perigo: true,
          },
        );
        if (!ok) return;
        try {
          await api.criarArquivo(destino, conteudo, true);
          avisar(`Exportado para ${nomeDoArquivo(destino)}`);
        } catch (e2) {
          falhou(e2);
        }
        return;
      }
      falhou(e);
    }
  }, [caminho, titulosDoc]);

  // Busca dentro do mapa
  const resultadosBusca = useMemo((): ResultadoBusca[] => {
    const q = buscaTexto.trim().toLowerCase();
    if (!q || !mapa) return [];
    const lista: ResultadoBusca[] = [];
    for (const no of mapa.nodes) {
      const texto = textoPesquisavelDoNo(no, titulosDoc).toLowerCase();
      if (!texto.includes(q)) continue;
      const rotulo = no.type === "text"
        ? (no.text.split("\n").find((l) => l.trim())?.replace(/^#+\s*/, "") ?? "Nota")
        : no.type === "group"
          ? (no.label || "Grupo")
          : no.type === "file"
            ? (no.label || nomeDoArquivo(no.file))
            : no.type === "doc"
              ? (no.label || titulosDoc[no.doc.toLowerCase()] || `#${no.doc}`)
              : no.type === "shape"
                ? (no.text?.trim() || "Forma")
                : no.type === "link"
                  ? (no.label || no.url)
                  : String((no as { type: string }).type);
      lista.push({ tipo: "no", id: no.id, rotulo, subtipo: no.type });
    }
    for (const seta of mapa.edges) {
      if (seta.label && seta.label.toLowerCase().includes(q)) {
        lista.push({ tipo: "seta", id: seta.id, rotulo: seta.label, subtipo: "seta" });
      }
    }
    return lista;
  }, [buscaTexto, mapa, titulosDoc]);

  const irParaResultado = useCallback(
    (res: ResultadoBusca) => {
      const atual = mapaRef.current;
      if (!atual) return;
      if (res.tipo === "no") {
        const no = atual.nodes.find((n) => n.id === res.id);
        if (!no) return;
        centralizarEm(centroDoNo(no));
        setSelecaoNos(new Set([no.id]));
        setSelecaoSetas(new Set());
      } else {
        const seta = atual.edges.find((e) => e.id === res.id);
        if (!seta) return;
        const de = atual.nodes.find((n) => n.id === seta.fromNode);
        const para = atual.nodes.find((n) => n.id === seta.toNode);
        if (!de || !para) return;
        const geo = caminhoSeta(de, para, seta);
        centralizarEm({ x: geo.mx, y: geo.my });
        setSelecaoNos(new Set());
        setSelecaoSetas(new Set([seta.id]));
      }
    },
    [centralizarEm],
  );

  useEffect(() => {
    setBuscaIndice(0);
    buscaJaNavegouRef.current = false;
  }, [buscaTexto]);

  const buscaFocoId = buscaAberta && resultadosBusca[buscaIndice]?.tipo === "no" ? resultadosBusca[buscaIndice].id : null;

  // Callbacks estabilizados para Quadro
  const aoMudarSelecao = useCallback((nos: Set<string>, setas: Set<string>) => {
    setSelecaoNos(nos);
    setSelecaoSetas(setas);
  }, []);

  const aoIniciarEdicaoNo = useCallback((id: string) => {
    fotoEdicaoFeitaRef.current = false;
    setFocoEstado(null);
    setEditandoNoId(id);
    setSelecaoNos(new Set([id]));
    setSelecaoSetas(new Set());
  }, []);

  const aoSairEdicaoNo = useCallback(() => {
    setEditandoNoId(null);
    fotoEdicaoFeitaRef.current = false;
  }, []);

  const aoAbrirFoco = useCallback((id: string, iniciarEditando = false) => {
    fotoEdicaoFeitaRef.current = false;
    setEditandoNoId(null);
    setEditandoSetaId(null);
    setFocoEstado({ id, editar: iniciarEditando });
    setSelecaoNos(new Set([id]));
    setSelecaoSetas(new Set());
  }, []);

  const aoIniciarEdicaoSeta = useCallback((id: string) => {
    setEditandoSetaId(id);
    setSelecaoSetas(new Set([id]));
    setSelecaoNos(new Set());
  }, []);

  const aoSairEdicaoSeta = useCallback(() => setEditandoSetaId(null), []);
  const aoAtivosMudarem = useCallback((ids: Set<string>) => { ativosPosRef.current = ids; }, []);
  const aoCriarNoNoPonto = useCallback((tipo: "text" | "group" | "link" | "shape", pt?: Ponto) => { void criarNo(tipo, pt); }, [criarNo]);
  const aoDuplicarNo = useCallback((id: string) => duplicarIds(new Set([id])), [duplicarIds]);
  const aoExcluirNo = useCallback((id: string) => excluirItens(new Set([id]), new Set()), [excluirItens]);
  const aoExcluirSelecao = useCallback(() => excluirItens(selecaoNos, selecaoSetas), [excluirItens, selecaoNos, selecaoSetas]);
  const aoExcluirSeta = useCallback((id: string) => excluirItens(new Set(), new Set([id])), [excluirItens]);
  const aoAlternarMinimapa = useCallback(() => setMinimapaAberto((v) => !v), []);
  const aoTamanhoMudar = useCallback((t: { w: number; h: number }) => {
    tamQuadroRef.current = t;
    setTamQuadro((a) => (a && Math.abs(a.w - t.w) <= 1 && Math.abs(a.h - t.h) <= 1 ? a : t));
  }, []);
  const aoMoverMouseMundo = useCallback((p: Ponto | null) => { ultimoPontoMouseRef.current = p; }, []);

  // Atalhos de teclado do mapa
  const aoTecla = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const alvo = e.target as HTMLElement;
    const emCampo = !!alvo.closest("input, textarea, [contenteditable='true'], .cm-editor");
    const mod = e.ctrlKey || e.metaKey;
    const k = e.key.toLowerCase();

    if (mod && k === "f") {
      e.preventDefault();
      e.stopPropagation();
      setBuscaAberta(true);
      window.setTimeout(() => buscaInputRef.current?.focus(), 0);
      return;
    }

    if (mod && k === "s") {
      e.preventDefault();
      e.stopPropagation();
      agendarGravacao(true);
      return;
    }

    if (emCampo || focoEstado) return;

    if (e.key === "F2") {
      if (selecaoNos.size === 1 && selecaoSetas.size === 0) {
        e.preventDefault();
        e.stopPropagation();
        const [id] = selecaoNos;
        fotoEdicaoFeitaRef.current = false;
        setEditandoNoId(id);
        return;
      }
      if (selecaoSetas.size === 1 && selecaoNos.size === 0) {
        e.preventDefault();
        e.stopPropagation();
        const [id] = selecaoSetas;
        setEditandoSetaId(id);
        return;
      }
    }

    if (e.key === "Backspace" || e.key === "Delete") {
      e.preventDefault();
      e.stopPropagation();
      excluirItens(selecaoNos, selecaoSetas);
      return;
    }

    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      if (buscaAberta) { setBuscaAberta(false); setBuscaTexto(""); }
      else if (editandoNoId) setEditandoNoId(null);
      else if (editandoSetaId) setEditandoSetaId(null);
      else { setSelecaoNos(new Set()); setSelecaoSetas(new Set()); }
      return;
    }

    if (mod && k === "z" && !e.shiftKey) { e.preventDefault(); e.stopPropagation(); desfazer(); return; }
    if ((mod && k === "y") || (mod && e.shiftKey && k === "z")) { e.preventDefault(); e.stopPropagation(); refazer(); return; }
    if (mod && k === "c") { e.preventDefault(); e.stopPropagation(); copiarSelecao(); return; }
    if (mod && k === "d") { e.preventDefault(); e.stopPropagation(); duplicarIds(selecaoNos); return; }
    if (mod && k === "g") {
      if (selecaoNos.size >= 2) {
        e.preventDefault();
        e.stopPropagation();
        agruparSelecao();
      }
      return;
    }
    if (mod && k === "a") {
      e.preventDefault();
      e.stopPropagation();
      if (mapaRef.current) {
        setSelecaoNos(new Set(mapaRef.current.nodes.map((n) => n.id)));
        setSelecaoSetas(new Set());
      }
      return;
    }
    if ((mod && e.key === "0") || (!mod && !e.altKey && e.key === "1")) {
      e.preventDefault();
      e.stopPropagation();
      enquadrar();
      return;
    }

    // Atalhos de 1 tecla (sem modificadores Ctrl/Meta/Alt)
    if (!mod && !e.altKey) {
      if (k === "t") { e.preventDefault(); void criarNo("text"); return; }
      if (k === "g") {
        e.preventDefault();
        if (selecaoNos.size >= 2) agruparSelecao();
        else void criarNo("group");
        return;
      }
      if (k === "l") { e.preventDefault(); void criarNo("link"); return; }
      if (k === "s") {
        e.preventDefault();
        if (btnFormaRef.current) popForma.abrir({ currentTarget: btnFormaRef.current });
        else criarNoForma("rounded");
        return;
      }
      if (e.key === "#") {
        e.preventDefault();
        if (btnDocRef.current) popDoc.abrir({ currentTarget: btnDocRef.current });
        return;
      }
      if (k === "v") { e.preventDefault(); setModoPan(false); return; }
      if (k === "h") { e.preventDefault(); setModoPan(true); return; }
    }
  };

  if (erro) {
    return (
      <div className="ex-previa mapa-tela" tabIndex={-1} onKeyDown={(e) => { if (e.key === "Backspace") e.stopPropagation(); }}>
        <div className="mp-barra">
          <button type="button" className="mp-btn-voltar" onClick={aoVoltar} title={`Voltar para a pasta\n${caminho}`}>
            <ArrowLeft size={14} /> Pasta
          </button>
          <span style={{ flex: 1 }} />
          <button type="button" className="btn" onClick={aoVerTexto}><Braces size={14} /> Ver JSON</button>
        </div>
        <div className="vazio-grande">Não deu para abrir como mapa. {erro}</div>
      </div>
    );
  }

  if (!mapa) return <div className="vazio-grande">Abrindo mapa…</div>;

  const tituloPlaceholder = nomeDoArquivo(caminho).replace(/\.map\.json$/i, "");
  const tituloAtual = mapa.titulo ?? "";
  const focoNo = focoEstado ? mapa.nodes.find((n) => n.id === focoEstado.id) ?? null : null;
  const linkMapa = linkDoArquivo(caminho);

  return (
    <div ref={mapaTelaRef} className="ex-previa mapa-tela" tabIndex={-1} onKeyDown={aoTecla}>
      {/* Barra única limpa de 40 px no topo */}
      <div className="mp-barra">
        <button
          type="button"
          className="mp-btn-voltar"
          onClick={aoVoltar}
          title={`Voltar para a pasta\n${caminho}`}
        >
          <ArrowLeft size={14} />
          <span>Pasta</span>
        </button>

        <div className="mp-titulo-wrap" data-texto={tituloAtual || tituloPlaceholder}>
          <input
            className="mp-titulo"
            value={tituloAtual}
            placeholder={tituloPlaceholder}
            title="Clique para editar o título do mapa"
            onFocus={() => { fotoEdicaoFeitaRef.current = false; }}
            onChange={(e) => {
              const v = e.target.value;
              const reg = !fotoEdicaoFeitaRef.current;
              fotoEdicaoFeitaRef.current = true;
              aplicarMudanca((m) => {
                if (v) m.titulo = v; else delete m.titulo;
              }, { registrar: reg });
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === "Escape") {
                e.currentTarget.blur();
                mapaTelaRef.current?.focus({ preventScroll: true });
              }
            }}
          />
        </div>

        <span style={{ flex: 1 }} />

        <span
          className={`mp-status${salvando ? " gravando" : erroGravacao ? " erro" : ""}`}
          title={
            salvando
              ? "Gravando alterações…"
              : erroGravacao
                ? "Erro ao gravar alterações"
                : salvoEm
                  ? `Salvo às ${salvoEm}`
                  : "Salvo"
          }
        >
          <span className="mp-status-ponto" />
          {salvando ? "salvando…" : erroGravacao ? "erro" : null}
        </span>

        <button
          type="button"
          className="btn-icone"
          title="Desfazer (Ctrl+Z)"
          disabled={!pilhaDesfazer.current.length}
          onClick={desfazer}
        >
          <Undo2 size={14} />
        </button>
        <button
          type="button"
          className="btn-icone"
          title="Refazer (Ctrl+Y)"
          disabled={!pilhaRefazer.current.length}
          onClick={refazer}
        >
          <Redo2 size={14} />
        </button>

        <button
          type="button"
          className={`btn-icone${buscaAberta ? " ativo" : ""}`}
          title="Buscar no mapa (Ctrl+F)"
          onClick={() => {
            setBuscaAberta((v) => {
              const prox = !v;
              if (prox) window.setTimeout(() => buscaInputRef.current?.focus(), 0);
              else setBuscaTexto("");
              return prox;
            });
          }}
        >
          <Search size={14} />
        </button>

        <button
          type="button"
          className="btn-icone"
          title="Mais opções do mapa"
          onClick={popMais.abrir}
        >
          <MoreHorizontal size={15} />
        </button>
      </div>

      {/* Menu [⋯] do topo */}
      {popMais.ancora && (
        <Popover ancora={popMais.ancora} aoFechar={popMais.fechar} largura={216} classe="mp-menu-lista">
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMais.fechar(); void exportarCanvas(); }}
          >
            <Download size={14} /> Exportar .canvas
          </button>
          {linkMapa && (
            <button
              type="button"
              className="mp-menu-item"
              onClick={() => { popMais.fechar(); copiarLink(linkMapa); }}
            >
              <Link2 size={14} /> Copiar link
            </button>
          )}
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMais.fechar(); aoVerTexto(); }}
          >
            <Braces size={14} /> Ver JSON
          </button>
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMais.fechar(); void carregar(); }}
          >
            <RefreshCw size={14} /> Recarregar
          </button>
          <div className="mp-menu-sep" />
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMais.fechar(); copiarCaminho(caminho); }}
          >
            <Copy size={14} /> Copiar caminho
          </button>
          <button
            type="button"
            className="mp-menu-item"
            onClick={() => { popMais.fechar(); api.abrirPasta(pasta, "arquivos").catch(falhou); }}
          >
            <FolderOpen size={14} /> Abrir pasta no sistema
          </button>
        </Popover>
      )}

      {avisos.length > 0 && (
        <div className="aviso-lixeira" style={{ margin: "6px 10px 0" }}>
          {avisos.join(" · ")}
        </div>
      )}

      {/* Popover de formas (ancorado no botão Forma do dock) */}
      {popForma.ancora && (
        <Popover ancora={popForma.ancora} aoFechar={popForma.fechar} largura={174} classe="mp-menu-lista">
          {(
            [
              { id: "rect" as FormaTipo, rotulo: "Retângulo", icone: <Square size={14} /> },
              { id: "rounded" as FormaTipo, rotulo: "Arredondado", icone: <RectangleHorizontal size={14} /> },
              { id: "ellipse" as FormaTipo, rotulo: "Elipse", icone: <Circle size={14} /> },
              { id: "diamond" as FormaTipo, rotulo: "Losango", icone: <Diamond size={14} /> },
              { id: "plain" as FormaTipo, rotulo: "Texto solto", icone: <Type size={14} /> },
            ]
          ).map((item) => (
            <button
              key={item.id}
              type="button"
              className="mp-menu-item"
              onClick={() => {
                popForma.fechar();
                criarNoForma(item.id);
              }}
            >
              {item.icone}
              <span>{item.rotulo}</span>
            </button>
          ))}
        </Popover>
      )}

      {/* Popover de escolha de documento (ancorado no botão Documento do dock) */}
      {popDoc.ancora && esquema && (
        <EscolherItem
          ancora={popDoc.ancora}
          aoFechar={popDoc.fechar}
          esquema={esquema}
          selecionados={[]}
          titulo="Adicionar documento ao mapa"
          aoEscolher={(it) => {
            lembrarResumo(it);
            criarNoDoc(it.codigo, it.titulo);
            popDoc.fechar();
          }}
        />
      )}

      {/* Área do quadro com overlays flutuantes (busca e aviso do agente) */}
      <div style={{ position: "relative", flex: 1, minHeight: 0, display: "flex" }}>
        <Quadro
          mapa={mapa}
          pasta={pasta}
          esquema={esquema}
          md={md}
          viewport={viewport}
          modoPan={modoPan}
          minimapaAberto={minimapaAberto}
          revalidarTick={revalidarTick}
          selecaoNos={selecaoNos}
          selecaoSetas={selecaoSetas}
          editandoNoId={editandoNoId}
          editandoSetaId={editandoSetaId}
          focoAberto={!!focoNo}
          destaqueIds={destaqueIds}
          buscaFocoId={buscaFocoId}
          temCopia={temCopia}
          btnFormaRef={btnFormaRef}
          btnDocRef={btnDocRef}
          aoMudarViewport={setViewport}
          aoAlternarMinimapa={aoAlternarMinimapa}
          aoMudarSelecao={aoMudarSelecao}
          aoIniciarEdicaoNo={aoIniciarEdicaoNo}
          aoSairEdicaoNo={aoSairEdicaoNo}
          aoAbrirFoco={aoAbrirFoco}
          aoIniciarEdicaoSeta={aoIniciarEdicaoSeta}
          aoSairEdicaoSeta={aoSairEdicaoSeta}
          aoAtivosMudarem={aoAtivosMudarem}
          aoMoverNos={aoMoverNos}
          aoRedimensionarNo={aoRedimensionarNo}
          aoCriarSeta={aoCriarSeta}
          aoCriarNoConectado={aoCriarNoConectado}
          aoMudarNo={aoMudarNo}
          aoMudarCorNos={aoMudarCorNos}
          aoIniciarEdicaoContinua={aoIniciarEdicaoContinua}
          aoMudarSeta={aoMudarSeta}
          aoInverterSeta={aoInverterSeta}
          aoCriarNoNoPonto={aoCriarNoNoPonto}
          aoAbrirMenuForma={popForma.abrir}
          aoAbrirMenuDoc={popDoc.abrir}
          aoAgruparSelecao={agruparSelecao}
          aoAlinharSelecao={alinharSelecao}
          aoSoltarArquivosNoPonto={aoSoltarArquivosNoPonto}
          aoAbrirNo={aoAbrirNo}
          aoAbrirExterno={abrirNoNavegador}
          aoDuplicarNo={aoDuplicarNo}
          aoOrdenarNo={aoOrdenarNo}
          aoExcluirNo={aoExcluirNo}
          aoExcluirSelecao={aoExcluirSelecao}
          aoExcluirSeta={aoExcluirSeta}
          aoColar={colarSelecao}
          aoEnquadrar={enquadrar}
          aoTamanhoMudar={aoTamanhoMudar}
          aoMoverMouseMundo={aoMoverMouseMundo}
        />

        {/* Extra 3: Aviso clicável quando o agente atualiza fora da câmera */}
        {avisoAgente && (
          <div className="mp-aviso-agente" onPointerDown={(e) => e.stopPropagation()}>
            <button type="button" className="mp-aviso-agente-btn" onClick={verAtualizacoesAgente}>
              <Sparkles size={13} style={{ color: "var(--acento)" }} />
              <span>
                Agente atualizou {avisoAgente.total === 1 ? "1 item" : `${avisoAgente.total} itens`} ·{" "}
                <span className="mp-aviso-agente-ver">Ver</span>
              </span>
            </button>
            <button
              type="button"
              className="mp-aviso-agente-fechar"
              title="Dispensar"
              aria-label="Dispensar aviso"
              onClick={() => {
                setAvisoAgente(null);
                window.clearTimeout(timerAvisoAgenteRef.current);
              }}
            >
              <X size={12} />
            </button>
          </div>
        )}

        {/* Busca flutuante compacta no canto superior direito do quadro */}
        {buscaAberta && (
          <div
            className="mp-busca-flutuante"
            onPointerDown={(e) => e.stopPropagation()}
            onWheel={(e) => e.stopPropagation()}
          >
            <div className="mp-busca-caixa">
              <Search size={13} style={{ color: "var(--texto-3)", flexShrink: 0 }} />
              <input
                ref={buscaInputRef}
                autoFocus
                placeholder="Buscar no mapa…"
                value={buscaTexto}
                onChange={(e) => setBuscaTexto(e.target.value)}
                onKeyDown={(e) => {
                  e.stopPropagation();
                  if (e.key === "Escape") {
                    setBuscaAberta(false);
                    setBuscaTexto("");
                    mapaTelaRef.current?.focus({ preventScroll: true });
                  } else if (e.key === "Enter" && resultadosBusca.length > 0) {
                    e.preventDefault();
                    const total = resultadosBusca.length;
                    // Avança para o resultado seguinte ANTES de centralizar, garantindo sincronia contador <-> nó
                    const prox = !buscaJaNavegouRef.current && !e.shiftKey
                      ? 0
                      : e.shiftKey
                        ? (buscaIndice - 1 + total) % total
                        : (buscaIndice + 1) % total;
                    buscaJaNavegouRef.current = true;
                    setBuscaIndice(prox);
                    irParaResultado(resultadosBusca[prox]);
                  }
                }}
              />
              {buscaTexto.trim() && (
                <span className="mp-busca-conta">
                  {resultadosBusca.length ? `${Math.min(buscaIndice + 1, resultadosBusca.length)}/${resultadosBusca.length}` : "0"}
                </span>
              )}
              <button
                type="button"
                className="btn-icone"
                style={{ width: 20, height: 20 }}
                title="Fechar busca (Esc)"
                onClick={() => {
                  setBuscaAberta(false);
                  setBuscaTexto("");
                  mapaTelaRef.current?.focus({ preventScroll: true });
                }}
              >
                <X size={12} />
              </button>
            </div>

            {buscaTexto.trim() && resultadosBusca.length > 0 && (
              <div className="mp-busca-lista">
                {resultadosBusca.slice(0, 30).map((r, i) => (
                  <button
                    key={`${r.tipo}-${r.id}`}
                    type="button"
                    className={`mp-busca-item${i === buscaIndice ? " ativo" : ""}`}
                    onClick={() => {
                      buscaJaNavegouRef.current = true;
                      setBuscaIndice(i);
                      irParaResultado(r);
                    }}
                  >
                    <span className="mp-busca-tipo">{r.subtipo}</span>
                    <span className="mp-busca-texto">{r.rotulo}</span>
                  </button>
                ))}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Pop-up de Foco contido dentro de .mapa-tela (sem cobrir o resto do app) */}
      {focoNo && (
        <ModalFoco
          no={focoNo}
          pasta={pasta}
          esquema={esquema}
          md={md}
          resumo={focoNo.type === "doc" ? resumosTodos.get(focoNo.doc.toLowerCase()) ?? null : null}
          revalidarTick={revalidarTick}
          iniciarEditando={focoEstado?.editar}
          aoFechar={() => setFocoEstado(null)}
          aoAbrirAoLado={aoAbrirNo}
          aoAbrirExterno={abrirNoNavegador}
          aoMudarNo={aoMudarNo}
        />
      )}
    </div>
  );
}
