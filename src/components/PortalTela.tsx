import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  ClipboardPaste,
  ExternalLink,
  Eye,
  Keyboard,
  Monitor,
  MousePointerClick,
  Power,
  RefreshCw,
  X,
} from "lucide-react";
import { destacarEmJanela, ROTA_SOLTA } from "./JanelaSolta";
import {
  api,
  urlWsTela,
  type ComandoWsTela,
  type EventoWsTela,
  type InfoMonitorTela,
  type ModoTela,
} from "../api";
import { avisar } from "../ui";
import "./portalTela.css";

const TAG_QUADRO = 0x03;
const THROTTLE_MOUSE_MS = 33; // ~30 Hz
const MAX_COLAR_BYTES = 32 * 1024;
const MAX_DIMENSAO_TELA = 8192;
const MAX_PIXELS_TELA = 8192 * 4320;
const MAX_FILA_QUADROS = 2;
const LOTE_DECODE_TILES = 8;

function dimensoesValidas(largura: number, altura: number): boolean {
  return (
    Number.isInteger(largura) &&
    Number.isInteger(altura) &&
    largura > 0 &&
    altura > 0 &&
    largura <= MAX_DIMENSAO_TELA &&
    altura <= MAX_DIMENSAO_TELA &&
    largura * altura <= MAX_PIXELS_TELA
  );
}

interface TileDecodificado {
  x: number;
  y: number;
  w: number;
  h: number;
  dados: Uint8Array<ArrayBuffer>;
}

interface QuadroDecodificado {
  geracao: bigint;
  largura: number;
  altura: number;
  completo: boolean;
  tiles: TileDecodificado[];
}

function decodificarQuadroBinario(buf: ArrayBuffer): QuadroDecodificado | null {
  if (buf.byteLength < 18) return null;
  const view = new DataView(buf);
  if (view.getUint8(0) !== TAG_QUADRO) return null;

  const geracao = view.getBigUint64(1, false);
  const largura = view.getUint16(9, false);
  const altura = view.getUint16(11, false);
  if (!dimensoesValidas(largura, altura)) return null;
  const completo = view.getUint8(13) !== 0;
  const numTiles = view.getUint32(14, false);

  let off = 18;
  const tiles: TileDecodificado[] = [];
  for (let i = 0; i < numTiles; i++) {
    if (off + 12 > buf.byteLength) return null;
    const x = view.getUint16(off, false);
    const y = view.getUint16(off + 2, false);
    const w = view.getUint16(off + 4, false);
    const h = view.getUint16(off + 6, false);
    const len = view.getUint32(off + 8, false);
    off += 12;
    if (w === 0 || h === 0 || x + w > largura || y + h > altura) return null;
    if (off + len > buf.byteLength) return null;
    tiles.push({ x, y, w, h, dados: new Uint8Array(buf, off, len) });
    off += len;
  }
  return { geracao, largura, altura, completo, tiles };
}

function clamp01(v: number): number {
  if (!Number.isFinite(v)) return 0;
  if (v < 0) return 0;
  if (v > 1) return 1;
  return v;
}

function clampI16(v: number): number {
  const n = Math.round(v);
  if (!Number.isFinite(n)) return 0;
  if (n < -32768) return -32768;
  if (n > 32767) return 32767;
  return n;
}

/** Converte coordenadas da viewport para 0..1 dentro da área útil da imagem (respeitando letterbox/aspect-ratio). */
function normalizarNoCanvas(
  clientX: number,
  clientY: number,
  canvas: HTMLCanvasElement,
  largura: number,
  altura: number,
  permitirFora = false,
): { x: number; y: number } | null {
  if (largura <= 0 || altura <= 0) return null;
  const rect = canvas.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return null;

  const escala = Math.min(rect.width / largura, rect.height / altura);
  const imgW = largura * escala;
  const imgH = altura * escala;
  const imgX = rect.left + (rect.width - imgW) / 2;
  const imgY = rect.top + (rect.height - imgH) / 2;

  if (
    !permitirFora &&
    (clientX < imgX || clientX > imgX + imgW || clientY < imgY || clientY > imgY + imgH)
  ) {
    return null;
  }

  return {
    x: clamp01((clientX - imgX) / imgW),
    y: clamp01((clientY - imgY) / imgH),
  };
}

