import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Activity, AlertTriangle, Check, Copy, FileCode, FolderOpen, FolderPlus, Keyboard, Languages, Info, LayoutPanelLeft, MessageSquare, Mic, Network, Package, Palette, Pencil, Plug, Plus, RefreshCw, Search, Shapes, SquareTerminal, Timer, Waypoints, X, Bell } from "lucide-react";
import { abrirNoNavegador, Agente, api, Bancada, Bancadas, Esquema, Integracoes, Preferencias, ResultadoCriarRede, TemaArquivo, AgenteCli, UsoAgente } from "../api";
import { buscarConfig, normalizarTexto, type ResultadoBuscaConfig } from "../buscaConfig";
import { abrirArquivo } from "./conversa/Markdown";
import { SecaoAutomacao, SecaoGeral } from "./Automacao";
import { SecaoDesempenho } from "./desempenho/Config";
import { SecaoHooks, SecaoNotificacoes } from "./Avisos";
import { McpsAgentes } from "./McpsAgentes";
import { SecaoAtalhos } from "./ConfigAtalhos";
import { SecaoPainelPadrao } from "./ConfigPainel";
import { SecaoRede } from "./ConfigRede";
import { procurarAtualizacao } from "./Atualizacao";
import { avisar, falhou, Tema } from "../ui";
import { abrirWorkspace } from "./Workspaces";
import { SecaoDitado } from "./Ditado";
import { LinhaConversa, SecaoConversa } from "./conversa/Config";
import { SecaoOrquestrador } from "./conversa/Orquestrador";
import { apiConversa, SituacaoAgente } from "./conversa/Conversa";
import { Marca } from "./Marca";
import { mudarPerguntarLink, perguntarLink } from "../linkTerminal";
import { FONTE_PADRAO, guardarFonteTerminal, instalada, lerFonteTerminal, pilhaDeFontes, SUGESTOES } from "../fonteTerminal";
import { CATEGORICAS, ESCALAS, achar, naEscala, type Base, type Esquema as EsquemaDeCor } from "./conversa/componentes/graficos/esquemas";
import { Seletor } from "./Seletor";

// as do app (engrenagem da barra de título) e as da bancada aberta (botão no rodapé da barra lateral)
export type SecaoConfig = "aparencia" | "geral" | "bancadas" | "rede" | "integracoes" | "mcps" | "ditado" | "conversa" | "orquestrador" | "automacao" | "editor" | "terminal" | "painel" | "atalhos" | "notificacoes" | "desempenho" | "sobre" | "bancada" | "tipos";
type Secao = SecaoConfig;

const TEMAS: { id: Tema; nome: string; cores: string[] }[] = [
  { id: "claro", nome: "Claro", cores: ["#faf9f5", "#f2f0e8", "#c96442", "#2b2a27"] },
  { id: "escuro", nome: "Escuro", cores: ["#262624", "#1f1e1d", "#d97757", "#ecebe6"] },
];

/** Pede uma pasta ao sistema (no app). No navegador de teste não há diálogo: devolve null. */
async function escolherPasta(inicial?: string): Promise<string | null> {
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const r = await open({ directory: true, defaultPath: inicial });
    return typeof r === "string" ? r : null;
  } catch {
    return null;
  }
}

/** Abre um endereço no navegador do sistema (no navegador de teste, numa aba nova). */
function abrirFora(url: string) {
  abrirNoNavegador(url);
}

function slug(s: string) {
  return s.normalize("NFD").replace(/[̀-ͯ]/g, "").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
}

