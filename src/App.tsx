import { abrirCodigo } from "./components/Mencoes";
import { definirBancadaDoCofre, JanelaSegredo, PedidoDoAgente } from "./components/Cofre";
import { SeloDoisTempos } from "./components/DoisTempos";
import { partesDoLink } from "./links";
import { abrirJanelaDoWorkspace, ABRIR_AO_CARREGAR, WORKSPACE_DA_JANELA, workspaceNaQuery, codificarWorkspace, decodificarWorkspace, mesmoWorkspace, marcarTrocaLocal, eraTrocaLocal } from "./janela";
import { desfazerAgora, notificarFalta, PilhaDeAvisos } from "./components/Avisos";
import { ModalIngressoDireto } from "./components/ModalIngressoDireto";
import { notificar } from "./notificacoes";
import { anotar } from "./telemetria";
import { atender, atenderAutomatico, atualizarVisibilidade, deveAvisar, EstadoAgente, filaDeEspera, marcarAgente, sessaoEmFoco, verSessoes } from "./agentes";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { limparCacheDeLeituras, api, BASE, Workspaces, Esquema, EventoRedeTela, formatarBytes, HandoffTelaInfo, Preferencias, ResultadoCriarRede, TemaArquivo, Visao } from "./api";
import { aplicarTema, definirGraficos } from "./tema";
import { BarraTitulo } from "./components/BarraTitulo";
import type { SecaoConfig } from "./components/Configuracoes";
import { abrirTerminal, rotaTerminal, definirInfoBancada, definirPastaDaBancada, EscolherAgente } from "./components/Terminal";
import { ComandoAgente, descreverTela, PedidoTela } from "./components/Comando";
import { ConversasFechadas } from "./components/conversa/ConversaFechada";
import { notificarAbaConversaFechada } from "./components/conversa/daConversa";
import { AvisoAtualizacao } from "./components/Atualizacao";
import { DialogoConfirmar } from "./components/DialogoConfirmar";
import { CapturaGlobal } from "./components/Captura";
import { DitadoGlobal } from "./components/Ditado";
import { PedidosDosAgentes } from "./components/Pedidos";
import { Atalhos } from "./components/Atalhos";
import { VisualizadorDeImagem } from "./components/VerImagem";
import "./moldura";
import { Sidebar, type Navegacao } from "./components/Sidebar";
import { cliqueNoOutro, Contexto, PainelTrabalho } from "./components/Painel";
import * as P from "./painel";
import { capturar, escreverModelo, lerModelo, montar } from "./painelPadrao";
import { EstadoPainel, janelaAtiva, rotaDe } from "./painel";
import { abrir, avisar, falhou, guardar, ler, passoZoom, Rota, Tema, mostrar } from "./ui";
import { dispensarAlertaPeer, registrarAlertaTela } from "./telaAtencao";
import { religarChat } from "./components/chat/estado";
import { useAvisosDoChat } from "./components/chat/useAvisosDoChat";
import { AposentarBancada } from "./components/Aposentar";
import type { Lugar } from "./components/JanelaSolta";

type Devolvida = { rota: Rota; de?: Lugar | null };
import * as W from "./bancadas";

import { mudarBarra } from "./deslizarBarra";
import { useTrocaDeBancada } from "./trocaDeBancada";
import { bate, definirAtalhos, doPainel } from "./atalhos";
import { ouvirTeclasDaJanela } from "./teclasDaJanela";
import { definirAgentePadrao } from "./components/conversa/agentes";
import { BarraStatus, diasAutoArquivar, SeletorBancada, VisaoGeralBancadas } from "./components/Bancadas";
import { PilulaTelaRemota } from "./components/PilulaTelaRemota";

/** Devolve `prev` quando `novo` tem o mesmo conteúdo: o setState não refaz o App (nem os efeitos que dependem dele). */
function mesmoConteudo<T>(prev: T, novo: T): T {
  return prev === novo || JSON.stringify(prev) === JSON.stringify(novo) ? prev : novo;
}

// só carrega quando abre (é grande e quase nunca está na tela)
const Configuracoes = lazy(() => import("./components/Configuracoes").then((m) => ({ default: m.Configuracoes })));

const VAZIO: EstadoPainel = P.inicial({ v: "inicio" });

/** Pisca o item onde ele aparecer (linhas das visões, árvore, citações). */
function destacar(codigo: string) {
  const els = [...document.querySelectorAll<HTMLElement>(`[data-codigo="${CSS.escape(codigo)}"]`)];
  els[0]?.scrollIntoView({ block: "center", behavior: "smooth" });
  for (const el of els) {
    el.classList.remove("destaque");
    void el.offsetWidth;
    el.classList.add("destaque");
    window.setTimeout(() => el.classList.remove("destaque"), 3200);
  }
  if (!els.length) avisar(`#${codigo} não está na tela agora.`);
}

/** Nome de um lugar do histórico quando a janela ainda não guardou o título dele. */
function rotuloSimples(r: Rota): string {
  switch (r.v) {
    case "item": return `Documento ${r.id}`;
    case "visao": return "Visão";
    case "lixeira": return "Lixeira";
    case "desempenho": return "Desempenho";
    case "sql": return "Consulta";
    case "terminal": return P.tituloDoTerminal(r.titulo ?? "terminal", r.apelido);
    case "arquivos": return r.titulo ?? "arquivos";
    case "pastas": return r.titulo ?? "pastas";
    case "site": return r.titulo ?? r.url;
    case "conversa": return "Conversa";
    case "chat": return "Swarm";
    case "dados": return r.titulo;
    case "tela": return `Tela · ${r.nome}`;
    default: return r.v;
  }
}

