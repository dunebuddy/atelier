import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { ImagemComZoom, useZoom } from "./Zoom";
import type { PDFDocumentProxy } from "pdfjs-dist";
import { Copy, Link2 } from "lucide-react";
import { copiarCaminho, copiarLink, linkDoArquivo } from "../links";
import {
  ArrowLeft, ArrowUp, Braces, ChevronDown, ChevronRight, CloudOff, Code2, Download, Eye, File, FileSpreadsheet, FileText, Film, Folder, FolderOpen, Image, LayoutGrid, List, Music, Network, Pencil,
  ListChecks, Plus, RefreshCw, Save, Table, Workflow,
} from "lucide-react";
import {
  api,
  BASE,
  Entrada,
  type EventoRedeTela,
  formatarBytes,
  type InfoArquivo,
  type RespostaHidratacao202,
  urlDaMiniatura,
  urlDoArquivo,
} from "../api";
import "../redeEstilos.css";
import { abrir, avisar, falhou } from "../ui";
import { confirmar, pedirTexto } from "../dialogo";
import { useAoReaparecer, useVisivel } from "../visivel";
import { dataHora } from "../visao";
import { MenuPasta } from "./MenuPasta";
import { DocumentoWord, Planilha } from "./Documentos";
import { repasseDaMoldura, scriptDaMoldura } from "../moldura";
import { comDiagramas, cssDiagrama, diagramaHtml } from "../mermaid";
import { BotaoComentarios, Comentario, enviarGrifos, MargemComentarios, useComentarios } from "./Comentarios";
import { acharTrecho, CONTEXTO, grifar, limparGrifos, posicao, textosDe } from "../pdfComentarios";
import { verImagem } from "./VerImagem";
import { ChecklistTela } from "./Checklist";
import { ehChecklist } from "../checklist";
import { converterCanvasParaMapa, ehCanvas, ehMapa, escreverMapa, mapaVazio } from "../mapa";
import "./mapa/mapa.css";
import "../documentos.css";
import { useFonteEmojis } from "../fontes/embutida";
import { arrastarArquivo } from "../soltar";
import { menuDe } from "../menuContexto";
import { itensDoArquivo } from "../menus";
import type { EditorMd } from "./EditorMarkdown";
import { comBom, decodificar, separador as quebraDe } from "../markdown/texto";

// o CodeMirror só é baixado quando se edita um .md
const EditorMarkdown = lazy(() => import("./EditorMarkdown").then((m) => ({ default: m.EditorMarkdown })));
// o motor de mapas só baixa quando um .map.json abre
const MapaTela = lazy(() => import("./mapa/MapaTela").then((m) => ({ default: m.MapaTela })));

import { formatoDoArquivo } from "../dados/detectar";

// árvore, jq e os leitores de YAML e TOML: só baixam quando um arquivo de dados abre
const VisorDados = lazy(() => import("./dados/VisorDados").then((m) => ({ default: m.VisorDados })));
const VisorTexto = lazy(() => import("./dados/VisorTexto").then((m) => ({ default: m.VisorTexto })));
/** Até aqui um arquivo de texto abre, edita e aceita comentário; o de dados abre no visualizador até o segundo limite. */
const TEXTO_MAXIMO = 3 * 1024 * 1024;
const DADOS_MAXIMO = 100 * 1024 * 1024;

/** Abre o explorador numa janela ao lado, na pasta (e, se vier, já mostrando um arquivo). */
export function abrirExplorador(raiz: string, arquivo?: string, titulo?: string) {
  abrir({ v: "arquivos", raiz, arquivo, titulo }, true);
}

const separador = (c: string) => (c.includes("\\") ? "\\" : "/");
const pai = (c: string) => c.slice(0, Math.max(c.lastIndexOf("\\"), c.lastIndexOf("/")));
const nomeDe = (c: string) => c.split(/[\\/]/).filter(Boolean).pop() ?? c;

function normalizarBarras(c: string): string {
  return c.replaceAll("\\", "/");
}

function caminhoRelativoNoWorkspace(raizWorkspace: string | null, caminhoAbs: string): string | null {
  if (!raizWorkspace) return null;
  const r = normalizarBarras(raizWorkspace).replace(/\/+$/, "");
  const c = normalizarBarras(caminhoAbs);
  if (c.length <= r.length + 1) return null;
  if (c.toLowerCase().startsWith(`${r.toLowerCase()}/`)) {
    return c.slice(r.length + 1);
  }
  return null;
}

function entradaCombinaEvento(e: Entrada, d: EventoRedeTela): boolean {
  if (d.arquivo_uuid && e.arquivo_uuid && e.arquivo_uuid === d.arquivo_uuid) return true;
  if (!e.pasta && d.caminho_relativo) {
    const norm = normalizarBarras(e.caminho).toLowerCase();
    const rel = normalizarBarras(d.caminho_relativo).toLowerCase();
    if (norm.endsWith(`/${rel}`)) return true;
  }
  return false;
}

function eventoSobPastaAberta(
  d: EventoRedeTela,
  pastaAtual: string | null | undefined,
  raizWorkspace: string | null | undefined,
): boolean {
  if (!d.caminho_relativo || !pastaAtual) return false;
  const relArq = normalizarBarras(d.caminho_relativo).replace(/^\/+/, "").toLowerCase();
  const dirRel = caminhoRelativoNoWorkspace(raizWorkspace ?? null, pastaAtual);
  if (dirRel !== null) {
    const pref = dirRel.replace(/^\/+|\/+$/g, "").toLowerCase();
    return pref === "" || relArq.startsWith(`${pref}/`);
  }
  // Fallback quando `raizWorkspace` ainda não foi populada: compara pela pasta pai do arquivo
  const dirNorm = normalizarBarras(pastaAtual).replace(/\/+$/, "").toLowerCase();
  const idxBarra = relArq.lastIndexOf("/");
  if (idxBarra <= 0) return false;
  const paiArq = relArq.slice(0, idxBarra);
  return dirNorm === paiArq || dirNorm.endsWith(`/${paiArq}`);
}

/** Ouve eventos `atelier:rede` (`arquivo_progresso` e `arquivo_pronto`) para atualizar progresso inline e recarregar a pasta com debounce (~350ms) e teto máximo de throttle (~1200ms). */
function useEventosCargaEntradas(
  entradas: Entrada[] | null,
  setEntradas: React.Dispatch<React.SetStateAction<Entrada[]>> | React.Dispatch<React.SetStateAction<Entrada[] | null>>,
  recarregar: () => void,
  pastaAtual: string | null | undefined,
  raizWorkspace?: string | null,
  aoPronto?: (d: EventoRedeTela) => void,
) {
  const entradasRef = useRef<Entrada[] | null>(entradas);
  entradasRef.current = entradas;
  const pastaRef = useRef(pastaAtual);
  pastaRef.current = pastaAtual;
  const raizRef = useRef(raizWorkspace);
  raizRef.current = raizWorkspace;

  useEffect(() => {
    const DEBOUNCE_PRONTO_MS = 350;
    const TETO_THROTTLE_PRONTO_MS = 1200;
    let timerRecarga: number | null = null;
    let primeiroProntoEm: number | null = null;
    let ultimoEventoPronto: EventoRedeTela | null = null;

    const dispararRecarga = () => {
      if (timerRecarga != null) {
        window.clearTimeout(timerRecarga);
        timerRecarga = null;
      }
      primeiroProntoEm = null;
      recarregar();
      if (ultimoEventoPronto) {
        aoPronto?.(ultimoEventoPronto);
        ultimoEventoPronto = null;
      }
    };

    const aoEvento = (ev: Event) => {
      const d = (ev as CustomEvent<EventoRedeTela>).detail;
      if (!d) return;
      const lista = entradasRef.current;

      if (d.evento === "arquivo_progresso" && d.arquivo_uuid) {
        if (!lista || lista.length === 0) return;
        const pct = Math.max(0, Math.min(100, Math.round(d.progresso_pct ?? 0)));
        const temAlvo = lista.some((e) => entradaCombinaEvento(e, d));
        if (!temAlvo) return;
        (setEntradas as React.Dispatch<React.SetStateAction<Entrada[] | null>>)((prev) => {
          if (!prev) return prev;
          return prev.map((e) =>
            entradaCombinaEvento(e, d)
              ? {
                  ...e,
                  baixando: true,
                  progresso_pct: pct,
                  arquivo_uuid: e.arquivo_uuid ?? d.arquivo_uuid,
                }
              : e,
          );
        });
        return;
      }

      if (d.evento === "arquivo_pronto") {
        const nasEntradas = Boolean(lista?.some((e) => entradaCombinaEvento(e, d)));
        const naPasta = eventoSobPastaAberta(d, pastaRef.current, raizRef.current);
        if (nasEntradas || naPasta) {
          const agora = Date.now();
          ultimoEventoPronto = d;
          if (primeiroProntoEm == null) {
            primeiroProntoEm = agora;
          }
          const restanteTeto = Math.max(0, TETO_THROTTLE_PRONTO_MS - (agora - primeiroProntoEm));
          if (restanteTeto === 0) {
            dispararRecarga();
          } else {
            if (timerRecarga != null) {
              window.clearTimeout(timerRecarga);
            }
            timerRecarga = window.setTimeout(
              dispararRecarga,
              Math.min(DEBOUNCE_PRONTO_MS, restanteTeto),
            );
          }
        }
      }
    };
    window.addEventListener("atelier:rede", aoEvento);
    return () => {
      window.removeEventListener("atelier:rede", aoEvento);
      if (timerRecarga != null) {
        window.clearTimeout(timerRecarga);
        timerRecarga = null;
      }
      primeiroProntoEm = null;
      ultimoEventoPronto = null;
    };
  }, [setEntradas, recarregar, aoPronto]);
}

function BadgeRemoto({ entrada }: { entrada: Entrada }) {
  if (entrada.baixando) {
    const pct = Math.max(0, Math.min(100, Math.round(entrada.progresso_pct ?? 0)));
    return (
      <span
        className="ex-remoto-badge baixando"
        title={`Baixando do Warp (${pct}%)`}
      >
        <span>↓ {pct}%</span>
        <span className="ex-remoto-mini-barra" aria-hidden="true">
          <span style={{ width: `${pct}%` }} />
        </span>
      </span>
    );
  }
  if (entrada.remoto) {
    return (
      <span
        className="ex-remoto-badge"
        title="No Warp — baixa sob demanda ao abrir"
      >
        ↓
      </span>
    );
  }
  return null;
}