export function Configuracoes({
  inicial = "aparencia", tema, temas, recarregarTemas, setTema, esquema, irTipo, aoMudarEsquema, aoFechar, aoTrocarBancada, prefs, mudarPrefs, bancada, configCaminho, recarregarConfig, recuperacaoPendente = null, setRecuperacaoPendente,
}: {
  inicial?: Secao;
  /** a bancada aberta (para as configurações dela) */
  bancada: Bancada | null;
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
  aoTrocarBancada: () => void;
  recuperacaoPendente?: ResultadoCriarRede | null;
  setRecuperacaoPendente?: (r: ResultadoCriarRede | null) => void;
}) {
  const [secao, setSecao] = useState<Secao>(inicial);
  const [busca, setBusca] = useState("");
  const [selecionado, setSelecionado] = useState(0);
  const [destaque, setDestaque] = useState<{ secao: Secao; alvo: string; vez: number } | null>(null);
  const [caminhoLocal, setCaminhoLocal] = useState<string | null>(configCaminho ?? null);
  const [recarregando, setRecarregando] = useState(false);
  const [erroToml, setErroToml] = useState<string | null>(null);
  const [avisoFecharRecuperacao, setAvisoFecharRecuperacao] = useState(false);
  const buscaRef = useRef<HTMLInputElement>(null);
  const corpoRef = useRef<HTMLElement>(null);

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

  const daBancada = inicial === "bancada" || inicial === "tipos";
  const escopo = daBancada ? "bancada" : "app";
  const caminho = configCaminho ?? caminhoLocal;

  useEffect(() => {
    if (configCaminho) setCaminhoLocal(configCaminho);
    else if (!daBancada) api.configInfo().then((r) => setCaminhoLocal(r.caminho)).catch(() => {});
  }, [configCaminho, daBancada]);

  const resultados = useMemo(() => buscarConfig(busca, escopo), [busca, escopo]);
  useEffect(() => { setSelecionado(0); }, [busca]);

  const item = (id: Secao, icone: React.ReactNode, nome: string) => (
    <button
      className={!busca.trim() && secao === id ? "ativo" : ""}
      onClick={() => { setBusca(""); setSecao(id); }}
    >
      {icone} {nome}
    </button>
  );

  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (busca.trim()) {
        e.preventDefault();
        setBusca("");
        buscaRef.current?.focus();
      } else {
        e.preventDefault();
        tentarFechar();
      }
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [tentarFechar, busca]);

  const irParaResultado = (r: ResultadoBuscaConfig) => {
    setBusca("");
    setSecao(r.secao);
    setDestaque({ secao: r.secao, alvo: r.alvo ?? r.titulo, vez: Date.now() });
  };

  useEffect(() => {
    if (!destaque || destaque.secao !== secao || busca.trim()) return;
    const alvoNorm = normalizarTexto(destaque.alvo);
    let timerLimpar: number | undefined;
    const aplicar = () => {
      const raiz = corpoRef.current;
      if (!raiz) return false;
      const candidatos = Array.from(raiz.querySelectorAll<HTMLElement>("h4, h3, strong, .linha-config, .auto-bloco, label"));
      const achado = candidatos.find((el) => normalizarTexto(el.textContent ?? "").includes(alvoNorm));
      const el = achado?.closest<HTMLElement>(".auto-bloco, .linha-config") ?? achado;
      if (!el) return false;
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      el.classList.remove("config-destaque");
      void el.offsetWidth;
      el.classList.add("config-destaque");
      timerLimpar = window.setTimeout(() => el.classList.remove("config-destaque"), 2000);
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
  }, [destaque, secao, busca]);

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

  return (
    <div className="modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && tentarFechar()}>
      <div className="modal config-modal">
        <nav className="config-nav">
          {daBancada ? (
            <>
              <div className="config-nav-titulo">Bancada {bancada?.nome ?? ""}</div>
              {item("bancada", <Package size={15} />, "Bancada")}
              {item("tipos", <Shapes size={15} />, "Tipos e modelos")}
            </>
          ) : (
            <>
              <div className="config-nav-titulo">Configurações</div>
              {item("aparencia", <Palette size={15} />, "Aparência")}
              {item("geral", <Languages size={15} />, "Geral")}
              {item("bancadas", <Package size={15} />, "Bancadas")}
              {item("rede", <Network size={15} />, "Rede")}
              {item("integracoes", <Plug size={15} />, "Integrações")}
              {item("mcps", <Waypoints size={15} />, "MCPs dos agentes")}
              {item("conversa", <MessageSquare size={15} />, "Conversa")}
              {item("orquestrador", <Waypoints size={15} />, "Orquestrador")}
              {item("ditado", <Mic size={15} />, "Ditado")}
              {item("editor", <FileCode size={15} />, "Editor de arquivos")}
              {item("terminal", <SquareTerminal size={15} />, "Terminal")}
              {item("painel", <LayoutPanelLeft size={15} />, "Painel padrão")}
              {item("atalhos", <Keyboard size={15} />, "Atalhos")}
              {item("notificacoes", <Bell size={15} />, "Notificações")}
              {item("automacao", <Timer size={15} />, "Automação")}
              {item("desempenho", <Activity size={15} />, "Desempenho")}
              {item("sobre", <Info size={15} />, "Sobre")}
            </>
          )}
        </nav>
        <div className="config-direita">
          <header className="config-topo">
            <div className="config-busca">
              <Search size={14} className="config-busca-icone" />
              <input
                ref={buscaRef}
                type="text"
                aria-label="Buscar nas configurações"
                placeholder={daBancada ? "Buscar nesta bancada…" : "Buscar nas configurações…"}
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
              {busca && (
                <button
                  type="button"
                  className="config-busca-limpar"
                  title="Limpar busca (Esc)"
                  aria-label="Limpar busca"
                  onClick={() => { setBusca(""); buscaRef.current?.focus(); }}
                >
                  <X size={13} />
                </button>
              )}
            </div>
            {!daBancada && (
              <div className="config-topo-acoes">
                <button
                  type="button"
                  className="btn"
                  onClick={abrirConfigToml}
                  title={caminho ? `Abrir ${caminho} no atelier` : "Abrir config.toml no atelier"}
                >
                  <FileCode size={14} /> Abrir config.toml
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={recarregarDoArquivo}
                  disabled={recarregando}
                  title="Recarregar e validar config.toml do disco"
                >
                  <RefreshCw size={14} className={recarregando ? "girando" : ""} /> Recarregar do arquivo
                </button>
              </div>
            )}
            <button type="button" className="btn-icone" onClick={tentarFechar} title={recuperacaoPendente ? "Confirme a guarda da Chave de Recuperação antes de fechar" : "Fechar (Esc)"} aria-label="Fechar">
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
              <button type="button" className="btn-icone" title="Fechar aviso" onClick={() => setAvisoFecharRecuperacao(false)}><X size={14} /></button>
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
              <button type="button" className="btn-icone" title="Fechar aviso" onClick={() => setErroToml(null)}><X size={14} /></button>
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
                          <span className="config-resultado-secao">{r.secaoNome}</span>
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
                      <code>microfone</code>, <code>tempo</code>, <code>mcp</code> ou <code>orquestrador</code>.
                    </p>
                  </div>
                )}
              </div>
            ) : (
              <>
                {secao === "aparencia" && (
                  <SecaoAparencia tema={tema} temas={temas} setTema={setTema} recarregar={recarregarTemas} zoom={prefs?.zoom ?? 100} setZoom={(z) => mudarPrefs({ zoom: z })}
                    graficos={prefs?.graficos} setGraficos={(g) => mudarPrefs({ graficos: g })} />
                )}
                {secao === "geral" && (
                  <>
                    {prefs && <SecaoGeral prefs={prefs} mudar={mudarPrefs} />}
                    <h3>Idioma</h3>
                    <p className="dica">Por enquanto só português. Quando houver outros, aparecem aqui.</p>
                    <Seletor className="campo" style={{ maxWidth: 260 }} value="pt-BR" disabled aoMudar={() => {}}>
                      <option value="pt-BR">Português (Brasil)</option>
                    </Seletor>
                  </>
                )}
                {secao === "bancadas" && <SecaoBancadas aoTrocar={aoTrocarBancada} aoAbrirConfig={abrirConfigToml} />}
                {secao === "rede" && (
                  <SecaoRede
                    recuperacaoPendente={recuperacaoPendente}
                    setRecuperacaoPendente={setRecuperacaoPendente}
                  />
                )}
                {secao === "bancada" && bancada && <SecaoEstaBancada bancada={bancada} aoFechar={aoFechar} />}
                {secao === "integracoes" && <><SecaoIntegracoes /><SecaoHooks /></>}
                {secao === "mcps" && <McpsAgentes aoFechar={aoFechar} />}
                {secao === "notificacoes" && <SecaoNotificacoes />}
                {secao === "ditado" && <SecaoDitado />}
                {secao === "conversa" && prefs && <SecaoConversa prefs={prefs} mudar={mudarPrefs} />}
                {secao === "orquestrador" && prefs && <SecaoOrquestrador prefs={prefs} mudar={mudarPrefs} />}
                {secao === "painel" && prefs && <SecaoPainelPadrao prefs={prefs} mudar={mudarPrefs} />}
                {secao === "atalhos" && prefs && <SecaoAtalhos prefs={prefs} mudar={mudarPrefs} />}
                {secao === "automacao" && prefs && <SecaoAutomacao prefs={prefs} mudar={mudarPrefs} />}
                {secao === "desempenho" && prefs && <SecaoDesempenho prefs={prefs} mudar={mudarPrefs} aoFechar={aoFechar} />}
                {secao === "sobre" && (
                  <>
                    <h3>Sobre o atelier</h3>
                    <div className="sobre">
                      <Marca />
                      <div>
                        <div className="sobre-nome">atelier <span className="tag cor-blue">versão {__VERSAO__}</span></div>
                        <p className="dica" style={{ margin: "4px 0 0" }}>Gestão pessoal sob medida, com controle total para agentes de IA pelo MCP.</p>
                      </div>
                    </div>
                    <div style={{ display: "flex", gap: 8, marginTop: 14, flexWrap: "wrap" }}>
                      <button className="btn primario" onClick={procurarAtualizacao}>Procurar versão nova agora</button>
                      <button className="btn" onClick={() => abrirFora("https://github.com/dunebuddy/atelier/releases")}>O que mudou em cada versão</button>
                      <button className="btn" onClick={() => abrirFora("https://github.com/dunebuddy/atelier")}>Código no GitHub</button>
                    </div>
                    <p className="dica" style={{ marginTop: 14 }}>
                      O aviso automático de versão nova liga e desliga em Automação. As versões saem em github.com/dunebuddy/atelier/releases.
                    </p>
                  </>
                )}
                {secao === "automacao" && prefs && (
                  <>
                    <h4 style={{ marginTop: 22 }}>Atualização</h4>
                    <label className="menu-item" style={{ cursor: "pointer", paddingLeft: 0 }}>
                      <input type="checkbox" checked={prefs.atualizacao?.avisar ?? true} style={{ accentColor: "var(--acento)" }}
                        onChange={(e) => mudarPrefs({ atualizacao: { avisar: e.target.checked } })} />
                      Ao abrir, ver se tem versão nova e avisar (só instala se você mandar)
                    </label>
                    <button className="btn" onClick={procurarAtualizacao}>Procurar versão nova agora</button>
                    <p className="dica">Versão instalada: {__VERSAO__}. As versões saem em github.com/dunebuddy/atelier/releases.</p>
                  </>
                )}
                {secao === "editor" && prefs && (
                  <>
                    <h3>Editor de arquivos</h3>
                    <p className="dica">Vale para os arquivos abertos no painel da direita (texto, código, Markdown, HTML).</p>
                    <h4>Salvar automaticamente</h4>
                    <div className="inicio-bancada">
                      {([
                        ["desligado", "Desligado", "Você salva com Ctrl+S ou no botão Salvar."],
                        ["atraso", "Depois de uma pausa", "Salva sozinho quando você para de digitar."],
                        ["foco", "Ao sair do arquivo", "Salva quando o foco sai do editor (clicar em outro lugar, trocar de janela)."],
                      ] as const).map(([id, nome, dica]) => (
                        <label key={id} className={prefs.editor.auto_salvar === id ? "ligado" : ""}>
                          <input type="radio" checked={prefs.editor.auto_salvar === id} onChange={() => mudarPrefs({ editor: { ...prefs.editor, auto_salvar: id } })} />
                          <strong>{nome}</strong>
                          <small>{dica}</small>
                        </label>
                      ))}
                    </div>
                    {prefs.editor.auto_salvar === "atraso" && (
                      <div className="auto-campos" style={{ marginTop: 10 }}>
                        <label>Pausa de <input type="number" min={200} step={100} value={prefs.editor.atraso_ms} onChange={(e) => mudarPrefs({ editor: { ...prefs.editor, atraso_ms: Math.max(200, Number(e.target.value) || 1000) } })} /> ms</label>
                      </div>
                    )}
                    <p className="dica" style={{ marginTop: 16 }}>Se o arquivo mudar fora daqui (o agente editou) enquanto você tem mudanças, nada é salvo por cima: o painel avisa.</p>
                  </>
                )}
                {secao === "terminal" && <SecaoTerminal />}
                {secao === "tipos" && <SecaoTipos esquema={esquema} irTipo={irTipo} aoMudarEsquema={aoMudarEsquema} />}
              </>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}

