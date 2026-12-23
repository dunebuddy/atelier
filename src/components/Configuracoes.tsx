import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity, AlertTriangle, Bell, Download, FileCode, FolderCog, Info, Keyboard, LayoutPanelLeft,
  MessageSquare, Mic, Monitor, Network, Package, Palette, Plug, RefreshCw, Search, Shapes,
  SquareTerminal, Workflow, X,
} from "lucide-react";
import { api, type Workspace, type Esquema, type Preferencias, type ResultadoCriarRede, type TemaArquivo } from "../api";
import { buscarConfig, normalizarTexto, type ResultadoBuscaConfig } from "../buscaConfig";
import { avisar, falhou, type Tema } from "../ui";
import { abrirArquivo } from "./conversa/Markdown";
import { SecaoDesempenho } from "./desempenho/Config";
import { SecaoNotificacoes } from "./Avisos";
import { SecaoAtalhos } from "./ConfigAtalhos";
import { SecaoRede } from "./ConfigRede";
import { SecaoDitado } from "./Ditado";
import { SecaoConversa } from "./conversa/Config";
import { ALVO_QUALIDADE, SecaoOrquestrador, type PedidoOrquestrador } from "./conversa/Orquestrador";
import { BlocoConfig, CabecaSecao, SeloEscopo } from "./config/Estrutura";
import {
  GRUPOS_CONFIG, META_SECAO, resolverInicial,
  type AbaAgentes, type IconeSecao, type SecaoCanonica, type SecaoConfig,
} from "./config/mapaConfig";
import { SecaoAparencia } from "./config/SecaoAparencia";
import { SecaoEspaco } from "./config/SecaoEspaco";
import { SecaoAgentes } from "./config/SecaoAgentes";
import { SecaoWorkspaces, SecaoSistema, SecaoSobre, SecaoTerminal } from "./config/SecaoMaquina";
import { SecaoAtualizacoes } from "./config/SecaoAtualizacoes";
import { SecaoEsteWorkspace, SecaoTipos } from "./config/SecaoWorkspace";
import "./config/config.css";

export type { SecaoConfig };

const ICONES: Record<IconeSecao, React.ReactNode> = {
  Palette: <Palette size={15} />,
  LayoutPanelLeft: <LayoutPanelLeft size={15} />,
  Keyboard: <Keyboard size={15} />,
  Bell: <Bell size={15} />,
  MessageSquare: <MessageSquare size={15} />,
  Workflow: <Workflow size={15} />,
  Plug: <Plug size={15} />,
  Mic: <Mic size={15} />,
  Monitor: <Monitor size={15} />,
  Package: <Package size={15} />,
  Network: <Network size={15} />,
  SquareTerminal: <SquareTerminal size={15} />,
  Activity: <Activity size={15} />,
  Download: <Download size={15} />,
  Info: <Info size={15} />,
  FolderCog: <FolderCog size={15} />,
  Shapes: <Shapes size={15} />,
};