function modsDeEvento(e: KeyboardEvent): number {
  return (
    (e.shiftKey ? 0x01 : 0) |
    (e.ctrlKey ? 0x02 : 0) |
    (e.altKey ? 0x04 : 0) |
    (e.metaKey ? 0x08 : 0)
  );
}

function mensagemErroAbertura(err: unknown, peerNome: string): string {
  const bruto = err instanceof Error ? err.message : String(err);
  if (bruto.includes("tela_desabilitada") || bruto.includes("config_tela_invalida")) {
    return `Tela remota desligada em ${peerNome}. Ative em Configurações → Warp → Tela remota naquele computador.`;
  }
  if (bruto.includes("controle_remoto_bloqueado")) {
    return `O interruptor de emergência ("Bloquear controle remoto") está ligado em ${peerNome}.`;
  }
  if (bruto.includes("backend_tela_indisponivel")) {
    return `Captura de tela indisponível em ${peerNome} (${bruto.replace(/^.*backend_tela_indisponivel:\s*/i, "")}).`;
  }
  if (bruto.includes("dispositivo_revogado")) {
    return `Este dispositivo não está autorizado em ${peerNome}.`;
  }
  if (bruto.includes("terceiro_bloqueado")) {
    return `Acesso recusado: ${peerNome} pertence a outro dono.`;
  }
  if (bruto.includes("limite_sessoes_tela")) {
    return `Limite de sessões de tela simultâneas atingido em ${peerNome}.`;
  }
  if (bruto.includes("tela_bloqueada")) {
    return `A tela de ${peerNome} está bloqueada.`;
  }
  return bruto || `Não foi possível abrir a tela de ${peerNome}.`;
}

function textoMotivoEstado(motivo: string | null | undefined, peerNome: string): string | null {
  if (!motivo) return null;
  switch (motivo) {
    case "inatividade":
      return "Controle voltou para Somente ver por inatividade (2 min).";
    case "pedido_cliente":
      return null;
    case "controle_nao_permitido":
    case "controle_desabilitado":
      return `Controle de mouse e teclado está desligado em ${peerNome}. Ative em Configurações → Warp → Tela remota naquele computador.`;
    case "controle_remoto_bloqueado":
      return `Controle remoto está bloqueado em ${peerNome}.`;
    case "backend_entrada_indisponivel":
      return `Injeção de mouse/teclado indisponível em ${peerNome}.`;
    default:
      return motivo;
  }
}

function textoMotivoEncerramento(motivo: string | null | undefined, peerNome: string): string {
  switch (motivo) {
    case "desconectada_no_hospedeiro":
      return `Sessão encerrada em ${peerNome} pelo botão Desconectar.`;
    case "tela_desabilitada":
      return `Tela remota foi desligada em ${peerNome}.`;
    case "controle_remoto_bloqueado":
      return `Controle remoto foi bloqueado em ${peerNome}.`;
    case "ociosidade":
      return "Sessão encerrada por inatividade (10 min).";
    case "dispositivo_revogado":
      return `Acesso revogado em ${peerNome}.`;
    case "tela_bloqueada":
      return `Sessão encerrada porque a tela de ${peerNome} foi bloqueada.`;
    case "quadro_invalido":
      return `Sessão encerrada: quadro inválido recebido de ${peerNome}.`;
    case "ws_token_expirado":
      return "Tempo limite para conectar ao visor local expirado.";
    case "conexao_perdida":
      return `Conexão com ${peerNome} foi perdida.`;
    case "cliente_fechou":
    case "servidor_encerrou":
      return "Sessão encerrada.";
    default:
      return motivo ? `Sessão encerrada (${motivo}).` : "Sessão encerrada.";
  }
}

export interface PortalTelaProps {
  peerDeviceId: string;
  peerNome: string;
  onFechar?: () => void;
  visivel?: boolean;
}

type EstadoSessao = "conectando" | "ativa" | "encerrada" | "erro";