/** Configurações → Terminal: fonte e tamanho da letra (desta máquina). */
const ic = (n: number) => String.fromCodePoint(n);
const PREVIA = `${ic(0xf31a)} paulo@wks  ${ic(0xe5ff)} ~/projetos/atelier  ${ic(0xe0a0)} master ${ic(0xf00c)}
ação, café, 0O1lI {} => != ->`;

function SecaoTerminal() {
  const [f, setF] = useState(lerFonteTerminal);
  const [instaladas] = useState(() => SUGESTOES.filter(instalada));
  const mudar = (d: Partial<typeof f>) => {
    const novo = { ...f, ...d };
    setF(novo);
    guardarFonteTerminal(novo);
  };
  const existe = instalada(f.familia);
  const [perguntar, setPerguntar] = useState(perguntarLink);
  return (
    <>
      <h3>Terminal</h3>
      <p className="dica">
        Vale para todos os terminais e agentes desta máquina, na hora. Os ícones dos prompts (oh-my-posh, starship...) vêm
        de uma Nerd Font: se uma estiver instalada, ela entra só para esses símbolos e o texto fica na fonte escolhida.
      </p>
      <h4>Fonte</h4>
      <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
        <input className="campo" style={{ maxWidth: 280 }} list="fontes-terminal" value={f.familia}
          onChange={(e) => mudar({ familia: e.target.value })} placeholder={FONTE_PADRAO.familia} />
        <datalist id="fontes-terminal">{instaladas.map((n) => <option key={n} value={n} />)}</datalist>
        <label className="auto-campos" style={{ margin: 0 }}>
          Tamanho <input type="number" min={8} max={32} value={f.tamanho} onChange={(e) => mudar({ tamanho: Number(e.target.value) || FONTE_PADRAO.tamanho })} />
        </label>
        {(f.familia !== FONTE_PADRAO.familia || f.tamanho !== FONTE_PADRAO.tamanho) && (
          <button className="btn" onClick={() => mudar(FONTE_PADRAO)}>Voltar ao padrão</button>
        )}
      </div>
      {f.familia.trim() && !existe && <p className="dica" style={{ color: "var(--perigo, #c0392b)" }}>Esta fonte não está instalada nesta máquina: o terminal usa a próxima da fila.</p>}
      {instaladas.length > 0 && (
        <p className="dica">Instaladas aqui: {instaladas.map((n, i) => <span key={n}>{i > 0 && ", "}<a href="#" onClick={(e) => { e.preventDefault(); mudar({ familia: n }); }}>{n}</a></span>)}</p>
      )}
      <h4>Prévia</h4>
      <pre style={{ fontFamily: pilhaDeFontes(f.familia), fontSize: f.tamanho, padding: "10px 12px", borderRadius: 6, background: "var(--bg-fundo)", border: "1px solid var(--borda, transparent)", margin: 0 }}>
        {PREVIA}
      </pre>
      <h4>Links</h4>
      <label className="menu-item" style={{ cursor: "pointer", paddingLeft: 0 }}>
        <input type="checkbox" checked={perguntar} style={{ accentColor: "var(--acento)" }}
          onChange={(e) => { setPerguntar(e.target.checked); mudarPerguntarLink(e.target.checked); }} />
        Perguntar antes de abrir um link do terminal (Ctrl+clique) no navegador
      </label>
    </>
  );
}