export default function App() {
  const [esquema, setEsquema] = useState<Esquema | null>(null);
  const [visoes, setVisoes] = useState<Visao[] | null>(null);
  const [offline, setOffline] = useState(false);
  const [tema, setTemaEstado] = useState<Tema>(() => ler("tema", "nord"));
  const [largura, setLargura] = useState<number>(() => ler("sidebarLargura", 280));
  useEffect(() => guardar("sidebarLargura", largura), [largura]);
  // bancadas do workspace aberto (o painel de agora é a da bancada ativa)
  const [ws, setWs] = useState<W.Bancadas | null>(null);
  const palco = useRef<HTMLElement>(null);
  useTrocaDeBancada(palco, ws);
  const [workspaces, setWorkspaces] = useState<Workspaces | null>(null);
  const [config, setConfig] = useState<null | SecaoConfig>(null);
  const [configModelo, setConfigModelo] = useState<{ provedor: string; modelo: string; vez: number } | null>(null);
  useEffect(() => { if (config === null) setConfigModelo(null); }, [config]);
  // Chave de Recuperação do Warp (somente RAM — nunca localStorage/sessionStorage)
  const [recuperacaoPendente, setRecuperacaoPendente] = useState<ResultadoCriarRede | null>(null);
  // Previne recarregar/fechar a janela perdendo a Chave de Recuperação antes de o usuário confirmar
  useEffect(() => {
    if (!recuperacaoPendente) return;
    const evitarFechar = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", evitarFechar);
    return () => window.removeEventListener("beforeunload", evitarFechar);
  }, [recuperacaoPendente]);
  const [temas, setTemas] = useState<TemaArquivo[]>([]);
  const [prefs, setPrefs] = useState<Preferencias | null>(null);
  const [configCaminho, setConfigCaminho] = useState<string | null>(null);
  const [verAtalhos, setVerAtalhos] = useState(false);
  const [verWs, setVerWs] = useState(false);
  // modo Zen: a janela com foco maximizada, sem barras, e o app em tela cheia (F11; Esc duas vezes sai)
  const [zen, setZen] = useState(false);
  useEffect(() => {
    import("@tauri-apps/api/window").then(({ getCurrentWindow }) => getCurrentWindow().setFullscreen(zen)).catch(() => {});
  }, [zen]);
  useEffect(() => {
    const abrir = () => setVerWs(true);
    // Ctrl+Shift+O (o "O" do overview do Niri)
    const tecla = (e: KeyboardEvent) => {
      if (bate("visao-geral", e)) { e.preventDefault(); setVerWs((v) => !v); }
    };
    window.addEventListener("atelier:ver-bancadas", abrir);
    window.addEventListener("keydown", tecla);
    return () => { window.removeEventListener("atelier:ver-bancadas", abrir); window.removeEventListener("keydown", tecla); };
  }, []);

  const painel: EstadoPainel = ws?.estados[ws.ativo] ?? VAZIO;
  // telemetria: o app ficou pronto (só a janela principal, uma vez)
  const pronto = !!esquema && !!visoes && !!ws;
  const anotouPronto = useRef(false);
  useEffect(() => {
    if (!pronto || anotouPronto.current || WORKSPACE_DA_JANELA) return;
    anotouPronto.current = true;
    requestAnimationFrame(() => anotar("abrir.tela", performance.now()));
  }, [pronto]);
  const wsRef = useRef(ws);
  wsRef.current = ws;
  // abriu a bancada: o agente que tinha terminado ali já foi visto
  useEffect(() => {
    if (ws?.estados[ws.ativo]) verSessoes(W.agentesDe(ws.estados[ws.ativo]).map((t) => t.sessao));
  }, [ws?.ativo]); // eslint-disable-line react-hooks/exhaustive-deps
  // o agente está diante da pessoa: app em foco, bancada dele aberta e a janela dele (terminal ou conversa) à vista
  // só o layout: o agente está numa aba ativa (ou em tile) da bancada que se vê, esteja o app em foco ou não
  const agenteNoLayout = (sessao: number) => {
    const est = wsRef.current?.estados[wsRef.current.ativo];
    return !verWs && !!est && est.metades.some((m, mi) => {
      if (est.maximizada && mi !== est.foco) return false;
      return m.janelas.some((j) => W.janelaDoAgente(P.rotaDe(j), sessao) && ((m.modo === "tile" && !est.maximizada) || m.ativa === j.id));
    });
  };
  const agenteAVista = (sessao: number) => sessaoEmFoco() === sessao || (document.hasFocus() && agenteNoLayout(sessao));
  const telaRemotaAVista = (deviceId: string) => {
    if (!document.hasFocus()) return false;
    const est = wsRef.current?.estados[wsRef.current.ativo];
    return !verWs && !!est && est.metades.some((m, mi) => {
      if (est.maximizada && mi !== est.foco) return false;
      return m.janelas.some((j) => {
        const r = P.rotaDe(j);
        return r.v === "tela" && r.peer === deviceId && ((m.modo === "tile" && !est.maximizada) || m.ativa === j.id);
      });
    });
  };
  // voltou ao app, ou trocou de aba ou de bancada: quem esperava e ficou à vista já foi visto (sai da barra de status)
  const verOsDaTela = useRef(() => {});
  verOsDaTela.current = () => {
    atualizarVisibilidade(agenteNoLayout);
    const vistos = filaDeEspera().map((f) => f.sessao).filter(agenteAVista);
    if (vistos.length) atenderAutomatico(vistos);
  };
  useEffect(() => { verOsDaTela.current(); }, [ws, verWs]);
  useEffect(() => {
    const f = () => verOsDaTela.current();
    window.addEventListener("focus", f);
    return () => window.removeEventListener("focus", f);
  }, []);
  // muda o painel de uma bancada (o ativo, se não disser qual)
  const mudarDe = useCallback((chave?: string) => (f: EstadoPainel | ((e: EstadoPainel) => EstadoPainel)) =>
    setWs((w) => {
      if (!w) return w;
      const k = chave ?? w.ativo;
      const atual = w.estados[k];
      if (!atual) return w;
      const novo = typeof f === "function" ? f(atual) : f;
      return novo === atual ? w : { ...w, estados: { ...w.estados, [k]: novo } };
    }), []);
  // um `mudar` estável por bancada: função nova a cada render anulava o memo(Conteudo) e refazia até os escondidos
  const mudarPorChave = useRef(new Map<string, ReturnType<typeof mudarDe>>());
  const mudarEstavel = useCallback((k: string) => {
    let f = mudarPorChave.current.get(k);
    if (!f) { f = mudarDe(k); mudarPorChave.current.set(k, f); }
    return f;
  }, [mudarDe]);
  const setPainel = useMemo(() => mudarDe(), [mudarDe]);
  const setPainelAtivo = setPainel;
  const ativa = janelaAtiva(painel);
  const rota: Rota = ativa ? rotaDe(ativa) : { v: "inicio" };
  const workspaceAtual = workspaces?.ativa?.caminho ?? null;
  const workspaceSeqRef = useRef(0);
  /** seq do workspace cujo backfill de bancadas já terminou com sucesso: até lá, a poda de fechados é proibida */
  const backfillWsOkSeqRef = useRef(0);
  const ultimoSyncUsadoRef = useRef<Map<string, number>>(new Map());
  // reabrir (ou desarquivar) uma bancada arquivada descompacta a pasta de volta, venha de onde vier o pedido
  const arquivadosAntes = useRef<Set<string>>(new Set());

  const persistirBancada = useCallback((chave: string, prox: W.Bancadas, imediato: boolean) => {
    if (chave !== W.GERAL && W.itemDa(chave) == null) return;
    const agora = Date.now();
    if (!imediato) {
      const ult = ultimoSyncUsadoRef.current.get(chave) ?? 0;
      if (agora - ult < 60_000) return;
    }
    ultimoSyncUsadoRef.current.set(chave, agora);
    const i = prox.info[chave];
    const nomeLimpo = i?.nome?.trim();
    const nome = chave === W.GERAL ? W.nomeProprioDaGeral(nomeLimpo) : nomeLimpo || null;
    const usado_em = typeof i?.usado === "number" && Number.isFinite(i.usado) ? Math.trunc(i.usado) : agora;
    const arquivado_em =
      chave === W.GERAL
        ? null
        : typeof i?.arquivado === "number" && Number.isFinite(i.arquivado)
          ? Math.trunc(i.arquivado)
          : null;
    api.salvarBancada({ chave, nome, usado_em, arquivado_em }).catch(() => {});
  }, []);

  const abrirWs = useCallback((chave: string, info?: W.InfoBancada) => {
    const w0 = wsRef.current;
    if (!w0) return;
    const eraNovoOuArq = !w0.estados[chave] || !!w0.info[chave]?.arquivado;
    const prox = W.abrir(w0, chave, info);
    setWs((w) => (w ? W.abrir(w, chave, info) : w));
    if (prox !== w0) persistirBancada(chave, prox, eraNovoOuArq);
  }, [persistirBancada]);

  const renomearWs = useCallback((chave: string, nome: string) => {
    const w0 = wsRef.current;
    if (!w0) return;
    const prox = W.renomear(w0, chave, nome);
    setWs((w) => (w ? W.renomear(w, chave, nome) : w));
    if (prox !== w0) persistirBancada(chave, prox, true);
  }, [persistirBancada]);

  const arquivarAgora = useCallback((chave: string) => {
    const w0 = wsRef.current;
    if (!w0) return;
    const prox = W.arquivar(w0, chave);
    setWs((w) => (w ? W.arquivar(w, chave) : w));
    if (prox !== w0) persistirBancada(chave, prox, true);
  }, [persistirBancada]);

  const desarquivarWs = useCallback((chave: string) => {
    const w0 = wsRef.current;
    if (!w0) return;
    const prox = W.desarquivar(w0, chave);
    setWs((w) => (w ? W.desarquivar(w, chave) : w));
    if (prox !== w0) persistirBancada(chave, prox, true);
  }, [persistirBancada]);

  const esquecerWs = useCallback((chave: string) => {
    const w0 = wsRef.current;
    if (!w0) return;
    const prox = W.esquecer(w0, chave);
    setWs((w) => (w ? W.esquecer(w, chave) : w));
    if (prox !== w0) {
      ultimoSyncUsadoRef.current.delete(chave);
      api.esquecerBancada(chave).catch(() => {});
    }
  }, []);

  const carregarESincronizarWs = useCallback((caminho: string) => {
    ultimoSyncUsadoRef.current.clear();
    const seq = ++workspaceSeqRef.current;
    const inicial = W.carregar(caminho);
    arquivadosAntes.current = new Set(Object.keys(inicial.info).filter((k) => inicial.info[k]?.arquivado));
    setWs(inicial);
    api.sincronizarBancadas(W.extrairParaSync(inicial))
      .then((remotos) => {
        if (workspaceSeqRef.current !== seq) return;
        backfillWsOkSeqRef.current = seq;
        setWs((w) => {
          if (!w) return w;
          const prox = W.mesclarRemotos(w, remotos, true);
          if (prox !== w) {
            arquivadosAntes.current = new Set(Object.keys(prox.info).filter((k) => prox.info[k]?.arquivado));
          }
          return prox;
        });
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (workspaceAtual) carregarESincronizarWs(workspaceAtual);
  }, [workspaceAtual, carregarESincronizarWs]);
  // arquivar sozinho as bancadas paradas (ao abrir o workspace, ao mudar a configuração e de hora em hora)
  useEffect(() => {
    if (!workspaceAtual) return;
    const rodar = () => {
      const dias = diasAutoArquivar();
      const w = wsRef.current;
      const r = w ? W.autoArquivar(w, dias) : null;
      if (!w || !r?.arquivados.length) return;
      const chavesArq = Object.keys(r.w.info).filter((k) => r.w.info[k]?.arquivado && !w.info[k]?.arquivado);
      setWs((x) => (x ? W.autoArquivar(x, dias).w : x));
      for (const k of chavesArq) persistirBancada(k, r.w, true);
      const um = r.arquivados.length === 1;
      notificar({
        msg: `${um ? "arquivei a bancada" : "arquivei as bancadas"} ${r.arquivados.map((t) => `“${t}”`).join(", ")}, parada${um ? "" : "s"} há mais de ${dias} dias. ${um ? "Está" : "Estão"} em “Arquivadas”, na lista de bancadas.`,
        nivel: "info", assunto: "app",
      });
    };
    const t0 = window.setTimeout(rodar, 2000);
    const t = window.setInterval(rodar, 3_600_000);
    window.addEventListener("atelier:auto-arquivar", rodar);
    return () => { window.clearTimeout(t0); window.clearInterval(t); window.removeEventListener("atelier:auto-arquivar", rodar); };
  }, [workspaceAtual, persistirBancada]);
  // ir até um agente (a pílula da barra de status, a notificação): a bancada dele, o foco no terminal, sai da fila
  const irAoAgente = useCallback((sessao: number) => {
    setVerWs(false);
    const w0 = wsRef.current;
    const k = w0 ? W.bancadaDaSessao(w0, sessao) : undefined;
    const eraNovoOuArq = !!k && !!w0 && (!w0.estados[k] || !!w0.info[k]?.arquivado);
    const prox = w0 ? W.irAoAgente(w0, sessao) : null;
    setWs((w) => (w ? W.irAoAgente(w, sessao) : w));
    if (k && w0 && prox && prox !== w0) persistirBancada(k, prox, eraNovoOuArq);
    atender([sessao]);
  }, [persistirBancada]);
  useEffect(() => {
    const f = (e: Event) => irAoAgente((e as CustomEvent<number>).detail);
    window.addEventListener("atelier:ir-agente", f);
    return () => window.removeEventListener("atelier:ir-agente", f);
  }, [irAoAgente]);
  // terminal e agente nascem na pasta da bancada: a do item (criada na hora, se ainda não tem) ou a raiz do workspace
  const wsAtivo = ws?.ativo;
  const pastaDe = useCallback((chave: string) => async () => {
    const id = W.itemDa(chave);
    return id != null ? (await api.criarPasta(id)).pasta : workspaceAtual ?? undefined;
  }, [workspaceAtual]);

  // bancada que acabou de nascer: monta o painel padrão (Configurações → Painel padrão), se houver um. Se alguém
  // mexeu no painel antes de montar (o agente abriu algo nele), fica o que está.
  const novoAgora = wsAtivo && ws?.estados[wsAtivo]?.novo ? wsAtivo : null;
  useEffect(() => {
    if (!novoAgora || !prefs || !visoes) return;
    const k = novoAgora;
    const antes = wsRef.current?.estados[k];
    const modelo = lerModelo(prefs.painel_padrao);
    const tirarMarca = () => mudarDe(k)((s) => (s.novo ? { ...s, novo: undefined } : s));
    if (!modelo || !antes) { tirarMarca(); return; }
    montar(modelo, {
      itemDaBancada: W.itemDa(k),
      pastaDaBancada: pastaDe(k),
      visoes,
      idsDe: async (cods) => new Map((await api.resumos(cods)).map((r) => [r.codigo, r.id])),
      terminal: rotaTerminal,
    }).then((e) => mudarDe(k)((s) => {
      // intocado: ainda só a aba com que nasceu (o título dela pode ter chegado), sem ter navegado
      const so = s.metades.length === 1 && s.metades[0].janelas.length === 1 ? s.metades[0].janelas[0] : null;
      const nasceu = antes.metades[0]?.janelas[0];
      const intocado = !!so && !!nasceu && so.hist.length === 1 && P.chaveRota(so.hist[0]) === P.chaveRota(nasceu.hist[0]);
      return intocado ? e : { ...s, novo: undefined };
    }))
      .catch((e) => { tirarMarca(); falhou(e); });
  }, [novoAgora, !!prefs, !!visoes]); // eslint-disable-line react-hooks/exhaustive-deps

  // Ctrl+Shift+P → "Usar este painel como o padrão": o formato do painel de agora vira o modelo
  const usarComoPadrao = useCallback(async () => {
    const w = wsRef.current;
    if (!w || !visoes || !prefs) return;
    const e = w.estados[w.ativo];
    const itemDoWs = W.itemDa(w.ativo);
    const rotas = e.metades.filter((m) => !m.escondida).flatMap((m) => m.janelas.map(rotaDe));
    const ids = [...new Set(rotas.flatMap((r) => (r.v === "item" && r.id !== itemDoWs ? [r.id] : [])))];
    const codigos = new Map<number, { codigo: string; titulo: string }>();
    try {
      for (const id of ids) { const it = await api.item(id); codigos.set(id, { codigo: it.codigo, titulo: it.titulo }); }
      // a pasta da bancada só interessa (e só é criada) se há terminal ou pasta aberta
      const precisa = rotas.some((r) => r.v === "terminal" || r.v === "arquivos" || r.v === "pastas");
      const pasta = precisa ? await pastaDe(w.ativo)().catch(() => undefined) : undefined;
      const modelo = capturar(e, { itemDaBancada: itemDoWs, pastaDaBancada: pasta, visoes }, codigos);
      const anterior = prefs.painel_padrao;
      mudarPrefs({ painel_padrao: escreverModelo(modelo) });
      const abas = modelo.grupos.reduce((n, g) => n + g.abas.length, 0);
      avisar(`Painel padrão guardado: ${modelo.grupos.length} ${modelo.grupos.length === 1 ? "painel" : "painéis"}, ${abas} ${abas === 1 ? "aba" : "abas"}. Bancada nova já nasce assim (ajuste em Configurações → Painel padrão).`,
        () => mudarPrefs({ painel_padrao: anterior }));
    } catch (er) {
      falhou(er);
    }
  }, [visoes, prefs, pastaDe]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    const f = (ev: Event) => { if ((ev as CustomEvent<string>).detail === "painel-padrao") usarComoPadrao(); };
    window.addEventListener("atelier:acao", f);
    return () => window.removeEventListener("atelier:acao", f);
  }, [usarComoPadrao]);
  useEffect(() => {
    const id = wsAtivo ? W.itemDa(wsAtivo) : null;
    definirPastaDaBancada(async () => (id != null ? (await api.criarPasta(id)).pasta : workspaceAtual ?? undefined));
  }, [wsAtivo, workspaceAtual]);
  // o cofre filtra pela família da bancada atual
  useEffect(() => {
    definirBancadaDoCofre(wsAtivo ? W.itemDa(wsAtivo) : null, wsAtivo ? ws?.info[wsAtivo]?.titulo ?? "" : "");
  });
  // o menu do terminal diz de quem é a pasta, e oferece a do item em foco quando ele não é a da bancada
  useEffect(() => {
    const id = wsAtivo ? W.itemDa(wsAtivo) : null;
    const doItem = rota.v === "item" && rota.id !== id ? rota.id : null;
    definirInfoBancada(() => ({
      nome: id != null ? `${ws?.info[wsAtivo!]?.titulo ?? "item"}` : `workspace ${workspaces?.ativa?.nome ?? ""}`.trim(),
      outroItem: doItem != null ? { id: doItem, titulo: ativa?.titulo ?? "item" } : null,
      item: id,
    }));
  });
  useEffect(() => {
    if (!ws || !workspaceAtual) return;
    const t = window.setTimeout(() => W.salvar(workspaceAtual, ws), 300);
    return () => window.clearTimeout(t);
  }, [ws, workspaceAtual]);
  // "Bancada" na página do item (ou o Geral)
  useEffect(() => {
    const f = (e: Event) => {
      const d = (e as CustomEvent<{ id: number; titulo: string; icone?: string } | null>).detail;
      abrirWs(d ? W.chaveItem(d.id) : W.GERAL, d ? { titulo: d.titulo || "Sem título", icone: d.icone } : undefined);
    };
    window.addEventListener("atelier:bancada", f);
    // um documento foi lido (aberto, recarregado): a bancada dele acompanha o título
    const lido = (e: Event) => {
      const d = (e as CustomEvent<{ id: number; titulo: string; icone?: string; codigo?: string }>).detail;
      setWs((w) => (w ? W.seguirDocumento(w, d.id, d.titulo, d.icone, d.codigo) : w));
    };
    window.addEventListener("atelier:documento-lido", lido);
    return () => { window.removeEventListener("atelier:bancada", f); window.removeEventListener("atelier:documento-lido", lido); };
  }, [abrirWs]);

  // itens abertos por último (aparecem na busca rápida vazia)
  useEffect(() => {
    if (rota.v !== "item" || !ativa?.titulo) return;
    const r = ler<{ id: number; codigo: string; titulo: string; tipo_id: number | null }[]>("recentes", []);
    const velho = r.find((x) => x.id === rota.id);
    const novo = [{ id: rota.id, codigo: velho?.codigo ?? "", titulo: ativa.titulo, tipo_id: ativa.tipo_id ?? null }, ...r.filter((x) => x.id !== rota.id)].slice(0, 12);
    guardar("recentes", novo);
  }, [JSON.stringify(rota), ativa?.titulo]); // eslint-disable-line react-hooks/exhaustive-deps

  const carregarEsquema = useCallback(async () => {
    try {
      const e = await api.esquema();
      setEsquema((p) => mesmoConteudo(p, e));
      setOffline(false);
    } catch {
      setOffline(true);
    }
  }, []);
  const carregarVisoes = useCallback(async () => {
    try {
      const v = await api.visoes();
      setVisoes((p) => mesmoConteudo(p, v));
    } catch (e) {
      falhou(e);
    }
  }, []);
  // criar ou apagar tipo mexe nas visões também
  const aoMudarEsquema = useCallback(async () => {
    await Promise.all([carregarEsquema(), carregarVisoes()]);
  }, [carregarEsquema, carregarVisoes]);

  const carregarWorkspaces = useCallback((): Promise<Workspaces | null> => api.workspaces().then((b) => {
    if (WORKSPACE_DA_JANELA) {
      const minha = b.workspaces.find((x) => mesmoWorkspace(x.caminho, decodificarWorkspace(WORKSPACE_DA_JANELA!)));
      if (minha) b = { ...b, ativa: minha };
    }
    setWorkspaces((p) => mesmoConteudo(p, b));
    return b;
  }).catch(() => null), []);

  useEffect(() => {
    aoMudarEsquema();
    carregarWorkspaces();
    // o tema mora no config.toml; o localStorage só evita piscar na abertura
    api.preferencias().then((p) => { setTemaEstado(p.tema); setPrefs(p); }).catch(() => {});
    api.configInfo().then((r) => setConfigCaminho(r.caminho)).catch(() => {});
  }, [aoMudarEsquema, carregarWorkspaces]);

  const recarregarConfig = useCallback(async () => {
    const r = await api.recarregarPreferencias();
    setConfigCaminho(r.caminho);
    setTemaEstado(r.preferencias.tema);
    setPrefs(r.preferencias);
    carregarWorkspaces();
    return r;
  }, [carregarWorkspaces]);

  // se o usuário editar e salvar config.toml dentro do próprio atelier, relê e valida na hora
  useEffect(() => {
    const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();
    const aoSalvar = (e: Event) => {
      const salvo = (e as CustomEvent<{ caminho?: string }>).detail?.caminho;
      if (!salvo || !configCaminho) return;
      if (norm(salvo) !== norm(configCaminho)) return;
      recarregarConfig()
        .then(() => avisar("config.toml recarregado."))
        .catch((err) => falhou(err));
    };
    window.addEventListener("atelier:arquivo-salvo", aoSalvar);
    return () => window.removeEventListener("atelier:arquivo-salvo", aoSalvar);
  }, [configCaminho, recarregarConfig]);

  // temas em arquivo: relê ao voltar para a janela (quem editou o .toml vê na hora)
  // workspaces: o "mudou" do banco não mexe nelas; relê ao voltar para a janela (focus de verdade)
  useEffect(() => {
    window.addEventListener("focus", carregarWorkspaces);
    window.addEventListener("atelier:workspaces", carregarWorkspaces);
    return () => {
      window.removeEventListener("focus", carregarWorkspaces);
      window.removeEventListener("atelier:workspaces", carregarWorkspaces);
    };
  }, [carregarWorkspaces]);
  const carregarTemas = useCallback(() => api.temas().then((r) => setTemas((p) => mesmoConteudo(p, r.temas))).catch(() => {}), []);
  useEffect(() => {
    carregarTemas();
    window.addEventListener("focus", carregarTemas);
    return () => window.removeEventListener("focus", carregarTemas);
  }, [carregarTemas]);

  useEffect(() => {
    aplicarTema(tema, temas);
    guardar("tema", tema);
  }, [tema, temas]);

  const mudarPrefs = useCallback((d: Partial<Preferencias>) => {
    setPrefs((p) => (p ? { ...p, ...d } : p));
    api.mudarPreferencias(d).then(setPrefs).catch(falhou);
  }, []);

  // tamanho da letra (zoom da página inteira); Ctrl + / Ctrl − / Ctrl 0
  useEffect(() => definirGraficos(prefs?.graficos), [prefs?.graficos]);

  const zoom = prefs?.zoom ?? 100;
  useEffect(() => {
    (document.body.style as CSSStyleDeclaration & { zoom: string }).zoom = String(zoom / 100);
  }, [zoom]);
  // atalhos que o Paulo mudou (Configurações → Atalhos)
  useEffect(() => definirAtalhos(prefs?.atalhos), [prefs?.atalhos]);
  useEffect(() => ouvirTeclasDaJanela(), []);
  useEffect(() => definirAgentePadrao(prefs?.conversa_agente), [prefs?.conversa_agente]);
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if (bate("zoom-mais", e)) { e.preventDefault(); mudarPrefs({ zoom: passoZoom(zoom, 1) }); }
      if (bate("zoom-menos", e)) { e.preventDefault(); mudarPrefs({ zoom: passoZoom(zoom, -1) }); }
      if (bate("zoom-normal", e)) { e.preventDefault(); mudarPrefs({ zoom: 100 }); }
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [zoom, mudarPrefs]);

  const setTema = (t: Tema) => {
    setTemaEstado(t);
    api.mudarPreferencias({ tema: t }).catch(falhou);
  };

  useAvisosDoChat();

  // depois de trocar o workspace: tudo do workspace anterior sai de cena
  const aposTrocarWorkspace = useCallback(async () => {
    limparCacheDeLeituras();
    religarChat();
    setConfig(null);
    setWs(null);
    setEsquema(null);
    setVisoes(null);
    const [, b] = await Promise.all([aoMudarEsquema(), carregarWorkspaces()]);
    // se a ativa não mudou, o efeito de `workspaceAtual` não dispara: sem isto `ws` ficaria
    // em null e a janela inteira renderizaria vazia
    const caminho = b?.ativa?.caminho;
    if (caminho && !wsRef.current) carregarESincronizarWs(caminho);
  }, [aoMudarEsquema, carregarWorkspaces, carregarESincronizarWs]);

  const trocarWorkspaceJa = async (caminho: string) => {
    try {
      // janela de outro workspace: troca só esta janela (a principal e a ativa ficam como estão)
      if (WORKSPACE_DA_JANELA) {
        location.search = `?workspace=${encodeURIComponent(codificarWorkspace(caminho))}`;
        return;
      }
      // o servidor também avisa a tela ({"acao":"workspace_ativo"}); marca a troca local para o aviso não repetir o trabalho
      marcarTrocaLocal(caminho);
      await api.ativarWorkspace(caminho);
      marcarTrocaLocal(caminho);
      await aposTrocarWorkspace();
      marcarTrocaLocal(caminho);
    } catch (e) {
      falhou(e);
    }
  };
  const handoffPendenteRef = useRef<{ item_id: number | null; conversa_id: number | null } | null>(null);
  useEffect(() => {
    if (!ws || !esquema || !visoes || !handoffPendenteRef.current) return;
    const alvo = handoffPendenteRef.current;
    handoffPendenteRef.current = null;
    if (alvo.conversa_id != null) {
      mostrar({ v: "conversa", id: alvo.conversa_id });
    } else if (alvo.item_id != null) {
      mostrar({ v: "item", id: alvo.item_id });
    }
  }, [ws, esquema, visoes]);

  const abrirHandoffRecebido = useCallback(async (info: Pick<HandoffTelaInfo, "bancada_id" | "item_uuid" | "conversa_uuid">) => {
    try {
      const res = await api.redeResolverHandoff({
        bancada_id: info.bancada_id,
        item_uuid: info.item_uuid ?? null,
        conversa_uuid: info.conversa_uuid ?? null,
      });
      const atual = workspacesRef.current?.ativa?.caminho;
      const precisaTrocar = Boolean(res.bancada_caminho && (!atual || !mesmoWorkspace(atual, res.bancada_caminho)));
      if (precisaTrocar) {
        handoffPendenteRef.current = { item_id: res.item_id, conversa_id: res.conversa_id };
        await trocarWorkspaceJa(res.bancada_caminho);
        return;
      }
      if (res.conversa_id != null) {
        mostrar({ v: "conversa", id: res.conversa_id });
      } else if (res.item_id != null) {
        mostrar({ v: "item", id: res.item_id });
      } else {
        avisar(`Workspace “${res.bancada_nome}” já está aberto.`);
      }
    } catch (e) {
      falhou(e);
    }
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const f = (e: Event) => {
      const info = (e as CustomEvent<HandoffTelaInfo>).detail;
      if (info?.bancada_id) void abrirHandoffRecebido(info);
    };
    window.addEventListener("atelier:abrir-handoff", f);
    return () => window.removeEventListener("atelier:abrir-handoff", f);
  }, [abrirHandoffRecebido]);
  // toda troca pergunta antes, seja o Paulo clicando, seja o agente pedindo
  const [pedidoTroca, setPedidoTroca] = useState<{ caminho: string; nome: string; doAgente: boolean } | null>(null);
  // cold storage: arquivar à mão a bancada de um documento aposenta a pasta dele (ver Aposentar.tsx); o arquivar
  // sozinho dos parados só tira da lista (não tem ninguém para responder a checagem dos arquivos grandes)
  const [aposentando, setAposentando] = useState<string | null>(null);
  const arquivarWs = (k: string) => {
    if (!ws || !W.desligado(ws, k) || W.itemDa(k) == null) { arquivarAgora(k); return; }
    setAposentando(k);
  };
  const restauracoesPendentes = useRef<Map<string, { itemId: number; titulo: string; caminhoRelativo: string }>>(new Map());
  const solicitarRestaurarPasta = useCallback((id: number, titulo: string) => {
    api.restaurarPasta(id)
      .then((r) => {
        if (r.local) {
          if (r.restaurada) {
            avisar(`Pasta de “${titulo}” de volta do cold storage (${r.arquivos} arquivos).`);
          }
          return;
        }
        const h = r.hidratacao;
        if (h.status === "baixando") {
          restauracoesPendentes.current.set(h.arquivo_uuid, {
            itemId: id,
            titulo,
            caminhoRelativo: h.caminho_relativo,
          });
          const detalheTam = h.tamanho_bytes > 0 ? ` (${h.progresso_pct}% · ${formatarBytes(h.tamanho_bytes)})` : "";
          notificar({
            msg: `Baixando pasta compactada de “${titulo}” do Warp${detalheTam}. Ela será restaurada automaticamente ao concluir.`,
            nivel: "info",
            assunto: "app",
          });
        } else {
          notificar({
            msg: `A pasta compactada de “${titulo}” está em outro computador do Warp. Conecte o par ou ative a rede para restaurar.`,
            nivel: "aviso",
            assunto: "app",
            acao: {
              rotulo: "Tentar novamente",
              fazer: () => solicitarRestaurarPasta(id, titulo),
            },
          });
        }
      })
      .catch(falhou);
  }, []);
  useEffect(() => {
    const aoRede = (ev: Event) => {
      const d = (ev as CustomEvent<EventoRedeTela>).detail;
      if (d?.evento !== "arquivo_pronto" || restauracoesPendentes.current.size === 0) return;
      for (const [uuid, pend] of restauracoesPendentes.current.entries()) {
        const bateUuid = !!d.arquivo_uuid && d.arquivo_uuid === uuid;
        const bateCaminho = !!d.caminho_relativo && d.caminho_relativo === pend.caminhoRelativo;
        if (bateUuid || bateCaminho) {
          restauracoesPendentes.current.delete(uuid);
          solicitarRestaurarPasta(pend.itemId, pend.titulo);
        }
      }
    };
    window.addEventListener("atelier:rede", aoRede);
    return () => window.removeEventListener("atelier:rede", aoRede);
  }, [solicitarRestaurarPasta]);
  useEffect(() => {
    if (!ws) return;
    const agora = new Set(Object.keys(ws.info).filter((k) => ws.info[k]?.arquivado));
    for (const k of arquivadosAntes.current) {
      const id = W.itemDa(k);
      if (agora.has(k) || id == null || !ws.estados[k]) continue;
      solicitarRestaurarPasta(id, ws.info[k]?.titulo ?? k);
    }
    arquivadosAntes.current = agora;
  }, [ws?.info, solicitarRestaurarPasta]); // eslint-disable-line react-hooks/exhaustive-deps
  const trocarWorkspace = (caminho: string) => {
    const b = workspaces?.workspaces.find((x) => mesmoWorkspace(x.caminho, caminho));
    setPedidoTroca({ caminho, nome: b?.nome ?? caminho, doAgente: false });
  };


  // Ctrl+Z desfaz a última ação que ofereceu "Desfazer" (fora de campos de texto, que têm o seu próprio)
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if (!e.ctrlKey || e.key.toLowerCase() !== "z" || e.shiftKey) return;
      const alvo = e.target as HTMLElement;
      if (alvo.closest("input, textarea, [contenteditable=true], .xterm")) return;
      if (desfazerAgora()) e.preventDefault();
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, []);

  // a barra lateral, o Ctrl+K e os links abrem na janela com o foco; "nova" abre ao lado
  const ir = useCallback((r: Rota) => setPainel((e) => P.navegar(e, r)), []);
  const abrirAoLado = useCallback((r: Rota) => setPainel((e) => P.abrirNova(e, r)), []);
  useEffect(() => {
    const f = (e: Event) => {
      const d = (e as CustomEvent<{ rota: Rota; nova?: boolean; outro?: boolean; achar?: boolean }>).detail;
      if (d.rota.v === "tela") setConfig(null);
      if (d.achar) {
        setVerWs(false);
        setWs((w) => w && W.mostrar(w, d.rota));
        return;
      }
      // Ctrl+Alt+clique (barra lateral, busca...) ou pedido explícito (referência do checklist): no outro painel
      if (d.outro || cliqueNoOutro()) setPainel((s) => {
        // a mesma chamada já aberta volta para a frente, em vez de outra aba
        const ja = d.rota.v === "dados" || d.rota.v === "tela" ? P.janelaCom(s, d.rota) : null;
        return ja ? P.ativar(s, ja.mi, ja.j.id) : P.abrirNoOutro(s, d.rota);
      });
      else (d.nova ? abrirAoLado : ir)(d.rota);
    };
    window.addEventListener("atelier:abrir", f);
    return () => window.removeEventListener("atelier:abrir", f);
  }, [ir, abrirAoLado]);
  // uma rajada de gravações do agente vira uma recarga só
  const tRecarga = useRef<number | undefined>(undefined);
  const recarregarTudo = () => {
    window.clearTimeout(tRecarga.current);
    tRecarga.current = window.setTimeout(() => {
      // temas (arquivos em disco) e workspaces têm o seu fluxo: o "focus" falso acordava tudo, 1×/s durante o streaming.
      // Quem lê dados do workspace ouve `atelier:dados`.
      const seq = workspaceSeqRef.current;
      api.bancadas()
        .then((remotos) => {
          if (workspaceSeqRef.current !== seq) return;
          const podePodar = backfillWsOkSeqRef.current === seq;
          setWs((w) => {
            if (!w) return w;
            const prox = W.mesclarRemotos(w, remotos, podePodar);
            if (prox !== w) {
              arquivadosAntes.current = new Set(Object.keys(prox.info).filter((k) => prox.info[k]?.arquivado));
            }
            return prox;
          });
        })
        .catch(() => {});
      aoMudarEsquema().finally(() => window.dispatchEvent(new Event("atelier:dados")));
    }, 300);
  };
  // uma aba devolvida por uma janela destacada: volta para a bancada e o painel de onde saiu (e para perto da aba
  // que estava depois dela); a bancada dela fica à vista. Bancada que não existe mais: no que está à vista.
  const receberDevolvida = (d: Devolvida) => {
    const lugar = d.de;
    const k = lugar?.ws && wsRef.current?.estados[lugar.ws] ? lugar.ws : undefined;
    if (k && wsRef.current?.ativo !== k) abrirWs(k);
    mudarDe(k)((s) => P.devolverNa(s, d.rota, lugar?.mi ?? s.foco, lugar?.antes));
  };

  // pedidos para a tela, vindos do MCP (o agente) e do Comando: a lista está em core/src/api.rs (ACOES_TELA)
  const pedidoDaTela = (d: PedidoTela) => {
    // pedido de um agente que roda num terminal do atelier: vale na bancada desse terminal (o Paulo continua no
    // que está vendo); sem sessão (ou terminal não achado), na bancada à vista
    const w0 = wsRef.current;
    const doAgente = d.sessao != null && w0 ? Object.keys(w0.estados).find((k) => W.sessoesDe(w0.estados[k]).some((t) => t.sessao === d.sessao)) : undefined;
    const setPainel = doAgente ? mudarDe(doAgente) : setPainelAtivo;
    const naMetade = (f: (s: EstadoPainel) => EstadoPainel) => setPainel((s) => {
      if (d.metade == null) return f(s);
      const n = d.metade >= s.metades.length ? P.novoAoLado(s) : s;
      return f(P.focar(n, Math.min(d.metade, n.metades.length - 1)));
    });
    switch (d.acao) {
      case "abrir": {
        if (!d.rota) return;
        // já aberto (a mesma coisa numa janela da bancada): traz para a frente e recarrega, em vez de abrir outra
        const ja = !d.ao_lado ? P.janelaCom((doAgente ? w0?.estados[doAgente] : null) ?? painel, d.rota) : null;
        if (ja) {
          setPainel((s) => P.ativar(s, ja.mi, ja.j.id));
          if (d.rota.v === "arquivos" && d.rota.arquivo) window.dispatchEvent(new CustomEvent("atelier:recarregar-arquivo", { detail: d.rota.arquivo }));
          else window.dispatchEvent(new Event("focus"));
        } else if (d.metade != null) setPainel((s) => P.abrirNaMetade(s, d.rota!, d.metade!, d.ao_lado));
        else setPainel((s) => (d.ao_lado ? P.abrirNova(s, d.rota!) : P.navegar(s, d.rota!)));
        return;
      }
      case "bancada":
        abrirWs(d.item ? W.chaveItem(d.item.id) : W.GERAL, d.item ? { titulo: d.item.titulo || "Sem título" } : undefined);
        return;
      case "fechar_bancada":
        setWs((w) => {
          if (!w) return w;
          const k = d.item ? W.chaveItem(d.item.id) : w.ativo;
          const prox = W.fechar(w, k);
          if (prox !== w && w.estados[k]) {
            for (const m of w.estados[k].metades) {
              for (const j of m.janelas) {
                const r = P.rotaDe(j);
                if (r.v === "conversa") notificarAbaConversaFechada(j.id, r.id);
              }
            }
          }
          return prox;
        });
        return;
      case "visao_geral": setVerWs(true); return;
      case "renomear_bancada":
        renomearWs(d.item ? W.chaveItem(d.item.id) : W.GERAL, d.nome ?? "");
        return;
      // com um painel só, dividir cria outro à direita; com os outros escondidos (Ctrl+\\), mostra de novo
      case "dividir": case "mostrar_direita": setPainel((s) => (s.metades.length < 2 || P.haEscondidos(s) ? P.dividir(s) : s)); return;
      case "esconder_direita": setPainel((s) => (s.metades.length > 1 && !P.haEscondidos(s) ? P.dividir(s) : s)); return;
      case "fixar": case "desafixar": case "expandir": {
        const qual = d.janela ?? "atual";
        setPainel((s) => {
          const id = qual === "atual" ? janelaAtiva(s)?.id : P.acharJanela(s, qual)?.j.id;
          if (!id) return s;
          if (d.acao === "expandir") return P.alternarExpandida(s, id);
          const j = P.acharJanela(s, id)!.j;
          return !!j.fixada === (d.acao === "fixar") ? s : P.alternarFixada(s, id);
        });
        return;
      }
      case "juntar": setPainel(P.juntar); return;
      case "modo": naMetade((s) => P.mudarModo(s, s.foco, d.modo as P.Modo)); return;
      case "fechar": naMetade((s) => P.fecharJanelas(s, d.janela ?? "atual")); return;
      case "focar": {
        const id = d.janela;
        if (id) setPainel((s) => { const achada = P.acharJanela(s, id); return achada ? P.ativar(s, achada.mi, id) : s; });
        else naMetade((s) => s);
        return;
      }
      case "terminal":
        // pedido de um agente: o terminal novo nasce na bancada dele (na pasta do terminal dele, se não disser)
        if (doAgente && w0) {
          const dele = W.sessoesDe(w0.estados[doAgente]).find((t) => t.sessao === d.sessao);
          rotaTerminal(d.cwd ?? dele?.cwd ?? undefined, d.programa ?? undefined, d.titulo ?? undefined, d.shell ?? undefined)
            .then((r) => naMetade((s) => P.abrirNova(s, r)));
          return;
        }
        naMetade((s) => s);
        // espera o foco mudar de metade antes de abrir
        window.setTimeout(() => abrirTerminal(d.cwd ?? undefined, d.programa ?? undefined, d.titulo ?? undefined, d.shell ?? undefined), 0);
        return;
      case "barra_lateral": mudarBarra(!d.mostrar); return;
      case "tema": if (d.tema) setTema(d.tema); return;
      case "zoom": if (d.zoom) mudarPrefs({ zoom: d.zoom }); return;
      case "preferencias":
        if (d.preferencias) {
          setPrefs(d.preferencias);
          setTemaEstado(d.preferencias.tema);
          definirGraficos(d.preferencias.graficos);
          window.dispatchEvent(new CustomEvent("atelier:preferencias", { detail: d.preferencias }));
        }
        return;
      case "configuracoes": setConfig((d.secao as SecaoConfig) ?? "aparencia"); return;
      case "busca": window.dispatchEvent(new CustomEvent("atelier:busca", { detail: d.texto ?? "" })); return;
      case "workspace_ativo": return;
      // o agente pediu para trocar de workspace: pergunta
      case "pedir_bancada": // nome da v0.7.x: o núcleo já converte, mas aceitar não custa
      case "pedir_workspace": if (d.caminho) setPedidoTroca({ caminho: d.caminho, nome: d.nome ?? d.caminho, doAgente: true }); return;
      case "recarregar": window.dispatchEvent(new Event("focus")); return;
      // outro processo (o agente, pelo MCP) gravou no banco: esquema, visões, workspaces e o que está à vista
      case "mudou": recarregarTudo(); return;
      case "filtrar": window.dispatchEvent(new CustomEvent("atelier:filtrar", { detail: { texto: d.texto ?? "" } })); return;
      case "destacar": if (d.codigo) destacar(d.codigo); return;
      case "falta": notificarFalta(d.texto ?? "", d.agente ?? undefined); return;
      // cofre: o agente pediu um valor (a caixa de permitir), um pedido venceu, ou o cofre mudou
      case "cofre-pedido": case "cofre-pedido-fim": case "cofre-mudou":
        window.dispatchEvent(new CustomEvent("atelier:cofre", { detail: d }));
        return;
      case "conversa_fechada": window.dispatchEvent(new CustomEvent("atelier:conversa-fechada", { detail: d })); return;
      // rede pessoal: repassa para ConfigRede, Conversa e IndicadorRede, recarrega workspaces e avisa conflito/atenção/handoff
      case "rede":
        window.dispatchEvent(new CustomEvent("atelier:rede", { detail: d }));
        if (d.evento === "bancadas_mudaram" || d.evento === "estado_mudou") {
          carregarWorkspaces();
        }
        if (d.evento === "handoff" && d.bancada_id) {
          const infoHandoff = {
            bancada_id: d.bancada_id,
            item_uuid: d.item_uuid ?? null,
            conversa_uuid: d.conversa_uuid ?? null,
          };
          notificar({
            msg: `Continuar de ${d.device_nome ?? "outro aparelho"}`,
            nivel: "info",
            assunto: "app",
            de: "Handoff",
            acao: {
              rotulo: "Abrir aqui",
              fazer: () => abrirHandoffRecebido(infoHandoff),
            },
          });
        }
        if (d.evento === "tela_atencao") {
          const ev = d as PedidoTela & {
            workspace_id?: string | null;
            episodio_id?: string;
            origem?: string;
            resumo?: string;
            ativo?: boolean;
            ttl_segs?: number;
          };
          const deviceId = ev.device_id?.trim() ?? "";
          const deviceNome = ev.device_nome?.trim() || deviceId.slice(0, 8) || "Outro PC";
          const episodioId = ev.episodio_id?.trim() ?? "";
          if (deviceId && episodioId) {
            const ativo = Boolean(ev.ativo);
            const res = registrarAlertaTela({
              device_id: deviceId,
              device_nome: deviceNome,
              workspace_id: ev.workspace_id ?? null,
              conversa_uuid: ev.conversa_uuid ?? null,
              episodio_id: episodioId,
              origem: ev.origem ?? "janela",
              resumo: ev.resumo ?? "",
              ativo,
              ttl_segs: typeof ev.ttl_segs === "number" ? ev.ttl_segs : 30,
            });
            if (ativo && res.novoEpisodio && !telaRemotaAVista(deviceId)) {
              notificar({
                msg: ev.resumo?.trim() || "Atenção necessária na tela remota.",
                nivel: "aviso",
                assunto: "app",
                de: `${deviceNome} pede atenção na tela`,
                acao: {
                  rotulo: "Abrir tela",
                  fazer: () => {
                    dispensarAlertaPeer(deviceId);
                    abrir({ v: "tela", peer: deviceId, nome: deviceNome }, true, true);
                  },
                },
              });
            }
          }
        }
        if (d.evento === "conflito_salvo") {
          if (d.caminho_backup) {
            notificar({
              msg: `Conflito salvo em ${d.caminho_backup}`,
              nivel: "aviso",
              assunto: "app",
            });
          } else if (d.caminho_relativo) {
            notificar({
              msg: `Conflito de arquivo preservado em .atelier-versoes/: ${d.caminho_relativo}`,
              nivel: "aviso",
              assunto: "app",
            });
          } else {
            const n = d.conflitos_salvos ?? 1;
            notificar({
              msg: n > 1
                ? `${n} conflitos de edição concorrente foram salvos em Versões.`
                : "Conflito de edição concorrente salvo em Versões.",
              nivel: "aviso",
              assunto: "app",
            });
          }
        }
        if (d.evento === "sinal_atencao") {
          notificar({
            msg: `Atenção no Warp: tentativa de acesso rejeitada (${d.motivo ?? "dispositivo revogado"}).`,
            nivel: "aviso",
            assunto: "app",
          });
        }
        return;
      // o hook de um agente avisou: acende a bancada e, se terminou ou espera você, avisa
      case "agente": {
        if (d.sessao == null || !d.estado) return;
        marcarAgente(d.sessao, d.estado as EstadoAgente);
        // o mesmo aviso repetido (sem ninguém ter ido ver) não vira outro toast
        if (d.estado === "trabalhando" || !deveAvisar(d.sessao, d.estado as EstadoAgente)) return;
        const w = wsRef.current;
        const k = w ? W.bancadaDaSessao(w, d.sessao) : undefined;
        // o agente que você está olhando agora (app em foco, bancada dele aberta, terminal dele à vista) não vira
        // toast: vai só para o sininho, e a carinha muda de cor
        const aVista = agenteAVista(d.sessao);
        // olhando para ele: já foi atendido (não entra na fila da barra de status)
        if (aVista) atender([d.sessao]);
        // a conversa avisa o sininho por conta própria (com o texto do que aconteceu)
        if (d.sessao < 0) return;
        // quem manda é a bancada (o nome dele em destaque); clicar vai até o agente
        notificar({
          msg: d.estado === "esperando" ? "um agente está esperando você." : "um agente terminou.",
          nivel: d.estado === "esperando" ? "aviso" : "info", assunto: "agente",
          de: k && w ? (w.info[k]?.titulo ?? k) : "Agente", agente: k ? d.sessao : undefined,
        }, aVista);
        return;
      }
    }
  };
  // outras telas pedem as Configurações numa seção (ex.: o Comando sem agente → Integrações)
  useEffect(() => {
    // `detail`: a seção, ou `{ secao, modelo }` para abrir Configurações → Orquestrador direto na página de um modelo
    const f = (e: Event) => {
      const d = (e as CustomEvent<string | { secao?: string; modelo?: { provedor: string; modelo: string } }>).detail;
      const secao = (typeof d === "string" ? d : d?.secao) as SecaoConfig | undefined;
      const modelo = typeof d === "object" && d ? d.modelo : undefined;
      setConfigModelo(modelo ? { ...modelo, vez: Date.now() } : null);
      setConfig(secao || "aparencia");
    };
    window.addEventListener("atelier:config", f);
    return () => window.removeEventListener("atelier:config", f);
  }, []);
  const pedidoRef = useRef(pedidoDaTela);
  pedidoRef.current = pedidoDaTela;
  // os pedidos vão em fila: o que vem logo depois de uma troca de workspace espera ela terminar (o agente costuma
  // trocar e já mandar abrir alguma coisa)
  const fila = useRef(Promise.resolve());
  const mudouPendenteRef = useRef(false);
  const enfileirar = (d: PedidoTela) => {
    const alvo = d.bancada ?? d.workspace;
    if (alvo) {
      const minha = WORKSPACE_DA_JANELA ? decodificarWorkspace(WORKSPACE_DA_JANELA) : workspacesRef.current?.ativa?.caminho;
      if (minha && !mesmoWorkspace(minha, alvo)) return;
    }
    if (d.acao === "workspace_ativo" && WORKSPACE_DA_JANELA) return;
    // rajada de "mudou" (sync aplicando lotes): um só pendente basta, senão o "workspace_ativo" fica atrás de dezenas de recargas
    if (d.acao === "mudou") {
      if (mudouPendenteRef.current) return;
      mudouPendenteRef.current = true;
    }
    fila.current = fila.current.then(async () => {
      if (d.acao === "mudou") mudouPendenteRef.current = false;
      if (d.acao === "workspace_ativo") {
        // troca iniciada por esta janela (trocarWorkspaceJa) já roda aposTrocarWorkspace: não duplica
        if (eraTrocaLocal(d.caminho)) return;
        await aposTrocarWorkspaceRef.current();
        await new Promise((r) => window.setTimeout(r, 300));
      } else pedidoRef.current(d);
    }).catch(() => {});
  };
  const workspacesRef = useRef(workspaces);
  workspacesRef.current = workspaces;
  const aposTrocarWorkspaceRef = useRef(aposTrocarWorkspace);
  aposTrocarWorkspaceRef.current = aposTrocarWorkspace;
  const [janelaDoSnapshot, setJanelaDoSnapshot] = useState<string>();
  useEffect(() => {
    let ws: WebSocket | null = null;
    let parar = false;
    let espera = 0;
    const ligar = () => {
      const janela = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
      const q = workspaceNaQuery();
      ws = new WebSocket(BASE.replace(/^http/, "ws") + `/tela/eventos?janela=${janela}${q ? `&${q}` : ""}`);
      ws.onmessage = (m) => {
        const pedido = JSON.parse(String(m.data));
        if (pedido.acao === "foto_da_tela_pronta") setJanelaDoSnapshot(janela);
        else enfileirar(pedido as PedidoTela);
      };
      ws.onopen = () => { espera = 0; };
      ws.onclose = () => { if (!parar) window.setTimeout(ligar, Math.min(10000, (espera = espera * 2 || 500))); };
    };
    ligar();
    return () => { parar = true; ws?.close(); };
  }, []);

  useEffect(() => {
    let solta: (() => void) | undefined;
    const seguir = (url: string) => {
      const { tipo, valor, codigo, caminho } = partesDoLink(url);
      if (tipo === "doc" && codigo) {
        // atelier://doc/<código>/<caminho>: o arquivo, dentro da pasta do documento
        if (!caminho) abrirCodigo(codigo, (r) => abrirAoLado(r));
        else api.itens({ q: codigo }).then((l) => {
          const it = l.find((i) => i.codigo === codigo);
          if (!it) return avisar(`Não achei o documento #${codigo}.`);
          if (!it.pasta) return avisar(`O documento #${codigo} ainda não tem pasta.`);
          const sep = it.pasta.includes("\\") ? "\\" : "/";
          abrirAoLado({ v: "arquivos", raiz: it.pasta, arquivo: `${it.pasta}${sep}${caminho.split("/").join(sep)}` });
        }).catch(falhou);
      }
      else if (tipo === "cofre") {
        const refSeg = valor.trim().replace(/^cofre:/i, "");
        const idNum = Number(refSeg);
        if (/^\d+$/.test(refSeg) && Number.isInteger(idNum) && idNum > 0) abrirAoLado({ v: "cofre", segredo: idNum });
        else if (refSeg) abrirAoLado({ v: "cofre", segredo: refSeg });
        else avisar(`Link de segredo inválido: ${url}`);
      }
      else if (tipo === "visao") {
        api.visoes().then((vs) => {
          const v = vs.find((x) => x.nome.toLowerCase() === valor.toLowerCase());
          if (v) abrirAoLado({ v: "visao", id: v.id });
          else avisar(`A visão “${valor}” não existe neste workspace.`);
        }).catch(falhou);
      } else if (tipo === "workspace") {
        const b = workspacesRef.current?.workspaces.find((x) => x.nome.toLowerCase() === valor.toLowerCase());
        if (b) abrirJanelaDoWorkspace(b.caminho, b.nome);
        else avisar(`O workspace “${valor}” não existe.`);
      } else if (tipo === "conversa" && Number(valor)) mostrar({ v: "conversa", id: Number(valor) });
    };
    // no navegador de teste (sem o núcleo), o link colado na busca abre aqui mesmo
    const local = (e: Event) => seguir((e as CustomEvent<string>).detail);
    window.addEventListener("atelier:link-local", local);
    // navegador de teste: a janela destacada chama direto (sem Tauri)
    const devolvidaLocal = (e: Event) => receberDevolvida((e as CustomEvent<Devolvida>).detail);
    window.addEventListener("atelier:devolver", devolvidaLocal);
    (async () => {
      try {
        const { listen } = await import("@tauri-apps/api/event");
        const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
        const largarLink = await getCurrentWebviewWindow().listen<string>("atelier:link", (e) => seguir(e.payload));
        // uma janela destacada devolveu a aba: ela volta como aba nova aqui
        const largarDevolver = await getCurrentWebviewWindow().listen<Devolvida>("atelier:devolver", (e) => {
          receberDevolvida(e.payload);
          import("@tauri-apps/api/window").then(({ getCurrentWindow }) => getCurrentWindow().setFocus()).catch(() => {});
        });
        solta = () => { largarLink(); largarDevolver(); };
        void listen;
        if (!WORKSPACE_DA_JANELA) {
          const { invoke } = await import("@tauri-apps/api/core");
          const inicial = await invoke<string | null>("link_inicial");
          if (inicial) await invoke("seguir_link", { url: inicial });
        }
      } catch { /* no navegador de teste não há Tauri */ }
      const inicial = ABRIR_AO_CARREGAR;
      if (inicial) window.setTimeout(() => seguir(`atelier://${inicial.startsWith("conversa/") ? "" : "doc/"}${inicial}`), 800);
    })();
    return () => { solta?.(); window.removeEventListener("atelier:link-local", local); window.removeEventListener("atelier:devolver", devolvidaLocal); };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // o que está na tela, em texto: vai para a API (o agente consulta com tela → estado) e para o Comando
  const descricaoTela = useMemo(() => (ws ? descreverTela(ws, workspaces, visoes, zoom) : ""), [ws, workspaces, visoes, zoom]);
  const fotoDaTela = useMemo(() => ws ? W.fotografarAbertas(ws) : [], [ws]);
  useEffect(() => {
    if (!descricaoTela) return;
    const t = window.setTimeout(() => api.estadoDaTela(descricaoTela, fotoDaTela, janelaDoSnapshot).catch(() => {}), 400);
    return () => window.clearTimeout(t);
  }, [descricaoTela, fotoDaTela, janelaDoSnapshot]);

  const passo = (n: number) => setPainel((e) => { const a = janelaAtiva(e); return a ? P.irParaPasso(e, a.id, a.pos + n) : e; });
  const voltar = () => passo(-1);
  const avancar = () => passo(1);
  const voltarRef = useRef(voltar);
  voltarRef.current = voltar;
  const avancarRef = useRef(avancar);
  avancarRef.current = avancar;

  const zenRef = useRef(zen);
  zenRef.current = zen;
  const ultimoEsc = useRef(0);
  // atalhos do painel de trabalho e da navegação (todos configuráveis: src/atalhos.ts)
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      const alvo = e.target as HTMLElement;
      const digitando = !!alvo.closest?.("input, textarea, [contenteditable=true]");
      // no terminal, as teclas são do programa (Ctrl+W apaga palavra, setas...): só passam os atalhos do painel (andar
      // na fita com Ctrl+Alt+setas, mover, dividir...), que o terminal também deixa subir
      if (alvo.closest?.(".xterm") && !doPainel(e)) return;
      // digitando, Ctrl+Alt+letra/número é o AltGr do teclado (ABNT2: ?, °, ¹...): não é atalho
      // (o AltGr nunca vem com Shift: Ctrl+Alt+Shift+J, o expandir, vale digitando)
      if (digitando && e.ctrlKey && e.altKey && !e.shiftKey && /^(Key|Digit)/.test(e.code)) return;
      const com = (g: (s: EstadoPainel, id: string) => EstadoPainel) => setPainel((s) => { const a = janelaAtiva(s); return a ? g(s, a.id) : s; });
      const acoes: [string, () => void][] = [
        // a fixada não fecha pelo atalho: o alfinete na aba desafixa, e aí fecha
        ["fechar-janela", () => com((s, id) => {
          if (P.acharJanela(s, id)?.j.fixada) { window.setTimeout(() => avisar("Janela fixada: tire o alfinete (na aba) para fechar."), 0); return s; }
          return P.fechar(s, id);
        })],
        ["proxima-janela", () => setPainel((s) => P.focarVizinha(s, 1))],
        ["janela-anterior", () => setPainel((s) => P.focarVizinha(s, -1))],
        ["modo-abas", () => setPainel((s) => P.mudarModo(s, s.foco, "abas"))],
        ["modo-tile", () => setPainel((s) => P.mudarModo(s, s.foco, "tile"))],
        ["modo-fita", () => setPainel((s) => P.mudarModo(s, s.foco, "fita"))],
        ["dividir", () => setPainel(P.dividir)],
        ["foco-esquerda", () => setPainel((s) => P.focarVizinha(s, -1))],
        ["foco-direita", () => setPainel((s) => P.focarVizinha(s, 1))],
        ["mover-esquerda", () => com((s, id) => P.moverLado(s, id, -1))],
        ["mover-direita", () => com((s, id) => P.moverLado(s, id, 1))],
        ["empilhar", () => com((s, id) => P.empilhar(s, id, true))],
        ["desempilhar", () => com((s, id) => P.empilhar(s, id, false))],
        ["promover", () => com(P.promover)],
        ["largura", () => com(P.proximaLargura)],
        ["trocar-metade", () => setPainel(P.focarProximoPainel)],
        ["workspace-proximo", () => setWs((w) => (w ? W.vizinho(w, 1) : w))],
        ["workspace-anterior", () => setWs((w) => (w ? W.vizinho(w, -1) : w))],
        ["menu", () => mudarBarra((x) => !x)],
        ["config", () => setConfig("aparencia")],
        ["atalhos", () => setConfig("atalhos")],
        ["maximizar", () => setPainel((s) => P.alternarExpandida(s))],
        ["zen", () => setZen((z) => { setPainel((s) => ({ ...s, maximizada: !z })); return !z; })],
        ["painel-0", () => setPainel((s) => P.focar(s, 0))],
        ["painel-1", () => setPainel((s) => (s.metades.length > 1 ? P.focar(s, 1) : P.dividir(s)))],
        ["ir-terminal", () => setPainel((s) => {
          // o último terminal do painel com foco (ou de qualquer um); sem terminal, abre um
          const ordem = [s.foco, ...s.metades.map((_, i) => i).filter((i) => i !== s.foco)];
          for (const mi of ordem) {
            const t = [...s.metades[mi].janelas].reverse().find((j) => P.rotaDe(j).v === "terminal");
            if (t) return P.ativar(s, mi, t.id);
          }
          window.setTimeout(() => abrirTerminal(), 0);
          return s;
        })],
        ["voltar", voltarRef.current],
        ["avancar", avancarRef.current],
      ];
      for (const [id, faz] of acoes) {
        // Ctrl+B no texto é negrito: a barra lateral só fora do editor
        if (id === "menu" && alvo.closest?.(".ProseMirror, .cm-editor")) continue;
        if (bate(id, e)) { e.preventDefault(); faz(); return; }
      }
      // Esc duas vezes seguidas sai do modo Zen
      if (e.key === "Escape" && zenRef.current) {
        if (Date.now() - ultimoEsc.current < 600) { setZen(false); setPainel((s) => ({ ...s, maximizada: false })); }
        ultimoEsc.current = Date.now();
      }
    };
    const mouse = (e: MouseEvent) => {
      if (e.button === 3) voltarRef.current();
      if (e.button === 4) avancarRef.current();
    };
    window.addEventListener("keydown", f);
    window.addEventListener("mouseup", mouse);
    return () => { window.removeEventListener("keydown", f); window.removeEventListener("mouseup", mouse); };
  }, [setPainel]);

  // estável enquanto esquema e visões não mudam de verdade: ctx novo a cada render anulava o memo(Conteudo)
  const ctx = useMemo<Contexto | null>(() => esquema && visoes ? {
    esquema,
    visoes,
    criarVisao: async (d) => {
      const { id } = await api.criarVisao(d);
      await carregarVisoes();
      return id;
    },
    salvarVisao: (id, d) => {
      setVisoes((l) => l?.map((x) => (x.id === id ? { ...x, ...d } : x)) ?? l);
      api.atualizarVisao(id, d).catch(falhou);
    },
    apagarVisao: async (id) => {
      try {
        await api.apagarVisao(id);
        await carregarVisoes();
      } catch (e) {
        falhou(e);
      }
    },
    aoMudarEsquema,
  } : null, [esquema, visoes, carregarVisoes, aoMudarEsquema]);

  if (offline) {
    return (
      <div className="offline">
        <h2>Não achei a API do atelier</h2>
        <p>Ela sobe junto com o app, em 127.0.0.1:7477. Se outra cópia do atelier estiver aberta, feche e abra de novo.</p>
        <button className="btn primario" onClick={aoMudarEsquema}>Tentar de novo</button>
      </div>
    );
  }
  if (!esquema || !visoes || !ws || !ctx) return null;

  // a trilha da barra de título: workspace › tipo (do item) › o que está aberto na janela com o foco
  const visaoDoTipo = (tid: number) => visoes.find((v) => v.filtro?.tipos?.length === 1 && v.filtro.tipos[0] === tid);
  const trilha: { rotulo: string; rota?: Rota }[] = [{ rotulo: workspaces?.ativa?.nome ?? "atelier", rota: { v: "inicio" } }];
  const tipoDoItem = rota.v === "item" ? esquema.tipos.find((t) => t.id === ativa?.tipo_id) : undefined;
  if (tipoDoItem) {
    const vt = visaoDoTipo(tipoDoItem.id);
    trilha.push({ rotulo: `${tipoDoItem.icone} ${tipoDoItem.nome}`, rota: vt ? { v: "visao", id: vt.id } : { v: "lista", tipo: tipoDoItem.id } });
  }
  if (ativa?.titulo) trilha.push({ rotulo: rota.v === "item" || !ativa.icone ? ativa.titulo : `${ativa.icone} ${ativa.titulo}` });

  // título da janela (e da barra de tarefas) acompanha onde você está, sem o emoji
  document.title = `${trilha[trilha.length - 1].rotulo.replace(/^\p{Extended_Pictographic}\S*\s+/u, "")} · atelier`;


  const nav: Navegacao = {
    podeVoltar: !!ativa && ativa.pos > 0,
    podeAvancar: !!ativa && ativa.pos < ativa.hist.length - 1,
    voltar,
    avancar,
    passos: ativa ? ativa.hist.map((r, i) => ({ rotulo: ativa.rotulos?.[P.chaveRota(r)] ?? rotuloSimples(r), atual: i === ativa.pos })) : [],
    irPara: (i) => ativa && setPainel((e) => P.irParaPasso(e, ativa.id, i)),
  };

  return (
    <div className={`app${zen ? " zen" : ""}`}>
      <BarraTitulo
        esquema={esquema}
        rota={rota}
        ir={ir}
        trilha={trilha}
        alternarMenu={() => mudarBarra((f) => !f)}
        abrirConfig={() => setConfig("aparencia")}
        abrirAtalhos={() => setConfig("atalhos")}
        nav={nav}
        zoom={zoom}
        mudarZoom={(z) => mudarPrefs({ zoom: z })}
        bancada={
          <SeletorBancada
            ws={ws}
            trocar={abrirWs}
            fechar={(k) => setWs((w) => {
              if (!w) return w;
              const prox = W.fechar(w, k);
              if (prox !== w && w.estados[k]) {
                for (const m of w.estados[k].metades) {
                  for (const j of m.janelas) {
                    const r = P.rotaDe(j);
                    if (r.v === "conversa") notificarAbaConversaFechada(j.id, r.id);
                  }
                }
              }
              return prox;
            })}
            esquecer={esquecerWs}
            renomear={renomearWs}
            arquivar={arquivarWs}
            desarquivar={desarquivarWs}
          />
        }
        aoApagarItem={
          rota.v === "item"
            ? async () => {
                try {
                  const id = rota.id;
                  await api.apagarItem(id);
                  avisar("Movido para a lixeira.", async () => { await api.restaurarItem(id); ir({ v: "item", id }); });
                  if (ativa && ativa.pos > 0) voltar();
                  else if (ativa) setPainel((e) => P.fechar(e, ativa.id));
                } catch (e) {
                  falhou(e);
                }
              }
            : null
        }
      />
      <div className="corpo-app">
        <Sidebar
          visoes={visoes}
          esquema={esquema}
          rota={rota}
          ir={ir}
          workspaces={workspaces}
          abrirConfig={(secao) => setConfig(secao ?? "aparencia")}
          trocarWorkspace={trocarWorkspace}
          aoMudarVisoes={carregarVisoes}
          largura={largura}
          setLargura={setLargura}
        />
        <main className="principal" ref={palco}>
          {/* as bancadas abertas ficam montadas por trás: trocar não mata terminal nem agente */}
          {ws.abertos.filter((k) => ws.estados[k]).map((k) => (
            <div key={k} data-ws={k} className="bancada" style={{ display: k === ws.ativo ? undefined : "none" }}>
              <PainelTrabalho estado={ws.estados[k]} mudar={mudarEstavel(k)} ctx={ctx} ativo={k === ws.ativo} bancada={k} />
            </div>
          ))}
        </main>
      </div>
      {config && (
        <Suspense fallback={null}>
          <Configuracoes
            inicial={config}
            modeloInicial={configModelo}
            tema={tema}
            temas={temas}
            recarregarTemas={carregarTemas}
            setTema={setTema}
            esquema={esquema}
            irTipo={(id) => { setConfig(null); ir({ v: "tipo", id }); }}
            aoMudarEsquema={aoMudarEsquema}
            aoFechar={() => { setConfig(null); carregarWorkspaces(); }}
            aoTrocarWorkspace={aposTrocarWorkspace}
            prefs={prefs}
            mudarPrefs={mudarPrefs}
            configCaminho={configCaminho}
            recarregarConfig={recarregarConfig}
            workspace={workspaces?.ativa ?? null}
            recuperacaoPendente={recuperacaoPendente}
            setRecuperacaoPendente={setRecuperacaoPendente}
          />
        </Suspense>
      )}
      <ComandoAgente descricao={descricaoTela} />
      <PedidosDosAgentes />
      <BarraStatus ws={ws} irAoAgente={irAoAgente} />
      <PilulaTelaRemota />
      <CapturaGlobal prefs={prefs} />
      <VisualizadorDeImagem />
      <EscolherAgente />
      <AvisoAtualizacao prefs={prefs} />
      <ConversasFechadas />
      {verAtalhos && <Atalhos aoFechar={() => setVerAtalhos(false)} />}
      {verWs && (
        <VisaoGeralBancadas
          ws={ws}
          aoEscolher={(k) => { abrirWs(k); setVerWs(false); }}
          aoFechar={() => setVerWs(false)}
          fecharWs={(k) => setWs((w) => {
            if (!w) return w;
            const prox = W.fechar(w, k);
            if (prox !== w && w.estados[k]) {
              for (const m of w.estados[k].metades) {
                for (const j of m.janelas) {
                  const r = P.rotaDe(j);
                  if (r.v === "conversa") notificarAbaConversaFechada(j.id, r.id);
                }
              }
            }
            return prox;
          })}
          renomear={renomearWs}
          arquivar={arquivarWs}
          desarquivar={desarquivarWs}
          esquecer={esquecerWs}
        />
      )}
      <PilhaDeAvisos />
      <ModalIngressoDireto />
      <DialogoConfirmar />
      <DitadoGlobal />
      <SeloDoisTempos />
      <PedidoDoAgente />
      {esquema && <JanelaSegredo esquema={esquema} wsItem={ws ? W.itemDa(ws.ativo) : null} />}
      {aposentando && (
        <AposentarBancada
          id={W.itemDa(aposentando)!}
          titulo={ws?.info[aposentando]?.titulo ?? aposentando}
          aoArquivar={() => { const k = aposentando; arquivarAgora(k); }}
          aoFechar={() => setAposentando(null)}
        />
      )}
      {pedidoTroca && (
        <div className="modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && setPedidoTroca(null)}>
          <div className="modal confirmar-workspace">
            <h3>{pedidoTroca.doAgente ? "O agente quer trocar de workspace" : "Trocar de workspace"}</h3>
            <p>
              Trocar esta janela para o workspace <strong>{pedidoTroca.nome}</strong>?
              {ws && ws.abertos.some((k) => ws.estados[k] && W.sessoesDe(ws.estados[k]).length > 0)
                ? " Os terminais e agentes abertos nesta janela vão fechar."
                : ""}
            </p>
            <p className="dica">Para trabalhar nas duas ao mesmo tempo, abra a outra numa janela nova.</p>
            <div className="ca-acoes">
              <button className="btn" onClick={() => setPedidoTroca(null)}>Cancelar</button>
              <button className="btn" onClick={() => { const p = pedidoTroca; setPedidoTroca(null); abrirJanelaDoWorkspace(p.caminho, p.nome); }}>Abrir em nova janela</button>
              <button className="btn primario" autoFocus onClick={() => { const p = pedidoTroca; setPedidoTroca(null); trocarWorkspaceJa(p.caminho); }}>Trocar</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