export function PortalTela({ peerDeviceId, peerNome, onFechar, visivel = true }: PortalTelaProps) {
  const [estado, setEstado] = useState<EstadoSessao>("conectando");
  const [erroMsg, setErroMsg] = useState<string | null>(null);
  const [avisoBarra, setAvisoBarra] = useState<string | null>(null);
  const [modo, setModo] = useState<ModoTela>("somente_ver");
  const [monitores, setMonitores] = useState<InfoMonitorTela[]>([]);
  const [monitorAtivo, setMonitorAtivo] = useState<string>("");
  const [dimensoes, setDimensoes] = useState<{ largura: number; altura: number }>({ largura: 0, altura: 0 });
  const [tecladoCapturado, setTecladoCapturado] = useState(false);
  const [colarAberto, setColarAberto] = useState(false);
  const [textoColar, setTextoColar] = useState("");
  const [tentativa, setTentativa] = useState(0);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const palcoRef = useRef<HTMLDivElement | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const ponteIdRef = useRef<string | null>(null);
  const modoRef = useRef<ModoTela>("somente_ver");
  modoRef.current = modo;
  const solicitouControleRef = useRef(false);
  const dimensoesRef = useRef(dimensoes);
  dimensoesRef.current = dimensoes;
  const botoesPressionadosRef = useRef<number>(0);
  const teclasPressionadasRef = useRef<Set<string>>(new Set());

  // Fila sequencial de quadros binários (tiles são incrementais, precisam pintar em ordem)
  const filaQuadrosRef = useRef<QuadroDecodificado[]>([]);
  const pintandoRef = useRef(false);
  const desmontadoRef = useRef(false);

  // Throttle de MouseMove (~30 Hz) com trailing flush para o cursor não atrasar ao parar
  const ultimoMoveRef = useRef(0);
  const pendenteMoveRef = useRef<{ x: number; y: number } | null>(null);
  const timerMoveRef = useRef<number | null>(null);

  const enviarWs = useCallback((cmd: ComandoWsTela): boolean => {
    const ws = wsRef.current;
    if (!ws || ws.readyState !== WebSocket.OPEN) return false;
    ws.send(JSON.stringify(cmd));
    return true;
  }, []);

  const limparTimerMove = useCallback(() => {
    if (timerMoveRef.current !== null) {
      window.clearTimeout(timerMoveRef.current);
      timerMoveRef.current = null;
    }
    pendenteMoveRef.current = null;
  }, []);

  const soltarTeclasLocais = useCallback(
    (notificarRemoto: boolean) => {
      if (notificarRemoto && modoRef.current === "controlar") {
        for (const codigo of teclasPressionadasRef.current) {
          enviarWs({ tipo: "tecla", codigo, pressionado: false, mods: 0 });
        }
      }
      teclasPressionadasRef.current.clear();
      botoesPressionadosRef.current = 0;
    },
    [enviarWs],
  );

  const drenarFilaQuadros = useCallback(async () => {
    if (pintandoRef.current) return;
    pintandoRef.current = true;
    try {
      while (!desmontadoRef.current && filaQuadrosRef.current.length > 0) {
        const quadro = filaQuadrosRef.current.shift()!;
        if (!dimensoesValidas(quadro.largura, quadro.altura)) {
          continue;
        }
        const bitmaps: (ImageBitmap | null)[] = new Array(quadro.tiles.length).fill(null);
        try {
          for (let inicio = 0; inicio < quadro.tiles.length; inicio += LOTE_DECODE_TILES) {
            if (desmontadoRef.current) break;
            const fim = Math.min(inicio + LOTE_DECODE_TILES, quadro.tiles.length);
            const lote = quadro.tiles.slice(inicio, fim);
            const resultados = await Promise.allSettled(
              lote.map((t) => createImageBitmap(new Blob([t.dados], { type: "image/webp" }))),
            );
            for (let j = 0; j < resultados.length; j++) {
              const r = resultados[j];
              if (r.status === "fulfilled") {
                bitmaps[inicio + j] = r.value;
              }
            }
          }
          if (desmontadoRef.current) break;
          const canvas = canvasRef.current;
          if (canvas) {
            if (canvas.width !== quadro.largura || canvas.height !== quadro.altura) {
              canvas.width = quadro.largura;
              canvas.height = quadro.altura;
              setDimensoes({ largura: quadro.largura, altura: quadro.altura });
            }
            const ctx = canvas.getContext("2d");
            if (ctx) {
              for (let i = 0; i < quadro.tiles.length; i++) {
                const bmp = bitmaps[i];
                if (!bmp) continue;
                const t = quadro.tiles[i];
                ctx.drawImage(bmp, t.x, t.y, t.w, t.h);
              }
            }
          }
          enviarWs({ tipo: "ack", geracao: Number(quadro.geracao) });
        } finally {
          // Sempre fecha todos os ImageBitmaps para não vazar memória GPU
          for (const bmp of bitmaps) {
            if (bmp) {
              try {
                bmp.close();
              } catch {
                /* já fechado */
              }
            }
          }
        }
      }
    } finally {
      pintandoRef.current = false;
      if (!desmontadoRef.current && filaQuadrosRef.current.length > 0) {
        void drenarFilaQuadros();
      }
    }
  }, [enviarWs]);

  // Conexão principal: POST /api/rede/tela/abrir + WebSocket local /api/rede/tela/ws/{ponte_id}?token=...
  useEffect(() => {
    desmontadoRef.current = false;
    let cancelado = false;
    let wsLocal: WebSocket | null = null;
    let ponteAbertaId: string | null = null;

    filaQuadrosRef.current = [];
    solicitouControleRef.current = false;
    teclasPressionadasRef.current.clear();
    botoesPressionadosRef.current = 0;
    setEstado("conectando");
    setErroMsg(null);
    setAvisoBarra(null);
    setModo("somente_ver");
    setTecladoCapturado(false);
    setColarAberto(false);

    api
      .redeTelaAbrir({ device_id: peerDeviceId })
      .then((resp) => {
        const ponteId = resp.ponte_id || resp.sessao_id;
        if (cancelado) {
          api.redeTelaDesconectar({ ponte_id: ponteId }).catch(() => {});
          return;
        }
        ponteAbertaId = ponteId;
        ponteIdRef.current = ponteId;
        setMonitores(resp.monitores);
        setMonitorAtivo(resp.monitor_ativo);
        // Sempre iniciar em Somente ver localmente, ignorando `modo: "controlar"` vindo do hospedeiro sem clique local
        const precisaRebaixarInicial = resp.modo === "controlar";
        setModo("somente_ver");

        if (dimensoesValidas(resp.largura, resp.altura)) {
          setDimensoes({ largura: resp.largura, altura: resp.altura });
          const canvas = canvasRef.current;
          if (canvas) {
            canvas.width = resp.largura;
            canvas.height = resp.altura;
          }
        } else {
          setDimensoes({ largura: 0, altura: 0 });
        }

        const ws = new WebSocket(urlWsTela(ponteId, resp.ws_token));
        ws.binaryType = "arraybuffer";
        wsLocal = ws;
        wsRef.current = ws;

        ws.onopen = () => {
          if (cancelado) {
            ws.close();
            return;
          }
          if (precisaRebaixarInicial) {
            ws.send(JSON.stringify({ tipo: "rebaixar" } satisfies ComandoWsTela));
          }
          setEstado("ativa");
        };

        ws.onmessage = (ev) => {
          if (cancelado) return;
          if (ev.data instanceof ArrayBuffer) {
            const quadro = decodificarQuadroBinario(ev.data);
            if (!quadro) return;
            // Limita a fila de renderização (teto de 2 quadros pendentes), descartando intermediários se atrasar
            const fila = filaQuadrosRef.current;
            if (quadro.completo) {
              fila.length = 0;
              fila.push(quadro);
            } else {
              while (fila.length >= MAX_FILA_QUADROS) {
                fila.shift();
              }
              fila.push(quadro);
            }
            void drenarFilaQuadros();
            return;
          }
          if (typeof ev.data === "string") {
            let msg: EventoWsTela;
            try {
              msg = JSON.parse(ev.data) as EventoWsTela;
            } catch {
              return;
            }
            if (msg.tipo === "estado") {
              if (msg.monitor_ativo) setMonitorAtivo(msg.monitor_ativo);
              if (msg.modo === "controlar" && !solicitouControleRef.current) {
                // Ignora elevação para Controlar que o cliente não pediu localmente
                setModo("somente_ver");
                soltarTeclasLocais(false);
                setTecladoCapturado(false);
                setColarAberto(false);
                limparTimerMove();
                enviarWs({ tipo: "rebaixar" });
                return;
              }
              setModo(msg.modo);
              if (msg.modo !== "controlar") {
                solicitouControleRef.current = false;
                soltarTeclasLocais(false);
                setTecladoCapturado(false);
                setColarAberto(false);
                limparTimerMove();
              }
              const texto = textoMotivoEstado(msg.motivo, peerNome);
              if (texto) {
                setAvisoBarra(texto);
                avisar(texto);
              } else {
                setAvisoBarra(null);
              }
            } else if (msg.tipo === "erro") {
              const texto =
                msg.codigo === "backend_entrada_indisponivel"
                  ? `Entrada remota indisponível em ${peerNome}: ${msg.mensagem}`
                  : msg.codigo === "texto_com_controle"
                    ? "Texto recusado: quebras de linha e caracteres de controle não são permitidos em Colar texto."
                    : msg.mensagem || msg.codigo;
              setAvisoBarra(texto);
              avisar(texto, undefined, true);
            } else if (msg.tipo === "encerrada") {
              solicitouControleRef.current = false;
              soltarTeclasLocais(false);
              setEstado("encerrada");
              setErroMsg(textoMotivoEncerramento(msg.motivo, peerNome));
              setModo("somente_ver");
              setTecladoCapturado(false);
              setColarAberto(false);
              limparTimerMove();
            }
          }
        };

        ws.onerror = () => {
          if (cancelado) return;
          setAvisoBarra("Falha na conexão local com o Portal de Tela.");
        };

        ws.onclose = () => {
          if (cancelado) return;
          wsRef.current = null;
          solicitouControleRef.current = false;
          soltarTeclasLocais(false);
          setTecladoCapturado(false);
          setColarAberto(false);
          limparTimerMove();
          setEstado((atual) => {
            if (atual === "encerrada" || atual === "erro") return atual;
            setErroMsg(`Conexão com ${peerNome} encerrada.`);
            return "encerrada";
          });
        };
      })
      .catch((err) => {
        if (cancelado) return;
        setEstado("erro");
        setErroMsg(mensagemErroAbertura(err, peerNome));
      });

    return () => {
      cancelado = true;
      desmontadoRef.current = true;
      solicitouControleRef.current = false;
      soltarTeclasLocais(false);
      limparTimerMove();
      filaQuadrosRef.current = [];
      if (wsLocal) {
        try {
          if (wsLocal.readyState === WebSocket.OPEN) {
            wsLocal.send(JSON.stringify({ tipo: "fechar" } satisfies ComandoWsTela));
          }
          wsLocal.close();
        } catch {
          /* já fechado */
        }
      }
      if (wsRef.current === wsLocal) {
        wsRef.current = null;
      }
      if (ponteAbertaId) {
        api.redeTelaDesconectar({ ponte_id: ponteAbertaId }).catch(() => {});
        if (ponteIdRef.current === ponteAbertaId) {
          ponteIdRef.current = null;
        }
      }
    };
  }, [peerDeviceId, peerNome, tentativa, drenarFilaQuadros, limparTimerMove, soltarTeclasLocais, enviarWs]);

  // Se a aba ficar escondida (outra bancada/aba), solta captura de teclado e teclas pressionadas
  useEffect(() => {
    if (!visivel) {
      soltarTeclasLocais(true);
      setTecladoCapturado(false);
      limparTimerMove();
    }
  }, [visivel, limparTimerMove, soltarTeclasLocais]);

  // Captura de teclado em fase de capture para impedir vazamento de atalhos do Atelier em modo Controlar
  useEffect(() => {
    if (estado !== "ativa" || modo !== "controlar" || !tecladoCapturado || colarAberto || !visivel) {
      return;
    }

    let ignorarProximoEscUp = false;

    const aoKeyDown = (e: KeyboardEvent) => {
      // Ctrl+Alt+Esc solta captura de teclado localmente sem conflitar com AltGr
      if (e.ctrlKey && e.altKey && e.code === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        ignorarProximoEscUp = true;
        soltarTeclasLocais(true);
        setTecladoCapturado(false);
        palcoRef.current?.blur();
        return;
      }
      if (!e.code) return;
      e.preventDefault();
      e.stopPropagation();
      teclasPressionadasRef.current.add(e.code);
      enviarWs({
        tipo: "tecla",
        codigo: e.code,
        pressionado: true,
        mods: modsDeEvento(e),
      });
    };

    const aoKeyUp = (e: KeyboardEvent) => {
      if (e.code === "Escape" && ignorarProximoEscUp) {
        ignorarProximoEscUp = false;
        e.preventDefault();
        e.stopPropagation();
        return;
      }
      if (!e.code) return;
      e.preventDefault();
      e.stopPropagation();
      teclasPressionadasRef.current.delete(e.code);
      enviarWs({
        tipo: "tecla",
        codigo: e.code,
        pressionado: false,
        mods: modsDeEvento(e),
      });
    };

    const aoPerderFoco = () => {
      soltarTeclasLocais(true);
      setTecladoCapturado(false);
    };

    window.addEventListener("keydown", aoKeyDown, true);
    window.addEventListener("keyup", aoKeyUp, true);
    window.addEventListener("blur", aoPerderFoco);
    return () => {
      window.removeEventListener("keydown", aoKeyDown, true);
      window.removeEventListener("keyup", aoKeyUp, true);
      window.removeEventListener("blur", aoPerderFoco);
    };
  }, [estado, modo, tecladoCapturado, colarAberto, visivel, enviarWs, soltarTeclasLocais]);

  // Listener nativo não-passivo de wheel no canvas para poder chamar preventDefault() sem warning
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const aoWheel = (e: WheelEvent) => {
      if (modoRef.current !== "controlar") return;
      e.preventDefault();
      const fator = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 360 : 1;
      const dx = clampI16(e.deltaX * fator);
      const dy = clampI16(e.deltaY * fator);
      if (dx === 0 && dy === 0) return;
      enviarWs({ tipo: "roda", dx, dy });
    };
    canvas.addEventListener("wheel", aoWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", aoWheel);
  }, [enviarWs]);

  const alternarModo = () => {
    if (estado !== "ativa") return;
    setAvisoBarra(null);
    if (modo === "controlar") {
      solicitouControleRef.current = false;
      soltarTeclasLocais(false);
      setTecladoCapturado(false);
      setColarAberto(false);
      enviarWs({ tipo: "rebaixar" });
    } else {
      solicitouControleRef.current = true;
      enviarWs({ tipo: "elevar" });
    }
  };

  const trocarMonitor = (id: string) => {
    if (!id || id === monitorAtivo) return;
    setMonitorAtivo(id);
    enviarWs({ tipo: "trocar_monitor", monitor_id: id });
  };

  const encerrarSessao = () => {
    solicitouControleRef.current = false;
    soltarTeclasLocais(false);
    setTecladoCapturado(false);
    setColarAberto(false);
    limparTimerMove();
    enviarWs({ tipo: "fechar" });
    const ws = wsRef.current;
    if (ws) {
      try {
        ws.close();
      } catch {
        /* já fechado */
      }
      wsRef.current = null;
    }
    const pid = ponteIdRef.current;
    if (pid) {
      ponteIdRef.current = null;
      api.redeTelaDesconectar({ ponte_id: pid }).catch(() => {});
    }
    onFechar?.();
  };

  const enviarTextoColar = () => {
    if (modo !== "controlar" || !textoColar) return;
    const bytes = new TextEncoder().encode(textoColar).length;
    if (bytes > MAX_COLAR_BYTES) {
      avisar(`Texto grande demais (${bytes} bytes; máximo ${MAX_COLAR_BYTES} bytes).`, undefined, true);
      return;
    }
    if (enviarWs({ tipo: "colar", texto: textoColar })) {
      setTextoColar("");
      setColarAberto(false);
      palcoRef.current?.focus({ preventScroll: true });
      setTecladoCapturado(true);
    }
  };

  const aoMouseMove = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (modo !== "controlar" || estado !== "ativa") return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const { largura, altura } = dimensoesRef.current;
    const pt = normalizarNoCanvas(
      e.clientX,
      e.clientY,
      canvas,
      largura,
      altura,
      botoesPressionadosRef.current !== 0,
    );
    if (!pt) return;

    const agora = performance.now();
    const restante = THROTTLE_MOUSE_MS - (agora - ultimoMoveRef.current);
    if (restante <= 0) {
      ultimoMoveRef.current = agora;
      pendenteMoveRef.current = null;
      if (timerMoveRef.current !== null) {
        window.clearTimeout(timerMoveRef.current);
        timerMoveRef.current = null;
      }
      enviarWs({ tipo: "mouse_move", x: pt.x, y: pt.y });
    } else {
      pendenteMoveRef.current = pt;
      if (timerMoveRef.current === null) {
        timerMoveRef.current = window.setTimeout(() => {
          timerMoveRef.current = null;
          const ult = pendenteMoveRef.current;
          pendenteMoveRef.current = null;
          if (ult && modoRef.current === "controlar") {
            ultimoMoveRef.current = performance.now();
            enviarWs({ tipo: "mouse_move", x: ult.x, y: ult.y });
          }
        }, restante);
      }
    }
  };

  const aoMouseBotao = (pressionado: boolean) => (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (modo !== "controlar" || estado !== "ativa") return;
    if (e.button > 2) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const { largura, altura } = dimensoesRef.current;
    const pt = normalizarNoCanvas(e.clientX, e.clientY, canvas, largura, altura, !pressionado);
    if (!pt) return;

    e.preventDefault();
    if (pressionado) {
      botoesPressionadosRef.current |= 1 << e.button;
      if (!colarAberto) {
        palcoRef.current?.focus({ preventScroll: true });
        setTecladoCapturado(true);
      }
    } else {
      botoesPressionadosRef.current &= ~(1 << e.button);
    }

    enviarWs({
      tipo: "mouse_botao",
      botao: e.button,
      pressionado,
      x: pt.x,
      y: pt.y,
    });
  };

  const aoContextMenu = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (modo === "controlar" && estado === "ativa") {
      e.preventDefault();
    }
  };

  const bytesColar = textoColar ? new TextEncoder().encode(textoColar).length : 0;
  const colarExcede = bytesColar > MAX_COLAR_BYTES;

  return (
    <div className="pt-raiz">
      <header className="pt-barra">
        <div className="pt-ident">
          <Monitor size={15} />
          <strong className="pt-peer" title={peerNome}>
            {peerNome}
          </strong>
          <span
            className={`pt-ponto ${
              estado === "ativa" ? (modo === "controlar" ? "controlar" : "ver") : estado === "conectando" ? "conectando" : "off"
            }`}
            title={
              estado === "ativa"
                ? modo === "controlar"
                  ? "Controlando tela remota"
                  : "Visualizando tela remota (somente ver)"
                : estado === "conectando"
                  ? "Conectando…"
                  : "Desconectado"
            }
          />
        </div>

        {monitores.length > 1 && estado === "ativa" && (
          <select
            className="pt-select-monitor"
            value={monitorAtivo}
            onChange={(e) => trocarMonitor(e.target.value)}
            title="Monitor remoto"
            aria-label="Selecionar monitor remoto"
          >
            {monitores.map((m) => (
              <option key={m.id} value={m.id}>
                {m.nome} ({m.largura}×{m.altura})
              </option>
            ))}
          </select>
        )}

        <div className="pt-controles">
          <button
            type="button"
            className={`pt-btn-modo ${modo === "controlar" ? "controlar" : "ver"}`}
            disabled={estado !== "ativa"}
            onClick={alternarModo}
            title={
              modo === "controlar"
                ? "Controlando mouse e teclado. Clique para voltar a Somente ver."
                : "Somente ver (sem enviar entrada). Clique para ativar Controlar."
            }
          >
            {modo === "controlar" ? (
              <>
                <MousePointerClick size={14} /> Controlar
              </>
            ) : (
              <>
                <Eye size={14} /> Somente ver
              </>
            )}
          </button>

          <button
            type="button"
            className={`btn pt-btn-acao${colarAberto ? " ativo" : ""}`}
            disabled={estado !== "ativa" || modo !== "controlar"}
            onClick={() => {
              setColarAberto((v) => {
                const prox = !v;
                if (prox) {
                  soltarTeclasLocais(true);
                  setTecladoCapturado(false);
                }
                return prox;
              });
            }}
            title={
              modo === "controlar"
                ? "Enviar texto para colar no computador remoto (sem sincronização automática da área de transferência)"
                : "Disponível apenas no modo Controlar"
            }
          >
            <ClipboardPaste size={14} /> Colar texto…
          </button>

          {estado === "ativa" && modo === "controlar" && tecladoCapturado && (
            <span
              className="pt-dica-teclado"
              title="Teclado capturado para o PC remoto. Pressione Ctrl+Alt+Esc para devolver o teclado ao Atelier."
            >
              <Keyboard size={13} />
              <kbd>Ctrl+Alt+Esc</kbd>
              <span>solta teclado</span>
            </span>
          )}
        </div>

        {!ROTA_SOLTA && (
          <button
            type="button"
            className="btn pt-btn-acao"
            onClick={async () => {
              const abriu = await destacarEmJanela(
                { v: "tela", peer: peerDeviceId, nome: peerNome },
                `Tela · ${peerNome}`,
              );
              if (abriu) encerrarSessao();
            }}
            title="Abrir em janela flutuante dedicada"
          >
            <ExternalLink size={14} /> Janela solta
          </button>
        )}

        <button
          type="button"
          className="btn perigo pt-btn-encerrar"
          onClick={encerrarSessao}
          title="Encerrar sessão de tela remota"
        >
          <Power size={14} /> Encerrar
        </button>
      </header>

      {avisoBarra && estado === "ativa" && (
        <div className="pt-faixa-aviso" role="status">
          <AlertTriangle size={14} />
          <span>{avisoBarra}</span>
          <button
            type="button"
            className="btn-icone mini"
            onClick={() => setAvisoBarra(null)}
            title="Fechar aviso"
          >
            <X size={13} />
          </button>
        </div>
      )}

      {colarAberto && estado === "ativa" && modo === "controlar" && (
        <div className="pt-colar-painel" role="dialog" aria-label="Colar texto no computador remoto">
          <div className="pt-colar-cab">
            <strong>Colar texto em {peerNome}</strong>
            <span className="pt-colar-meta">
              Sem sync automático de clipboard · {bytesColar.toLocaleString("pt-BR")} / {MAX_COLAR_BYTES.toLocaleString("pt-BR")} B
            </span>
          </div>
          <textarea
            className="pt-colar-textarea"
            rows={4}
            autoFocus
            value={textoColar}
            onChange={(e) => setTextoColar(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.stopPropagation();
                setColarAberto(false);
              } else if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
                e.preventDefault();
                enviarTextoColar();
              }
            }}
            placeholder="Cole ou digite aqui o texto que deseja enviar para o PC remoto…"
          />
          <div className="pt-colar-acoes">
            <button type="button" className="btn" onClick={() => setColarAberto(false)}>
              Cancelar
            </button>
            <button
              type="button"
              className="btn primario"
              disabled={!textoColar || colarExcede}
              onClick={enviarTextoColar}
            >
              Enviar texto
            </button>
          </div>
        </div>
      )}

      <div
        ref={palcoRef}
        className={`pt-palco${modo === "controlar" && estado === "ativa" ? " controlar" : ""}${tecladoCapturado ? " teclado-ativo" : ""}`}
        tabIndex={0}
        onBlur={() => {
          soltarTeclasLocais(true);
          setTecladoCapturado(false);
        }}
      >
        <canvas
          ref={canvasRef}
          className={`pt-canvas${modo === "controlar" && estado === "ativa" ? " controlar" : ""}`}
          style={{ display: estado === "ativa" ? "block" : "none" }}
          onMouseMove={aoMouseMove}
          onMouseDown={aoMouseBotao(true)}
          onMouseUp={aoMouseBotao(false)}
          onContextMenu={aoContextMenu}
        />

        {estado === "conectando" && (
          <div className="pt-estado">
            <Monitor size={28} />
            <strong>Conectando à tela de {peerNome}…</strong>
            <p className="dica">A sessão inicia sempre em Somente ver.</p>
          </div>
        )}

        {(estado === "erro" || estado === "encerrada") && (
          <div className="pt-estado">
            <AlertTriangle size={28} className="pt-estado-icone-alerta" />
            <strong>{estado === "erro" ? "Não foi possível abrir a tela remota" : "Sessão encerrada"}</strong>
            {erroMsg && <p className="pt-estado-msg">{erroMsg}</p>}
            <div className="pt-estado-acoes">
              <button type="button" className="btn primario" onClick={() => setTentativa((n) => n + 1)}>
                <RefreshCw size={14} /> Reconectar
              </button>
              {onFechar && (
                <button type="button" className="btn" onClick={onFechar}>
                  Fechar
                </button>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