/** Configurações da bancada aberta: nome, pasta e o workspace dela. */
function SecaoEstaBancada({ bancada, aoFechar }: { bancada: Bancada; aoFechar: () => void }) {
  const [nome, setNome] = useState(bancada.nome);
  const gravarNome = async () => {
    if (nome.trim() && nome.trim() !== bancada.nome) await api.renomearBancada(bancada.caminho, nome.trim()).catch(falhou);
  };
  return (
    <>
      <h3>Bancada</h3>
      <p className="dica">Os tipos, propriedades, visões e documentos desta bancada ficam no banco dela, na pasta abaixo.</p>
      <h4>Nome</h4>
      <input className="campo" style={{ maxWidth: 320 }} value={nome} onChange={(e) => setNome(e.target.value)} onBlur={gravarNome}
        onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()} />
      <h4>Pasta</h4>
      <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
        <code style={{ flex: 1, overflow: "hidden", textOverflow: "ellipsis" }}>{bancada.caminho}</code>
        <button className="btn" onClick={() => api.abrirPasta(bancada.caminho).catch(falhou)}><FolderOpen size={14} /> Abrir a pasta</button>
      </div>
      <h4>Workspace da bancada</h4>
      <p className="dica">
        O painel de trabalho da bancada inteira, fora de qualquer documento. Terminal e agente abertos nele nascem na pasta da
        bancada: é o lugar do agente que coordena tudo (o do bom dia, do ponto, das regras do dia).
      </p>
      <button className="btn primario" onClick={() => { abrirWorkspace(); aoFechar(); }}><LayoutPanelLeft size={14} /> Abrir o workspace da bancada</button>
      <p className="dica" style={{ marginTop: 18 }}>Para criar, trocar ou tirar bancadas: Configurações do app → Bancadas.</p>
    </>
  );
}