function MiniaturaEntrada({ entrada, chaveRecarga }: { entrada: Entrada; chaveRecarga: number }) {
  const [falhouImg, setFalhouImg] = useState(false);

  useEffect(() => {
    setFalhouImg(false);
  }, [entrada.caminho, entrada.remoto, entrada.baixando, chaveRecarga]);

  if (entrada.especie === "imagem") {
    const remotoOuBaixando = Boolean(entrada.remoto || entrada.baixando);
    if (remotoOuBaixando || falhouImg) {
      const pct = Math.max(0, Math.min(100, Math.round(entrada.progresso_pct ?? 0)));
      return (
        <div
          className={`ex-grade-placeholder${entrada.baixando ? " baixando" : remotoOuBaixando ? " remoto" : ""}`}
          title={
            entrada.baixando
              ? `Baixando imagem do Warp (${pct}%)`
              : "No Warp — baixa sob demanda ao abrir"
          }
        >
          <Image size={24} strokeWidth={1.5} />
          <span className="ex-grade-placeholder-rotulo">
            {entrada.baixando ? `↓ ${pct}%` : "↓"}
          </span>
          {entrada.baixando && (
            <div className="ex-grade-barra" aria-hidden="true">
              <div style={{ width: `${pct}%` }} />
            </div>
          )}
        </div>
      );
    }
    return (
      <div className="ex-grade-thumb">
        <img
          src={`${urlDaMiniatura(entrada.caminho, 240)}&v=${chaveRecarga}`}
          alt={entrada.nome}
          loading="lazy"
          decoding="async"
          onError={() => setFalhouImg(true)}
        />
      </div>
    );
  }

  return (
    <div className={`ex-grade-placeholder icone${entrada.remoto ? " remoto" : ""}`}>
      <Icone especie={entrada.especie} nome={entrada.nome} tamanho={26} />
      {entrada.baixando && (
        <div className="ex-grade-barra" aria-hidden="true">
          <div style={{ width: `${Math.max(0, Math.min(100, Math.round(entrada.progresso_pct ?? 0)))}%` }} />
        </div>
      )}
    </div>
  );
}