export function Configuracoes({
  inicial = "aparencia",
  modeloInicial,
  tema,
  temas,
  recarregarTemas,
  setTema,
  esquema,
  irTipo,
  aoMudarEsquema,
  aoFechar,
  aoTrocarWorkspace,
  prefs,
  mudarPrefs,
  workspace,
  configCaminho,
  recarregarConfig,
  recuperacaoPendente = null,
  setRecuperacaoPendente,
}: {
  inicial?: SecaoConfig;
  /** abre Configurações → Orquestrador direto na página deste modelo (o "Abrir cartela" do Desempenho) */
  modeloInicial?: { provedor: string; modelo: string; vez: number } | null;
  /** o workspace aberto (para as configurações dele) */
  workspace: Workspace | null;
  prefs: Preferencias | null;
  mudarPrefs: (d: Partial<Preferencias>) => void;
  configCaminho?: string | null;
  recarregarConfig?: () => Promise<{ preferencias: Preferencias; caminho: string }>;
  esquema: Esquema;
  irTipo: (id: number) => void;
  aoMudarEsquema: () => Promise<void>;
  tema: Tema;
  temas: TemaArquivo[];
  recarregarTemas: () => void;
  setTema: (t: Tema) => void;
  aoFechar: () => void;
  aoTrocarWorkspace: () => void;
  recuperacaoPendente?: ResultadoCriarRede | null;
  setRecuperacaoPendente?: (r: ResultadoCriarRede | null) => void;
}) {
  const destinoInicial = useMemo(() => resolverInicial(inicial, workspace != null), [inicial, workspace]);
  const [secao, setSecao] = useState<SecaoCanonica>(destinoInicial.secao);
  const [abaAgentes, setAbaAgentes] = useState<AbaAgentes>(destinoInicial.abaAgentes ?? "clis");
  const [busca, setBusca] = useState("");
  const [selecionado, setSelecionado] = useState(0);
  const [destaque, setDestaque] = useState<{ secao: SecaoCanonica; alvo: string; vez: number } | null>(() =>
    destinoInicial.alvo && inicial !== "painel"
      ? { secao: destinoInicial.secao, alvo: destinoInicial.alvo, vez: Date.now() }
      : null,
  );
  // o que Configurações → Orquestrador deve abrir ao aparecer: a aba Qualidade (vinda da busca) ou a página de um modelo
  const [pedidoOrq, setPedidoOrq] = useState<PedidoOrquestrador | null>(() =>
    destinoInicial.secao === "orquestrador" && destinoInicial.alvo === ALVO_QUALIDADE ? { aba: "qualidade", vez: Date.now() } : null,
  );
  useEffect(() => {
    if (modeloInicial) setPedidoOrq({ modelo: { provedor: modeloInicial.provedor, modelo: modeloInicial.modelo }, vez: modeloInicial.vez });
  }, [modeloInicial]);
  const [caminhoLocal, setCaminhoLocal] = useState<string | null>(configCaminho ?? null);
  const [recarregando, setRecarregando] = useState(false);
  const [erroToml, setErroToml] = useState<string | null>(null);
  const [avisoFecharRecuperacao, setAvisoFecharRecuperacao] = useState(false);

  const buscaRef = useRef<HTMLInputElement>(null);
  const corpoRef = useRef<HTMLElement>(null);
  const focoAnteriorRef = useRef<HTMLElement | null>(
    typeof document !== "undefined" && document.activeElement instanceof HTMLElement ? document.activeElement : null,
  );
  const primeiraMontagemRef = useRef(true);

  useEffect(() => {
    if (!recuperacaoPendente) setAvisoFecharRecuperacao(false);
  }, [recuperacaoPendente]);

  const tentarFechar = useCallback(() => {
    if (recuperacaoPendente) {
      setAvisoFecharRecuperacao(true);
      setBusca("");
      setSecao("rede");
      avisar("Guarde sua Chave de Recuperação antes de fechar: marque a confirmação e clique em Concluir.");
      return;
    }
    aoFechar();
  }, [recuperacaoPendente, aoFechar]);

  // devolve o foco onde o usuário estava ao fechar o modal
  useEffect(() => {
    const anterior = focoAnteriorRef.current;
    return () => {
      if (anterior && anterior.isConnected) {
        anterior.focus({ preventScroll: true });
      }
    };
  }, []);

  // acompanha mudanças externas em `inicial` (ex.: evento atelier:config disparado com o modal já aberto)
  useEffect(() => {
    if (primeiraMontagemRef.current) {
      primeiraMontagemRef.current = false;
      return;
    }
    setBusca("");
    setSecao(destinoInicial.secao);
    if (destinoInicial.secao === "orquestrador" && destinoInicial.alvo === ALVO_QUALIDADE) setPedidoOrq({ aba: "qualidade", vez: Date.now() });
    if (destinoInicial.abaAgentes) setAbaAgentes(destinoInicial.abaAgentes);
    if (destinoInicial.alvo) {
      setDestaque({ secao: destinoInicial.secao, alvo: destinoInicial.alvo, vez: Date.now() });
    }
  }, [destinoInicial]);

  // se o workspace fechar enquanto estava numa seção dela, volta para Aparência
  useEffect(() => {
    if (!workspace && (secao === "workspace" || secao === "tipos")) {
      setSecao("aparencia");
    }
  }, [workspace, secao]);

  const caminho = configCaminho ?? caminhoLocal;
  useEffect(() => {
    if (configCaminho) setCaminhoLocal(configCaminho);
    else api.configInfo().then((r) => setCaminhoLocal(r.caminho)).catch(() => {});
  }, [configCaminho]);

  const resultados = useMemo(
    () => buscarConfig(busca, { incluirWorkspace: workspace != null }),
    [busca, workspace],
  );
  useEffect(() => { setSelecionado(0); }, [busca]);

  // Esc (limpa busca primeiro, depois fecha) e / ou Ctrl+K para focar a busca unificada
  useEffect(() => {
    const aoTecla = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if (e.key === "Escape") {
        if (busca.trim()) {
          e.preventDefault();
          setBusca("");
          buscaRef.current?.focus();
        } else {
          e.preventDefault();
          tentarFechar();
        }
        return;
      }
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        buscaRef.current?.focus();
        buscaRef.current?.select();
        return;
      }
      if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const alvo = e.target as HTMLElement | null;
        if (alvo && (alvo.tagName === "INPUT" || alvo.tagName === "TEXTAREA" || alvo.isContentEditable)) return;
        e.preventDefault();
        buscaRef.current?.focus();
      }
    };
    window.addEventListener("keydown", aoTecla);
    return () => window.removeEventListener("keydown", aoTecla);
  }, [tentarFechar, busca]);

  const irParaSecao = (id: SecaoCanonica, opts?: { aba?: AbaAgentes; alvo?: string }) => {
    setBusca("");
    setSecao(id);
    if (opts?.aba) setAbaAgentes(opts.aba);
    if (id === "orquestrador" && opts?.alvo === ALVO_QUALIDADE) setPedidoOrq({ aba: "qualidade", vez: Date.now() });
    if (opts?.alvo) {
      setDestaque({ secao: id, alvo: opts.alvo, vez: Date.now() });
    } else {
      corpoRef.current?.scrollTo({ top: 0 });
    }
  };

  const irParaResultado = (r: ResultadoBuscaConfig) => {
    irParaSecao(r.secao, { aba: r.aba, alvo: r.alvo ?? r.titulo });
  };

  // rola e destaca o bloco de destino após navegar pela busca ou deep-link
  useEffect(() => {
    if (!destaque || destaque.secao !== secao || busca.trim()) return;
    const alvoNorm = normalizarTexto(destaque.alvo);
    let timerLimpar: number | undefined;
    const aplicar = () => {
      const raiz = corpoRef.current;
      if (!raiz) return false;
      const porAtributo = Array.from(raiz.querySelectorAll<HTMLElement>("[data-alvo]"));
      let el: HTMLElement | null =
        porAtributo.find((x) => normalizarTexto(x.dataset.alvo ?? "") === alvoNorm)
        ?? porAtributo.find((x) => normalizarTexto(x.dataset.alvo ?? "").includes(alvoNorm))
        ?? null;
      if (!el) {
        const candidatos = Array.from(
          raiz.querySelectorAll<HTMLElement>("h4, h3, strong, .linha-config, .auto-bloco, .cfg-bloco, label"),
        );
        const achado = candidatos.find((c) => normalizarTexto(c.textContent ?? "").includes(alvoNorm));
        el = achado?.closest<HTMLElement>(".auto-bloco, .linha-config, .cfg-bloco") ?? achado ?? null;
      }
      if (!el) return false;
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      el.classList.remove("config-destaque");
      void el.offsetWidth;
      el.classList.add("config-destaque");
      timerLimpar = window.setTimeout(() => el?.classList.remove("config-destaque"), 2000);
      return true;
    };
    const raf = requestAnimationFrame(() => {
      if (!aplicar()) {
        // seções assíncronas podem montar o conteúdo logo depois
        window.setTimeout(aplicar, 180);
      }
    });
    return () => {
      cancelAnimationFrame(raf);
      if (timerLimpar) window.clearTimeout(timerLimpar);
    };
  }, [destaque, secao, abaAgentes, busca]);

  const abrirConfigToml = async () => {
    let arq = caminho;
    if (!arq) {
      try {
        const info = await api.configInfo();
        arq = info.caminho;
        setCaminhoLocal(arq);
      } catch (e) {
        falhou(e);
        return;
      }
    }
    abrirArquivo(arq);
    tentarFechar();
  };

  const recarregarDoArquivo = async () => {
    setRecarregando(true);
    setErroToml(null);
    try {
      if (recarregarConfig) {
        await recarregarConfig();
      } else {
        await api.recarregarPreferencias();
      }
      avisar("config.toml recarregado e validado.");
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setErroToml(msg);
    } finally {
      setRecarregando(false);
    }
  };

  const meta = META_SECAO[secao];
  const gruposVisiveis = GRUPOS_CONFIG.filter((g) => !g.soComWorkspace || workspace != null);

  return (
    <div className="modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && tentarFechar()}>
      <div className="modal config-modal" role="dialog" aria-modal="true" aria-label="Configurações">
        <nav className="config-nav" aria-label="Seções de configuração">
          <div className="cfg-nav-lista">
            {gruposVisiveis.map((g) => (
              <div key={g.id} className={`cfg-nav-grupo${g.id === "workspace" ? " workspace" : ""}`}>
                <div className="cfg-nav-grupo-cabeca">
                  <span className="cfg-nav-grupo-titulo">{g.titulo}</span>
                  {g.id === "workspace" && workspace && (
                    <span className="cfg-nav-workspace-nome" title={workspace.nome}>{workspace.nome}</span>
                  )}
                </div>
                {g.itens.map((it) => {
                  const ativo = !busca.trim() && secao === it.id;
                  return (
                    <button
                      key={it.id}
                      type="button"
                      className={`cfg-nav-item${ativo ? " ativo" : ""}`}
                      aria-current={ativo ? "page" : undefined}
                      onClick={() => irParaSecao(it.id)}
                    >
                      {ICONES[it.icone]}
                      <span>{it.rotulo}</span>
                    </button>
                  );
                })}
              </div>
            ))}
          </div>

          <div className="config-nav-pe">
            <button
              type="button"
              className="cfg-nav-toml"
              onClick={abrirConfigToml}
              title={caminho ? `Abrir ${caminho} no atelier` : "Abrir config.toml no atelier"}
            >
              <FileCode size={13} />
              <span>config.toml</span>
            </button>
            <button
              type="button"
              className="cfg-nav-recarregar"
              onClick={recarregarDoArquivo}
              disabled={recarregando}
              title="Recarregar e validar config.toml do disco"
              aria-label="Recarregar config.toml do disco"
            >
              <RefreshCw size={13} className={recarregando ? "girando" : ""} />
            </button>
          </div>
        </nav>

        <div className="config-direita">
          <header className="config-topo">
            <div className="config-busca">
              <Search size={14} className="config-busca-icone" />
              <input
                ref={buscaRef}
                type="text"
                aria-label="Buscar em todas as configurações"
                placeholder="Buscar em todas as configurações…"
                value={busca}
                onChange={(e) => setBusca(e.target.value)}
                onKeyDown={(e) => {
                  if (!busca.trim() || resultados.length === 0) return;
                  if (e.key === "ArrowDown") {
                    e.preventDefault();
                    setSelecionado((i) => (i + 1) % resultados.length);
                  } else if (e.key === "ArrowUp") {
                    e.preventDefault();
                    setSelecionado((i) => (i - 1 + resultados.length) % resultados.length);
                  } else if (e.key === "Enter") {
                    e.preventDefault();
                    const alvo = resultados[selecionado] ?? resultados[0];
                    if (alvo) irParaResultado(alvo);
                  }
                }}
              />
              {busca ? (
                <button
                  type="button"
                  className="config-busca-limpar"
                  title="Limpar busca (Esc)"
                  aria-label="Limpar busca"
                  onClick={() => { setBusca(""); buscaRef.current?.focus(); }}
                >
                  <X size={13} />
                </button>
              ) : (
                <kbd className="cfg-busca-atalho" title="Pressione / ou Ctrl+K para buscar">/</kbd>
              )}
            </div>
            <div className="cfg-topo-espaco" />
            <button
              type="button"
              className="btn-icone"
              onClick={tentarFechar}
              title={recuperacaoPendente ? "Confirme a guarda da Chave de Recuperação antes de fechar" : "Fechar (Esc)"}
              aria-label="Fechar"
            >
              <X size={17} />
            </button>
          </header>

          {avisoFecharRecuperacao && recuperacaoPendente && (
            <div className="config-erro-toml" role="alert">
              <AlertTriangle size={16} />
              <div className="config-erro-toml-texto">
                <strong>Chave de Recuperação pendente de confirmação</strong>
                <span>Marque &ldquo;Guardei esta chave fora deste computador&rdquo; e clique em Concluir antes de fechar as Configurações.</span>
              </div>
              <button type="button" className="btn-icone" title="Fechar aviso" onClick={() => setAvisoFecharRecuperacao(false)}>
                <X size={14} />
              </button>
            </div>
          )}
          {erroToml && (
            <div className="config-erro-toml" role="alert">
              <AlertTriangle size={16} />
              <div className="config-erro-toml-texto">
                <strong>Não foi possível recarregar o config.toml</strong>
                <span>{erroToml}</span>
              </div>
              <button type="button" className="btn" onClick={abrirConfigToml}>Abrir config.toml</button>
              <button type="button" className="btn-icone" title="Fechar aviso" onClick={() => setErroToml(null)}>
                <X size={14} />
              </button>
            </div>
          )}

          <section className="config-corpo" ref={corpoRef}>
            {busca.trim() ? (
              <div className="config-resultados">
                <div className="config-resultados-cabeca">
                  {resultados.length > 0
                    ? `${resultados.length} ${resultados.length === 1 ? "resultado" : "resultados"} para “${busca.trim()}”`
                    : `Nenhum resultado para “${busca.trim()}”`}
                </div>
                {resultados.length > 0 ? (
                  <div className="config-resultados-lista" role="listbox" aria-label="Resultados da busca nas configurações">
                    {resultados.map((r, i) => (
                      <button
                        key={r.id}
                        type="button"
                        role="option"
                        aria-selected={i === selecionado}
                        className={`config-resultado${i === selecionado ? " ativo" : ""}`}
                        onMouseEnter={() => setSelecionado(i)}
                        onClick={() => irParaResultado(r)}
                      >
                        <div className="config-resultado-topo">
                          <strong>{r.titulo}</strong>
                          <div className="config-resultado-meta">
                            <span className="config-resultado-secao">{r.secaoNome}</span>
                            <SeloEscopo escopo={r.escopo} nomeWorkspace={workspace?.nome} compacto />
                          </div>
                        </div>
                        <span className="config-resultado-desc">{r.descricao}</span>
                      </button>
                    ))}
                  </div>
                ) : (
                  <div className="config-vazio">
                    <p>Nenhuma configuração encontrada para “{busca.trim()}”.</p>
                    <p className="dica">
                      Tente outra palavra, como <code>fonte</code>, <code>tema</code>, <code>atalho</code>,{" "}
                      <code>microfone</code>, <code>backup</code>, <code>mcp</code>, <code>tipos</code> ou{" "}
                      <code>orquestrador</code>.
                    </p>
                  </div>
                )}
              </div>
            ) : (
              <div className={`cfg-pagina${meta.larga ? " larga" : ""}`}>
                <CabecaSecao
                  titulo={meta.titulo}
                  subtitulo={meta.subtitulo}
                  escopo={meta.escopo}
                  nomeWorkspace={workspace?.nome}
                />

                {secao === "aparencia" && (
                  <SecaoAparencia
                    tema={tema}
                    temas={temas}
                    setTema={setTema}
                    recarregar={recarregarTemas}
                    zoom={prefs?.zoom ?? 100}
                    setZoom={(z) => mudarPrefs({ zoom: z })}
                    graficos={prefs?.graficos}
                    setGraficos={(g) => mudarPrefs({ graficos: g })}
                  />
                )}

                {secao === "espaco" && prefs && (
                  <SecaoEspaco prefs={prefs} mudar={mudarPrefs} />
                )}

                {secao === "atalhos" && prefs && (
                  <BlocoConfig alvo="Atalhos">
                    <div className="cfg-embutido">
                      <SecaoAtalhos prefs={prefs} mudar={mudarPrefs} />
                    </div>
                  </BlocoConfig>
                )}

                {secao === "notificacoes" && (
                  <BlocoConfig alvo="Notificações">
                    <div className="cfg-embutido">
                      <SecaoNotificacoes />
                    </div>
                  </BlocoConfig>
                )}

                {secao === "conversa" && prefs && (
                  <SecaoConversa
                    prefs={prefs}
                    mudar={mudarPrefs}
                    aoIrParaSecao={(s) => {
                      const d = resolverInicial(s, workspace != null);
                      irParaSecao(d.secao, { aba: d.abaAgentes, alvo: d.alvo });
                    }}
                  />
                )}

                {secao === "orquestrador" && prefs && (
                  <SecaoOrquestrador prefs={prefs} mudar={mudarPrefs} pedido={pedidoOrq} aoAtenderPedido={() => setPedidoOrq(null)} />
                )}

                {secao === "agentes" && (
                  <SecaoAgentes
                    aba={abaAgentes}
                    aoMudarAba={setAbaAgentes}
                    aoFechar={tentarFechar}
                  />
                )}

                {secao === "ditado" && (
                  <BlocoConfig alvo="Ditado">
                    <div className="cfg-embutido">
                      <SecaoDitado />
                    </div>
                  </BlocoConfig>
                )}

                {secao === "sistema" && (
                  <SecaoSistema
                    prefs={prefs}
                    mudar={mudarPrefs}
                    caminho={caminho}
                    recarregando={recarregando}
                    aoAbrirConfig={abrirConfigToml}
                    aoRecarregar={recarregarDoArquivo}
                  />
                )}

                {secao === "workspaces" && (
                  <SecaoWorkspaces
                    aoTrocar={aoTrocarWorkspace}
                    aoIrRede={() => irParaSecao("rede")}
                  />
                )}

                {secao === "rede" && (
                  <div className="cfg-embutido" data-alvo="Warp">
                    <SecaoRede
                      recuperacaoPendente={recuperacaoPendente}
                      setRecuperacaoPendente={setRecuperacaoPendente}
                      aoIrWorkspaces={() => irParaSecao("workspaces")}
                    />
                  </div>
                )}

                {secao === "terminal" && <SecaoTerminal />}

                {secao === "desempenho" && prefs && (
                  <SecaoDesempenho prefs={prefs} mudar={mudarPrefs} aoFechar={tentarFechar} />
                )}

                {secao === "atualizacoes" && (
                  <SecaoAtualizacoes prefs={prefs} mudar={mudarPrefs} />
                )}

                {secao === "sobre" && <SecaoSobre />}

                {secao === "workspace" && workspace && (
                  <SecaoEsteWorkspace
                    workspace={workspace}
                    aoFechar={tentarFechar}
                    aoIrWorkspaces={() => irParaSecao("workspaces")}
                  />
                )}

                {secao === "tipos" && workspace && (
                  <SecaoTipos esquema={esquema} irTipo={irTipo} aoMudarEsquema={aoMudarEsquema} />
                )}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