function SecaoBancadas({ aoTrocar, aoAbrirConfig }: { aoTrocar: () => void; aoAbrirConfig: () => void }) {
  const [dados, setDados] = useState<Bancadas | null>(null);
  const [renomeando, setRenomeando] = useState<string | null>(null);
  const [nome, setNome] = useState("");
  const [local, setLocal] = useState("");
  const [localMexido, setLocalMexido] = useState(false);

  const carregar = () => api.bancadas().then(setDados).catch(falhou);
  useEffect(() => { carregar(); }, []);

  if (!dados) return null;
  const sep = dados.separador;
  const localSugerido = nome.trim() ? `${dados.sugestao}${sep}${slug(nome) || "bancada"}` : "";
  const localFinal = localMexido ? local : localSugerido;

  const ativar = async (b: Bancada) => {
    try {
      await api.ativarBancada(b.caminho);
      aoTrocar();
    } catch (e) {
      falhou(e);
    }
  };

  const criar = async () => {
    if (!nome.trim() || !localFinal.trim()) return;
    try {
      await api.criarBancada({ nome: nome.trim(), caminho: localFinal.trim(), ativar: true });
      aoTrocar();
    } catch (e) {
      falhou(e);
    }
  };

  const abrirExistente = async () => {
    const p = await escolherPasta(dados.sugestao);
    if (!p) return;
    try {
      await api.criarBancada({ nome: "", caminho: p, ativar: true });
      aoTrocar();
    } catch (e) {
      falhou(e);
    }
  };

  return (
    <>
      <h3>Bancadas</h3>
      <p className="dica">
        Cada bancada é uma pasta com tudo dentro: o banco (<code>atelier.db</code>) e as pastas dos itens. Uma por
        cliente ou contexto. Para backup, copie a pasta.
      </p>

      <div className="bancadas-lista">
        {dados.bancadas.map((b) => {
          const ativa = dados.ativa?.caminho === b.caminho;
          return (
            <div key={b.caminho} className={`bancada-linha${ativa ? " ativa" : ""}`}>
              <div className="bancada-icone">{b.nome.slice(0, 1).toUpperCase()}</div>
              <div className="bancada-info">
                {renomeando === b.caminho ? (
                  <input
                    className="campo"
                    autoFocus
                    defaultValue={b.nome}
                    onBlur={async (e) => {
                      setRenomeando(null);
                      if (e.target.value.trim() && e.target.value !== b.nome) {
                        await api.renomearBancada(b.caminho, e.target.value).catch(falhou);
                        carregar();
                      }
                    }}
                    onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
                  />
                ) : (
                  <div className="bancada-nome">{b.nome} {ativa && <span className="selo">aberta</span>}</div>
                )}
                <div className="bancada-caminho">{b.caminho}</div>
              </div>
              <button className="btn-icone" title="Renomear" onClick={() => setRenomeando(b.caminho)}><Pencil size={14} /></button>
              <button className="btn-icone" title="Abrir a pasta" onClick={() => api.abrirPasta(b.caminho).catch(falhou)}><FolderOpen size={14} /></button>
              {!ativa && (
                <>
                  <button className="btn" onClick={() => ativar(b)}>Abrir</button>
                  <button
                    className="btn-icone"
                    title="Tirar da lista (não apaga nada do disco)"
                    onClick={async () => { await api.removerBancada(b.caminho).catch(falhou); carregar(); }}
                  >
                    <X size={14} />
                  </button>
                </>
              )}
            </div>
          );
        })}
      </div>

      <h4>Nova bancada</h4>
      <div className="nova-bancada">
        <label>
          <span>Nome</span>
          <input className="campo" placeholder="Ex.: Trabalho, Fábrica, Pessoal" value={nome} onChange={(e) => setNome(e.target.value)} />
        </label>
        <label>
          <span>Pasta</span>
          <div style={{ display: "flex", gap: 6 }}>
            <input
              className="campo mono"
              placeholder={`${dados.sugestao}${sep}...`}
              value={localFinal}
              onChange={(e) => { setLocal(e.target.value); setLocalMexido(true); }}
            />
            <button
              className="btn"
              onClick={async () => {
                const p = await escolherPasta(dados.sugestao);
                if (p) { setLocal(nome.trim() ? `${p}${sep}${slug(nome)}` : p); setLocalMexido(true); }
              }}
            >
              <FolderOpen size={14} /> Escolher…
            </button>
          </div>
        </label>
        <p className="dica">A bancada nasce limpa: só a visão Todos os documentos. Os tipos, propriedades e visões você cria.</p>
        <div style={{ display: "flex", gap: 8, marginTop: 4 }}>
          <button className="btn primario" onClick={criar} disabled={!nome.trim()}>
            <FolderPlus size={14} /> Criar e abrir
          </button>
          <button className="btn" onClick={abrirExistente}>Abrir pasta que já é bancada…</button>
        </div>
      </div>

      <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap", marginTop: 22 }}>
        <p className="dica" style={{ margin: 0 }}>
          Configuração geral em <code>{dados.pasta_atelier}{sep}config.toml</code>
        </p>
        <button type="button" className="btn" onClick={aoAbrirConfig}><FileCode size={14} /> Abrir config.toml</button>
      </div>
    </>
  );
}

function Amostra({ cores }: { cores: string[] }) {
  return (
    <div className="tema-amostra" style={{ background: cores[0] }}>
      <div style={{ background: cores[1] }} />
      <div>
        <span style={{ background: cores[3], opacity: 0.85 }} />
        <span style={{ background: cores[3], opacity: 0.35, width: "60%" }} />
        <span style={{ background: cores[2], width: "34%" }} />
      </div>
    </div>
  );
}