function PainelHidratacao({
  caminho,
  hidratacao,
  tentando,
  aoVoltar,
  aoTentarNovamente,
}: {
  caminho: string;
  hidratacao: RespostaHidratacao202;
  tentando?: boolean;
  aoVoltar: () => void;
  aoTentarNovamente: () => void;
}) {
  const nome = nomeDe(caminho);
  const baixando = hidratacao.status === "baixando";
  const pct = Math.max(0, Math.min(100, Math.round(hidratacao.progresso_pct ?? 0)));
  const baixados = hidratacao.bytes_baixados ?? 0;
  const total = hidratacao.tamanho_bytes ?? 0;

  return (
    <div className="ex-previa">
      <div className="ex-barra">
        <button className="btn" onClick={aoVoltar}><ArrowLeft size={14} /> Pasta</button>
        {total > 0 && <span className="ex-meta">{formatarBytes(total)}</span>}
        <span style={{ flex: 1 }} />
        <button className="btn-icone" title="Tentar novamente" disabled={tentando} onClick={aoTentarNovamente}>
          <RefreshCw size={14} />
        </button>
      </div>
      <div className="ex-conteudo ex-hidratacao-wrap">
        <div className={`ex-hidratacao-cartao${baixando ? " baixando" : " offline"}`}>
          <div className="ex-hidratacao-icone">
            {baixando ? <Download size={26} /> : <CloudOff size={26} />}
          </div>
          <h3 className="ex-hidratacao-nome" title={caminho}>{nome}</h3>
          {baixando ? (
            <>
              <p className="ex-hidratacao-desc">Baixando arquivo do seu Warp…</p>
              <div className="ex-hidratacao-barra" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
                <div className="ex-hidratacao-barra-preench" style={{ width: `${pct}%` }} />
              </div>
              <div className="ex-hidratacao-meta">
                <strong>{pct}%</strong>
                {total > 0 && (
                  <span>
                    {formatarBytes(baixados)} / {formatarBytes(total)}
                  </span>
                )}
              </div>
              <p className="ex-hidratacao-dica">A prévia abrirá automaticamente assim que o download concluir.</p>
            </>
          ) : (
            <>
              <p className="ex-hidratacao-desc">
                Este arquivo está em outro computador do seu Warp. Conecte o par ou ative a rede para baixar.
              </p>
              {total > 0 && (
                <div className="ex-hidratacao-meta">
                  <span>Tamanho: {formatarBytes(total)}</span>
                </div>
              )}
              <div className="ex-hidratacao-acoes">
                <button type="button" className="btn primario" disabled={tentando} onClick={aoTentarNovamente}>
                  <RefreshCw size={14} /> {tentando ? "Verificando…" : "Tentar novamente"}
                </button>
                <button type="button" className="btn" onClick={aoVoltar}>
                  Voltar para a pasta
                </button>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}

/** Garante hidratação P0 antes de montar telas especializadas (Checklist, Mapa, Canvas) quando o arquivo ainda é remoto. */
function PortaoHidratacao({
  caminho,
  raizWorkspace,
  entradaInicial,
  aoVoltar,
  children,
}: {
  caminho: string;
  raizWorkspace: string | null;
  entradaInicial?: Entrada | null;
  aoVoltar: () => void;
  children: React.ReactNode;
}) {
  const [pronto, setPronto] = useState(() => !(entradaInicial?.remoto || entradaInicial?.baixando));
  const [hidratacao, setHidratacao] = useState<RespostaHidratacao202 | null>(null);
  const [tentando, setTentando] = useState(false);

  const verificar = useCallback(async () => {
    setTentando(true);
    try {
      const rel = caminhoRelativoNoWorkspace(raizWorkspace, caminho);
      if (rel) {
        const resH = await api.syncHidratar(rel, undefined, 250);
        if (!resH.local) {
          setHidratacao(resH.hidratacao);
          setPronto(false);
          return;
        }
        setHidratacao(null);
        setPronto(true);
        return;
      }
      const res = await api.infoArquivoStatus(caminho);
      if (!res.local) {
        setHidratacao(res.hidratacao);
        setPronto(false);
        return;
      }
      setHidratacao(null);
      setPronto(true);
    } catch {
      // Se não for problema de 202, deixa a tela especializada tratar normalmente
      setHidratacao(null);
      setPronto(true);
    } finally {
      setTentando(false);
    }
  }, [caminho, raizWorkspace]);

  useEffect(() => {
    if (!pronto) {
      void verificar();
      return;
    }
    // Mesmo sem entradaInicial (ex.: aberto direto por link), confere rapidamente se não está 202
    if (!entradaInicial) {
      let vivo = true;
      api.infoArquivoStatus(caminho).then((res) => {
        if (!vivo) return;
        if (!res.local) {
          setHidratacao(res.hidratacao);
          setPronto(false);
        }
      }).catch(() => {});
      return () => { vivo = false; };
    }
  }, [caminho, entradaInicial, pronto, verificar]);

  useEffect(() => {
    if (!hidratacao) return;
    const aoRede = (ev: Event) => {
      const d = (ev as CustomEvent<EventoRedeTela>).detail;
      if (!d) return;
      const bateUuid = !!d.arquivo_uuid && d.arquivo_uuid === hidratacao.arquivo_uuid;
      const bateCaminho = !!d.caminho_relativo && d.caminho_relativo === hidratacao.caminho_relativo;
      if (!bateUuid && !bateCaminho) return;

      if (d.evento === "arquivo_progresso") {
        setHidratacao((prev) =>
          prev
            ? {
                ...prev,
                status: "baixando",
                par_online: true,
                bytes_baixados: d.bytes_baixados ?? prev.bytes_baixados,
                tamanho_bytes: d.tamanho_bytes ?? prev.tamanho_bytes,
                progresso_pct: Math.max(0, Math.min(100, Math.round(d.progresso_pct ?? prev.progresso_pct))),
              }
            : prev,
        );
      } else if (d.evento === "arquivo_pronto") {
        setHidratacao(null);
        setPronto(true);
      }
    };
    window.addEventListener("atelier:rede", aoRede);
    return () => window.removeEventListener("atelier:rede", aoRede);
  }, [hidratacao]);

  if (hidratacao) {
    return (
      <PainelHidratacao
        caminho={caminho}
        hidratacao={hidratacao}
        tentando={tentando}
        aoVoltar={aoVoltar}
        aoTentarNovamente={() => void verificar()}
      />
    );
  }
  if (!pronto) return <div className="vazio-grande">Abrindo…</div>;
  return <>{children}</>;
}

function Icone({ especie, nome, tamanho: size = 15 }: { especie: string; nome?: string; tamanho?: number }) {
  const P = { size, strokeWidth: 1.7 };
  if (nome && ehChecklist(nome)) return <ListChecks {...P} />;
  if (nome && (ehMapa(nome) || ehCanvas(nome))) return <Network {...P} />;
  switch (especie) {
    case "pasta": return <Folder {...P} />;
    case "pdf": case "markdown": case "documento": return <FileText {...P} />;
    case "diagrama": return <Workflow {...P} />;
    case "planilha": return <FileSpreadsheet {...P} />;
    case "html": case "texto": return <Code2 {...P} />;
    case "imagem": return <Image {...P} />;
    case "video": return <Film {...P} />;
    case "audio": return <Music {...P} />;
    default: return <File {...P} />;
  }
}

/**
 * Árvore de pastas (como a do VS Code): abre e fecha pastas no lugar; clicar num arquivo abre ele numa janela ao lado
 * (o Markdown aparece formatado, o texto dá para editar).
 */
export function ArvoreArquivos({ raiz, titulo }: { raiz: string; titulo?: string }) {
  const [recarga, setRecarga] = useState(0);
  // o agente pode criar arquivos enquanto você olha: relê de tempos em tempos (só com a janela à vista)
  const visivel = useVisivel();
  useEffect(() => {
    if (!visivel) return;
    const t = window.setInterval(() => setRecarga((n) => n + 1), 5000);
    return () => window.clearInterval(t);
  }, [visivel]);
  useAoReaparecer(visivel, () => setRecarga((n) => n + 1));
  return (
    <div className="explorador">
      <div className="ex-cabeca">
        <FolderOpen size={15} />
        <div className="ex-trilha"><strong title={raiz}>{titulo ?? nomeDe(raiz)}</strong><span className="ex-trilha-caminho" title={raiz}>{raiz}</span></div>
        <button className="btn-icone" title="Reler" onClick={() => setRecarga((n) => n + 1)}><RefreshCw size={14} /></button>
        <button className="btn-icone" title={`Copiar o caminho da pasta (${raiz})`} onClick={() => copiarCaminho(raiz)}><Copy size={14} /></button>
        <MenuPasta pasta={raiz} classe="btn-icone"><FolderOpen size={14} /></MenuPasta>
      </div>
      <div className="ex-lista ex-arvore">
        <RamoPasta raiz={raiz} dir={raiz} nivel={0} recarga={recarga} titulo={titulo} />
      </div>
    </div>
  );
}

/** Uma pasta da árvore (e as de dentro, abertas sob demanda). `titulo` vai para a trilha do explorador que abre o
 *  arquivo; `abertasAntes` já começam abertas; `esconder` tira nomes do primeiro nível (o CLAUDE.md da pasta). */
export function RamoPasta({ raiz, dir, nivel, recarga, titulo, abertasAntes, esconder, vazio }: {
  raiz: string; dir: string; nivel: number; recarga: number; titulo?: string; abertasAntes?: string[]; esconder?: string[]; vazio?: React.ReactNode;
}) {
  const [entradas, setEntradas] = useState<Entrada[] | null>(null);
  const [raizWorkspace, setRaizWorkspace] = useState<string | null>(null);
  const [abertas, setAbertas] = useState<Set<string>>(new Set());
  const primeira = useRef(true);
  const carregarRamo = useCallback(() => {
    api.explorar(dir).then((r) => {
      const l = r.entradas.filter((e) => !esconder?.includes(e.nome));
      setEntradas(l);
      if (r.raiz_bancada) setRaizWorkspace(r.raiz_bancada);
      // na primeira leitura, as pastas pedidas já abrem (pelo nome: o caminho volta normalizado do servidor)
      if (primeira.current && abertasAntes?.length) setAbertas(new Set(l.filter((e) => e.pasta && abertasAntes.includes(e.nome)).map((e) => e.caminho)));
      primeira.current = false;
    }).catch(() => setEntradas([]));
  }, [dir]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { carregarRamo(); }, [carregarRamo, recarga]);
  useEventosCargaEntradas(entradas, setEntradas, carregarRamo, dir, raizWorkspace);
  if (!entradas) return null;
  if (!entradas.length && nivel === 0) return <>{vazio ?? <div className="vazio-grande">Pasta vazia.</div>}</>;
  const alternar = (c: string) => setAbertas((s) => { const n = new Set(s); if (n.has(c)) n.delete(c); else n.add(c); return n; });
  return (
    <>
      {entradas.map((e) => (
        <div key={e.caminho}>
          <button
            className={`ex-entrada${e.remoto ? " remoto" : ""}${e.baixando ? " baixando" : ""}`}
            style={{ paddingLeft: 8 + nivel * 16 }}
            onPointerDown={e.pasta ? undefined : arrastarArquivo(e.caminho, e.nome)}
            onClick={() => (e.pasta ? alternar(e.caminho) : abrirExplorador(raiz, e.caminho, titulo ?? nomeDe(raiz)))}
            onContextMenu={menuDe(() => itensDoArquivo(e.caminho, e.pasta, () => (e.pasta ? alternar(e.caminho) : abrirExplorador(raiz, e.caminho, titulo ?? nomeDe(raiz)))))}
            title={`${e.caminho}${e.modificado ? `\nmodificado ${dataHora(e.modificado)}` : ""}${e.remoto ? "\nNo Warp — baixa sob demanda ao abrir" : ""}`}
          >
            {e.pasta ? (abertas.has(e.caminho) ? <ChevronDown size={13} /> : <ChevronRight size={13} />) : <span style={{ width: 13 }} />}
            <Icone especie={e.especie} nome={e.nome} />
            <span className="ex-nome">{e.nome}</span>
            <BadgeRemoto entrada={e} />
            {!e.pasta && <span className="ex-meta">{tamanho(e.tamanho)}</span>}
          </button>
          {e.pasta && abertas.has(e.caminho) && <RamoPasta raiz={raiz} dir={e.caminho} nivel={nivel + 1} recarga={recarga} titulo={titulo} />}
        </div>
      ))}
    </>
  );
}

function tamanho(b: number) {
  if (b < 1024) return `${b} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(0)} KB`;
  return `${(b / 1024 / 1024).toFixed(1)} MB`;
}

/** Janela de arquivos: navega na pasta do item e mostra/edita os arquivos ali mesmo. */
export function Explorador({
  raiz,
  arquivo,
  titulo,
  aoMudarArquivo,
}: {
  raiz: string;
  arquivo?: string;
  titulo?: string;
  aoMudarArquivo?: (arquivo: string | null) => void;
}) {
  const [estado, setEstado] = useState<{ raiz: string; titulo?: string; dir: string; arquivo: string | null }>(
    () => ({ raiz, titulo, dir: arquivo ? pai(arquivo) : raiz, arquivo: arquivo ?? null }),
  );
  const aoMudarArquivoRef = useRef(aoMudarArquivo);
  aoMudarArquivoRef.current = aoMudarArquivo;
  const arquivoProp = arquivo ?? null;
  const ultimoArquivoSincRef = useRef<string | null>(arquivoProp);
  // Sincroniza quando a rota externa da janela muda (ex.: histórico do painel).
  useEffect(() => {
    if (arquivoProp !== ultimoArquivoSincRef.current) {
      ultimoArquivoSincRef.current = arquivoProp;
      setEstado((prev) => ({
        ...prev,
        dir: arquivoProp ? pai(arquivoProp) : prev.dir,
        arquivo: arquivoProp,
      }));
    }
  }, [arquivoProp]);
  // Espelha a navegação interna (`estado.arquivo`) na rota da janela para `fotografarAbertas` refletir o arquivo atual.
  useEffect(() => {
    if (estado.arquivo !== ultimoArquivoSincRef.current) {
      ultimoArquivoSincRef.current = estado.arquivo;
      aoMudarArquivoRef.current?.(estado.arquivo);
    }
  }, [estado.arquivo]);
  const [entradas, setEntradas] = useState<Entrada[]>([]);
  const [raizWorkspace, setRaizWorkspace] = useState<string | null>(null);
  const [modoLista, setModoLista] = useState<"lista" | "grade">("lista");
  const [chaveMiniatura, setChaveMiniatura] = useState(0);
  // checklist aberto como texto (o JSON cru), em vez da tela de checklist
  const [comoTexto, setComoTexto] = useState(false);
  useEffect(() => setComoTexto(false), [estado.arquivo]);

  const dir = estado?.dir;
  useEffect(() => {
    if (!dir) return;
    api.explorar(dir).then((r) => {
      setEntradas(r.entradas);
      if (r.raiz_bancada) setRaizWorkspace(r.raiz_bancada);
    }).catch((e) => { setEntradas([]); falhou(e); });
  }, [dir]);

  // o agente pode criar arquivos enquanto você olha: relê a pasta de tempos em tempos, em silêncio (o erro já
  // apareceu no carregamento). Com um arquivo aberto a lista nem aparece (a prévia vigia o arquivo dela).
  const listando = useVisivel() && !estado.arquivo;
  const reler = useCallback(() => {
    if (dir) {
      api.explorar(dir).then((r) => {
        setEntradas(r.entradas);
        if (r.raiz_bancada) setRaizWorkspace(r.raiz_bancada);
      }).catch(() => setEntradas([]));
    }
  }, [dir]);
  const aoArquivoPronto = useCallback(() => {
    setChaveMiniatura((k) => k + 1);
  }, []);
  useEventosCargaEntradas(entradas, setEntradas, reler, dir, raizWorkspace, aoArquivoPronto);
  useEffect(() => {
    if (!listando) return;
    const t = window.setInterval(reler, 5000);
    return () => window.clearInterval(t);
  }, [listando, reler]);
  // voltou para a lista (fechou o arquivo, a janela reapareceu): relê na hora
  useAoReaparecer(listando, reler);

  const entradaDoArquivo = estado.arquivo
    ? entradas.find((e) => e.caminho === estado.arquivo) ?? null
    : null;

  const sep = separador(estado.raiz);
  const relativo = estado.dir.startsWith(estado.raiz) ? estado.dir.slice(estado.raiz.length).split(/[\\/]/).filter(Boolean) : [];

  // a trilha mostra sempre o fim (a pasta onde você está); o começo é que some quando não cabe
  const trilha = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (trilha.current) trilha.current.scrollLeft = trilha.current.scrollWidth;
  }, [estado.dir, estado.arquivo]);

  // Backspace (ou Alt+←) volta: fecha o arquivo aberto, ou sobe uma pasta (sem passar da raiz). Num campo de texto
  // (a prévia edita arquivo) ou dentro do mapa o Backspace é apagar.
  const tecla = (e: React.KeyboardEvent) => {
    const voltar = (e.key === "Backspace" && !e.ctrlKey && !e.altKey) || (e.altKey && e.key === "ArrowLeft");
    if (!voltar) return;
    if (e.key === "Backspace" && estado.arquivo && ehMapa(estado.arquivo) && !comoTexto) return;
    const alvo = e.target as HTMLElement;
    if (alvo.closest("input, textarea, select, [contenteditable='true'], .cm-editor, .mapa-tela")) return;
    if (estado.arquivo) { e.preventDefault(); setEstado({ ...estado, arquivo: null }); }
    else if (estado.dir !== estado.raiz && estado.dir.startsWith(estado.raiz)) { e.preventDefault(); setEstado({ ...estado, dir: pai(estado.dir) }); }
  };

  const criarMapaNovo = async () => {
    const nome = await pedirTexto("Nome do mapa novo:", "", { titulo: "Novo mapa", confirmar: "Criar" });
    if (!nome?.trim()) return;
    const base = nome.trim().replace(/\.map\.json$/i, "").replace(/[\\/:"*?<>|]+/g, "-").trim();
    if (!base) return;
    const novoCaminho = `${estado.dir}${sep}${base}.map.json`;
    const conteudo = escreverMapa(mapaVazio(base));
    try {
      await api.criarArquivo(novoCaminho, conteudo, false);
      reler();
      setEstado({ ...estado, arquivo: novoCaminho });
    } catch (e) {
      if (String(e).toLowerCase().includes("já existe")) {
        const ok = await confirmar(`O arquivo "${base}.map.json" já existe nesta pasta. Deseja substituí-lo por um mapa vazio?`, {
          titulo: "Arquivo já existe",
          confirmar: "Substituir",
          cancelar: "Cancelar",
          perigo: true,
        });
        if (!ok) return;
        try {
          await api.criarArquivo(novoCaminho, conteudo, true);
          reler();
          setEstado({ ...estado, arquivo: novoCaminho });
        } catch (e2) {
          falhou(e2);
        }
        return;
      }
      falhou(e);
    }
  };

  const ehMapaVisual = !!(estado.arquivo && ehMapa(estado.arquivo) && !comoTexto);

  return (
    <div className="explorador" tabIndex={-1} onKeyDown={tecla}>
      {!ehMapaVisual && (
        <div className="ex-cabeca">
          <FolderOpen size={15} />
          <div className="ex-trilha rolavel" ref={trilha}>
            <button onClick={() => setEstado({ ...estado, dir: estado.raiz, arquivo: null })} title={estado.raiz}>{estado.titulo ?? nomeDe(estado.raiz)}</button>
            {relativo.map((p, i) => (
              <span key={i}>
                <span className="sep">/</span>
                <button onClick={() => setEstado({ ...estado, dir: estado.raiz + sep + relativo.slice(0, i + 1).join(sep), arquivo: null })}>{p}</button>
              </span>
            ))}
            {estado.arquivo && (<><span className="sep">/</span>
              <strong className="ex-copiavel" title={`Clique para copiar o caminho (${estado.arquivo})`} onClick={() => copiarCaminho(estado.arquivo!)}>{nomeDe(estado.arquivo)}</strong></>)}
          </div>
          {!estado.arquivo && (
            <>
              <div className="ex-modo-grupo" role="group" aria-label="Modo de exibição">
                <button
                  type="button"
                  className={`btn-icone${modoLista === "lista" ? " ativo" : ""}`}
                  title="Visualização em lista"
                  onClick={() => setModoLista("lista")}
                >
                  <List size={14} />
                </button>
                <button
                  type="button"
                  className={`btn-icone${modoLista === "grade" ? " ativo" : ""}`}
                  title="Visualização em grade (com miniaturas)"
                  onClick={() => setModoLista("grade")}
                >
                  <LayoutGrid size={14} />
                </button>
              </div>
              <button className="btn" title="Criar um mapa visual (.map.json) nesta pasta" onClick={criarMapaNovo}>
                <Plus size={13} /> Mapa
              </button>
            </>
          )}
          {/* o caminho de verdade no disco: do arquivo aberto, ou da pasta em que você está */}
          <button className="btn-icone" title={`Copiar o caminho ${estado.arquivo ? "do arquivo" : "da pasta"} (${estado.arquivo ?? estado.dir})`}
            onClick={() => copiarCaminho(estado.arquivo ?? estado.dir)}><Copy size={14} /></button>
          <MenuPasta pasta={estado.dir} classe="btn-icone"><FolderOpen size={14} /></MenuPasta>
        </div>
      )}

      {estado.arquivo && ehChecklist(estado.arquivo) && !comoTexto ? (
        <PortaoHidratacao
          key={`p:${estado.arquivo}`}
          caminho={estado.arquivo}
          raizWorkspace={raizWorkspace}
          entradaInicial={entradaDoArquivo}
          aoVoltar={() => setEstado({ ...estado, arquivo: null })}
        >
          <ChecklistTela key={estado.arquivo} caminho={estado.arquivo} raiz={estado.raiz}
            aoVoltar={() => setEstado({ ...estado, arquivo: null })} aoVerTexto={() => setComoTexto(true)} />
        </PortaoHidratacao>
      ) : estado.arquivo && ehMapa(estado.arquivo) && !comoTexto ? (
        <PortaoHidratacao
          key={`p:${estado.arquivo}`}
          caminho={estado.arquivo}
          raizWorkspace={raizWorkspace}
          entradaInicial={entradaDoArquivo}
          aoVoltar={() => setEstado({ ...estado, arquivo: null })}
        >
          <Suspense fallback={<div className="vazio-grande">Abrindo o mapa…</div>}>
            <MapaTela key={estado.arquivo} caminho={estado.arquivo} raiz={estado.raiz}
              aoVoltar={() => setEstado({ ...estado, arquivo: null })} aoVerTexto={() => setComoTexto(true)} />
          </Suspense>
        </PortaoHidratacao>
      ) : estado.arquivo && ehCanvas(estado.arquivo) && !comoTexto ? (
        <PortaoHidratacao
          key={`p:${estado.arquivo}`}
          caminho={estado.arquivo}
          raizWorkspace={raizWorkspace}
          entradaInicial={entradaDoArquivo}
          aoVoltar={() => setEstado({ ...estado, arquivo: null })}
        >
          <TelaCanvas
            key={estado.arquivo}
            caminho={estado.arquivo}
            aoVoltar={() => setEstado({ ...estado, arquivo: null })}
            aoVerTexto={() => setComoTexto(true)}
            aoConverter={(novoCaminho) => { reler(); setEstado({ ...estado, arquivo: novoCaminho }); }}
          />
        </PortaoHidratacao>
      ) : estado.arquivo ? (
        <Previa
          key={estado.arquivo}
          caminho={estado.arquivo}
          raizWorkspace={raizWorkspace}
          entradaInicial={entradaDoArquivo}
          aoVoltar={() => setEstado({ ...estado, arquivo: null })}
          aoVerChecklist={ehChecklist(estado.arquivo) ? () => setComoTexto(false) : undefined}
          aoVerMapa={ehMapa(estado.arquivo) ? () => setComoTexto(false) : undefined}
        />
      ) : modoLista === "grade" ? (
        <div className="ex-lista ex-grade">
          {estado.dir !== estado.raiz && (
            <button className="ex-grade-item" onClick={() => setEstado({ ...estado, dir: pai(estado.dir) })}>
              <div className="ex-grade-placeholder icone"><ArrowUp size={24} /></div>
              <div className="ex-grade-rodape"><span className="ex-nome">..</span></div>
            </button>
          )}
          {entradas.map((e) => (
            <button
              key={e.caminho}
              className={`ex-grade-item${e.remoto ? " remoto" : ""}${e.baixando ? " baixando" : ""}`}
              onPointerDown={e.pasta ? undefined : arrastarArquivo(e.caminho, e.nome)}
              onClick={() => setEstado({ ...estado, ...(e.pasta ? { dir: e.caminho, arquivo: null } : { arquivo: e.caminho }) })}
              onContextMenu={menuDe(() => itensDoArquivo(e.caminho, e.pasta, () => setEstado({ ...estado, ...(e.pasta ? { dir: e.caminho, arquivo: null } : { arquivo: e.caminho }) })))}
              title={`${e.caminho}${e.modificado ? `\nmodificado ${dataHora(e.modificado)}` : ""}${e.remoto ? "\nNo Warp — baixa sob demanda ao abrir" : ""}`}
            >
              <MiniaturaEntrada entrada={e} chaveRecarga={chaveMiniatura} />
              <div className="ex-grade-rodape">
                <span className="ex-nome">{e.nome}</span>
                <div className="ex-grade-meta">
                  <BadgeRemoto entrada={e} />
                  {!e.pasta && <span className="ex-meta">{tamanho(e.tamanho)}</span>}
                </div>
              </div>
            </button>
          ))}
          {entradas.length === 0 && <div className="vazio-grande ex-grade-vazio">Pasta vazia. Arraste arquivos para a página do documento.</div>}
        </div>
      ) : (
        <div className="ex-lista">
          {estado.dir !== estado.raiz && (
            <button className="ex-entrada" onClick={() => setEstado({ ...estado, dir: pai(estado.dir) })}>
              <ArrowUp size={15} /> <span className="ex-nome">..</span>
            </button>
          )}
          {entradas.map((e) => (
            <button
              key={e.caminho}
              className={`ex-entrada${e.remoto ? " remoto" : ""}${e.baixando ? " baixando" : ""}`}
              onPointerDown={e.pasta ? undefined : arrastarArquivo(e.caminho, e.nome)}
              onClick={() => setEstado({ ...estado, ...(e.pasta ? { dir: e.caminho, arquivo: null } : { arquivo: e.caminho }) })}
              onContextMenu={menuDe(() => itensDoArquivo(e.caminho, e.pasta, () => setEstado({ ...estado, ...(e.pasta ? { dir: e.caminho, arquivo: null } : { arquivo: e.caminho }) })))}
              title={`${e.caminho}${e.modificado ? `\nmodificado ${dataHora(e.modificado)}` : ""}${e.remoto ? "\nNo Warp — baixa sob demanda ao abrir" : ""}`}
            >
              <Icone especie={e.especie} nome={e.nome} />
              <span className="ex-nome">{e.nome}</span>
              <BadgeRemoto entrada={e} />
              {!e.pasta && <span className="ex-meta">{tamanho(e.tamanho)}</span>}
              {e.modificado && <span className="ex-meta">{dataHora(e.modificado)}</span>}
            </button>
          ))}
          {entradas.length === 0 && <div className="vazio-grande">Pasta vazia. Arraste arquivos para a página do documento.</div>}
        </div>
      )}
    </div>
  );
}

function TelaCanvas({ caminho, aoVoltar, aoVerTexto, aoConverter }: {
  caminho: string;
  aoVoltar: () => void;
  aoVerTexto: () => void;
  aoConverter: (novoCaminho: string) => void;
}) {
  const [convertendo, setConvertendo] = useState(false);
  const [destinoExiste, setDestinoExiste] = useState(false);
  const nome = nomeDe(caminho);
  const tituloPadrao = nome.replace(/\.canvas$/i, "");
  const destino = caminho.replace(/\.canvas$/i, ".map.json");

  useEffect(() => {
    let vivo = true;
    api.infoArquivo(destino)
      .then(() => { if (vivo) setDestinoExiste(true); })
      .catch(() => { if (vivo) setDestinoExiste(false); });
    return () => { vivo = false; };
  }, [destino]);

  const converter = async () => {
    setConvertendo(true);
    try {
      const resp = await fetch(urlDoArquivo(caminho), { cache: "no-store" });
      if (!resp.ok) throw new Error(`Não consegui ler ${nome}.`);
      const texto = await resp.text();
      const { mapa } = converterCanvasParaMapa(texto, tituloPadrao);
      const conteudo = escreverMapa(mapa);
      try {
        await api.criarArquivo(destino, conteudo, false);
      } catch (e) {
        if (!String(e).toLowerCase().includes("já existe")) throw e;
        setDestinoExiste(true);
        const ok = await confirmar(`O arquivo "${nomeDe(destino)}" já existe nesta pasta. Deseja substituí-lo com a nova conversão?`, {
          titulo: "Arquivo já existe",
          confirmar: "Substituir",
          cancelar: "Cancelar",
          perigo: true,
        });
        if (!ok) return;
        await api.criarArquivo(destino, conteudo, true);
      }
      avisar(`Convertido para ${nomeDe(destino)}`);
      aoConverter(destino);
    } catch (e) {
      falhou(e);
    } finally {
      setConvertendo(false);
    }
  };

  return (
    <div className="ex-previa">
      <div className="ex-barra">
        <button className="btn" onClick={aoVoltar}><ArrowLeft size={14} /> Pasta</button>
        <span style={{ flex: 1 }} />
        <button className="btn-icone" title="Ver o JSON" onClick={aoVerTexto}><Braces size={14} /></button>
      </div>
      <div className="ex-conteudo" style={{ padding: 24 }}>
        <div className="mp-canvas-cartao">
          <Network size={28} style={{ color: "var(--acento)" }} />
          <h3>Arquivo JSON Canvas ({nome})</h3>
          <p>
            O formato nativo de mapas do atelier é <code>.map.json</code>. Converta para criar{" "}
            <strong>{nomeDe(destino)}</strong> nesta mesma pasta sem apagar o <code>.canvas</code> original.
          </p>
          <div className="mp-canvas-acoes">
            {destinoExiste && (
              <button className="btn primario" onClick={() => aoConverter(destino)}>
                <Network size={14} /> Abrir {nomeDe(destino)} existente
              </button>
            )}
            <button className={destinoExiste ? "btn" : "btn primario"} disabled={convertendo} onClick={converter}>
              <Network size={14} /> {convertendo ? "Convertendo…" : "Converter para .map.json e abrir"}
            </button>
            <button className="btn" onClick={aoVerTexto}><Braces size={14} /> Ver JSON</button>
          </div>
        </div>
      </div>
    </div>
  );
}

function Previa({
  caminho,
  raizWorkspace,
  entradaInicial,
  aoVoltar,
  aoVerChecklist,
  aoVerMapa,
}: {
  caminho: string;
  raizWorkspace?: string | null;
  entradaInicial?: Entrada | null;
  aoVoltar: () => void;
  aoVerChecklist?: () => void;
  aoVerMapa?: () => void;
}) {
  const [info, setInfo] = useState<Pick<InfoArquivo, "especie" | "tamanho" | "modificado" | "ver"> | null>(null);
  const [hidratacao, setHidratacao] = useState<RespostaHidratacao202 | null>(null);
  const [tentandoHidratar, setTentandoHidratar] = useState(false);
  const remotoInicialRef = useRef(Boolean(entradaInicial?.remoto || entradaInicial?.baixando));
  const [texto, setTexto] = useState<string | null>(null);
  const [editado, setEditado] = useState<string | null>(null);
  const [editando, setEditando] = useState(false);
  const [mudouFora, setMudouFora] = useState(false);
  const ehCsv = /\.(csv|tsv)$/i.test(caminho);
  const [tabela, setTabela] = useState(true);
  const dados = formatoDoArquivo(caminho);
  // arquivo de dados visto como texto corrido (é onde os comentários aparecem)
  const [corrido, setCorrido] = useState(false);
  const [versao, setVersao] = useState(0);
  const modRef = useRef<string | null>(null);
  // o que está no disco e o que está no editor, em dia mesmo no meio de uma gravação ou leitura
  const textoRef = useRef<string | null>(null);
  const editadoRef = useRef<string | null>(null);
  const mudarTexto = useCallback((v: string) => { textoRef.current = v; setTexto(v); }, []);
  const mudarEditado = useCallback((v: string | null) => { editadoRef.current = v; setEditado(v); }, []);
  const temPendencia = useCallback(() => editadoRef.current != null && editadoRef.current !== textoRef.current, []);
  // as gravações andam em fila: uma nova não parte antes de a anterior trazer a data do arquivo
  const fila = useRef<Promise<boolean>>(Promise.resolve(true));
  const gravando = useRef(0);
  // o que o disco tem e o editor não mostra: a marca BOM e, nos textos fora o .md, a quebra do Windows
  const bom = useRef(false);
  const crlf = useRef(false);
  const [utf8, setUtf8] = useState(true);
  const utf8Ref = useRef(true);
  const mudarUtf8 = useCallback((v: boolean) => { utf8Ref.current = v; setUtf8(v); }, []);
  // o editor dos .md: depois de aberto fica montado (cursor e desfazer), escondido enquanto se vê
  const editorMd = useRef<EditorMd | null>(null);
  const [mdAberto, setMdAberto] = useState(false);
  const [conflitos, setConflitos] = useState(0);
  const conflitosRef = useRef(0);
  const mudarConflitos = useCallback((n: number) => { conflitosRef.current = n; setConflitos(n); }, []);
  const [entrou, setEntrou] = useState(0); // quando a última mudança de fora entrou no editor (para o aviso)
  useEffect(() => {
    if (!entrou) return;
    const t = window.setTimeout(() => setEntrou(0), 6000);
    return () => window.clearTimeout(t);
  }, [entrou]);
  const leitura = useRef(0);
  const [salvoAs, setSalvoAs] = useState<string | null>(null);
  const [auto, setAuto] = useState<{ auto_salvar: string; atraso_ms: number }>({ auto_salvar: "desligado", atraso_ms: 1000 });
  useEffect(() => { api.preferencias().then((p) => setAuto(p.editor)).catch(() => {}); }, []);
  const visivel = useVisivel();

  const ehTexto = info && ["texto", "markdown", "html", "diagrama"].includes(info.especie);
  const carregar = useCallback(async () => {
    const n = ++leitura.current;
    const antes = modRef.current;

    if (remotoInicialRef.current) {
      remotoInicialRef.current = false;
      const rel = caminhoRelativoNoWorkspace(raizWorkspace ?? null, caminho);
      if (rel) {
        const resH = await api.syncHidratar(rel, undefined, 250);
        if (n !== leitura.current) return;
        if (!resH.local) {
          setHidratacao(resH.hidratacao);
          setInfo(null);
          return;
        }
      }
    }

    const resInfo = await api.infoArquivoStatus(caminho);
    if (n !== leitura.current) return;
    if (!resInfo.local) {
      setHidratacao(resInfo.hidratacao);
      setInfo(null);
      return;
    }
    setHidratacao(null);
    const i = resInfo;
    const ler = ["texto", "markdown", "html", "diagrama"].includes(i.especie);
    const grande = ler && i.tamanho > (formatoDoArquivo(caminho) || i.especie === "texto" ? DADOS_MAXIMO : TEXTO_MAXIMO);
    let novo: string | null = null;
    if (ler && !grande) {
      const r = await fetch(urlDoArquivo(caminho), { cache: "no-store" });
      if (r.status === 202) {
        const payload = (await r.json().catch(() => null)) as RespostaHidratacao202 | null;
        if (n !== leitura.current) return;
        if (payload) {
          setHidratacao(payload);
          setInfo(null);
          return;
        }
      }
      if (!r.ok) throw new Error(`Não consegui ler ${nomeDe(caminho)}.`);
      const lido = decodificar(await r.arrayBuffer());
      if (n !== leitura.current) return; // já há uma leitura mais nova
      const md = i.especie === "markdown";
      const windows = !md && quebraDe(lido.texto) === "\r\n";
      // o editor de .md aberto recebe a mudança sem perder o que está sendo escrito
      const ed = md ? editorMd.current : null;
      if (ed && textoRef.current != null) {
        // gravamos durante a leitura: o que veio pode ser o de antes; a próxima conferência resolve
        if (gravando.current > 0 || modRef.current !== antes) return;
        mudarUtf8(lido.utf8);
        if (!lido.utf8) return; // regravado noutra codificação: não entra no editor, e o salvar recusa
        bom.current = lido.bom;
        if (lido.texto !== textoRef.current) {
          ed.receber(textoRef.current, lido.texto);
          setEntrou(Date.now());
        }
        mudarTexto(lido.texto);
        mudarEditado(ed.texto() === lido.texto ? null : ed.texto());
        modRef.current = i.modificado;
        setInfo(i);
        setVersao((v) => v + 1);
        setMudouFora(false);
        return;
      }
      novo = windows ? lido.texto.replace(/\r\n/g, "\n") : lido.texto;
      if (!temPendencia()) { bom.current = lido.bom; crlf.current = windows; mudarUtf8(lido.utf8); }
    }
    if (n !== leitura.current) return;
    // há o que salvar (talvez digitado durante a leitura): não troca o texto nem a data, para não gravar por cima
    if (temPendencia()) {
      if (i.modificado !== modRef.current) setMudouFora(true);
      return;
    }
    setInfo(i);
    modRef.current = i.modificado;
    if (grande) { textoRef.current = null; setTexto(null); return; }
    if (novo != null) { mudarTexto(novo); mudarEditado(null); }
    setVersao((v) => v + 1);
    setMudouFora(false);
  }, [caminho, raizWorkspace, temPendencia, mudarTexto, mudarEditado, mudarUtf8]);

  const tentarHidratarNovamente = useCallback(async () => {
    setTentandoHidratar(true);
    try {
      if (hidratacao?.caminho_relativo) {
        const resH = await api.syncHidratar(hidratacao.caminho_relativo, undefined, 300);
        if (!resH.local) {
          setHidratacao(resH.hidratacao);
          return;
        }
      }
      await carregar();
    } catch (e) {
      falhou(e);
    } finally {
      setTentandoHidratar(false);
    }
  }, [hidratacao?.caminho_relativo, carregar]);

  useEffect(() => { carregar().catch(falhou); }, [carregar]);

  // Enquanto aguarda hidratação (202), acompanha progresso ao vivo e abre a prévia assim que `arquivo_pronto` chegar
  useEffect(() => {
    if (!hidratacao) return;
    const aoRede = (ev: Event) => {
      const d = (ev as CustomEvent<EventoRedeTela>).detail;
      if (!d) return;
      const bateUuid = !!d.arquivo_uuid && d.arquivo_uuid === hidratacao.arquivo_uuid;
      const bateCaminho = !!d.caminho_relativo && d.caminho_relativo === hidratacao.caminho_relativo;
      if (!bateUuid && !bateCaminho) return;

      if (d.evento === "arquivo_progresso") {
        setHidratacao((prev) =>
          prev
            ? {
                ...prev,
                status: "baixando",
                par_online: true,
                bytes_baixados: d.bytes_baixados ?? prev.bytes_baixados,
                tamanho_bytes: d.tamanho_bytes ?? prev.tamanho_bytes,
                progresso_pct: Math.max(0, Math.min(100, Math.round(d.progresso_pct ?? prev.progresso_pct))),
              }
            : prev,
        );
      } else if (d.evento === "arquivo_pronto") {
        setHidratacao(null);
        carregar().catch(falhou);
      }
    };
    window.addEventListener("atelier:rede", aoRede);
    return () => window.removeEventListener("atelier:rede", aoRede);
  }, [hidratacao, carregar]);

  // o agente pediu para abrir este arquivo, que já está aberto: relê
  useEffect(() => {
    const f = (e: Event) => {
      const alvo = (e as CustomEvent<string>).detail ?? "";
      if (alvo.replaceAll("\\", "/").toLowerCase() === caminho.replaceAll("\\", "/").toLowerCase()) carregar().catch(falhou);
    };
    window.addEventListener("atelier:recarregar-arquivo", f);
    return () => window.removeEventListener("atelier:recarregar-arquivo", f);
  }, [carregar, caminho]);

  // mudou fora (o agente editou)? recarrega sozinho, a não ser que você esteja com edição pendente
  const pendente = editado != null && editado !== texto;
  const verificar = useCallback(async () => {
    if (gravando.current > 0 || hidratacao != null) return;
    try {
      const antes = modRef.current;
      const res = await api.infoArquivoStatus(caminho);
      if (!res.local) {
        setHidratacao(res.hidratacao);
        return;
      }
      const i = res;
      // a data que mudou pode ser a da nossa própria gravação
      if (gravando.current > 0 || modRef.current !== antes) return;
      if (i.modificado !== modRef.current) {
        if (pendente && !editorMd.current) setMudouFora(true);
        else carregar().catch(falhou);
      }
    } catch { /* arquivo sumiu */ }
  }, [caminho, hidratacao, pendente, carregar]);
  // escondida, não vigia; ao reaparecer confere na hora
  useEffect(() => {
    if (!visivel || hidratacao != null) return;
    const t = window.setInterval(verificar, 2500);
    return () => window.clearInterval(t);
  }, [visivel, hidratacao, verificar]);
  useAoReaparecer(visivel && hidratacao == null, verificar);

  // o marked só é baixado quando aparece um Markdown
  const [md, setMd] = useState<typeof import("marked") | null>(null);
  const ehMarkdown = info?.especie === "markdown";
  useEffect(() => {
    if (ehMarkdown && !md) import("marked").then(setMd).catch(falhou);
  }, [ehMarkdown, md]);
  // o HTML que vai para a moldura: Markdown com os blocos ```mermaid já desenhados, ou o arquivo .mmd inteiro
  const ehDiagrama = info?.especie === "diagrama";
  const fonte = editado ?? texto;
  const [desenhado, setDesenhado] = useState<string | null>(null);
  useEffect(() => {
    // escrevendo um .md a moldura não está na tela: redesenha ao voltar para "Ver"
    if (fonte == null || (ehMarkdown && editando) || (!ehDiagrama && !(ehMarkdown && md))) return;
    let vivo = true;
    const t = window.setTimeout(() => {
      const p = ehDiagrama ? diagramaHtml(fonte) : comDiagramas(md!.marked.parse(fonte, { async: false }) as string);
      p.then((h) => { if (vivo) setDesenhado(h); }).catch(falhou);
    }, desenhado == null ? 0 : 300);
    return () => { vivo = false; window.clearTimeout(t); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fonte, ehDiagrama, ehMarkdown, md, editando]);

  // salvar não sai do modo editar. `avisando`: o botão e o Ctrl+S; o auto-salvar só atualiza o "salvo às" da barra
  const salvar = useCallback((avisando = false, repetir = true): Promise<boolean> => {
    gravando.current++;
    let mudouNoDisco = false;
    fila.current = fila.current.then(async () => {
      const conteudo = editadoRef.current;
      if (conteudo == null || conteudo === textoRef.current) return true;
      if (!utf8Ref.current) {
        if (avisando) avisar("O arquivo não está em UTF-8: salvar aqui estragaria os acentos.");
        return false;
      }
      if (conflitosRef.current) {
        if (avisando) avisar("Antes de salvar, escolha: manter a sua versão ou pegar a do agente.");
        return false;
      }
      const disco = comBom(crlf.current ? conteudo.replace(/\n/g, "\r\n") : conteudo, bom.current);
      try {
        const r = await api.salvarArquivo(caminho, disco, modRef.current);
        modRef.current = r.modificado;
        mudarTexto(conteudo);
        // o que foi digitado durante a gravação continua pendente, para o próximo salvamento
        if (editadoRef.current === conteudo) mudarEditado(null);
        setInfo((i) => i && { ...i, modificado: r.modificado, tamanho: new Blob([disco]).size });
        setSalvoAs(new Date().toLocaleTimeString("pt-BR"));
        window.dispatchEvent(new CustomEvent("atelier:arquivo-salvo", { detail: { caminho } }));
        if (avisando) avisar(`Salvo: ${nomeDe(caminho)}`);
        return true;
      } catch (e) {
        if (String(e).includes("mudou enquanto")) {
          // no editor de .md as duas mudanças se juntam; nos outros, a escolha é recarregar
          if (editorMd.current && repetir) { mudouNoDisco = true; return false; }
          if (!editorMd.current) setMudouFora(true);
        }
        falhou(e);
        return false;
      }
    }).finally(() => { gravando.current--; });
    return fila.current.then(async (ok) => {
      if (!mudouNoDisco) return ok;
      await carregar().catch(falhou);
      return salvar(avisando, false);
    });
  }, [caminho, mudarTexto, mudarEditado, carregar]);

  // auto-salvar "depois de uma pausa" (nunca por cima de uma mudança feita fora)
  useEffect(() => {
    if (auto.auto_salvar !== "atraso" || !pendente || mudouFora || conflitos) return;
    const t = window.setTimeout(() => salvar(), Math.max(200, auto.atraso_ms));
    return () => window.clearTimeout(t);
  }, [editado, auto, pendente, mudouFora, conflitos, salvar]);

  // "ao sair do arquivo": trocar de janela também conta
  useEffect(() => {
    if (auto.auto_salvar !== "foco") return;
    const f = () => { if (pendente && !mudouFora) salvar(); };
    window.addEventListener("blur", f);
    return () => window.removeEventListener("blur", f);
  }, [auto, pendente, mudouFora, salvar]);

  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      // editando e já salvo, o Ctrl+S continua sendo nosso (não o "salvar página" do navegador)
      if (e.ctrlKey && e.key.toLowerCase() === "s" && (pendente || editando)) { e.preventDefault(); salvar(true); }
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [pendente, editando, salvar]);

  // comentários: markdown, texto e HTML, vendo (não editando)
  const comoTabela = !!info && ehCsv && tabela && info.especie === "texto";
  // o arquivo de dados ou texto grande só abre no visualizador (sem editar nem comentar)
  const soVisor = !!info && (!!dados || info.especie === "texto") && info.tamanho > TEXTO_MAXIMO;
  const comentavel = !!info && !editando && !comoTabela && !soVisor
    && ((texto != null && ["markdown", "texto", "html"].includes(info.especie)) || info.especie === "pdf");
  const { dados: coments, mexer } = useComentarios(caminho, comentavel);
  const [margem, setMargem] = useState<boolean | null>(null);
  const [focoC, setFocoC] = useState<number | null>(null);
  const moldura = useRef<HTMLIFrameElement | null>(null);
  const noVisor = !!dados && info?.especie === "texto" && !editando && !corrido;
  const verMargem = comentavel && !noVisor && (margem ?? false);
  const grifar = useCallback(() => enviarGrifos(moldura.current, coments.comentarios), [coments]);
  useEffect(() => { grifar(); }, [grifar]);
  useEffect(() => {
    const f = (ev: MessageEvent) => {
      if (!moldura.current || ev.source !== moldura.current.contentWindow) return;
      const d = ev.data as { atelier?: string; trecho?: string; antes?: string; depois?: string; comentario?: string; id?: number } | null;
      if (!d || typeof d !== "object") return;
      if (d.atelier === "comentar" && typeof d.trecho === "string" && d.comentario?.trim()) {
        // escrito na caixinha dentro do texto: já salva (a lista nova volta para a moldura e vira grifo)
        mexer("criar", { trecho: d.trecho, antes: d.antes ?? "", depois: d.depois ?? "", comentario: d.comentario }).then((r) => {
          if (r?.id != null) setFocoC(r.id);
        });
      } else if (d.atelier === "comentario-clicado" && typeof d.id === "number") {
        // o comentário aparece no próprio grifo; a lista do lado só abre pelo botão
        setFocoC(d.id);
      } else if (d.atelier === "comentar-pronto") grifar();
    };
    window.addEventListener("message", f);
    return () => window.removeEventListener("message", f);
  }, [grifar, mexer]);
  // na lista, clicar no aberto recolhe de novo; nos outros, abre e leva ao trecho
  const irPara = (id: number) => {
    if (focoC === id) { setFocoC(null); return; }
    setFocoC(id);
    moldura.current?.contentWindow?.postMessage({ atelier: "ir", id }, "*");
  };

  if (hidratacao) {
    return (
      <PainelHidratacao
        caminho={caminho}
        hidratacao={hidratacao}
        tentando={tentandoHidratar}
        aoVoltar={aoVoltar}
        aoTentarNovamente={() => void tentarHidratarNovamente()}
      />
    );
  }
  if (!info) return <div className="vazio-grande">Abrindo…</div>;
  // CSV/TSV abre como tabela; "Editar" volta para o texto. Texto abre para ler (e comentar); "Editar" edita.
  const mostrarEditor = ehTexto && editando && !comoTabela;
  const comEditorMd = mdAberto && ehMarkdown && texto != null;
  const origemApi = BASE.replace(/\/api\/?$/, "");
  const ext = caminho.split(".").pop()?.toLowerCase();

  return (
    // data-pendente: o painel não põe esta janela para dormir (bancada escondida) com mudança não salva
    <div className="ex-previa" data-pendente={pendente ? "1" : undefined}>
      <div className="ex-barra">
        <button
          className="btn"
          onClick={async () => {
            if (pendente && auto.auto_salvar !== "desligado" && !mudouFora && !conflitos) { if (await salvar()) aoVoltar(); return; }
            if (!pendente || await confirmar("Descartar as mudanças não salvas?", { confirmar: "Descartar", perigo: true })) aoVoltar();
          }}
        >
          <ArrowLeft size={14} /> Pasta
        </button>
        <span className="ex-meta">{tamanho(info.tamanho)}{info.modificado ? ` · modificado ${dataHora(info.modificado)}` : ""}</span>
        <span style={{ flex: 1 }} />
        {linkDoArquivo(caminho) && (
          <button className="btn-icone" title={`Copiar o link deste arquivo (${linkDoArquivo(caminho)}): abre aqui de qualquer lugar`}
            onClick={() => copiarLink(linkDoArquivo(caminho)!)}><Link2 size={14} /></button>
        )}
        {aoVerChecklist && <button className="btn" onClick={aoVerChecklist}><ListChecks size={14} /> Ver como checklist</button>}
        {aoVerMapa && <button className="btn" onClick={aoVerMapa}><Network size={14} /> Ver como mapa</button>}
        {comentavel && (
          <BotaoComentarios abertos={coments.abertos} total={coments.comentarios.length} aberto={verMargem}
            alternar={() => { if (noVisor) setCorrido(true); setMargem(!verMargem); }} />
        )}
        {dados && corrido && !editando && <button className="btn" onClick={() => setCorrido(false)}><Braces size={14} /> Visualizador</button>}
        {ehTexto && !soVisor && !(ehCsv && info.especie === "texto") && (
          <button className="btn" disabled={!utf8} title={utf8 ? undefined : "O arquivo não está em UTF-8: editar aqui estragaria os acentos. Abra no programa padrão."}
            onClick={() => {
              if (!editando && ehMarkdown) { setMdAberto(true); setDesenhado(null); }
              setEditando(!editando);
            }}>{editando ? <><Eye size={14} /> Ver</> : <><Pencil size={14} /> Editar</>}</button>
        )}
        {ehCsv && info.especie === "texto" && (
          <button className="btn" onClick={() => { setTabela(!tabela); setEditando(tabela); }}>{tabela ? <><Pencil size={14} /> Editar</> : <><Table size={14} /> Tabela</>}</button>
        )}
        {/* sem roubar o foco: o cursor fica no editor */}
        {pendente && <button className="btn primario" onMouseDown={(e) => e.preventDefault()} onClick={() => salvar(true)}><Save size={14} /> Salvar <kbd>Ctrl S</kbd></button>}
        {!pendente && ehTexto && (salvoAs
          ? <span className="ex-meta">salvo às {salvoAs}</span>
          : auto.auto_salvar !== "desligado" && <span className="ex-meta">auto-salvar ligado</span>)}
        <button className="btn-icone" title="Recarregar" onClick={() => carregar().catch(falhou)}><RefreshCw size={14} /></button>
        <button className="btn-icone" title="Abrir no programa padrão" onClick={() => api.abrirArquivo(caminho).catch(falhou)}><FolderOpen size={14} /></button>
      </div>
      {conflitos > 0 ? (
        <div className="aviso-lixeira md-aviso" style={{ margin: "8px 10px 0" }} role="alert">
          Você e o agente mexeram {conflitos > 1 ? `nas mesmas linhas (${conflitos} trechos marcados` : "na mesma linha (marcada"} em amarelo).
          <button className="btn" onClick={() => { editorMd.current?.manterMeu(); editorMd.current?.focar(); }}>Manter a minha</button>
          <button className="btn" onClick={() => { editorMd.current?.pegarDoAgente(); editorMd.current?.focar(); }}>Pegar a do agente</button>
        </div>
      ) : entrou > 0 && mostrarEditor && (
        <div className="md-entrou" role="status">O arquivo mudou fora daqui (talvez o agente): a mudança entrou no texto.</div>
      )}
      {mudouFora && (
        <div className="aviso-lixeira" style={{ margin: "8px 10px 0" }}>
          O arquivo mudou fora daqui (talvez o agente).
          <button className="btn" onClick={() => { mudarEditado(null); carregar().catch(falhou); }}>Recarregar e perder a edição</button>
        </div>
      )}
      <div className={`ex-corpo${verMargem ? " com-margem" : ""}`}>
      <div className="ex-conteudo">
        {comEditorMd && (
          <Suspense fallback={mostrarEditor ? <div className="vazio-grande">Abrindo o editor…</div> : null}>
            <EditorMarkdown
              inicial={texto} pasta={pai(caminho)} oculto={!mostrarEditor} api={editorMd}
              aoMudar={(v) => mudarEditado(v === textoRef.current ? null : v)}
              aoConflito={mudarConflitos}
              aoSair={() => { if (auto.auto_salvar === "foco" && temPendencia() && !mudouFora) salvar(); }}
            />
          </Suspense>
        )}
        {comEditorMd && mostrarEditor ? null : mostrarEditor && !ehMarkdown && texto != null ? (
          <textarea
            className="ex-editor"
            spellCheck={false}
            value={editado ?? texto}
            onChange={(e) => mudarEditado(e.target.value)}
            onBlur={() => { if (auto.auto_salvar === "foco" && pendente && !mudouFora) salvar(); }}
            onKeyDown={(e) => {
              if (e.key === "Tab") {
                e.preventDefault();
                const t = e.currentTarget, ini = t.selectionStart, fim = t.selectionEnd, v = editado ?? texto;
                mudarEditado(v.slice(0, ini) + "  " + v.slice(fim));
                requestAnimationFrame(() => { t.selectionStart = t.selectionEnd = ini + 2; });
              }
            }}
          />
        ) : comoTabela && texto != null ? (
          <Planilha texto={editado ?? texto} />
        ) : info.especie === "planilha" ? (
          <Planilha key={versao} url={urlDoArquivo(caminho) + `&v=${versao}`} />
        ) : info.especie === "documento" && ext === "docx" ? (
          <DocumentoWord key={versao} url={urlDoArquivo(caminho) + `&v=${versao}`} />
        ) : (info.especie === "markdown" || info.especie === "diagrama") && texto != null ? (
          desenhado != null && <Moldura html={desenhado} base={info.ver ? origemApi + info.ver : undefined} frame={moldura} aoCarregar={grifar} />
        ) : noVisor && texto != null ? (
          <Suspense fallback={<div className="vazio-grande">Abrindo…</div>}><VisorDados texto={editado ?? texto} formato={dados} /></Suspense>
        ) : info.especie === "texto" && texto != null ? (
          soVisor
            ? <Suspense fallback={<div className="vazio-grande">Abrindo…</div>}><VisorTexto texto={texto} /></Suspense>
            : <Moldura html={`<pre class="txt">${escaparHtml(editado ?? texto)}</pre>`} frame={moldura} aoCarregar={grifar} />
        ) : info.especie === "html" ? (
          // pelo caminho da pasta (CSS, imagens e scripts relativos funcionam), com o script de comentar
          <iframe key={versao} ref={moldura} onLoad={grifar} className="ex-moldura"
            src={info.ver ? `${origemApi}${info.ver}?comentar=1&v=${versao}` : urlDoArquivo(caminho) + `&v=${versao}`}
            sandbox="allow-scripts allow-popups allow-forms" title="HTML" />
        ) : info.especie === "pdf" ? (
          <Pdf key={versao} url={urlDoArquivo(caminho) + `&v=${versao}`} comentarios={coments.comentarios} foco={focoC}
            aoComentar={(c) => { mexer("criar", c).then((r) => { if (r?.id != null) setFocoC(r.id); }); }}
            aoClicarComentario={(id) => { setFocoC(id); setMargem(true); }} />
        ) : info.especie === "imagem" ? (
          <ImagemComZoom key={versao} src={urlDoArquivo(caminho) + `&v=${versao}`} nome={nomeDe(caminho)}
            aoClicar={() => verImagem([{ src: urlDoArquivo(caminho) + `&v=${versao}`, nome: nomeDe(caminho) }])} />
        ) : info.especie === "video" ? (
          <div className="ex-centro"><video src={urlDoArquivo(caminho)} controls /></div>
        ) : info.especie === "audio" ? (
          <div className="ex-centro"><audio src={urlDoArquivo(caminho)} controls /></div>
        ) : (
          <div className="vazio-grande">
            {info.especie === "documento"
              ? `Arquivo .${ext} não tem visualização aqui (só .docx).`
              : "Sem pré-visualização para este tipo de arquivo."}
            <div style={{ marginTop: 12 }}><button className="btn primario" onClick={() => api.abrirArquivo(caminho).catch(falhou)}>Abrir no programa padrão</button></div>
          </div>
        )}
      </div>
      {verMargem && (
        <MargemComentarios dados={coments} mexer={mexer} foco={focoC} aoIr={irPara} />
      )}
      </div>
    </div>
  );
}

/** O script de comentar (do núcleo: /api/comentar.js), buscado uma vez e embutido na moldura. */
let scriptComentar = "";
const buscandoScript = fetch(`${BASE}/comentar.js`).then((r) => r.text()).then((t) => { scriptComentar = t; }).catch(() => {});
function useScriptComentar() {
  const [s, setS] = useState(scriptComentar);
  useEffect(() => { if (!s) buscandoScript.then(() => setS(scriptComentar)); }, [s]);
  return s;
}

function escaparHtml(s: string) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** Markdown renderizado numa caixa isolada (sem script, sem acesso ao atelier), com as cores do tema. */
function Moldura({ html, base, frame, aoCarregar }: { html: string; base?: string; frame?: React.MutableRefObject<HTMLIFrameElement | null>; aoCarregar?: () => void }) {
  const comentar = useScriptComentar();
  const emojis = useFonteEmojis(html);
  const cs = getComputedStyle(document.documentElement);
  const v = (n: string) => cs.getPropertyValue(`--${n}`).trim();
  const doc = `<!doctype html><html><head><meta charset="utf-8"><base target="_blank"${base ? ` href="${base.replace(/"/g, "%22")}"` : ""}>${repasseDaMoldura()}${scriptDaMoldura(comentar)}<style>${emojis ?? ""}
    body{margin:0;padding:18px 22px 40px;font:14.5px/1.65 "Atelier Emoji","Inter Variable","Segoe UI",system-ui,sans-serif;color:${v("texto")};background:${v("bg")}}
    h1,h2,h3{font-family:"Atelier Emoji","Fraunces Variable",Georgia,serif;font-weight:600;line-height:1.25;margin:1.2em 0 .4em}
    h1{font-size:26px} h2{font-size:21px} h3{font-size:17px}
    a{color:${v("acento")}} code{background:${v("codigo")};padding:1px 5px;border-radius:5px;font:12.5px "Atelier Emoji","Cascadia Code",Consolas,monospace}
    pre{background:${v("codigo")};padding:12px 14px;border-radius:9px;overflow:auto} pre code{background:none;padding:0}
    blockquote{border-left:3px solid ${v("acento")};margin:.6em 0;padding:2px 14px;color:${v("texto-2")}}
    table{border-collapse:collapse} td,th{border:1px solid ${v("borda-forte")};padding:5px 9px}
    img{max-width:100%} hr{border:0;border-top:1px dashed ${v("borda-forte")}}
    ${cssDiagrama}
    pre.txt{margin:0;padding:0;background:none;white-space:pre-wrap;word-break:break-word;font:13px/1.55 "Atelier Emoji","Cascadia Code",Consolas,monospace}
  </style></head><body>${html}</body></html>`;
  if (emojis == null) return null;
  return <iframe ref={frame} onLoad={aoCarregar} className="ex-moldura" data-repassa sandbox="allow-popups allow-scripts" srcDoc={doc} title="Markdown" />;
}

/** PDF pelo pdf.js (igual no Windows e no Linux). As páginas ficam uma embaixo da outra, mas só as que estão à vista
 *  (e uma de folga em cada lado) são desenhadas; as que saem de vista soltam o desenho. Antes desenhava até 300 de
 *  uma vez, e um PDF grande comia centenas de MB. */
function Pdf({ url, comentarios, aoComentar, aoClicarComentario, foco }: {
  url: string;
  /** com `aoComentar`, as páginas ganham a camada de texto (selecionar e comentar) e os grifos dos comentários */
  comentarios?: Comentario[];
  aoComentar?: (c: { trecho: string; antes: string; depois: string; comentario: string }) => void;
  aoClicarComentario?: (id: number) => void;
  /** o comentário escolhido na margem: rola até ele */
  foco?: number | null;
}) {
  const rolagem = useRef<HTMLDivElement>(null);
  const caixa = useRef<HTMLDivElement>(null);
  const comentavel = !!aoComentar;
  const comRef = useRef(comentarios);
  comRef.current = comentarios;
  // o trecho selecionado, esperando o comentário (a caixinha embaixo)
  const [novo, setNovo] = useState<{ trecho: string; antes: string; depois: string; camada: HTMLElement } | null>(null);
  const [texto, setTexto] = useState("");
  const grifarCamada = useCallback((camada: HTMLElement) => {
    limparGrifos(camada);
    for (const c of comRef.current ?? []) grifar(camada, { ...c, resolvido: !!c.resolvido });
  }, []);
  // a lista mudou (comentou, o agente resolveu): grifa de novo as páginas desenhadas
  useEffect(() => {
    caixa.current?.querySelectorAll<HTMLElement>(".textLayer").forEach(grifarCamada);
  }, [comentarios, grifarCamada]);
  const { zoom, barra, manterAncora } = useZoom(rolagem);
  const [erro, setErro] = useState<string | null>(null);
  const [doc, setDoc] = useState<PDFDocumentProxy | null>(null);
  // a largura da área (sem o zoom): muda quando a janela do painel alarga ou estreita
  const [area, setArea] = useState(0);

  // carrega o documento (uma vez por arquivo)
  useEffect(() => {
    let cancelado = false;
    // cada documento sobe um worker do pdf.js: destruir a tarefa solta o documento e o worker
    let tarefa: { destroy: () => Promise<void> } | null = null;
    (async () => {
      try {
        const pdfjs = await import("pdfjs-dist");
        const worker = (await import("pdfjs-dist/build/pdf.worker.min.mjs?url")).default;
        pdfjs.GlobalWorkerOptions.workerSrc = worker;
        if (cancelado) return;
        const t = pdfjs.getDocument({ url });
        tarefa = t;
        const d = await t.promise;
        if (!cancelado) setDoc(d);
      } catch (e) {
        if (!cancelado) setErro(String(e));
      }
    })();
    return () => {
      cancelado = true;
      setDoc(null);
      tarefa?.destroy().catch(() => {});
    };
  }, [url]);

  useEffect(() => {
    const el = rolagem.current;
    if (!el) return;
    const obs = new ResizeObserver(() => setArea((a) => (Math.abs(a - el.clientWidth) > 2 ? el.clientWidth : a)));
    obs.observe(el);
    return () => obs.disconnect();
  }, []);

  // monta os lugares das páginas no tamanho do zoom; desenha só as que estão à vista
  useEffect(() => {
    if (!doc || !area || !caixa.current) return;
    let cancelado = false;
    let observador: IntersectionObserver | null = null;
    const alvo = caixa.current;
    (async () => {
      const largura = Math.max(80, (area - 24) * zoom);
      // um lugar do tamanho certo para cada página (o tamanho vem da primeira; as diferentes se ajustam ao desenhar)
      const primeira = (await doc.getPage(1)).getViewport({ scale: 1 });
      if (cancelado) return;
      const altura = (largura / primeira.width) * primeira.height;
      const desenhando = new Set<number>();
      const desenhar = async (lugar: HTMLDivElement, n: number) => {
        if (desenhando.has(n) || lugar.firstChild) return;
        desenhando.add(n);
        try {
          const pag = await doc.getPage(n);
          const base = pag.getViewport({ scale: 1 });
          const vp = pag.getViewport({ scale: (largura / base.width) * (window.devicePixelRatio || 1) });
          const canvas = document.createElement("canvas");
          canvas.width = vp.width;
          canvas.height = vp.height;
          canvas.style.width = `${largura}px`;
          canvas.style.display = "block";
          lugar.style.height = `${(largura / base.width) * base.height}px`;
          await pag.render({ canvasContext: canvas.getContext("2d")!, viewport: vp }).promise;
          // a camada de texto por cima (transparente): selecionar e comentar, e os grifos
          let camada: HTMLDivElement | null = null;
          if (comentavel) {
            const pdfjs = await import("pdfjs-dist");
            camada = document.createElement("div");
            camada.className = "textLayer";
            const escala = largura / base.width;
            lugar.style.setProperty("--scale-factor", String(escala));
            await new pdfjs.TextLayer({ textContentSource: await pag.getTextContent(), container: camada, viewport: pag.getViewport({ scale: escala }) }).render();
          }
          // saiu de vista enquanto desenhava: não pendura o desenho (ninguém vai soltá-lo depois)
          if (!cancelado && lugar.isConnected && lugar.dataset.vista === "1") {
            lugar.appendChild(canvas);
            if (camada) {
              lugar.appendChild(camada);
              grifarCamada(camada);
            }
          }
        } finally {
          desenhando.delete(n);
        }
      };
      observador = new IntersectionObserver((entradas) => {
        for (const e of entradas) {
          const lugar = e.target as HTMLDivElement;
          const n = Number(lugar.dataset.pagina);
          lugar.dataset.vista = e.isIntersecting ? "1" : "0";
          if (e.isIntersecting) desenhar(lugar, n).catch(() => {});
          else lugar.replaceChildren(); // saiu de vista (com folga): solta o desenho
        }
        // folga de uma página em cima e embaixo
      }, { root: rolagem.current, rootMargin: `${Math.round(altura)}px ${Math.round(largura)}px` });
      const lugares: HTMLDivElement[] = [];
      for (let n = 1; n <= doc.numPages; n++) {
        const lugar = document.createElement("div");
        lugar.className = "ex-pdf-pagina";
        lugar.dataset.pagina = String(n);
        lugar.style.width = `${largura}px`;
        lugar.style.height = `${altura}px`;
        lugares.push(lugar);
      }
      alvo.replaceChildren(...lugares);
      // o zoom veio da roda: o ponto embaixo do mouse continua lá
      manterAncora();
      for (const l of lugares) observador.observe(l);
    })().catch((e) => { if (!cancelado) setErro(String(e)); });
    return () => {
      cancelado = true;
      observador?.disconnect();
    };
  }, [doc, area, zoom, manterAncora, comentavel, grifarCamada]);

  // selecionou na camada de texto: o trecho fica azul e a caixinha embaixo espera o comentário
  const aoSoltar = (e: React.MouseEvent) => {
    // o botão direito só abre o menu
    if (!comentavel || e.button === 2) return;
    window.setTimeout(() => {
      const sel = window.getSelection();
      if (!sel || sel.isCollapsed || !sel.rangeCount) return;
      const r = sel.getRangeAt(0);
      const camada = (r.startContainer.nodeType === 1 ? r.startContainer as Element : r.startContainer.parentElement)?.closest<HTMLElement>(".textLayer");
      if (!camada || !caixa.current?.contains(camada)) return;
      if (novo && texto.trim()) return; // já escrevendo outro: não perde o texto
      const T = textosDe(camada);
      const a = posicao(T, r.startContainer, r.startOffset);
      // a seleção que passa para a página seguinte fica até o fim desta
      const b = camada.contains(r.endContainer) ? posicao(T, r.endContainer, r.endOffset) : T.texto.length;
      const trecho = T.texto.slice(a, b);
      if (!trecho.trim()) return;
      const n = { trecho, antes: T.texto.slice(Math.max(0, a - CONTEXTO), a), depois: T.texto.slice(b, b + CONTEXTO), camada };
      sel.removeAllRanges();
      if (novo) limparGrifos(novo.camada, "pendente");
      grifar(camada, { id: "novo", ...n }, "pendente");
      setNovo(n);
      setTexto("");
    }, 0);
  };
  const cancelar = () => {
    if (novo) limparGrifos(novo.camada, "pendente");
    setNovo(null);
    setTexto("");
  };
  const enviar = () => {
    if (!novo || !texto.trim() || !aoComentar) return;
    aoComentar({ trecho: novo.trecho, antes: novo.antes, depois: novo.depois, comentario: texto.trim() });
    cancelar();
  };

  // escolheu um comentário na margem: rola até o grifo; se a página dele não está desenhada, acha pelo texto
  useEffect(() => {
    if (foco == null || !doc) return;
    caixa.current?.querySelectorAll("mark.atelier-c.ativo").forEach((m) => m.classList.remove("ativo"));
    const marcas = caixa.current?.querySelectorAll<HTMLElement>(`mark.atelier-c[data-c="${foco}"]`);
    if (marcas?.length) {
      marcas.forEach((m) => m.classList.add("ativo"));
      marcas[0].scrollIntoView({ block: "center", behavior: "smooth" });
      return;
    }
    const c = comRef.current?.find((x) => x.id === foco);
    if (!c) return;
    let vivo = true;
    (async () => {
      for (let n = 1; n <= doc.numPages && vivo; n++) {
        const t = (await (await doc.getPage(n)).getTextContent()).items.map((i) => ("str" in i ? i.str : "")).join("");
        if (acharTrecho(t, c) >= 0) {
          caixa.current?.querySelector(`[data-pagina="${n}"]`)?.scrollIntoView({ block: "center", behavior: "smooth" });
          return;
        }
      }
    })().catch(() => {});
    return () => { vivo = false; };
  }, [foco, doc]);

  if (erro) return <div className="vazio-grande">Não consegui mostrar o PDF ({erro}).</div>;
  return (
    <div className="zoom-caixa">
      <div ref={rolagem} className={`zoom-rolagem ex-pdf${comentavel ? " comentavel" : ""}`} onMouseUp={aoSoltar}
        onClick={(e) => {
          const mk = (e.target as Element).closest<HTMLElement>("mark.atelier-c:not(.pendente)");
          if (mk && aoClicarComentario) aoClicarComentario(Number(mk.dataset.c));
        }}>
        {doc && <div className="ex-meta" style={{ padding: "4px 12px" }}>{doc.numPages} {doc.numPages === 1 ? "página" : "páginas"}</div>}
        <div ref={caixa} className="ex-pdf-paginas" />
      </div>
      {doc && barra}
      {novo && (
        <div className="ex-pdf-comentar">
          <div className="ex-pdf-trecho" title={novo.trecho}>“{novo.trecho.length > 120 ? novo.trecho.slice(0, 120) + "…" : novo.trecho}”</div>
          <textarea className="campo" autoFocus rows={2} placeholder="Comentar este trecho…" value={texto}
            onChange={(e) => setTexto(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); enviar(); }
              if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); cancelar(); }
            }} />
          <div className="ex-pdf-comentar-rodape">
            <span>Enter salva · Shift+Enter quebra linha · Esc cancela</span>
            <button className="btn" onClick={cancelar}>Cancelar</button>
            <button className="btn primario" disabled={!texto.trim()} onClick={enviar}>Comentar</button>
          </div>
        </div>
      )}
    </div>
  );
}