const ALTURAS = [62, 88, 44, 74, 55, 96];
const CALOR = [[0.05, 0.2, 0.35, 0.3, 0.6, 0.1, 0], [0.15, 0.45, 0.7, 0.55, 0.8, 0.2, 0.05], [0.3, 0.6, 1, 0.85, 0.9, 0.35, 0.15]];

/** Os esquemas de cor dos gráficos: cada um é só o nome e as amostras. */
function CoresDosGraficos({ base, graficos, mudar }: { base: Base; graficos: Preferencias["graficos"]; mudar: (g: Preferencias["graficos"]) => void }) {
  const categorias = achar(CATEGORICAS, graficos.categorias), escala = achar(ESCALAS, graficos.escala);
  const cartao = (e: EsquemaDeCor, ativo: boolean, continua: boolean) => (
    <button key={e.id} type="button" role="radio" aria-checked={ativo} className={`tema-cartao esquema-cartao${ativo ? " ativo" : ""}`}
      onClick={() => mudar(continua ? { ...graficos, escala: e.id } : { ...graficos, categorias: e.id })}>
      {continua ? <span className="esquema-rampa" style={{ background: `linear-gradient(to right in oklab, ${e.cores[base].join(", ")})` }} />
        : <span className="esquema-amostra">{e.cores[base].map((c, i) => <i key={i} style={{ background: c, height: `${ALTURAS[i]}%` }} />)}</span>}
      <span className="tema-nome">{ativo && <Check size={13} />} {e.nome}</span>
    </button>
  );
  return (
    <>
      <h4>Cores dos gráficos</h4>
      <p className="dica">Para separar categorias (séries, fatias).</p>
      <div className="esquemas-grade" role="radiogroup" aria-label="Cores das categorias">
        {CATEGORICAS.map((e) => cartao(e, e.id === categorias.id, false))}
      </div>
      <p className="dica" style={{ marginTop: 14 }}>Para uma escala contínua: quanto, do menor ao maior.</p>
      <div className="esquemas-grade" role="radiogroup" aria-label="Escala contínua">
        {ESCALAS.map((e) => cartao(e, e.id === escala.id, true))}
      </div>
      <div className="esquema-calor" role="img" aria-label={`Exemplo com a escala ${escala.nome}`}>
        {CALOR.flat().map((v, i) => <i key={i} style={{ background: naEscala(v) }} />)}
      </div>
    </>
  );
}

function SecaoAparencia({ tema, temas, setTema, recarregar, zoom, setZoom, graficos, setGraficos }: { tema: Tema; temas: TemaArquivo[]; setTema: (t: Tema) => void; recarregar: () => void; zoom: number; setZoom: (z: number) => void; graficos?: Preferencias["graficos"]; setGraficos: (g: Preferencias["graficos"]) => void }) {
  const [pasta, setPasta] = useState("");
  useEffect(() => {
    recarregar();
    api.temas().then((r) => setPasta(r.pasta)).catch(() => {});
  }, [recarregar]);

  const cartao = (id: string, nome: string, cores: string[], erro?: string) => (
    <button key={id} className={`tema-cartao${tema === id ? " ativo" : ""}`} onClick={() => !erro && setTema(id)} title={erro}>
      <Amostra cores={cores} />
      <div className="tema-nome">{tema === id && <Check size={13} />} {nome}</div>
      {erro && <div className="tema-erro">arquivo com erro</div>}
    </button>
  );

  return (
    <>
      <h3>Aparência</h3>
      <p className="dica">O tema vale para todas as bancadas.</p>
      <h4>Tamanho da letra</h4>
      <div className="zoom-linha">
        {[85, 90, 100, 110, 125, 140].map((z) => (
          <button key={z} className={`chip${zoom === z ? " ligado" : ""}`} onClick={() => setZoom(z)}>{z}%</button>
        ))}
        <span className="dica" style={{ margin: 0 }}>Atalhos: Ctrl + / Ctrl − / Ctrl 0</span>
      </div>
      <h4>De fábrica</h4>
      <div className="temas-grade">{TEMAS.map((t) => cartao(t.id, t.nome, t.cores))}</div>
      <h4>Da pasta de temas</h4>
      <div className="temas-grade">
        {temas.map((t) => {
          const c = t.cores ?? {};
          return cartao(t.id, t.nome, [c["bg"] ?? "#888", c["moldura"] ?? "#666", c["acento"] ?? "#aaa", c["texto"] ?? "#fff"], t.erro);
        })}
      </div>
      <p className="dica" style={{ marginTop: 16 }}>
        Cada tema é um arquivo <code>.toml</code> em <code>{pasta}</code>. Para criar o seu, copie um deles com outro nome e
        mude as cores; o app relê quando você volta para a janela.
      </p>
      <div style={{ display: "flex", gap: 8 }}>
        <button className="btn" onClick={() => pasta && api.abrirPasta(pasta).catch(falhou)}><FolderOpen size={14} /> Abrir pasta de temas</button>
        <button className="btn" onClick={recarregar}><RefreshCw size={14} /> Recarregar</button>
      </div>
      {graficos && <CoresDosGraficos base={tema === "claro" || temas.find((t) => t.id === tema)?.base === "claro" ? "claro" : "escuro"} graficos={graficos} mudar={setGraficos} />}
    </>
  );
}

const SITUACAO: Record<Agente["situacao"], { rotulo: string; cor: string }> = {
  instalado: { rotulo: "instalado", cor: "green" },
  desatualizado: { rotulo: "caminho antigo", cor: "yellow" },
  disponivel: { rotulo: "encontrado", cor: "blue" },
  ausente: { rotulo: "não encontrado", cor: "gray" },
  manual: { rotulo: "à mão", cor: "purple" },
};

function SecaoIntegracoes() {
  const [dados, setDados] = useState<Integracoes | null>(null);
  const [aberto, setAberto] = useState<string | null>(null);
  const [ocupado, setOcupado] = useState<string | null>(null);
  const [verTodos, setVerTodos] = useState(false);
  const [clis, setClis] = useState<AgenteCli[]>([]);
  const [testes, setTestes] = useState<Record<string, { ok: boolean; versao?: string; erro?: string | null } | "testando">>({});

  const [conversa, setConversa] = useState<SituacaoAgente[] | null>(null);
  const carregar = () => Promise.all([
    api.integracoes().then(setDados), api.agentes().then((r) => setClis(r.agentes)),
    apiConversa.agentes().then(setConversa).catch(() => setConversa([])),
  ]).catch(falhou);
  useEffect(() => { carregar(); }, []);

  const testar = async (id: string) => {
    setTestes((t) => ({ ...t, [id]: "testando" }));
    const r = await api.testarAgente(id).catch((e) => ({ ok: false, erro: String(e) }));
    setTestes((t) => ({ ...t, [id]: r }));
  };
  const detectarTodos = async () => {
    await carregar();
    const r = await api.agentes().catch(() => null);
    await Promise.all((r?.agentes ?? []).filter((a) => a.detectado).map((a) => testar(a.id)));
  };
  // liga/desliga Terminal, Executor ou Prompt (fica no config.toml)
  const usar = async (id: string, d: UsoAgente) => {
    try {
      const prefs = await api.preferencias();
      await api.mudarPreferencias({ agentes: { ...prefs.agentes, [id]: { ...prefs.agentes?.[id], ...d } } });
      setClis((await api.agentes()).agentes);
    } catch (e) {
      falhou(e);
    }
  };
  if (!dados) return (<><h3>Integrações</h3><p className="dica">Procurando agentes nesta máquina…</p></>);

  const agir = async (a: Agente, instalar: boolean) => {
    setOcupado(a.id);
    try {
      if (instalar) await api.instalarIntegracao(a.id);
      else await api.removerIntegracao(a.id);
      await carregar();
    } catch (e) {
      falhou(e);
    } finally {
      setOcupado(null);
    }
  };

  const ordem = { instalado: 0, desatualizado: 1, disponivel: 2, manual: 3, ausente: 4 };
  const lista = [...dados.agentes]
    .sort((x, y) => ordem[x.situacao] - ordem[y.situacao])
    .filter((a) => verTodos || a.situacao !== "ausente");
  const escondidos = dados.agentes.filter((a) => a.situacao === "ausente").length;

  return (
    <>
      <h3>Integrações</h3>
      <p className="dica">
        Instala o servidor MCP do atelier nos agentes desta máquina. Com ele, o agente busca, lê, cria e anota documentos na
        bancada aberta (mesmo com o app fechado). Antes de mexer no arquivo de um agente, o atelier guarda uma cópia{" "}
        <code>.bak-atelier</code> ao lado.
      </p>
      <p className="dica">
        Os agentes de linha de comando só entram em uso (terminal, executor, <code>/prompt</code> no editor e o Comando do app) depois de
        terem o MCP do atelier instalado: sem ele, o agente não enxerga a bancada. Cada uso é ligado aqui e vem desligado.
      </p>
      <div style={{ display: "flex", gap: 8, marginBottom: 12 }}>
        <button className="btn" onClick={detectarTodos}><RefreshCw size={14} /> Detectar todos</button>
      </div>
      <div className={`servidor-mcp${dados.servidor_existe ? "" : " falta"}`}>
        <Plug size={15} />
        <div>
          <div className="bancada-nome">Servidor MCP {dados.servidor_existe ? "pronto" : "não encontrado"}</div>
          <div className="bancada-caminho">{dados.servidor}</div>
        </div>
      </div>

      <div className="agentes">
        {lista.map((a) => {
          const s = SITUACAO[a.situacao];
          const instalado = a.situacao === "instalado" || a.situacao === "desatualizado";
          return (
            <div key={a.id} className="agente">
              <div className="agente-linha">
                <div className="agente-info">
                  <div className="bancada-nome">
                    {a.nome}
                    <span className={`tag cor-${s.cor}`}>{s.rotulo}</span>
                    {!a.confirmado && <span className="selo-aviso" title="Caminho ou formato não confirmado na documentação oficial">não confirmado</span>}
                  </div>
                  <div className="bancada-caminho">{a.arquivos.join("  ·  ")}{a.via_cli ? "  (via claude mcp)" : ""}</div>
                </div>
                <button className="btn" onClick={() => setAberto(aberto === a.id ? null : a.id)}>Ver config</button>
                {a.automatico && (instalado ? (
                  <>
                    {a.situacao === "desatualizado" && <button className="btn" disabled={!!ocupado} onClick={() => agir(a, true)}>Atualizar</button>}
                    <button className="btn perigo" disabled={!!ocupado} onClick={() => agir(a, false)}>{ocupado === a.id ? "…" : "Remover"}</button>
                  </>
                ) : (
                  <button className="btn primario" disabled={!!ocupado || !dados.servidor_existe} onClick={() => agir(a, true)}>
                    {ocupado === a.id ? "Instalando…" : "Instalar"}
                  </button>
                ))}
              </div>
              {a.erro && <div className="agente-nota erro">{a.erro}</div>}
              <LinhaConversa integracao={a.id} situacao={conversa} aoMudar={setConversa} />
              {(() => {
                const c = clis.find((x) => x.id === a.id);
                if (!c) return null;
                const t = testes[a.id];
                return (
                  <div className="agente-uso">
                    <span className="agente-cli">{c.detectado ? <code title={c.executavel ?? ""}>{c.executavel?.split(/[\\/]/).pop()}</code> : "linha de comando não encontrada"}</span>
                    {c.detectado && <button className="btn" onClick={() => testar(a.id)} disabled={t === "testando"}>{t === "testando" ? "Testando…" : "Testar"}</button>}
                    {t && t !== "testando" && (
                      <span className={`tag cor-${t.ok ? "green" : "red"}`} title={t.erro ?? ""}>{t.ok ? `ok ${t.versao ?? ""}` : "falhou"}</span>
                    )}
                    {c.detectado && !c.mcp && <span className="dica-inline">Instale o MCP para ligar os usos.</span>}
                    {c.detectado && c.mcp && (
                      <span className="usos">
                        {([
                          ["terminal", "Terminal", "Aparece no botão de terminal"],
                          ["executor", "Executor", "O atelier pode chamá-lo sem terminal"],
                          ["prompt", "Prompt", "Aparece no /prompt do editor"],
                          ["comando", "Comando", "Recebe os comandos do app (botão do agente na barra de título): mexe em tudo pelo MCP"],
                        ] as const).map(([k, nome, dica]) => (
                          <label key={k} title={dica} className={c[k] ? "ligado" : ""}>
                            <input type="checkbox" checked={c[k]} disabled={k !== "terminal" && !c.exec.trim()} onChange={(e) => usar(a.id, { [k]: e.target.checked })} />
                            {nome}
                          </label>
                        ))}
                      </span>
                    )}
                  </div>
                );
              })()}
              {aberto === a.id && (
                <div className="agente-detalhe">
                  {a.nota && <div className="agente-nota">{a.nota}</div>}
                  {!a.automatico && <div className="agente-nota">Cole este trecho no arquivo acima:</div>}
                  <pre className="trecho">{a.trecho}</pre>
                  {clis.find((x) => x.id === a.id) && (() => {
                    const c = clis.find((x) => x.id === a.id)!;
                    return (
                      <div className="agente-nota">
                        Execução sem terminal (Executor e Prompt): argumentos do <code>{c.executavel?.split(/[\\/]/).pop() ?? a.id}</code>.{" "}
                        <code>{"{prompt}"}</code> vira o pedido; sem ele, o pedido vai pela entrada padrão.
                        <input
                          className="campo mono"
                          style={{ marginTop: 6 }}
                          defaultValue={c.exec}
                          placeholder={c.exec_padrao || "sem modo não interativo conhecido"}
                          onBlur={(e) => e.target.value.trim() !== c.exec && usar(a.id, { exec: e.target.value.trim() || null })}
                        />
                      </div>
                    );
                  })()}
                  <button className="btn" onClick={() => navigator.clipboard.writeText(a.trecho).then(() => avisar("Copiado."))}>
                    <Copy size={14} /> Copiar
                  </button>
                </div>
              )}
            </div>
          );
        })}
      </div>
      {escondidos > 0 && (
        <button className="btn" style={{ marginTop: 10 }} onClick={() => setVerTodos((v) => !v)}>
          {verTodos ? "Esconder os que não estão nesta máquina" : `Mostrar os outros ${escondidos} agentes (não encontrados nesta máquina)`}
        </button>
      )}
    </>
  );
}

function SecaoTipos({ esquema, irTipo, aoMudarEsquema }: { esquema: Esquema; irTipo: (id: number) => void; aoMudarEsquema: () => Promise<void> }) {
  const [nome, setNome] = useState("");
  const criar = async () => {
    if (!nome.trim()) return;
    try {
      const { id } = await api.criarTipo({ nome: nome.trim() });
      await aoMudarEsquema();
      setNome("");
      irTipo(id);
    } catch (e) {
      falhou(e);
    }
  };
  return (
    <>
      <h3>Tipos e modelos</h3>
      <p className="dica">
        O tipo diz o que um item é: quais propriedades ele tem, os status e os modelos (templates) com que nasce.
        Tipo novo já ganha uma visão no menu.
      </p>
      <div className="bancadas-lista">
        {esquema.tipos.map((t) => {
          const n = esquema.modelos.filter((m) => m.tipo_id === t.id).length;
          return (
            <div key={t.id} className="bancada-linha">
              <span className="tipo-chip">{t.icone}</span>
              <div className="bancada-info">
                <div className="bancada-nome">{t.nome}</div>
                <div className="bancada-caminho">{t.propriedades.length} propriedades · {n} {n === 1 ? "modelo" : "modelos"}</div>
              </div>
              <button className="btn" onClick={() => irTipo(t.id)}>Configurar</button>
            </div>
          );
        })}
      </div>
      <h4>Novo tipo</h4>
      <div style={{ display: "flex", gap: 8, maxWidth: 460 }}>
        <input className="campo" placeholder="Ex.: Demanda, Reunião, Leitura…" value={nome} onChange={(e) => setNome(e.target.value)} onKeyDown={(e) => e.key === "Enter" && criar()} />
        <button className="btn primario" onClick={criar} disabled={!nome.trim()}><Plus size={14} /> Criar</button>
      </div>
    </>
  );
}
